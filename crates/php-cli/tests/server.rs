//! End-to-end test for `php-rs -S`: start the real binary on port 0, read the
//! port from the startup banner, and speak HTTP/1.1 to it. Port 0 keeps the
//! test safe to run in parallel.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};

fn scratch(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("php-rs-server-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

struct Server {
    child: Child,
    port: u16,
}

impl Server {
    fn start(docroot: &std::path::Path, router: Option<&str>) -> Server {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_php-rs"));
        cmd.arg("-n")
            .arg("-t")
            .arg(docroot)
            .arg("-S")
            .arg("127.0.0.1:0")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(r) = router {
            cmd.arg(r);
        }
        let mut child = cmd.spawn().expect("failed to start php-rs -S");
        // "[Mon Oct 26 00:11:55 2026] PHP 8.5.11 Development Server (http://localhost:PORT) started"
        let mut line = String::new();
        BufReader::new(child.stderr.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let port = line
            .rsplit_once(':')
            .and_then(|(_, t)| {
                t.trim_end_matches(|c: char| !c.is_ascii_digit())
                    .parse()
                    .ok()
            })
            .unwrap_or_else(|| panic!("no port in startup line: {line:?}"));
        Server { child, port }
    }

    /// One request, merged response bytes.
    fn request(&self, method: &str, path: &str, headers: &str, body: &[u8]) -> String {
        let mut s = TcpStream::connect(("127.0.0.1", self.port)).unwrap();
        write!(
            s,
            "{method} {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n{headers}Content-Length: {}\r\n\r\n",
            body.len()
        )
        .unwrap();
        s.write_all(body).unwrap();
        let mut out = Vec::new();
        s.read_to_end(&mut out).unwrap();
        String::from_utf8_lossy(&out).into_owned()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        // SIGTERM, the way proc_terminate() ends it
        unsafe { libc::kill(self.child.id() as i32, libc::SIGTERM) };
        let _ = self.child.wait();
    }
}

/// The status line plus the body, with the headers' variable parts dropped.
fn split(resp: &str) -> (String, String) {
    let (head, body) = resp.split_once("\r\n\r\n").unwrap_or((resp, ""));
    let status = head.lines().next().unwrap_or("").to_string();
    (status, body.to_string())
}

#[test]
fn filter_forms_keep_original_sapi_values() {
    let dir = scratch("filter-forms");
    std::fs::write(
        dir.join("index.php"),
        r#"<?php
$_GET['x'] = $_POST['x'] = $_COOKIE['x'] = 'assigned';
$definition = ['x' => FILTER_UNSAFE_RAW];
echo json_encode([
    filter_input_array(INPUT_GET, $definition),
    filter_input_array(INPUT_POST, $definition),
    filter_input_array(INPUT_COOKIE, $definition),
]);
"#,
    )
    .unwrap();
    let srv = Server::start(&dir, None);
    let response = srv.request(
        "POST",
        "/?x=query",
        "Content-Type: application/x-www-form-urlencoded\r\nCookie: x=first; x=second\r\n",
        b"x=body",
    );
    assert_eq!(
        split(&response).1,
        r#"[{"x":"query"},{"x":"body"},{"x":"first"}]"#
    );
    let response = srv.request("GET", "/", "", b"");
    assert_eq!(split(&response).1, "[null,null,null]");
}

#[test]
fn serves_scripts_statics_and_404() {
    let dir = scratch("basic");
    std::fs::write(dir.join("index.php"), "<?php echo 'index';\n").unwrap();
    std::fs::write(
        dir.join("t.php"),
        "<?php echo $_GET['a'], '|', $_SERVER['REQUEST_METHOD'];\n",
    )
    .unwrap();
    std::fs::create_dir(dir.join("sub")).unwrap();
    std::fs::write(dir.join("sub/index.php"), "<?php echo 'sub';\n").unwrap();
    std::fs::write(dir.join("a.txt"), "plain\n").unwrap();
    std::fs::write(dir.join("p.php"), "<?php var_dump($_POST['x'] ?? null);\n").unwrap();
    let srv = Server::start(&dir, None);

    // default document, with the essential headers
    let resp = srv.request("GET", "/", "", b"");
    assert!(
        resp.starts_with("HTTP/1.1 200 OK\r\nHost: localhost\r\n"),
        "{resp}"
    );
    assert!(resp.contains("Connection: close\r\n"), "{resp}");
    assert!(
        resp.contains("Content-type: text/html; charset=UTF-8\r\n"),
        "{resp}"
    );
    assert!(resp.ends_with("\r\n\r\nindex"), "{resp}");

    // query string reaches $_GET
    assert_eq!(
        split(&srv.request("GET", "/t.php?a=hi", "", b"")).1,
        "hi|GET"
    );

    // directory index
    assert_eq!(split(&srv.request("GET", "/sub", "", b"")).1, "sub");

    // static file, unparsed
    let resp = srv.request("GET", "/a.txt", "", b"");
    assert!(resp.starts_with("HTTP/1.1 200 OK\r\n"), "{resp}");
    assert!(resp.ends_with("\r\n\r\nplain\n"), "{resp}");

    // a path that does not exist falls back to the docroot index.php, as the
    // reference does (php_cli_server_dispatch_script); the 404 case needs a
    // docroot without one, so it lives in the router test
    assert_eq!(split(&srv.request("GET", "/nope.php", "", b"")).1, "index");

    // urlencoded POST body
    let resp = srv.request(
        "POST",
        "/p.php",
        "Content-Type: application/x-www-form-urlencoded\r\n",
        b"x=7",
    );
    assert!(resp.ends_with("\r\n\r\nstring(1) \"7\"\n"), "{resp}");
}

#[test]
fn router_runs_first_and_can_decline() {
    let dir = scratch("router");
    std::fs::write(dir.join("a.txt"), "static\n").unwrap();
    std::fs::write(dir.join("s.php"), "<?php echo 'script';\n").unwrap();
    std::fs::write(
        dir.join("router.php"),
        "<?php\nheader('X-Routed: 1');\nif ($_SERVER['REQUEST_URI'] === '/decline') return false;\nif ($_SERVER['REQUEST_URI'] === '/a.txt') return false;\necho 'routed:', $_SERVER['SCRIPT_NAME'] ?? '-', ':', $_SERVER['PATH_INFO'] ?? '-';\n",
    )
    .unwrap();
    let router = dir.join("router.php");
    let srv = Server::start(&dir, Some(router.to_str().unwrap()));

    // the router answers everything it does not decline
    let resp = srv.request("GET", "/s.php", "", b"");
    assert!(resp.starts_with("HTTP/1.1 200 OK\r\n"), "{resp}");
    assert!(resp.contains("X-Routed: 1\r\n"), "{resp}");
    assert!(resp.ends_with("\r\n\r\nrouted:/s.php:-"), "{resp}");

    // returning false serves the file statically, without the router's header
    let resp = srv.request("GET", "/a.txt", "", b"");
    assert!(!resp.contains("X-Routed: 1"), "{resp}");
    assert!(resp.ends_with("\r\n\r\nstatic\n"), "{resp}");

    // ... and a missing file is still a 404
    let resp = srv.request("GET", "/decline", "", b"");
    assert!(resp.starts_with("HTTP/1.1 404 Not Found\r\n"), "{resp}");
}
