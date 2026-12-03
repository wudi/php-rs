//! `php -S host:port [-t docroot] [router]`: the built-in web server
//! (sapi/cli/php_cli_server.c).
//!
//! One request at a time on the calling thread: the interpreter's `Vm` is
//! `!Send` and the reference server is single-threaded too. Each request is a
//! fresh `Vm` (request startup/shutdown), exactly like the worker pool's jobs.
//!
//! `PHP_CLI_SERVER_WORKERS` is not implemented: it needs `fork()`, and every
//! test that uses it (`php_cli_server.inc`) runs the default single worker.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};

use php_engine::{ServerRequest, Vm};

/// `php_cli_server_parse_addr`: `host:port`, or `[v6addr]:port`.
pub(crate) fn parse_addr(addr: &str) -> Option<(String, u16)> {
    if let Some(rest) = addr.strip_prefix('[') {
        let (host, rest) = rest.split_once(']')?;
        let port = rest.strip_prefix(':')?;
        if !port.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        return Some((host.to_string(), port.parse().ok()?));
    }
    let (host, port) = addr.rsplit_once(':')?;
    if !port.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    Some((host.to_string(), port.parse().ok()?))
}

/// One parsed HTTP/1.x request (`php_http_parser` on a REQUEST).
pub struct Request {
    method: String,
    /// the raw request target, `REQUEST_URI`
    uri: Vec<u8>,
    /// the normalized path (`normalize_vpath`), `SCRIPT_NAME`'s base. `None`
    /// when the target is an absolute URI without a path, where the reference
    /// leaves `request.vpath` NULL.
    vpath: Option<Vec<u8>>,
    query_string: Vec<u8>,
    /// lowercased name => value, duplicates joined with ", " (`set-cookie` apart)
    headers: Vec<(Vec<u8>, Vec<u8>)>,
    headers_original_case: Vec<(Vec<u8>, Vec<u8>)>,
    body: Vec<u8>,
    protocol: u32,
}

impl Request {
    fn header(&self, name: &[u8]) -> Option<&[u8]> {
        self.headers
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_slice())
    }
}

/// `normalize_vpath` (`php_cli_server.c`): URL-decode, collapse slashes, and
/// drop `.` / `..` in place. `..` removes the previous segment, not only a
/// trailing slash.
pub(crate) fn normalize_vpath(path: &[u8]) -> Vec<u8> {
    let mut buf = php_engine::builtins::string::url_decode(path, false);
    let mut end = buf.len();
    let mut p = 0usize;
    if p < end && buf[p] == b'/' {
        let mut n = p;
        while n < end && buf[n] == b'/' {
            n += 1;
        }
        p += 1;
        let rest = end - n;
        buf.copy_within(n..end, p);
        end = p + rest;
    }
    while p < end {
        let mut n = p;
        while n < end && buf[n] != b'/' {
            n += 1;
        }
        if n - p == 2 && buf[p] == b'.' && buf[p + 1] == b'.' {
            if p > 0 {
                p -= 1;
                loop {
                    if p == 0 {
                        if buf[p] == b'/' {
                            p += 1;
                        }
                        break;
                    }
                    p -= 1;
                    if buf[p] == b'/' {
                        p += 1;
                        break;
                    }
                }
            }
            while n < end && buf[n] == b'/' {
                n += 1;
            }
            let rest = end - n;
            buf.copy_within(n..end, p);
            end = p + rest;
        } else if n - p == 1 && buf[p] == b'.' {
            while n < end && buf[n] == b'/' {
                n += 1;
            }
            let rest = end - n;
            buf.copy_within(n..end, p);
            end = p + rest;
        } else if n < end {
            let mut nn = n;
            while nn < end && buf[nn] == b'/' {
                nn += 1;
            }
            p = n + 1;
            let rest = end - nn;
            buf.copy_within(nn..end, p);
            end = p + rest;
        } else {
            p = n;
        }
    }
    buf.truncate(end);
    buf
}

type TranslatedPath = (Option<Vec<u8>>, Option<Vec<u8>>, Option<Vec<u8>>);

/// `php_cli_server_request_translate_vpath`: map the vpath onto the document
/// root, resolving a directory to its index file and splitting off PATH_INFO.
/// Returns (vpath, path_translated, path_info).
pub(crate) fn translate_vpath(docroot: &[u8], vpath: Option<&[u8]>) -> TranslatedPath {
    const INDEX_FILES: [&[u8]; 2] = [b"index.php", b"index.html"];
    let mut buf = docroot.to_vec();
    if let Some(vpath) = vpath
        && !vpath.is_empty()
    {
        if !vpath.starts_with(b"/") {
            buf.push(b'/');
        }
        buf.extend_from_slice(vpath);
    }
    // `p` is the end of the full path, `q` the end of what is being probed
    let p = buf.len();
    let mut q = p;
    let mut prev_path: Option<Vec<u8>> = None;
    loop {
        let path = Path::new(std::ffi::OsStr::from_bytes_compat(&buf[..q]));
        if let Ok(md) = std::fs::symlink_metadata(path) {
            if md.is_dir() {
                if buf.get(q.wrapping_sub(1)) != Some(&b'/') {
                    buf.push(b'/');
                    q += 1;
                }
                let mut found = None;
                for f in INDEX_FILES {
                    let mut cand = buf[..q].to_vec();
                    cand.extend_from_slice(f);
                    if std::fs::metadata(std::ffi::OsStr::from_bytes_compat(&cand))
                        .map(|m| m.is_file())
                        .unwrap_or(false)
                    {
                        found = Some(cand);
                        break;
                    }
                }
                match found {
                    Some(cand) => {
                        buf = cand;
                        q = buf.len();
                    }
                    // a directory without an index file: no translation, and
                    // `request->vpath` keeps whatever it was (NULL for a
                    // target that had no path at all)
                    None => return (vpath.map(<[u8]>::to_vec), None, None),
                }
            }
            break;
        }
        let Some(split) = buf[..q].iter().rposition(|&c| c == b'/') else {
            break;
        };
        if split < docroot.len() {
            break;
        }
        // each walk-up step records the longer remainder; the last one wins
        prev_path = Some(buf[split..p.min(buf.len())].to_vec());
        q = split;
    }
    (
        Some(buf[docroot.len()..q].to_vec()),
        Some(buf[..q].to_vec()),
        prev_path,
    )
}

pub(crate) fn ext_of(vpath: &[u8]) -> (usize, usize) {
    match vpath.iter().rposition(|&c| c == b'.') {
        Some(p) => (p + 1, vpath.len() - p - 1),
        None => (vpath.len(), 0),
    }
}

pub(crate) fn status_string(code: i64) -> &'static str {
    match code {
        100 => "Continue",
        101 => "Switching Protocols",
        200 => "OK",
        201 => "Created",
        202 => "Accepted",
        203 => "Non-Authoritative Information",
        204 => "No Content",
        205 => "Reset Content",
        206 => "Partial Content",
        300 => "Multiple Choices",
        301 => "Moved Permanently",
        302 => "Found",
        303 => "See Other",
        304 => "Not Modified",
        305 => "Use Proxy",
        307 => "Temporary Redirect",
        308 => "Permanent Redirect",
        400 => "Bad Request",
        401 => "Unauthorized",
        402 => "Payment Required",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        406 => "Not Acceptable",
        407 => "Proxy Authentication Required",
        408 => "Request Timeout",
        409 => "Conflict",
        410 => "Gone",
        411 => "Length Required",
        412 => "Precondition Failed",
        413 => "Request Entity Too Large",
        414 => "Request-URI Too Long",
        415 => "Unsupported Media Type",
        416 => "Requested Range Not Satisfiable",
        417 => "Expectation Failed",
        426 => "Upgrade Required",
        428 => "Precondition Required",
        429 => "Too Many Requests",
        431 => "Request Header Fields Too Large",
        451 => "Unavailable For Legal Reasons",
        500 => "Internal Server Error",
        501 => "Not Implemented",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        504 => "Gateway Timeout",
        505 => "HTTP Version Not Supported",
        506 => "Variant Also Negotiates",
        511 => "Network Authentication Required",
        _ => "Unknown Status Code",
    }
}

/// `get_template_string`: the error page body templates.
fn error_template(code: i64) -> &'static str {
    match code {
        400 => {
            "<h1>%s</h1><p>Your browser sent a request that this server could not understand.</p>"
        }
        404 => {
            "<h1>%s</h1><p>The requested resource <code class=\"url\">%s</code> was not found on this server.</p>"
        }
        405 => "<h1>%s</h1><p>Requested method not allowed.</p>",
        500 => "<h1>%s</h1><p>The server is temporarily unavailable.</p>",
        501 => "<h1>%s</h1><p>Request method not supported.</p>",
        _ => "",
    }
}

const CSS: &str = "<style>\nbody { background-color: #fcfcfc; color: #333333; margin: 0; padding:0; }\nh1 { font-size: 1.5em; font-weight: normal; background-color: #9999cc; min-height:2em; line-height:2em; border-bottom: 1px inset black; margin: 0; }\nh1, p { padding-left: 10px; }\ncode.url { background-color: #eeeeee; font-family:monospace; padding:0 2px;}\n</style>\n";

/// `php_escape_html_entities_ex` with ENT_QUOTES and double_encode=0.
fn escape_html(s: &[u8]) -> String {
    let mut out = String::new();
    let text = String::from_utf8_lossy(s);
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '&' => {
                // double_encode=0: an existing entity is left alone
                let rest: String = chars.clone().take(10).collect();
                let entity = rest
                    .strip_prefix('#')
                    .and_then(|r| {
                        let d: String = r.chars().take_while(|c| c.is_ascii_digit()).collect();
                        (!d.is_empty() && r[d.len()..].starts_with(';')).then(|| d.len() + 2)
                    })
                    .or_else(|| {
                        let word: String = rest
                            .chars()
                            .take_while(|c| c.is_ascii_alphanumeric())
                            .collect();
                        rest[word.len()..].starts_with(';').then(|| word.len() + 1)
                    });
                match entity {
                    Some(n) => {
                        out.push('&');
                        for _ in 0..n {
                            if let Some(c) = chars.next() {
                                out.push(c);
                            }
                        }
                    }
                    None => out.push_str("&amp;"),
                }
            }
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#039;"),
            c => out.push(c),
        }
    }
    out
}

pub(crate) fn http_date() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    String::from_utf8_lossy(&php_engine::builtins::datetime::format_gmt(
        b"D, d M Y H:i:s \\G\\M\\T",
        now,
    ))
    .into_owned()
}

pub fn log_time() -> String {
    // `php_asctime_r` is local `asctime_r`: "Mon Nov 30 07:34:14 2026" (the
    // day is space-padded, and the trailing newline is dropped).
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as libc::time_t)
        .unwrap_or(0);
    unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        if libc::localtime_r(&now, &mut tm).is_null() {
            return String::new();
        }
        let mut buf = [0u8; 26];
        if libc::asctime_r(&tm, buf.as_mut_ptr().cast()).is_null() {
            return String::new();
        }
        let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
        let text = buf[..end].strip_suffix(b"\n").unwrap_or(&buf[..end]);
        String::from_utf8_lossy(text).into_owned()
    }
}

/// `strerror` without Rust's ` (os error N)` suffix.
fn io_reason(e: &std::io::Error) -> String {
    match e.raw_os_error() {
        Some(code) => unsafe {
            let p = libc::strerror(code);
            if p.is_null() {
                e.to_string()
            } else {
                std::ffi::CStr::from_ptr(p).to_string_lossy().into_owned()
            }
        },
        None => e.to_string(),
    }
}

fn logf(msg: &str) {
    // php_cli_server_logf writes through fwrite and ignores the result: a
    // parent that closed stderr must not take the server down
    use std::io::Write;
    let _ = writeln!(std::io::stderr(), "[{}] {}", log_time(), msg);
}

/// Everything the server needs to keep between requests.
pub struct Server {
    listener: TcpListener,
    /// the host as given (SERVER_NAME)
    host: String,
    port: u16,
    docroot: Vec<u8>,
    router: Option<String>,
    /// `-d`/`-n` from the command line
    ini: Vec<(String, String)>,
}

impl Server {
    /// `php_cli_server_ctor`: bind and listen; the startup line follows.
    pub fn new(
        addr: &str,
        docroot: PathBuf,
        router: Option<String>,
        ini: Vec<(String, String)>,
    ) -> Result<Server, String> {
        let Some((host, port)) = parse_addr(addr) else {
            return Err(format!("Invalid address: {addr}"));
        };
        let listener = TcpListener::bind((host.as_str(), port)).map_err(|e| {
            let reason = io_reason(&e);
            if host.contains(':') {
                format!("Failed to listen on [{host}]:{port} (reason: {reason})")
            } else {
                format!("Failed to listen on {host}:{port} (reason: {reason})")
            }
        })?;
        let port = listener.local_addr().map(|a| a.port()).unwrap_or(port);
        let docroot = std::fs::canonicalize(&docroot)
            .map(|p| p.to_string_lossy().into_owned().into_bytes())
            .unwrap_or_else(|_| docroot.to_string_lossy().into_owned().into_bytes());
        Ok(Server {
            listener,
            host,
            port,
            docroot,
            router,
            ini,
        })
    }

    /// "PHP 8.5.11 Development Server (http://localhost:8964) started"
    pub fn startup_line(&self) -> String {
        let ipv6 = self.host.contains(':');
        format!(
            "PHP {} Development Server (http://{}{}{}:{}) started",
            php_engine::builtins::constants::PHP_VERSION,
            if ipv6 { "[" } else { "" },
            self.host,
            if ipv6 { "]" } else { "" },
            self.port
        )
    }

    /// Accept and serve requests. The reference polls every client socket and
    /// serves whoever is ready; a client that connects and stays silent (the
    /// test harness opens one to check the port) must not block the others.
    pub fn run(&self) {
        // SIGINT/SIGTERM end the loop, like php_cli_server_sigint_handler; the
        // default action would kill us mid-write, and proc_terminate() sends
        // SIGTERM. sa_flags = 0: SA_RESTART would restart poll() forever and
        // the flag below would never be read.
        static RUNNING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);
        extern "C" fn stop(_: libc::c_int) {
            RUNNING.store(false, std::sync::atomic::Ordering::SeqCst);
        }
        unsafe {
            let mut sa: libc::sigaction = std::mem::zeroed();
            sa.sa_sigaction = stop as *const () as libc::sighandler_t;
            sa.sa_flags = 0;
            libc::sigemptyset(&mut sa.sa_mask);
            libc::sigaction(libc::SIGINT, &sa, std::ptr::null_mut());
            libc::sigaction(libc::SIGTERM, &sa, std::ptr::null_mut());
            // php_cli_server.c:2919: a log write to a closed stderr must not
            // kill the server
            libc::signal(libc::SIGPIPE, libc::SIG_IGN);
        }
        let _ = self.listener.set_nonblocking(true);
        let listen_fd = self.listener.as_raw_fd();
        let mut clients: Vec<Client> = Vec::new();
        while RUNNING.load(std::sync::atomic::Ordering::SeqCst) {
            let mut fds: Vec<libc::pollfd> = Vec::with_capacity(clients.len() + 1);
            fds.push(libc::pollfd {
                fd: listen_fd,
                events: libc::POLLIN,
                revents: 0,
            });
            for c in &clients {
                fds.push(libc::pollfd {
                    fd: c.stream.as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                });
            }
            // the event loop polls with a 1s timeout, so a signal is noticed
            // even when nothing connects (php_cli_server_do_event_loop)
            let n = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, 1000) };
            if n < 0 {
                continue;
            }
            if fds[0].revents != 0 {
                self.accept_all(&mut clients);
            }
            // a client that is ready is served to completion, so walk backwards
            // and swap_remove (the reference serves one at a time too)
            for i in (1..fds.len()).rev() {
                if fds[i].revents == 0 {
                    continue;
                }
                let idx = i - 1;
                if self.serve(&mut clients[idx]) {
                    clients.swap_remove(idx);
                }
            }
        }
    }

    fn accept_all(&self, clients: &mut Vec<Client>) {
        while let Ok((stream, peer)) = self.listener.accept() {
            let _ = stream.set_nonblocking(true);
            let addr = format!("[{}]:{}", peer.ip(), peer.port());
            logf(&format!("{addr} Accepted"));
            clients.push(Client {
                stream,
                addr,
                buf: Vec::new(),
            });
        }
    }

    /// Read what is available from one client and, once its request is
    /// complete, answer it. `true` means the connection is done.
    fn serve(&self, c: &mut Client) -> bool {
        let mut chunk = [0u8; RECV_BUFFER - 1];
        loop {
            match c.stream.read(&mut chunk) {
                Ok(0) => {
                    // the reference tells an idle preconnection from a
                    // truncated request (php_cli_server_client_read_request)
                    if c.buf.is_empty() {
                        logf(&format!(
                            "{} Closed without sending a request; it was probably \
                             just an unused speculative preconnection",
                            c.addr
                        ));
                    } else {
                        logf(&format!("{} Invalid request (Unexpected EOF)", c.addr));
                    }
                    return true;
                }
                Ok(n) => {
                    c.buf.extend_from_slice(&chunk[..n]);
                    if n < chunk.len() {
                        break;
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(_) => return true,
            }
        }
        let req = match parse_request(&c.buf) {
            Parse::NeedMore => return false,
            Parse::Bad => {
                logf(&format!(
                    "{} Invalid request (Malformed HTTP request)",
                    c.addr
                ));
                return true;
            }
            Parse::Done(req) => req,
        };
        logf(&format!(
            "{} [{}]: {} {}",
            c.addr,
            response_log_status(&req),
            req.method,
            String::from_utf8_lossy(&req.uri)
        ));
        let resp = self.dispatch(&req, &c.addr, c.stream.as_raw_fd());
        let _ = c.stream.set_nonblocking(false);
        let _ = c.stream.write_all(&resp);
        let _ = c.stream.flush();
        logf(&format!("{} Closing", c.addr));
        true
    }

    fn dispatch(&self, req: &Request, addr: &str, client: std::os::unix::io::RawFd) -> Vec<u8> {
        let _request = php_engine::RequestGuard::begin();
        // php_http_parser maps an unknown method to PHP_HTTP_NOT_IMPLEMENTED
        if !KNOWN_METHODS.contains(&req.method.as_str()) {
            return error_page(req, 501, None);
        }
        let (vpath, translated, path_info) = translate_vpath(&self.docroot, req.vpath.as_deref());
        // `php_cli_server_dispatch` tests the extension of the translated
        // vpath, before the router runs; a request with no path has no
        // extension, so it is static
        let is_static = match &vpath {
            Some(v) => {
                let (ext_at, ext_len) = ext_of(v);
                ext_len != 3 || !v[ext_at..].eq_ignore_ascii_case(b"php") || translated.is_none()
            }
            None => true,
        };
        let mut vm = self.request_vm(
            req,
            addr,
            vpath.as_deref(),
            translated.as_deref(),
            path_info.as_deref(),
        );
        vm.cli_client = Some(client);
        vm.sapi_header_keep = true;
        let mut out = Vec::new();
        let mut headers_done = false;
        if let Some(router) = &self.router {
            let decline = self.run_router(&mut vm, router);
            // the router's writes go out at once, taking the headers with them
            if vm.headers_sent {
                out.extend_from_slice(&finish(&mut vm, req.method == "HEAD", req.protocol, false));
                // take_output handed the buffer back to stdout; the rest of
                // the request keeps writing into the response
                vm.capture_output();
                headers_done = true;
            }
            if !decline {
                // php_cli_server_dispatch always ends the request through
                // php_cli_server_request_shutdown: shutdown functions and
                // destructors run for a router-only response too, and their
                // output still reaches the client
                vm.shutdown();
                if headers_done {
                    out.extend_from_slice(&vm.take_output());
                } else {
                    out.extend_from_slice(&finish(
                        &mut vm,
                        req.method == "HEAD",
                        req.protocol,
                        false,
                    ));
                }
                return out;
            }
            if is_static {
                // php_cli_server_dispatch: a declining router on a static
                // request shuts the request down (its headers discarded) and
                // only then serves the file
                vm.shutdown();
                return self.static_file(req, translated.as_deref());
            }
            // the script runs in the same request, after the router's output
        }
        if !is_static {
            let resp = self.run_script(req, &mut vm, translated.as_deref(), headers_done);
            out.extend_from_slice(&resp);
            return out;
        }
        self.static_file(req, translated.as_deref())
    }

    /// `php_cli_server_dispatch_script`: execute the translated script.
    fn run_script(
        &self,
        req: &Request,
        vm: &mut Vm,
        translated: Option<&[u8]>,
        headers_done: bool,
    ) -> Vec<u8> {
        let _ = req;
        let Some(path) = translated else {
            return error_page(req, 404, None);
        };
        if path.contains(&0) {
            return error_page(req, 400, None);
        }
        let path = String::from_utf8_lossy(path).into_owned();
        vm.run_main_in_request(&path);
        // php_cli_server_dispatch sets the 304 flag before request shutdown,
        // which is where php_output_deactivate sends the headers
        if vm.response_code == 304 {
            vm.send_default_content_type = false;
        }
        vm.shutdown();
        finish(vm, req.method == "HEAD", req.protocol, headers_done)
    }

    /// Request startup: a fresh `Vm` with the request's `$_SERVER`, headers and
    /// body. The superglobals are seeded by `run_main`/`init_superglobals`.
    fn request_vm(
        &self,
        req: &Request,
        addr: &str,
        vpath: Option<&[u8]>,
        translated: Option<&[u8]>,
        path_info: Option<&[u8]>,
    ) -> Vm<'static> {
        // php_request_startup's request boundary: Zend's heap counters are
        // per request (AG(mm_heap) is swapped in at activate), so a request
        // that died on memory_limit must not poison the next one. Reset
        // before the ini is applied, since lowering `memory_limit` compares
        // it against the live figure.
        php_engine::mem::reset_request();
        let mut vm = build_vm(self.ini.clone(), "cli-server");
        // php_request_startup (main.c:1924): expose_php adds the version header
        if vm.ini_on(b"expose_php") {
            vm.headers.push(
                format!(
                    "X-Powered-By: PHP/{}",
                    php_engine::builtins::constants::PHP_VERSION
                )
                .into_bytes(),
            );
        }
        // sapi_activate() resets SG(request_info).proto_num to 1000 right after
        // the SAPI fills it in, so header() never sees HTTP/1.1 here
        vm.proto_num = 1000;
        vm.request_method = req.method.as_bytes().to_vec();
        vm.response_code = 200;
        vm.argv = vec![];
        let mut server: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
        let mut push = |k: &[u8], v: &[u8]| server.push((k.to_vec(), v.to_vec()));
        push(b"DOCUMENT_ROOT", &self.docroot);
        let (remote_addr, remote_port) = match addr.rfind(':') {
            Some(i) => (&addr[..i], &addr[i + 1..]),
            None => (addr, ""),
        };
        let remote_addr = remote_addr.trim_start_matches('[').trim_end_matches(']');
        push(b"REMOTE_ADDR", remote_addr.as_bytes());
        push(b"REMOTE_PORT", remote_port.as_bytes());
        push(
            b"SERVER_SOFTWARE",
            format!(
                "PHP/{} (Development Server)",
                php_engine::builtins::constants::PHP_VERSION
            )
            .as_bytes(),
        );
        push(
            b"SERVER_PROTOCOL",
            format!("HTTP/{}.{}", req.protocol / 100, req.protocol % 100).as_bytes(),
        );
        push(b"SERVER_NAME", self.host.as_bytes());
        push(b"SERVER_PORT", self.port.to_string().as_bytes());
        push(b"REQUEST_URI", &req.uri);
        push(b"REQUEST_METHOD", req.method.as_bytes());
        // a NULL request.vpath registers neither SCRIPT_NAME nor PHP_SELF
        if let Some(vpath) = vpath {
            push(b"SCRIPT_NAME", vpath);
        }
        match (translated, &self.router) {
            (Some(t), _) => push(b"SCRIPT_FILENAME", t),
            (None, Some(r)) => push(b"SCRIPT_FILENAME", r.as_bytes()),
            (None, None) => {}
        }
        if let Some(info) = path_info {
            push(b"PATH_INFO", info);
        }
        if let Some(vpath) = vpath {
            let mut self_path = vpath.to_vec();
            if let Some(info) = path_info {
                self_path.extend_from_slice(info);
            }
            push(b"PHP_SELF", &self_path);
        }
        let auth = req.header(b"authorization").unwrap_or_default();
        let (auth_user, auth_password) = handle_auth_data(auth);
        // php_handle_auth_data keeps the raw parameters of a Digest header
        let auth_digest = if auth.len() > 7 && auth[..7].eq_ignore_ascii_case(b"Digest ") {
            Some(auth[7..].to_vec())
        } else {
            None
        };
        vm.server_request = Some(ServerRequest {
            server,
            headers: req.headers.clone(),
            headers_original_case: req.headers_original_case.clone(),
            query_string: req.query_string.clone(),
            body: req.body.clone(),
            auth_user,
            auth_password,
            auth_digest,
        });
        vm
    }

    /// `php_cli_server_dispatch_router`: run the router script; a returned
    /// `false` declines the request and asks for static serving.
    fn run_router(&self, vm: &mut Vm, router: &str) -> bool {
        // `SG(options) |= SAPI_OPTION_NO_CHDIR`: the router path stays as given
        let path = router.to_string();
        vm.argv = vec![];
        vm.run_router_main(&path)
    }

    /// `php_cli_server_begin_send_static`: serve the mapped file, or 404.
    fn static_file(&self, req: &Request, translated: Option<&[u8]>) -> Vec<u8> {
        if matches!(req.method.as_str(), "DELETE" | "PUT" | "PATCH") {
            return error_page(req, 405, None);
        }
        let Some(path) = translated else {
            return error_page(req, 404, None);
        };
        if path.contains(&0) {
            return error_page(req, 400, None);
        }
        let Ok(data) = std::fs::read(std::ffi::OsStr::from_bytes_compat(path)) else {
            return error_page(req, 404, None);
        };
        let (ext_at, ext_len) = ext_of(path);
        let mime = mime_type(&path[ext_at..ext_at + ext_len]);
        let mut out = Vec::new();
        out.extend_from_slice(
            format!(
                "HTTP/1.{} {} {}\r\n",
                req.protocol % 100,
                200,
                status_string(200)
            )
            .as_bytes(),
        );
        append_essential_headers(&mut out, req);
        out.extend_from_slice(format!("Date: {}\r\n", http_date()).as_bytes());
        out.extend_from_slice(b"Connection: close\r\n");
        if let Some(m) = mime {
            out.extend_from_slice(format!("Content-Type: {m}").as_bytes());
            if m.starts_with("text/") {
                out.extend_from_slice(b"; charset=UTF-8");
            }
            out.extend_from_slice(b"\r\n");
        }
        out.extend_from_slice(format!("Content-Length: {}\r\n\r\n", data.len()).as_bytes());
        if req.method != "HEAD" {
            out.extend_from_slice(&data);
        }
        out
    }
}

/// `append_essential_headers` without a header list: the request's Host.
fn append_essential_headers(out: &mut Vec<u8>, req: &Request) {
    if let Some(host) = req.header(b"host") {
        out.extend_from_slice(b"Host: ");
        out.extend_from_slice(host);
        out.extend_from_slice(b"\r\n");
    }
}

fn response_log_status(req: &Request) -> i64 {
    let _ = req;
    200
}

/// `php_handle_auth_data`: `Basic` decodes the credentials, `Digest` keeps the
/// raw parameters.
pub(crate) fn handle_auth_data(v: &[u8]) -> (Option<Vec<u8>>, Option<Vec<u8>>) {
    let lower = v.to_ascii_lowercase();
    if let Some(rest) = lower.strip_prefix(b"digest ") {
        let _ = rest;
        return (None, None);
    }
    if let Some(rest) = lower.strip_prefix(b"basic ") {
        let decoded = php_engine::builtins::hash::base64_decode(
            v[v.len() - rest.len()..].trim_ascii(),
            false,
        )
        .unwrap_or_default();
        return match decoded.iter().position(|&c| c == b':') {
            Some(i) => (Some(decoded[..i].to_vec()), Some(decoded[i + 1..].to_vec())),
            None => (None, None),
        };
    }
    (None, None)
}

/// One connection the poller watches (`php_cli_server_client`).
struct Client {
    stream: TcpStream,
    addr: String,
    /// bytes received so far; a request may need several reads
    buf: Vec<u8>,
}

/// The verdict of parsing one buffered request (`php_http_parser_execute`).
enum Parse {
    NeedMore,
    Bad,
    Done(Request),
}

/// Parse one request out of `buf`. `NeedMore` means the request is incomplete.
fn parse_request(buf: &[u8]) -> Parse {
    // the header block ends at the first blank line
    if let Some((end, body_start)) = find_head_end(buf) {
        // nread counts every header byte; past the cap the parse fails
        if body_start > MAX_HEADER_SIZE {
            return Parse::Bad;
        }
        let head = &buf[..end];
        let mut lines = head
            .split(|&c| c == b'\n')
            .map(|l| l.strip_suffix(b"\r").unwrap_or(l));
        let Some(request_line) = lines.next() else {
            return Parse::NeedMore;
        };
        let parts: Vec<&[u8]> = request_line.split(|&c| c == b' ').collect();
        if parts.len() < 3 {
            return Parse::Bad;
        }
        let method = String::from_utf8_lossy(parts[0]).into_owned();
        let target = parts[1];
        // php_http_parser: http_major * 100 + http_minor
        let protocol = match parts[2] {
            b"HTTP/1.0" => 100,
            b"HTTP/1.1" => 101,
            b"HTTP/0.9" => 9,
            _ => return Parse::Bad,
        };
        // on_path/on_query_string. php_http_parser only starts a path at a
        // leading '/' or '*', or after the authority of an absolute URI, so
        // "GET www.example.com:80" has no path at all.
        // shortcut: "foo/bar" is taken as the path "/bar", where the
        // reference rejects the whole request as malformed.
        let path_at = if target.starts_with(b"/") || target.starts_with(b"*") {
            Some(0)
        } else {
            target.iter().position(|&c| c == b'/')
        };
        let (raw_path, query) = match path_at {
            Some(at) => match target[at..].iter().position(|&c| c == b'?') {
                Some(i) => (Some(&target[at..at + i]), &target[at + i + 1..]),
                None => (Some(&target[at..]), &b""[..]),
            },
            None => (None, &b""[..]),
        };
        let mut headers: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
        let mut original: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
        // php_http_parser's header callbacks: a line without a colon only
        // reports the field, so it continues the previous name, and the
        // pending value stays empty (on_header_field/on_header_value).
        let mut pending: Option<(Vec<u8>, Option<Vec<u8>>)> = None;
        let save = |h: &mut Vec<(Vec<u8>, Vec<u8>)>,
                    o: &mut Vec<(Vec<u8>, Vec<u8>)>,
                    name: &[u8],
                    value: &[u8]| {
            let lc = name.to_ascii_lowercase();
            let with_comma = lc != b"set-cookie";
            // The lowercase table is the merged value. A repeat spelled
            // differently keeps the first original-case entry and adds the
            // new spelling with the merged value (`php_cli_server_client_save_header`).
            let mut merged = value.to_vec();
            match h.iter_mut().find(|(k, _)| *k == lc) {
                Some((_, v)) if with_comma => {
                    v.extend_from_slice(b", ");
                    v.extend_from_slice(value);
                    merged.clone_from(v);
                }
                Some((_, v)) => {
                    *v = value.to_vec();
                    merged.clone_from(v);
                }
                None => h.push((lc, value.to_vec())),
            }
            match o.iter_mut().find(|(k, _)| *k == name) {
                Some((_, v)) => *v = merged,
                None => o.push((name.to_vec(), merged)),
            }
        };
        for line in lines {
            if line.is_empty() {
                continue;
            }
            let colon = line.iter().position(|&c| c == b':');
            let (name, value) = match colon {
                Some(i) => {
                    let value = &line[i + 1..];
                    let skip = value.iter().take_while(|&&c| c == b' ').count();
                    (&line[..i], Some(&value[skip..]))
                }
                None => (line, None),
            };
            match &mut pending {
                // a value already ended: this line starts a new field
                Some((n, v)) if v.is_some() => {
                    save(
                        &mut headers,
                        &mut original,
                        n,
                        v.as_deref().unwrap_or_default(),
                    );
                    pending = Some((name.to_vec(), value.map(<[u8]>::to_vec)));
                }
                // a field-only line: the name continues
                Some((n, _)) => {
                    n.extend_from_slice(name);
                    pending = Some((std::mem::take(n), value.map(<[u8]>::to_vec)));
                }
                None => pending = Some((name.to_vec(), value.map(<[u8]>::to_vec))),
            }
        }
        if let Some((n, v)) = pending {
            save(
                &mut headers,
                &mut original,
                &n,
                v.as_deref().unwrap_or_default(),
            );
        }
        let content_length: usize = headers
            .iter()
            .find(|(k, _)| k == b"content-length")
            .and_then(|(_, v)| std::str::from_utf8(v).ok()?.trim().parse().ok())
            .unwrap_or(0);
        let chunked = headers.iter().any(|(k, v)| {
            k == b"transfer-encoding" && v.to_ascii_lowercase().contains(&b"chunked"[0])
        });
        // the body must be buffered in full before the request is ready
        let body = &buf[body_start..];
        if chunked {
            if !chunked_complete(body) {
                return Parse::NeedMore;
            }
        } else if body.len() < content_length {
            return Parse::NeedMore;
        }
        let body = if chunked {
            dechunk(body)
        } else {
            body[..content_length].to_vec()
        };
        let uri = target.to_vec();
        return Parse::Done(Request {
            vpath: raw_path.map(normalize_vpath),
            method,
            uri,
            query_string: query.to_vec(),
            headers,
            headers_original_case: original,
            body,
            protocol,
        });
    }
    Parse::NeedMore
}

/// The header block ends at the first empty line. php_http_parser accepts a
/// bare LF as the line terminator, so `\r\n` is optional.
/// Returns (end of the header lines, start of the body).
fn find_head_end(buf: &[u8]) -> Option<(usize, usize)> {
    let mut start = 0;
    for (i, &c) in buf.iter().enumerate() {
        if c != b'\n' {
            continue;
        }
        let line = &buf[start..i];
        if line.is_empty() || line == b"\r" {
            return Some((start, i + 1));
        }
        start = i + 1;
    }
    None
}

fn chunked_complete(body: &[u8]) -> bool {
    // a zero-length chunk followed by the blank line ends the body
    body.ends_with(b"\r\n0\r\n\r\n") || body == b"0\r\n\r\n"
}

fn dechunk(body: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < body.len() {
        let Some(eol) = body[i..].windows(2).position(|w| w == b"\r\n") else {
            break;
        };
        let size_hex = &body[i..i + eol];
        let size_hex = match size_hex.iter().position(|&c| c == b';') {
            Some(p) => &size_hex[..p],
            None => size_hex,
        };
        let Ok(size) =
            usize::from_str_radix(std::str::from_utf8(size_hex).unwrap_or("").trim(), 16)
        else {
            break;
        };
        i += eol + 2;
        if size == 0 {
            break;
        }
        let end = (i + size).min(body.len());
        out.extend_from_slice(&body[i..end]);
        i = end + 2;
    }
    out
}

/// `sapi_send_headers` + `sapi_cli_server_send_headers`: status line, the
/// essential headers, the script's own lines, then the body.
fn finish(vm: &mut Vm, head: bool, protocol: u32, headers_done: bool) -> Vec<u8> {
    let body = vm.take_output();
    let mut out = Vec::new();
    if headers_done {
        // the headers went out with an earlier write; only the body is left
        if !head {
            out.extend_from_slice(&body);
        }
        return out;
    }
    match &vm.status_line {
        Some(line) => {
            out.extend_from_slice(line);
            out.extend_from_slice(b"\r\n");
        }
        None => {
            let code = if vm.response_code == 0 {
                200
            } else {
                vm.response_code
            };
            out.extend_from_slice(
                format!(
                    "HTTP/1.{} {} {}\r\n",
                    protocol % 100,
                    code,
                    status_string(code)
                )
                .as_bytes(),
            );
        }
    }
    // append_essential_headers: the request's Host, then Date, then close
    if let Some(host) = vm
        .server_request
        .as_ref()
        .and_then(|r| {
            r.headers
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(b"host"))
        })
        .map(|(_, v)| v.clone())
    {
        out.extend_from_slice(b"Host: ");
        out.extend_from_slice(&host);
        out.extend_from_slice(b"\r\n");
    }
    let has_date = vm
        .headers
        .iter()
        .any(|h| h.len() > 5 && h[..5].eq_ignore_ascii_case(b"Date:"));
    if !has_date {
        out.extend_from_slice(format!("Date: {}\r\n", http_date()).as_bytes());
    }
    out.extend_from_slice(b"Connection: close\r\n");
    vm.send_default_content_type();
    for h in &vm.headers {
        if h.is_empty() {
            continue;
        }
        out.extend_from_slice(h);
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(b"\r\n");
    // SG(request_info).headers_only: php_header() refuses output for HEAD
    if !head {
        out.extend_from_slice(&body);
    }
    out
}

/// `php_cli_server_send_error_page`.
fn error_page(req: &Request, status: i64, _msg: Option<&str>) -> Vec<u8> {
    let reason = status_string(status);
    let mut body = String::new();
    if req.method != "HEAD" {
        body.push_str(&format!(
            "<!doctype html><html><head><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\"><title>{status} {reason}</title>"
        ));
        body.push_str(CSS);
        body.push_str("</head><body>");
        let template = error_template(status);
        if template.matches("%s").count() > 1 {
            body.push_str(&template.replacen("%s", reason, 1).replacen(
                "%s",
                &escape_html(&req.uri),
                1,
            ));
        } else {
            body.push_str(&template.replacen("%s", reason, 1));
        }
        body.push_str("</body></html>");
    }
    let mut out = Vec::new();
    out.extend_from_slice(
        format!("HTTP/1.{} {status} {reason}\r\n", req.protocol % 100).as_bytes(),
    );
    append_essential_headers(&mut out, req);
    out.extend_from_slice(format!("Date: {}\r\n", http_date()).as_bytes());
    out.extend_from_slice(b"Connection: close\r\n");
    out.extend_from_slice(
        format!(
            "X-Powered-By: PHP/{}\r\n",
            php_engine::builtins::constants::PHP_VERSION
        )
        .as_bytes(),
    );
    out.extend_from_slice(b"Content-Type: text/html; charset=UTF-8\r\n");
    out.extend_from_slice(format!("Content-Length: {}\r\n", body.len()).as_bytes());
    if status == 405 {
        out.extend_from_slice(b"Allow: GET, HEAD, POST\r\n");
    }
    out.extend_from_slice(b"\r\n");
    out.extend_from_slice(body.as_bytes());
    out
}

/// `php_cli_server_client_read_request`'s `char buf[16384]`: one recv() never
/// returns more, so a request line that reaches this offset is split in two.
const RECV_BUFFER: usize = 16384;
/// `PHP_HTTP_MAX_HEADER_SIZE`: more header bytes than this is a parse error.
pub(crate) const MAX_HEADER_SIZE: usize = 80 * 1024;

/// `method_strings` (sapi/cli/php_http_parser.c); anything else is
/// PHP_HTTP_NOT_IMPLEMENTED and gets a 501.
pub(crate) const KNOWN_METHODS: [&str; 27] = [
    "DELETE",
    "GET",
    "HEAD",
    "POST",
    "PUT",
    "PATCH",
    "CONNECT",
    "OPTIONS",
    "TRACE",
    "COPY",
    "LOCK",
    "MKCOL",
    "MOVE",
    "MKCALENDAR",
    "PROPFIND",
    "PROPPATCH",
    "SEARCH",
    "UNLOCK",
    "REPORT",
    "MKACTIVITY",
    "CHECKOUT",
    "MERGE",
    "M-SEARCH",
    "NOTIFY",
    "SUBSCRIBE",
    "UNSUBSCRIBE",
    "NOTIMPLEMENTED",
];

/// `get_mime_type`: the extension looked up in `mime_type_map` (ASCII
/// case-insensitive; the map is sorted).
pub(crate) fn mime_type(ext: &[u8]) -> Option<&'static str> {
    let ext = String::from_utf8_lossy(ext).to_ascii_lowercase();
    crate::mime_types::MIME_TYPES
        .binary_search_by(|(e, _)| (*e).cmp(ext.as_str()))
        .ok()
        .map(|i| crate::mime_types::MIME_TYPES[i].1)
}

/// A `Vm` with the command line's ini applied, output and stderr captured.
pub(crate) fn build_vm(ini: Vec<(String, String)>, sapi: &'static str) -> Vm<'static> {
    let preload = crate::prepare_preload(sapi);
    let mut vm = Vm::with_extensions(sapi, crate::native::registry())
        .expect("validated startup extension registry");
    crate::load_ini(&mut vm);
    crate::load_symbol_index(&mut vm);
    crate::load_sandbox(&mut vm);
    crate::load_shared_store(&mut vm);
    crate::load_http_pool(&mut vm);
    crate::load_task_queue(&mut vm);
    crate::apply_jit_config(&mut vm);
    vm.cache_source = true;
    // the cli-server SAPI has no HARDCODED_INI and no sapi_cli_ini_defaults,
    // so it sees the core defaults: html errors on, no implicit flush
    let ini = if sapi == "cli-server" {
        let defaults = [
            ("html_errors", "1"),
            ("implicit_flush", "0"),
            ("max_execution_time", "30"),
            ("register_argc_argv", "0"),
            ("default_mimetype", "text/html"),
            ("expose_php", "1"),
        ];
        let mut all: Vec<(String, String)> = defaults
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        all.extend(ini);
        all
    } else {
        ini
    };
    // Zend applies ini values in registration order, not in `-d` order
    let rank = |k: &str| match k.trim() {
        "max_memory_limit" => 0,
        "error_reporting" => 1,
        "mbstring.detect_order" | "mbstring.http_input" | "mbstring.http_output" => 2,
        "mbstring.internal_encoding" => 4,
        _ => 3,
    };
    let mut ordered: Vec<&(String, String)> = ini.iter().collect();
    ordered.sort_by_key(|(k, _)| rank(k));
    for (k, v) in ordered {
        php_engine::builtins::errfuncs::startup_ini(&mut vm, k, v);
    }
    php_engine::builtins::errfuncs::startup_ini_finish(&mut vm);
    vm.capture_output();
    Vm::capture_stderr();
    crate::apply_preload(&mut vm, preload);
    vm
}

/// `std::ffi::OsStr::from_bytes` on unix paths.
trait OsStrExt {
    fn from_bytes_compat(b: &[u8]) -> &std::ffi::OsStr;
}

impl OsStrExt for std::ffi::OsStr {
    fn from_bytes_compat(b: &[u8]) -> &std::ffi::OsStr {
        use std::os::unix::ffi::OsStrExt as _;
        std::ffi::OsStr::from_bytes(b)
    }
}
