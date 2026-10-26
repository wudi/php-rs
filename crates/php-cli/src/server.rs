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
use std::path::{Path, PathBuf};

use php_engine::zval::ZStr;
use php_engine::{ServerRequest, Vm};

/// `php_cli_server_parse_addr`: `host:port`, or `[v6addr]:port`.
fn parse_addr(addr: &str) -> Option<(String, u16)> {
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
    /// the normalized path (`normalize_vpath`), `SCRIPT_NAME`'s base
    vpath: Vec<u8>,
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

    fn keep_alive(&self) -> bool {
        // the reference answers every request with "Connection: close"
        false
    }
}

/// `normalize_vpath`: URL-decode, collapse slashes, drop `.`/`..` segments.
fn normalize_vpath(path: &[u8]) -> Vec<u8> {
    let p = php_engine::builtins::string::url_decode(path, false);
    let mut out: Vec<u8> = Vec::new();
    // a leading run of slashes collapses to one
    let mut i = if p.starts_with(b"/") {
        let n = p.iter().take_while(|&&c| c == b'/').count();
        out.push(b'/');
        n
    } else {
        0
    };
    while i < p.len() {
        let start = i;
        while i < p.len() && p[i] != b'/' {
            i += 1;
        }
        let seg = &p[start..i];
        let slash_run = i;
        while i < p.len() && p[i] == b'/' {
            i += 1;
        }
        match seg {
            b".." => {
                // pop the last segment (the leading '/' survives)
                let from = out.iter().rposition(|&c| c == b'/').unwrap_or(0);
                out.truncate(if from == 0 { 1 } else { from });
            }
            b"." => {}
            _ => {
                out.extend_from_slice(seg);
                // one slash between segments, and one at the end
                if i < p.len() || slash_run < i || !p[slash_run..].is_empty() {
                    out.push(b'/');
                }
            }
        }
    }
    out
}

/// `php_cli_server_request_translate_vpath`: map the vpath onto the document
/// root, resolving a directory to its index file and splitting off PATH_INFO.
/// Returns (vpath, path_translated, path_info).
fn translate_vpath(
    docroot: &[u8],
    vpath: &[u8],
) -> (Vec<u8>, Option<Vec<u8>>, Option<Vec<u8>>) {
    const INDEX_FILES: [&[u8]; 2] = [b"index.php", b"index.html"];
    let mut buf = docroot.to_vec();
    if !vpath.is_empty() {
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
                    // a directory without an index file: no translation
                    None => return (vpath.to_vec(), None, None),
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
    (buf[docroot.len()..q].to_vec(), Some(buf[..q].to_vec()), prev_path)
}

fn ext_of(vpath: &[u8]) -> (usize, usize) {
    match vpath.iter().rposition(|&c| c == b'.') {
        Some(p) => (p + 1, vpath.len() - p - 1),
        None => (vpath.len(), 0),
    }
}

fn status_string(code: i64) -> &'static str {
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
        400 => "<h1>%s</h1><p>Your browser sent a request that this server could not understand.</p>",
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
                        let word: String =
                            rest.chars().take_while(|c| c.is_ascii_alphanumeric()).collect();
                        rest[word.len()..]
                            .starts_with(';')
                            .then(|| word.len() + 1)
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

fn http_date() -> String {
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
    // php_asctime_r: "Mon Oct 26 00:11:55 2026\n" minus the newline
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    String::from_utf8_lossy(&php_engine::builtins::datetime::format_gmt(
        b"D M  d H:i:s Y",
        now,
    ))
    .into_owned()
}

fn logf(msg: &str) {
    eprintln!("[{}] {}", log_time(), msg);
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
            if host.contains(':') {
                format!("Failed to listen on [{host}]:{port} (reason: {e})")
            } else {
                format!("Failed to listen on {host}:{port} (reason: {e})")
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

    /// Accept and serve requests until the process is killed. The reference
    /// polls in a loop; here one connection is handled to completion at a time.
    pub fn run(&self) {
        for stream in self.listener.incoming() {
            let Ok(stream) = stream else { continue };
            let Ok(peer) = stream.peer_addr() else {
                continue;
            };
            let addr = format!("[{}]:{}", peer.ip(), peer.port());
            logf(&format!("{addr} Accepted"));
            let _ = self.handle(stream, &addr);
            logf(&format!("{addr} Closing"));
        }
    }

    fn handle(&self, mut stream: TcpStream, addr: &str) -> std::io::Result<()> {
        let Some(req) = read_request(&mut stream)? else {
            return Ok(());
        };
        logf(&format!(
            "{addr} [{}]: {} {}",
            response_log_status(&req),
            req.method,
            String::from_utf8_lossy(&req.uri)
        ));
        let resp = self.dispatch(&req, addr);
        let mut out = resp;
        stream.write_all(&out)?;
        stream.flush()?;
        out.clear();
        let _ = req.keep_alive();
        Ok(())
    }

    fn dispatch(&self, req: &Request, addr: &str) -> Vec<u8> {
        let (vpath, translated, path_info) = translate_vpath(&self.docroot, &req.vpath);
        // `php_cli_server_dispatch` tests the extension of the translated
        // vpath, before the router runs
        let (ext_at, ext_len) = ext_of(&vpath);
        let is_static =
            ext_len != 3 || !vpath[ext_at..].eq_ignore_ascii_case(b"php") || translated.is_none();
        let mut vm =
            self.request_vm(req, addr, &vpath, translated.as_deref(), path_info.as_deref());
        vm.sapi_header_keep = true;
        let mut out = Vec::new();
        let mut headers_done = false;
        if let Some(router) = &self.router {
            let decline = self.run_router(&mut vm, router);
            // the router's writes go out at once, taking the headers with them
            if vm.headers_sent {
                out.extend_from_slice(&finish(
                    &mut vm,
                    req.method == "HEAD",
                    req.protocol,
                    false,
                ));
                headers_done = true;
            }
            if !decline {
                if !headers_done {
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
                // headers are discarded (the router's, if any, are already out)
                out.extend_from_slice(&self.static_file(req, translated.as_deref()));
                return out;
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
        vm.shutdown();
        finish(vm, req.method == "HEAD", req.protocol, headers_done)
    }

    /// Request startup: a fresh `Vm` with the request's `$_SERVER`, headers and
    /// body. The superglobals are seeded by `run_main`/`init_superglobals`.
    fn request_vm(
        &self,
        req: &Request,
        addr: &str,
        vpath: &[u8],
        translated: Option<&[u8]>,
        path_info: Option<&[u8]>,
    ) -> Vm {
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
        push(b"SCRIPT_NAME", vpath);
        match (translated, &self.router) {
            (Some(t), _) => push(b"SCRIPT_FILENAME", t),
            (None, Some(r)) => push(b"SCRIPT_FILENAME", r.as_bytes()),
            (None, None) => {}
        }
        if let Some(info) = path_info {
            push(b"PATH_INFO", info);
        }
        let mut self_path = vpath.to_vec();
        if let Some(info) = path_info {
            self_path.extend_from_slice(info);
        }
        push(b"PHP_SELF", &self_path);
        let (auth_user, auth_password) = match req.header(b"authorization") {
            Some(v) => handle_auth_data(v),
            None => (None, None),
        };
        vm.server_request = Some(ServerRequest {
            server,
            headers: req.headers.clone(),
            headers_original_case: req.headers_original_case.clone(),
            query_string: req.query_string.clone(),
            body: req.body.clone(),
            auth_user,
            auth_password,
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
            format!("HTTP/1.{} {} {}\r\n", req.protocol % 100, 200, status_string(200)).as_bytes(),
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
fn handle_auth_data(v: &[u8]) -> (Option<Vec<u8>>, Option<Vec<u8>>) {
    let lower = v.to_ascii_lowercase();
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

/// Read one request off the socket. `None` means the peer went away without
/// sending one (the speculative preconnection the reference logs about).
fn read_request(stream: &mut TcpStream) -> std::io::Result<Option<Request>> {
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 16384];
    loop {
        // the header block ends at the first blank line
        if let Some(end) = find_head_end(&buf) {
            let head = &buf[..end];
            let mut lines = head.split(|&c| c == b'\n').map(|l| {
                let l = l.strip_suffix(b"\r").unwrap_or(l);
                l
            });
            let Some(request_line) = lines.next() else {
                return Ok(None);
            };
            let parts: Vec<&[u8]> = request_line.split(|&c| c == b' ').collect();
            if parts.len() < 3 {
                return Ok(None);
            }
            let method = String::from_utf8_lossy(parts[0]).into_owned();
            let target = parts[1];
            // php_http_parser: http_major * 100 + http_minor
            let protocol = match parts[2] {
                b"HTTP/1.0" => 100,
                b"HTTP/1.1" => 101,
                b"HTTP/0.9" => 9,
                _ => return Ok(None),
            };
            // on_path/on_query_string: the path is up to '?', the rest is the query
            let (raw_path, query) = match target.iter().position(|&c| c == b'?') {
                Some(i) => (&target[..i], &target[i + 1..]),
                None => (target, &b""[..]),
            };
            let mut headers: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
            let mut original: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
            for line in lines {
                if line.is_empty() {
                    continue;
                }
                let Some(colon) = line.iter().position(|&c| c == b':') else {
                    continue;
                };
                let name = &line[..colon];
                let value = line[colon + 1..]
                    .iter()
                    .position(|&c| c != b' ' && c != b'\t')
                    .map_or(&b""[..], |i| &line[colon + 1 + i..]);
                let lc = name.to_ascii_lowercase();
                let with_comma = lc != b"set-cookie";
                match headers.iter_mut().find(|(k, _)| *k == lc) {
                    Some((_, v)) if with_comma => {
                        v.extend_from_slice(b", ");
                        v.extend_from_slice(value);
                    }
                    Some((_, v)) => *v = value.to_vec(),
                    None => headers.push((lc.clone(), value.to_vec())),
                }
                original.push((name.to_vec(), value.to_vec()));
            }
            let content_length: usize = headers
                .iter()
                .find(|(k, _)| k == b"content-length")
                .and_then(|(_, v)| std::str::from_utf8(v).ok()?.trim().parse().ok())
                .unwrap_or(0);
            let chunked = headers.iter().any(|(k, v)| {
                k == b"transfer-encoding" && v.to_ascii_lowercase().contains(&b"chunked"[0])
            });
            // read the body
            let mut body = buf[end + 4..].to_vec();
            if chunked {
                while !chunked_complete(&body) {
                    let n = stream.read(&mut chunk)?;
                    if n == 0 {
                        break;
                    }
                    body.extend_from_slice(&chunk[..n]);
                }
                body = dechunk(&body);
            } else {
                while body.len() < content_length {
                    let n = stream.read(&mut chunk)?;
                    if n == 0 {
                        break;
                    }
                    body.extend_from_slice(&chunk[..n]);
                }
                body.truncate(content_length);
            }
            let uri = target.to_vec();
            return Ok(Some(Request {
                vpath: normalize_vpath(raw_path),
                method,
                uri,
                query_string: query.to_vec(),
                headers,
                headers_original_case: original,
                body,
                protocol,
            }));
        }
        let n = stream.read(&mut chunk)?;
        if n == 0 {
            return Ok(None);
        }
        buf.extend_from_slice(&chunk[..n]);
    }
}

fn find_head_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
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
        let Ok(size) = usize::from_str_radix(
            std::str::from_utf8(size_hex).unwrap_or("").trim(),
            16,
        ) else {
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
    if vm.send_default_content_type {
        let charset = vm
            .ini
            .get(b"default_charset".as_slice())
            .map(|v| v.as_bytes().to_vec())
            .unwrap_or_else(|| b"UTF-8".to_vec());
        let mimetype = vm
            .ini
            .get(b"default_mimetype".as_slice())
            .map(|v| v.as_bytes().to_vec())
            .unwrap_or_else(|| b"text/html".to_vec());
        let mut ct = b"Content-type: ".to_vec();
        ct.extend_from_slice(&mimetype);
        if !charset.is_empty() && mimetype.starts_with(b"text/") {
            ct.extend_from_slice(b"; charset=");
            ct.extend_from_slice(&charset);
        }
        vm.headers.push(ct);
        vm.send_default_content_type = false;
    }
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

/// The static-file MIME map (sapi/cli/mime_type_map.h).
fn mime_type(ext: &[u8]) -> Option<&'static str> {
    let ext = String::from_utf8_lossy(ext).to_ascii_lowercase();
    Some(match ext.as_str() {
        "css" => "text/css",
        "csv" => "text/csv",
        "gif" => "image/gif",
        "htm" => "text/html",
        "html" => "text/html",
        "ico" => "image/x-icon",
        "jpeg" | "jpg" => "image/jpeg",
        "js" => "text/javascript",
        "json" => "application/json",
        "mjs" => "text/javascript",
        "pdf" => "application/pdf",
        "png" => "image/png",
        "svg" => "image/svg+xml",
        "txt" => "text/plain",
        "webp" => "image/webp",
        "xml" => "application/xml",
        "zip" => "application/zip",
        _ => return None,
    })
}

/// A `Vm` with the command line's ini applied, output and stderr captured.
fn build_vm(ini: Vec<(String, String)>, sapi: &'static str) -> Vm {
    let mut vm = Vm::new_for(sapi);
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
