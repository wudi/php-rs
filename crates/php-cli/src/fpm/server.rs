//! The FPM worker: accept FastCGI connections on a pool's listening socket,
//! run each request through a `Vm` on this thread, and answer over FastCGI.
//!
//! Same shape as `server.rs`'s cli-server — a fresh `Vm` per request,
//! `reset_thread_state` in between — with FastCGI framing and FPM's request
//! metadata in front of it. `Vm` is `!Send`, so a worker builds its own and
//! never moves it.
//!
//! Request parameters arrive in the `PARAMS` stream; FPM does not parse
//! `HTTP_*` back into headers (it exposes them through `getallheaders`), so
//! `$_SERVER` here is the params map plus FPM's own entries.
//!
//! Output is streamed: every SAPI write becomes a FastCGI `STDOUT` record
//! immediately, and the write that starts the body also sends the header
//! block (`sapi_cgi_send_headers`). `catch_workers_output` sends the request's
//! stderr to the log instead of a `STDERR` record.

use std::net::TcpStream;
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Instant;

use php_engine::ServerRequest;

use super::conf::PoolConfig;
use super::fcgi;
use super::logger::Log;

/// One listening socket, shared by every worker thread of the pool.
pub enum Listener {
    Tcp(std::net::TcpListener),
    Uds(std::os::unix::net::UnixListener),
}

impl Listener {
    /// `fpm_sockets_init_main`: a UDS path, `host:port`, or `[v6]:port`.
    pub fn bind(addr: &str, backlog: i64) -> Result<Listener, String> {
        if addr.starts_with('/') {
            let _ = std::fs::remove_file(addr);
            let l = std::os::unix::net::UnixListener::bind(addr).map_err(|e| {
                format!(
                    "unable to bind listening socket for address '{}': {} ({})",
                    addr,
                    syserr(&e),
                    errno(&e)
                )
            })?;
            set_backlog(fd_of(&l), backlog);
            l.set_nonblocking(true).ok();
            return Ok(Listener::Uds(l));
        }
        // A port with no host (`listen = 9000`) tries `::` first, then
        // `0.0.0.0` (fpm_socket_af_inet_listening_socket). The retry notice
        // is omitted: it would land before "fpm is running" and fail
        // expectLogStartNotices. This host accepts `::`.
        if !addr.is_empty() && addr.bytes().all(|b| b.is_ascii_digit()) {
            let port = parse_listen(addr)?.1;
            if let Ok(l) = std::net::TcpListener::bind((std::net::Ipv6Addr::UNSPECIFIED, port)) {
                set_v6only_off(fd_of(&l));
                set_backlog(fd_of(&l), backlog);
                l.set_nonblocking(true).ok();
                return Ok(Listener::Tcp(l));
            }
        }
        let (host, port) = parse_listen(addr)?;
        let l = std::net::TcpListener::bind((host.as_str(), port)).map_err(|e| {
            format!(
                "unable to bind listening socket for address '{}': {} ({})",
                addr,
                syserr(&e),
                errno(&e)
            )
        })?;
        set_backlog(fd_of(&l), backlog);
        l.set_nonblocking(true).ok();
        Ok(Listener::Tcp(l))
    }

    /// Accept one connection, waiting at most `timeout_ms` milliseconds.
    pub fn accept(&self, timeout_ms: i32) -> Option<Conn> {
        accept_shared(self, timeout_ms)
    }

    fn raw_fd(&self) -> libc::c_int {
        match self {
            Listener::Tcp(l) => fd_of(l),
            Listener::Uds(l) => fd_of(l),
        }
    }

    pub fn raw_fd_public(&self) -> libc::c_int {
        self.raw_fd()
    }

    /// Remove the UDS path (`fpm_sockets_cleanup`).
    pub fn cleanup(&self) {
        if let Listener::Uds(l) = self
            && let Ok(p) = l.local_addr()
            && let Some(p) = p.as_pathname()
        {
            let _ = std::fs::remove_file(p);
        }
    }
}

/// One `accept(2)` on a listener already known to be readable. The listener
/// stays non-blocking, so a wakeup another worker already claimed returns
/// `None` instead of blocking.
pub fn accept_ready(l: &Listener) -> Option<Conn> {
    match l {
        Listener::Tcp(x) => match x.accept() {
            Ok((s, peer)) => {
                s.set_nonblocking(false).ok();
                s.set_nodelay(true).ok();
                set_recv_timeout(fd_of(&s));
                Some(Conn::Tcp(s, peer.ip().to_string()))
            }
            Err(_) => None,
        },
        Listener::Uds(x) => match x.accept() {
            Ok((s, _)) => {
                s.set_nonblocking(false).ok();
                set_recv_timeout(fd_of(&s));
                Some(Conn::Uds(s))
            }
            Err(_) => None,
        },
    }
}

/// Accept one connection, waiting at most `timeout_ms` milliseconds.
pub fn accept_shared(l: &Listener, timeout_ms: i32) -> Option<Conn> {
    if timeout_ms > 0 {
        let mut p = libc::pollfd {
            fd: l.raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        if unsafe { libc::poll(&mut p, 1, timeout_ms) } <= 0 {
            return None;
        }
    }
    accept_ready(l)
}

fn fd_of<T: std::os::fd::AsRawFd>(t: &T) -> libc::c_int {
    t.as_raw_fd()
}

fn set_backlog(fd: libc::c_int, backlog: i64) {
    // `FPM_BACKLOG_DEFAULT` (511) when unset, like the reference
    let b = if backlog < 0 { 511 } else { backlog };
    unsafe { libc::listen(fd, b.min(i32::MAX as i64) as libc::c_int) };
}

/// `IPV6_V6ONLY=0` so a `::` listener also accepts 127.0.0.1.
fn set_v6only_off(fd: libc::c_int) {
    let off: libc::c_int = 0;
    unsafe {
        libc::setsockopt(
            fd,
            libc::IPPROTO_IPV6,
            libc::IPV6_V6ONLY,
            &off as *const libc::c_int as *const libc::c_void,
            std::mem::size_of_val(&off) as libc::socklen_t,
        );
    }
}

/// Wake a keep-alive read so a shutdown can join the worker (bug76922).
fn set_recv_timeout(fd: libc::c_int) {
    let tv = libc::timeval {
        tv_sec: 0,
        tv_usec: 200_000,
    };
    unsafe {
        libc::setsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_RCVTIMEO,
            &tv as *const libc::timeval as *const libc::c_void,
            std::mem::size_of_val(&tv) as libc::socklen_t,
        );
    }
}

fn parse_listen(addr: &str) -> Result<(String, u16), String> {
    let e = || format!("invalid listen address '{}'", addr);
    let port_of = |p: &str| -> Result<u16, String> {
        // `fpm_socket_af_inet_socket_by_addr`: atoi, then a 1..65535 range
        // check with this message
        let n: i64 = p.trim().parse().unwrap_or_else(|_| {
            p.trim()
                .chars()
                .take_while(|c| c.is_ascii_digit())
                .collect::<String>()
                .parse()
                .unwrap_or(0)
        });
        if !(1..=65535).contains(&n) {
            return Err(format!("invalid port value '{}'", p));
        }
        Ok(n as u16)
    };
    if !addr.is_empty() && addr.bytes().all(|b| b.is_ascii_digit()) {
        return Ok(("0.0.0.0".to_string(), port_of(addr)?));
    }
    if let Some(rest) = addr.strip_prefix('[') {
        let (host, rest) = rest.split_once(']').ok_or_else(e)?;
        let port = rest.strip_prefix(':').ok_or_else(e)?;
        return Ok((host.to_string(), port_of(port)?));
    }
    let (host, port) = addr.rsplit_once(':').ok_or_else(e)?;
    Ok((host.to_string(), port_of(port)?))
}

fn errno(e: &std::io::Error) -> i32 {
    e.raw_os_error().unwrap_or(0)
}

/// `strerror(errno)`, which `zlog(ZLOG_SYSERROR, ...)` appends.
fn syserr(e: &std::io::Error) -> String {
    let n = errno(e);
    if n == 0 {
        return e.to_string();
    }
    unsafe {
        std::ffi::CStr::from_ptr(libc::strerror(n))
            .to_string_lossy()
            .into_owned()
    }
}

pub enum Conn {
    Tcp(TcpStream, String),
    Uds(UnixStream),
}

impl Conn {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Conn::Tcp(s, _) => s.read(buf),
            Conn::Uds(s) => s.read(buf),
        }
    }
    fn write_all(&mut self, b: &[u8]) -> std::io::Result<()> {
        match self {
            Conn::Tcp(s, _) => s.write_all(b),
            Conn::Uds(s) => s.write_all(b),
        }
    }
    fn fd(&self) -> libc::c_int {
        match self {
            Conn::Tcp(s, _) => fd_of(s),
            Conn::Uds(s) => fd_of(s),
        }
    }
}

use std::io::{Read as _, Write as _};

/// The request as FPM sees it (`fcgi_request` + `SG(request_info)`).
#[derive(Default, Clone)]
pub struct FpmRequest {
    pub params: Vec<(Vec<u8>, Vec<u8>)>,
    pub body: Vec<u8>,
    pub keep: bool,
    pub id: u16,
}

impl FpmRequest {
    pub fn param(&self, name: &[u8]) -> Option<&[u8]> {
        self.params
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_slice())
    }

    pub fn param_str(&self, name: &[u8]) -> Option<String> {
        self.param(name)
            .map(|v| String::from_utf8_lossy(v).into_owned())
    }
}

/// What one connection read produced.
enum Read {
    /// a complete request
    Request(FpmRequest),
    /// nothing more on this connection
    Close,
}

/// Read records until the request's STDIN stream ends.
fn read_request(
    reader: &mut fcgi::Reader,
    buf: &mut [u8],
    conn: &mut Conn,
    stop: &AtomicBool,
) -> Read {
    loop {
        let Some(rec) = next_record(reader, buf, conn, stop) else {
            return Read::Close;
        };
        match rec.ty {
            fcgi::BEGIN_REQUEST => {
                if rec.content.len() < 8 {
                    return Read::Close;
                }
                // `fcgi_begin_request_rec`: roleB1 roleB0 flags reserved[5]
                let role = u16::from_be_bytes([rec.content[0], rec.content[1]]);
                let flags = rec.content[2];
                if !fcgi::is_supported_role(role) {
                    // fcgi_read_request: UNKNOWN_ROLE, END_REQUEST, close
                    let mut out = Vec::new();
                    fcgi::encode_into(
                        &mut out,
                        fcgi::END_REQUEST,
                        rec.id,
                        &fcgi::end_request_body(0, fcgi::UNKNOWN_ROLE),
                    );
                    let _ = conn.write_all(&out);
                    return Read::Close;
                }
                let req = FpmRequest {
                    params: Vec::new(),
                    body: Vec::new(),
                    keep: flags & fcgi::KEEP_CONN != 0,
                    id: rec.id,
                };
                return read_params(reader, buf, conn, req, stop);
            }
            fcgi::GET_VALUES => {
                // `fcgi_get_values`: answer only the three known names
                let mut body = Vec::new();
                for (k, _) in fcgi::parse_nvpair(&rec.content).unwrap_or_default() {
                    let v: &[u8] = match k.as_slice() {
                        b"FCGI_MAX_CONNS" => b"1",
                        b"FCGI_MAX_REQS" => b"1",
                        b"FCGI_MPXS_CONNS" => b"0",
                        _ => continue,
                    };
                    body.push(k.len() as u8);
                    body.push(v.len() as u8);
                    body.extend_from_slice(&k);
                    body.extend_from_slice(v);
                }
                let mut out = Vec::new();
                fcgi::encode_into(&mut out, fcgi::GET_VALUES_RESULT, rec.id, &body);
                let _ = conn.write_all(&out);
                continue;
            }
            fcgi::ABORT_REQUEST => return Read::Close,
            _ => continue,
        }
    }
}

/// The next record, reading more bytes when the buffer holds only part of one.
fn next_record(
    reader: &mut fcgi::Reader,
    buf: &mut [u8],
    conn: &mut Conn,
    stop: &AtomicBool,
) -> Option<fcgi::Record> {
    loop {
        if stop.load(Ordering::Relaxed) || reader.desynced() {
            return None;
        }
        if let Some(r) = reader.next_record() {
            return Some(r);
        }
        match conn.read(buf) {
            Ok(0) => return None,
            Ok(n) => reader.feed(&buf[..n]),
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::Interrupted
                        | std::io::ErrorKind::WouldBlock
                        | std::io::ErrorKind::TimedOut
                ) =>
            {
                continue;
            }
            Err(_) => return None,
        }
    }
}

fn read_params(
    reader: &mut fcgi::Reader,
    buf: &mut [u8],
    conn: &mut Conn,
    mut req: FpmRequest,
    stop: &AtomicBool,
) -> Read {
    loop {
        let Some(rec) = next_record(reader, buf, conn, stop) else {
            return Read::Close;
        };
        match rec.ty {
            fcgi::PARAMS => {
                if rec.content.is_empty() {
                    return read_stdin(reader, buf, conn, req, stop);
                }
                match fcgi::parse_nvpair(&rec.content) {
                    Ok(kv) => req.params.extend(kv),
                    Err(_) => return Read::Close,
                }
            }
            _ => return Read::Close,
        }
    }
}

fn read_stdin(
    reader: &mut fcgi::Reader,
    buf: &mut [u8],
    conn: &mut Conn,
    mut req: FpmRequest,
    stop: &AtomicBool,
) -> Read {
    loop {
        let Some(rec) = next_record(reader, buf, conn, stop) else {
            return Read::Close;
        };
        match rec.ty {
            fcgi::STDIN => {
                if rec.content.is_empty() {
                    return Read::Request(req);
                }
                req.body.extend_from_slice(&rec.content);
            }
            fcgi::ABORT_REQUEST => return Read::Close,
            _ => {}
        }
    }
}

/// The response sink a request writes into: exactly `fcgi_write`, which sends
/// the headers on the first byte and then one `STDOUT` record per call.
pub struct Response {
    /// the client connection's fd (zlog writes FCGI_STDERR to it directly)
    pub fd: libc::c_int,
    id: u16,
    /// `zlog_set_limit`'s value while this request runs
    pub log_limit: usize,
    /// bytes written to the child side of the stderr pipe
    pub out_bytes: u64,
    pub status: Vec<u8>,
    pub header_block: Vec<u8>,
    headers_sent: bool,
    ended: bool,
    /// `fcgi_request.out_buf`: the current record waiting for a flush
    pending: Vec<u8>,
    pending_ty: u8,
}

impl Response {
    fn new(conn: &Conn, id: u16) -> Response {
        Response {
            fd: conn.fd(),
            log_limit: 1024,
            out_bytes: 0,
            id,
            status: Vec::new(),
            header_block: Vec::new(),
            headers_sent: false,
            ended: false,
            pending: Vec::new(),
            pending_ty: 0,
        }
    }

    /// `fcgi_write(FCGI_STDOUT, ...)`.
    pub fn write(&mut self, b: &[u8]) {
        if b.is_empty() || self.ended {
            return;
        }
        self.write_record(fcgi::STDOUT, b);
    }

    /// `fcgi_write`: append into the 8 KB buffer, flushing it when the next
    /// write would not fit — so small consecutive writes share one record.
    fn write_record(&mut self, ty: u8, mut b: &[u8]) {
        if self.pending_ty != 0 && self.pending_ty != ty {
            self.flush_record();
        }
        while !b.is_empty() {
            let mut limit = fcgi::BUF_SIZE - self.pending.len();
            if self.pending.is_empty() {
                limit -= 8;
            }
            if b.len() < limit {
                self.pending.extend_from_slice(b);
                self.pending_ty = ty;
                return;
            }
            if limit > 0 {
                self.pending.extend_from_slice(&b[..limit]);
                self.pending_ty = ty;
            }
            self.flush_record();
            b = &b[limit.min(b.len())..];
        }
    }

    pub fn flush_record(&mut self) {
        if self.pending.is_empty() {
            return;
        }
        let mut rec = Vec::with_capacity(8 + self.pending.len());
        fcgi::encode_into(&mut rec, self.pending_ty, self.id, &self.pending);
        write_fd(self.fd, &rec);
        self.pending.clear();
        self.pending_ty = 0;
    }

    /// Send the header block now, if it is still pending.
    pub fn send_headers(&mut self) {
        if self.headers_sent {
            return;
        }
        self.headers_sent = true;
        let mut block = std::mem::take(&mut self.status);
        block.extend_from_slice(&self.header_block);
        block.extend_from_slice(b"\r\n");
        self.write_record(fcgi::STDOUT, &block);
    }

    /// `fcgi_end`: the terminating empty STDOUT record.
    pub fn end(&mut self) {
        if self.ended {
            return;
        }
        self.flush_record();
        let mut rec = Vec::with_capacity(8);
        fcgi::encode_into(&mut rec, fcgi::STDOUT, self.id, &[]);
        write_fd(self.fd, &rec);
        self.ended = true;
    }

    pub fn push_status(&mut self, line: &[u8]) {
        self.status.extend_from_slice(line);
        self.status.extend_from_slice(b"\r\n");
    }

    pub fn push_header(&mut self, line: &[u8]) {
        self.header_block.extend_from_slice(line);
        self.header_block.extend_from_slice(b"\r\n");
    }
}

fn write_fd(fd: libc::c_int, mut b: &[u8]) {
    while !b.is_empty() {
        let n = unsafe { libc::write(fd, b.as_ptr() as *const libc::c_void, b.len()) };
        if n <= 0 {
            // EPIPE/EINTR: the client is gone; the reference keeps going too
            if n < 0 && std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return;
        }
        b = &b[n as usize..];
    }
}

/// Per-worker request state; the dispatcher builds one per worker thread.
struct WarmLaravel {
    script_path: String,
    cache_epoch: u64,
    checked_at: std::time::Instant,
    watched: Vec<(std::path::PathBuf, u64, std::time::SystemTime)>,
    // Field drop order matters: `vm` must drop before `_guard` calls reset_thread_state.
    vm: php_engine::Vm<'static>,
    handle_oa: php_engine::opcode::OpArrayRef,
    terminate_oa: php_engine::opcode::OpArrayRef,
    _guard: php_engine::RequestGuard,
    request_count: u64,
}

const WARM_LARAVEL_HANDLE: &[u8] = b"<?php
$__req = \\Illuminate\\Http\\Request::capture();
$__resp = $GLOBALS['__phprs_laravel_kernel']->handle($__req);
$__resp->send();
$GLOBALS['__phprs_req'] = $__req;
$GLOBALS['__phprs_resp'] = $__resp;
";

const WARM_LARAVEL_TERMINATE: &[u8] = b"<?php
($GLOBALS['__phprs_terminate'])($GLOBALS['__phprs_req'], $GLOBALS['__phprs_resp']);
$GLOBALS['__phprs_laravel_app']->forgetScopedInstances();
unset($GLOBALS['__phprs_req'], $GLOBALS['__phprs_resp']);
";

fn laravel_boot_source(script_path: &str) -> Option<Vec<u8>> {
    let raw = std::fs::read(script_path).ok()?;
    let text = std::str::from_utf8(&raw).ok()?;
    let needle = "$app->handleRequest(Request::capture());";
    if !text.contains(needle) {
        return None;
    }
    let boot_hook = concat!(
        "$GLOBALS['__phprs_laravel_app'] = $app; ",
        "$__k = $GLOBALS['__phprs_laravel_kernel'] = $app->make(\\Illuminate\\Contracts\\Http\\Kernel::class); ",
        "$__std_term = (new \\ReflectionMethod($__k, 'terminate'))->class === \\Illuminate\\Foundation\\Http\\Kernel::class ",
        "&& (new \\ReflectionMethod($__k, 'terminateMiddleware'))->class === \\Illuminate\\Foundation\\Http\\Kernel::class; ",
        "$GLOBALS['__phprs_terminate'] = $__std_term ? \\Closure::bind(function ($req, $resp) { ",
        "if (!empty($this->requestLifecycleDurationHandlers)) { $this->terminate($req, $resp); return; } ",
        "if (!$this->app->shouldSkipMiddleware()) { ",
        "$mws = $this->gatherRouteMiddleware($req); ",
        "foreach ($this->middleware as $m) { $mws[] = $m; } ",
        "foreach ($mws as $m) { ",
        "if (!is_string($m)) { continue; } ",
        "$p = strpos($m, ':'); $name = $p === false ? $m : substr($m, 0, $p); ",
        "if (!class_exists($name, false) || method_exists($name, 'terminate') || $this->app->bound($name)) { ",
        "$inst = $this->app->make($name); ",
        "if (method_exists($inst, 'terminate')) { $inst->terminate($req, $resp); } ",
        "} ",
        "} ",
        "} ",
        "$this->app->terminate(); ",
        "$this->requestStartedAt = null; ",
        "}, $__k, \\Illuminate\\Foundation\\Http\\Kernel::class) ",
        ": static function ($req, $resp) use ($__k) { $__k->terminate($req, $resp); };"
    );
    let replaced = text.replacen(needle, boot_hook, 1);
    Some(replaced.into_bytes())
}

fn collect_watched_files(
    script_path: &str,
) -> Vec<(std::path::PathBuf, u64, std::time::SystemTime)> {
    let mut out = Vec::new();
    let mut push_path = |p: std::path::PathBuf| {
        if let Ok(md) = std::fs::metadata(&p)
            && let Ok(mt) = md.modified()
        {
            out.push((p, md.len(), mt));
        }
    };
    let index = std::path::PathBuf::from(script_path);
    push_path(index.clone());
    if let Some(base) = index.parent().and_then(|p| p.parent()) {
        push_path(base.join(".env"));
        push_path(base.join("bootstrap/app.php"));
        if let Ok(rd) = std::fs::read_dir(base.join("routes")) {
            for ent in rd.flatten() {
                push_path(ent.path());
            }
        }
    }
    out
}

impl WarmLaravel {
    fn files_unchanged(&mut self) -> bool {
        let now = std::time::Instant::now();
        if now.duration_since(self.checked_at) < std::time::Duration::from_secs(2) {
            return true;
        }
        self.checked_at = now;
        for (path, len, mt) in &self.watched {
            let Ok(md) = std::fs::metadata(path) else {
                return false;
            };
            let Ok(cur_mt) = md.modified() else {
                return false;
            };
            if md.len() != *len || cur_mt != *mt {
                return false;
            }
        }
        true
    }
}

pub struct WorkerState {
    pub pipe: Option<php_engine::vm::FpmPipe>,
    pub reader: fcgi::Reader,
    pub buf: Vec<u8>,
    pub requests: u64,
    score: Arc<Mutex<WorkerScore>>,
    /// `-d` from the command line, applied once when the `Vm` is built
    pub ini: Vec<(String, String)>,
    laravel_candidate: Option<String>,
    warm_laravel: Option<WarmLaravel>,
}

impl WorkerState {
    pub fn new(ini: Vec<(String, String)>) -> WorkerState {
        WorkerState {
            pipe: None,
            reader: fcgi::Reader::default(),
            buf: vec![0u8; 65536],
            requests: 0,
            score: Arc::new(Mutex::new(WorkerScore {
                started: super::now(),
                ..WorkerScore::default()
            })),
            ini,
            laravel_candidate: None,
            warm_laravel: None,
        }
    }

    pub fn register_score(&self, pool: &Pool) {
        let mut rows = pool.counters.worker_scores.lock().unwrap();
        rows.retain(|row| row.strong_count() != 0);
        rows.push(Arc::downgrade(&self.score));
    }

    fn start_score(
        &self,
        req: &FpmRequest,
        resolved: &ResolvedRequest,
        server: &ServerRequest,
        uri: &[u8],
    ) {
        let mut score = self.score.lock().unwrap();
        score.requests = self.requests;
        score.active = Some(Instant::now());
        score.cpu_started = thread_cpu_micros();
        score.method = req.param(b"REQUEST_METHOD").unwrap_or(b"-").to_vec();
        score.uri = uri.to_vec();
        score.query = server.query_string.clone();
        score.content_length = req
            .param_str(b"CONTENT_LENGTH")
            .and_then(|length| length.parse().ok())
            .unwrap_or(0);
        score.user = server.auth_user.as_deref().unwrap_or(b"-").to_vec();
        score.script = resolved
            .script_path
            .as_deref()
            .unwrap_or("-")
            .as_bytes()
            .to_vec();
    }

    fn end_score(&self, pool: &Pool, memory: usize) {
        let mut score = self.score.lock().unwrap();
        if let Some(started) = score.active.take() {
            score.duration = started.elapsed().as_micros() as i64;
            let cpu = thread_cpu_micros().saturating_sub(score.cpu_started);
            score.cpu = if score.duration > 0 {
                cpu as f64 * 100.0 / score.duration as f64
            } else {
                0.0
            };
        }
        score.memory = memory as i64;
        pool.counters
            .request_memory_peak
            .fetch_max(score.memory, Ordering::Relaxed);
    }
}

impl Default for WorkerState {
    fn default() -> Self {
        WorkerState::new(Vec::new())
    }
}

#[derive(Clone, Default)]
pub struct WorkerScore {
    pub started: i64,
    pub requests: u64,
    pub active: Option<Instant>,
    pub duration: i64,
    pub cpu_started: u64,
    pub cpu: f64,
    pub memory: i64,
    pub method: Vec<u8>,
    pub uri: Vec<u8>,
    pub query: Vec<u8>,
    pub content_length: i64,
    pub user: Vec<u8>,
    pub script: Vec<u8>,
}

fn thread_cpu_micros() -> u64 {
    let mut time = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // This clock reports CPU used by the calling worker thread only.
    if unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut time) } == 0 {
        time.tv_sec as u64 * 1_000_000 + time.tv_nsec as u64 / 1_000
    } else {
        0
    }
}

/// The FPM worker scoreboard at request startup.
fn status_fields(pool: &Pool, cfg: &PoolConfig) -> Vec<(String, php_engine::zval::Zval)> {
    use php_engine::array::{Key, ZArray};
    use php_engine::zval::{ZStr, Zval};
    let s = pool.status();
    let now = super::now();
    let mut fields = vec![
        ("pool", Zval::str(cfg.name.as_str())),
        (
            "process-manager",
            Zval::str(cfg.pm.map(|p| p.name()).unwrap_or("static")),
        ),
        ("start-time", Zval::Long(pool.started)),
        ("start-since", Zval::Long(now - pool.started)),
        ("accepted-conn", Zval::Long(s.accepted as i64)),
        ("listen-queue", Zval::Long(s.listen_queue)),
        ("max-listen-queue", Zval::Long(s.max_listen_queue)),
        (
            "listen-queue-len",
            // `scoreboard->lq_len` from `fpm_socket_get_listening_queue`, not
            // the configured listen.backlog (macOS reports 0).
            Zval::Long(super::specials::listen_queue_len(pool)),
        ),
        ("idle-processes", Zval::Long(s.idle)),
        ("active-processes", Zval::Long(s.active)),
        ("total-processes", Zval::Long(s.idle + s.active)),
        ("max-active-processes", Zval::Long(s.max_active)),
        ("max-children-reached", Zval::Long(s.max_children_reached)),
        ("slow-requests", Zval::Long(s.slow_requests)),
        (
            "memory-peak",
            Zval::Long(pool.counters.request_memory_peak.load(Ordering::Relaxed)),
        ),
    ];
    let scores = {
        let _metadata = php_engine::mem::pause();
        let rows = pool.counters.worker_scores.lock().unwrap();
        rows.iter()
            .filter_map(Weak::upgrade)
            .map(|row| row.lock().unwrap().clone())
            .collect::<Vec<_>>()
    };
    let mut procs = ZArray::new();
    for row in &scores {
        let active = row.active.is_some();
        let duration = row
            .active
            .map_or(row.duration, |start| start.elapsed().as_micros() as i64);
        let text = |bytes: &[u8], default: &[u8]| {
            Zval::Str(ZStr::from_slice(if bytes.is_empty() {
                default
            } else {
                bytes
            }))
        };
        let mut proc = ZArray::new();
        for (key, value) in [
            ("pid", Zval::Long(std::process::id() as i64)),
            ("state", Zval::str(if active { "Running" } else { "Idle" })),
            ("start-time", Zval::Long(row.started)),
            ("start-since", Zval::Long(now - row.started)),
            ("requests", Zval::Long(row.requests as i64)),
            ("request-duration", Zval::Long(duration)),
            ("request-method", text(&row.method, b"-")),
            ("request-uri", text(&row.uri, b"")),
            ("query-string", text(&row.query, b"")),
            ("request-length", Zval::Long(row.content_length)),
            ("user", text(&row.user, b"-")),
            ("script", text(&row.script, b"-")),
            (
                "last-request-cpu",
                Zval::Double(if active { 0.0 } else { row.cpu }),
            ),
            (
                "last-request-memory",
                Zval::Long(if active { 0 } else { row.memory }),
            ),
        ] {
            proc.set(Key::from(key), value);
        }
        procs.push(Zval::arr(proc));
    }
    fields.push(("procs", Zval::arr(procs)));
    fields
        .into_iter()
        .map(|(key, value)| (key.to_owned(), value))
        .collect()
}

/// `fcgi_set_allowed_clients` + `fcgi_is_allowed`. Logged on the first
/// connection so the lines follow "ready to handle connections".
fn client_allowed(pool: &Pool, conn: &Conn) -> bool {
    let Some(list) = pool.cfg().listen_allowed_clients.clone() else {
        return true;
    };
    if list.is_empty() {
        return true;
    }
    let Conn::Tcp(_, ip) = conn else {
        return true;
    };
    let mut valid = Vec::new();
    let mut lines = Vec::new();
    for tok in list.split(',') {
        let tok = tok.trim();
        if tok.is_empty() {
            continue;
        }
        if tok.parse::<std::net::IpAddr>().is_ok() {
            valid.push(tok.to_string());
        } else {
            lines.push(format!(
                "ERROR: Wrong IP address '{tok}' in listen.allowed_clients\n"
            ));
        }
    }
    if !valid.is_empty() && valid.iter().any(|v| v == ip) {
        return true;
    }
    if valid.is_empty() {
        lines.push("ERROR: There are no allowed addresses\n".to_string());
    }
    lines.push(format!(
        "ERROR: Connection disallowed: IP address '{ip}' has been dropped.\n"
    ));
    // The child logs these through zlog, and `catch_workers_output` decorates
    // them (`expectLogLine` matches the quoted worker line).
    let cfg = pool.cfg();
    let data = lines.concat().into_bytes();
    if cfg.catch_workers_output {
        super::worker_log::emit(pool, &cfg, false, &data, false);
    } else {
        for line in lines {
            let line = line.trim_end();
            let line = line.strip_prefix("ERROR: ").unwrap_or(line);
            pool.shared.log.error(line);
        }
    }
    false
}

/// `PHP_VALUE` / `PHP_ADMIN_VALUE` request parameters (`fpm_main.c`).
fn apply_fastcgi_ini(vm: &mut php_engine::Vm, req: &FpmRequest) {
    apply_fastcgi_ini_block(vm, req.param(b"PHP_VALUE"), false);
    apply_fastcgi_ini_block(vm, req.param(b"PHP_ADMIN_VALUE"), true);
}

fn apply_fastcgi_ini_block(vm: &mut php_engine::Vm, raw: Option<&[u8]>, admin: bool) {
    let Some(raw) = raw else {
        return;
    };
    vm.ini_docref_shutdown = true;
    for line in String::from_utf8_lossy(raw).split(['\n', '\r']) {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        php_engine::builtins::errfuncs::startup_ini(vm, k.trim(), v.trim());
        if admin {
            vm.ini_system
                .insert(php_engine::zval::ZStr::from(k.trim().to_ascii_lowercase()));
        }
    }
    vm.ini_docref_shutdown = false;
}

/// Serve one connection to completion. Returns false when it must be closed.
pub fn serve_connection(
    pool: &Pool,
    st: &mut WorkerState,
    conn: &mut Conn,
    stop: &AtomicBool,
) -> bool {
    if !client_allowed(pool, conn) {
        return false;
    }
    let req = match read_request(&mut st.reader, &mut st.buf, conn, stop) {
        Read::Request(r) => r,
        Read::Close => {
            pool.shared.log.debug("client closed before a request");
            return false;
        }
    };
    pool.shared
        .log
        .debug(&format!("request {} params {}", req.id, req.params.len()));
    st.requests += 1;
    let keep = req.keep;
    handle(pool, st, conn, req);
    keep
}

/// One request: request startup, the script, request shutdown, `END_REQUEST`.
fn try_handle_warm_laravel(
    pool: &Pool,
    st: &mut WorkerState,
    conn: &mut Conn,
    req: &FpmRequest,
) -> bool {
    if st.warm_laravel.is_none() && st.laravel_candidate.is_none() {
        return false;
    }
    let cfg = pool.cfg();
    if is_special(&cfg, req)
        || !has_script_name(req)
        || req.param(b"PHP_VALUE").is_some()
        || req.param(b"PHP_ADMIN_VALUE").is_some()
    {
        st.warm_laravel = None;
        return false;
    }
    let resolved = init_request_info(pool, req);
    let Script::Found(script_path) = resolve_script(pool, &cfg, &resolved) else {
        st.warm_laravel = None;
        return false;
    };

    // Validate existing warm worker or discard it.
    let epoch = php_engine::code_cache_epoch();
    let keep = match st.warm_laravel.as_mut() {
        Some(w) => {
            w.script_path == script_path
                && w.cache_epoch == epoch
                && w.request_count < 10_000
                && w.files_unchanged()
        }
        None => false,
    };
    if !keep {
        st.warm_laravel = None;
    }

    // Boot a fresh warm Laravel worker if this script was promoted on an earlier request.
    if st.warm_laravel.is_none() {
        if st.laravel_candidate.as_deref() != Some(script_path.as_str()) {
            return false;
        }
        let Some(boot_src) = laravel_boot_source(&script_path) else {
            st.laravel_candidate = None;
            return false;
        };
        let guard = php_engine::RequestGuard::begin();
        php_engine::mem::reset_request();
        php_engine::mem::set_fast_fpm_accounting(true);
        let mut vm = crate::worker::build_vm_for(
            &crate::worker::Job {
                path: String::new(),
                argv: Vec::new(),
                ini: st.ini.clone(),
            },
            "fpm-fcgi",
        );
        vm.cache_source = true;
        vm.fpm_fast_cache = true;
        vm.proto_num = 1000;
        vm.sapi_header_keep = true;
        super::apply_request_ini(&mut vm, &st.ini, &cfg);
        if php_engine::mem::limit() < 64 * 1024 * 1024 {
            php_engine::mem::set_fast_fpm_accounting(false);
        }
        let server_boot = request_info(pool, req, &resolved);
        vm.server_request = Some(server_boot);
        vm.capture_output();
        php_engine::Vm::capture_stderr();
        let canon = std::fs::canonicalize(&script_path)
            .unwrap_or_else(|_| std::path::PathBuf::from(&script_path));
        use std::os::unix::ffi::OsStrExt;
        if !vm.boot_warm_script(&boot_src, canon.as_os_str().as_bytes()) {
            drop(vm);
            drop(guard);
            st.laravel_candidate = None;
            return false;
        }
        let _ = vm.take_output();
        let _ = php_engine::Vm::take_stderr();
        let Some(handle_oa) =
            vm.compile_source(WARM_LARAVEL_HANDLE, canon.as_os_str().as_bytes(), false)
        else {
            drop(vm);
            drop(guard);
            st.laravel_candidate = None;
            return false;
        };
        let Some(terminate_oa) =
            vm.compile_source(WARM_LARAVEL_TERMINATE, canon.as_os_str().as_bytes(), false)
        else {
            drop(vm);
            drop(guard);
            st.laravel_candidate = None;
            return false;
        };
        st.warm_laravel = Some(WarmLaravel {
            watched: collect_watched_files(&script_path),
            script_path,
            cache_epoch: epoch,
            checked_at: std::time::Instant::now(),
            vm,
            handle_oa,
            terminate_oa,
            _guard: guard,
            request_count: 0,
        });
    }

    let started = super::now();
    pool.counters.accepted.fetch_add(1, Ordering::Relaxed);
    let server = request_info(pool, req, &resolved);
    let uri = resolved
        .params
        .iter()
        .rev()
        .find(|(key, _)| key == b"SCRIPT_NAME")
        .map(|(_, value)| value.as_slice());
    let uri = if cfg_fix_pathinfo(pool) {
        uri
    } else {
        req.param(b"PATH_INFO").or(uri)
    };
    let uri = uri
        .or_else(|| req.param(b"SCRIPT_NAME"))
        .unwrap_or_default();
    st.start_score(req, &resolved, &server, uri);

    let was_idle = pool.counters.idle.fetch_sub(1, Ordering::Relaxed) > 0;
    if was_idle {
        let active = pool.counters.active.fetch_add(1, Ordering::Relaxed) + 1;
        let mx = pool.counters.max_active.load(Ordering::Relaxed);
        if active > mx {
            pool.counters.max_active.store(active, Ordering::Relaxed);
        }
    }

    let pipe_stdout = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let pipe_stderr = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let pipe_external = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let pipe_flush = std::rc::Rc::new(std::cell::Cell::new(false));

    let warm = st.warm_laravel.as_mut().unwrap();
    let vm = &mut warm.vm;
    vm.fpm_pipe = Some(php_engine::vm::FpmPipe {
        fd: conn.fd(),
        log_limit: pool.shared.log.limit().max(0) as usize,
        stdout: pipe_stdout.clone(),
        stderr: pipe_stderr.clone(),
        external: pipe_external.clone(),
        flush: pipe_flush.clone(),
    });
    vm.request_method = req.param(b"REQUEST_METHOD").unwrap_or_default().to_vec();
    vm.response_code = 200;
    vm.headers.clear();
    vm.status_line = None;
    vm.send_default_content_type = true;
    vm.headers_sent = false;
    vm.sapi_finished = false;
    vm.sapi_finished_output = None;
    if vm.ini_on(b"expose_php") {
        vm.headers.push(
            format!(
                "X-Powered-By: PHP/{}",
                php_engine::builtins::constants::PHP_VERSION
            )
            .into_bytes(),
        );
    }
    vm.capture_output();
    php_engine::Vm::capture_stderr();
    vm.fpm_status = Some(status_fields(pool, &cfg));

    let handle_oa = warm.handle_oa.clone();
    let terminate_oa = warm.terminate_oa.clone();
    let status = vm.exec_warm_dispatch(&handle_oa, server);
    let mut unhealthy = vm.exception.is_some() || vm.bailout || vm.exiting || status != 0;

    let mut resp = Response::new(conn, req.id);
    if let Some(early) = vm.sapi_finished_output.take() {
        vm.take_output();
        build_headers(vm, &mut resp);
        resp.send_headers();
        resp.write(&early);
    } else {
        let body = vm.take_output();
        build_headers(vm, &mut resp);
        resp.send_headers();
        resp.write(&body);
    }
    resp.end();
    end_request(conn, req, status);

    if !unhealthy {
        let term_status = vm.exec_warm_followup(&terminate_oa);
        let _ = vm.take_output();
        if vm.exception.is_some() || vm.bailout || vm.exiting || term_status != 0 {
            unhealthy = true;
        }
    }

    let zlog_lines = php_engine::Vm::take_stderr();
    let stdout_data = std::mem::take(&mut *pipe_stdout.borrow_mut());
    let mut stderr_data = std::mem::take(&mut *pipe_stderr.borrow_mut());
    stderr_data.extend_from_slice(&zlog_lines);
    if cfg.catch_workers_output {
        stderr_data.extend_from_slice(b"\0fscf\0");
        if !stdout_data.is_empty() {
            super::worker_log::emit(pool, &cfg, true, &stdout_data, stderr_data.is_empty());
        }
        if !stderr_data.is_empty() {
            super::worker_log::emit(pool, &cfg, false, &stderr_data, true);
        }
    } else if !stdout_data.is_empty() || !stderr_data.is_empty() {
        let mut both = stdout_data;
        both.extend_from_slice(&stderr_data);
        std::io::stderr().write_all(&both).ok();
    }
    let mut fcgi_err = std::mem::take(&mut *pipe_external.borrow_mut());
    if let Ok(mut pending) = pool.counters.fpm_stderr.lock() {
        fcgi_err.extend_from_slice(&pending);
        pending.clear();
    }
    let _ = fcgi_err;

    let response_code = vm.response_code;
    vm.fpm_pipe = None;
    warm.request_count += 1;
    if unhealthy {
        st.warm_laravel = None;
    }
    st.end_score(pool, php_engine::mem::peak_real_usage());
    finish_request(pool, &cfg, req, response_code, started);
    true
}

fn handle(pool: &Pool, st: &mut WorkerState, conn: &mut Conn, req: FpmRequest) {
    if try_handle_warm_laravel(pool, st, conn, &req) {
        return;
    }
    st.warm_laravel = None;
    // Heap counters are thread-local (mem.rs), so this resets only this
    // worker's request. Must run before build_vm applies the ini, since
    // lowering memory_limit compares it against the live figure.
    let _request = php_engine::RequestGuard::begin();
    php_engine::mem::reset_request();
    php_engine::mem::set_fast_fpm_accounting(true);
    // A php-fpm child serves one request with one executor, then the next
    // request starts from a fresh one: reset_thread_state cleared the class
    // table, so a reused Vm would resolve stale ClassIds into an empty vec.
    let mut executor = crate::worker::build_vm_for(
        &crate::worker::Job {
            path: String::new(),
            argv: Vec::new(),
            ini: st.ini.clone(),
        },
        "fpm-fcgi",
    );
    let started = super::now();
    pool.counters.accepted.fetch_add(1, Ordering::Relaxed);

    let vm = &mut executor;
    vm.cache_source = true;
    vm.fpm_fast_cache = true;
    let cfg = pool.cfg();
    // request startup installs the worker's stdout/stderr pipe (the master
    // reads it and logs what the child wrote)
    let pipe_stdout = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let pipe_stderr = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let pipe_external = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let pipe_flush = std::rc::Rc::new(std::cell::Cell::new(false));
    vm.fpm_pipe = Some(php_engine::vm::FpmPipe {
        fd: conn.fd(),
        log_limit: pool.shared.log.limit().max(0) as usize,
        stdout: pipe_stdout.clone(),
        stderr: pipe_stderr.clone(),
        external: pipe_external.clone(),
        flush: pipe_flush.clone(),
    });
    vm.proto_num = 1000;
    vm.request_method = req.param(b"REQUEST_METHOD").unwrap_or_default().to_vec();
    vm.response_code = 200;
    vm.argv = vec![];
    vm.sapi_header_keep = true;
    // request startup resets the response state the previous request left
    vm.headers.clear();
    vm.status_line = None;
    vm.send_default_content_type = true;
    vm.headers_sent = false;
    vm.sapi_finished = false;
    vm.sapi_finished_output = None;
    let resolved = init_request_info(pool, &req);
    let server = request_info(pool, &req, &resolved);
    let uri = resolved
        .params
        .iter()
        .rev()
        .find(|(key, _)| key == b"SCRIPT_NAME")
        .map(|(_, value)| value.as_slice());
    let uri = if cfg_fix_pathinfo(pool) {
        uri
    } else {
        req.param(b"PATH_INFO").or(uri)
    };
    let uri = uri
        .or_else(|| req.param(b"SCRIPT_NAME"))
        .unwrap_or_default();
    st.start_score(&req, &resolved, &server, uri);
    vm.server_request = Some(server);
    // `php_request_startup` (main.c:1924): `expose_php` adds the version header
    if vm.ini_on(b"expose_php") {
        vm.headers.push(
            format!(
                "X-Powered-By: PHP/{}",
                php_engine::builtins::constants::PHP_VERSION
            )
            .into_bytes(),
        );
    }
    super::apply_request_ini(vm, &st.ini, &cfg);
    // `init_request_info` applies PHP_VALUE before request startup, while the
    // previous request's shutdown flag is still set.
    apply_fastcgi_ini(vm, &req);
    if php_engine::mem::limit() < 64 * 1024 * 1024 {
        php_engine::mem::set_fast_fpm_accounting(false);
    }
    vm.capture_output();
    php_engine::Vm::capture_stderr();
    // `php_request_startup`: this worker leaves the idle set (the reference's
    // scoreboard moves an accepted child to "running" on the accept)
    let was_idle = pool.counters.idle.fetch_sub(1, Ordering::Relaxed) > 0;
    pool.shared.log.debug(&format!(
        "handling {} on pool {} (idle was {})",
        req.param_str(b"SCRIPT_NAME").unwrap_or_default(),
        cfg.name,
        was_idle
    ));
    if was_idle {
        let active = pool.counters.active.fetch_add(1, Ordering::Relaxed) + 1;
        let mx = pool.counters.max_active.load(Ordering::Relaxed);
        if active > mx {
            pool.counters.max_active.store(active, Ordering::Relaxed);
        }
    }

    vm.fpm_status = Some(status_fields(pool, &cfg));

    if let Some(special) = super::specials::handle(pool, &cfg, &req) {
        // `fpm_status_handle_request` sends its headers directly and skips
        // the script, but the request still ends: same bookkeeping, no VM
        let mut resp = Response::new(conn, req.id);
        resp.header_block = special.headers;
        resp.send_headers();
        resp.write(&special.body);
        resp.end();
        st.end_score(pool, 0);
        finish_request(pool, &cfg, &req, 200, started);
        end_request(conn, &req, 0);
        return;
    }
    let mut resp = Response::new(conn, req.id);
    let path = if is_special(&cfg, &req) {
        // answered by `specials::handle`; SCRIPT_FILENAME is not consulted
        Script::Special
    } else if !has_script_name(&req) {
        // `fpm_main.c`: no path_translated is a 404 before the extension check
        Script::NotFound
    } else {
        resolve_script(pool, &cfg, &resolved)
    };
    // Body for script-lookup failures must wait until after headers — writing
    // through `resp` here would put STDOUT body bytes ahead of the Status line.
    let mut early_body: Option<&'static [u8]> = None;
    let mut found_script: Option<String> = None;
    let status = match path {
        Script::Special => unreachable!("handled above"),
        Script::Found(p) => {
            found_script = Some(p.clone());
            vm.run_main_in_request(&p)
        }
        Script::NoInput(p) => {
            pool.shared.log.error(&format!(
                "Unable to open primary script: {} (No such file or directory)",
                p
            ));
            vm.response_code = 404;
            early_body = Some(b"No input file specified.\n");
            0
        }
        Script::Denied => {
            vm.response_code = 403;
            early_body = Some(b"Access denied.\n");
            0
        }
        Script::NotFound => {
            // `fpm_main.c`: zlog(ZLOG_DEBUG, "Primary script unknown") — the
            // external logger still forwards that text on FCGI_STDERR, which
            // bug69625 asserts via expectError().
            resp.write_record(fcgi::STDERR, b"Primary script unknown");
            resp.flush_record();
            vm.response_code = 404;
            early_body = Some(b"File not found.\n");
            0
        }
    };

    // `fpm_main.c` applies `fastcgi.error_header` before
    // `php_request_shutdown` flushes the output buffer and sends headers.
    if vm.exit_status == 255
        && !vm.headers_sent
        && let Some(h) = vm.ini.get(b"fastcgi.error_header".as_slice()).cloned()
        && !h.is_empty()
    {
        vm.header_op(h.as_bytes());
    }
    // request shutdown: ob handlers, shutdown functions, the final flush
    vm.shutdown();
    let status = if status == 0 { vm.exit_status } else { status };
    if let Some(early) = vm.sapi_finished_output.take() {
        // `fastcgi_finish_request()` already answered: its snapshot was the
        // response body, and everything written afterwards is dropped
        vm.take_output();
        build_headers(vm, &mut resp);
        resp.send_headers();
        resp.write(&early);
    } else {
        let body = vm.take_output();
        build_headers(vm, &mut resp);
        resp.send_headers();
        if let Some(b) = early_body {
            resp.write(b);
        } else {
            resp.write(&body);
        }
    }
    resp.end();

    // What the script wrote to `php://stderr` and what zlog wrote during the
    // request (the child's log lines) also went to the worker's stderr pipe;
    // the master's reader is what logs it. The engine captures those bytes on
    // the request's thread (`stderr_write`), so merge them into the pipe data
    // the decorator reads — `error_log()` already pushed its FCGI_STDERR copy
    // separately, so only the child-pipe copy belongs here.
    let zlog_lines = php_engine::Vm::take_stderr();
    let _flush_requested = pipe_flush.get();
    // `fpm_stdio_flush_child` always writes the flush marker to the child's
    // stderr after the request, which closes the open stderr line.
    let stdout_data = std::mem::take(&mut *pipe_stdout.borrow_mut());
    let mut stderr_data = std::mem::take(&mut *pipe_stderr.borrow_mut());
    stderr_data.extend_from_slice(&zlog_lines);
    if cfg.catch_workers_output {
        stderr_data.extend_from_slice(b"\0fscf\0");
    }
    // stdout is read first when it was written first; switching to stderr
    // finishes the stdout line without the pipe-closed suffix
    if cfg.catch_workers_output {
        if !stdout_data.is_empty() {
            super::worker_log::emit(pool, &cfg, true, &stdout_data, stderr_data.is_empty());
        }
        if !stderr_data.is_empty() {
            super::worker_log::emit(pool, &cfg, false, &stderr_data, true);
        }
    } else {
        let mut both = stdout_data;
        both.extend_from_slice(&stderr_data);
        if !both.is_empty() {
            std::io::stderr().write_all(&both).ok();
        }
    }
    // FCGI_STDERR: zlog's external logger (error_log and friends)
    let mut fcgi_err = std::mem::take(&mut *pipe_external.borrow_mut());
    if let Ok(mut pending) = pool.counters.fpm_stderr.lock() {
        fcgi_err.extend_from_slice(&pending);
        pending.clear();
    }
    if !fcgi_err.is_empty() && vm.ini_on(b"fastcgi.logging") {
        resp.write_record(fcgi::STDERR, &fcgi_err);
        resp.flush_record();
    }
    if status == 0
        && !vm.bailout
        && !vm.exiting
        && vm.exception.is_none()
        && req.param(b"PHP_VALUE").is_none()
        && req.param(b"PHP_ADMIN_VALUE").is_none()
        && vm
            .ini
            .get(b"open_basedir".as_slice())
            .is_none_or(|v| v.is_empty())
        && vm
            .ini
            .get(b"auto_prepend_file".as_slice())
            .is_none_or(|v| v.is_empty())
        && vm
            .ini
            .get(b"auto_append_file".as_slice())
            .is_none_or(|v| v.is_empty())
        && vm.has_class_loaded(b"illuminate\\foundation\\application")
        && vm.has_class_loaded(b"illuminate\\contracts\\http\\kernel")
        && let Some(p) = found_script
        && laravel_boot_source(&p).is_some()
    {
        st.laravel_candidate = Some(p);
    }
    st.end_score(pool, php_engine::mem::peak_real_usage());
    finish_request(pool, &cfg, &req, vm.response_code, started);
    st.pipe = vm.fpm_pipe.take();
    drop(executor);
    drop(_request);
    end_request(conn, &req, status);
}

/// `fpm_request_end` + `fpm_log_write(NULL)`: the request is over, so the
/// worker goes back to the idle set and the access log gets its line.
fn finish_request(pool: &Pool, cfg: &PoolConfig, req: &FpmRequest, code: i64, started: i64) {
    let took = super::now() - started;
    write_access_log(pool, cfg, req, code, took);
    if cfg.request_slowlog_timeout > 0 && took >= cfg.request_slowlog_timeout {
        pool.counters.slow_requests.fetch_add(1, Ordering::Relaxed);
    }
    let active = pool.counters.active.fetch_sub(1, Ordering::Relaxed) - 1;
    let mx = pool.counters.max_active.load(Ordering::Relaxed);
    if active > mx {
        pool.counters.max_active.store(active, Ordering::Relaxed);
    }
    pool.counters.idle.fetch_add(1, Ordering::Relaxed);
    pool.counters
        .rss_peak
        .fetch_max(pool.counters.rss_kb(), Ordering::Relaxed);
}

/// `sapi_cgi_send_headers` into the response's header block.
fn build_headers(vm: &mut php_engine::Vm, resp: &mut Response) {
    let code = if vm.response_code == 0 {
        200
    } else {
        vm.response_code
    };
    if code != 200 || vm.status_line.is_some() {
        match &vm.status_line {
            Some(line) => {
                // `Status:%s` when the line is an HTTP/ status line.
                // `sapi_cgi_send_headers` formats into a 1024-byte buffer via
                // `slprintf`, so the emitted Status line is at most 1023 bytes
                // (bug #80849 truncates a long reason phrase).
                if line.len() > 5
                    && line[..5].eq_ignore_ascii_case(b"HTTP/")
                    && let Some(sp) = line.iter().position(|&c| c == b' ')
                {
                    let mut l = b"Status:".to_vec();
                    l.extend_from_slice(&line[sp..]);
                    if l.len() > 1023 {
                        l.truncate(1023);
                    }
                    resp.push_header(&l);
                }
            }
            None => {
                let reason = super::status_reason(code);
                resp.push_status(format!("Status: {} {}", code, reason).as_bytes());
            }
        }
    }
    vm.send_default_content_type();
    let headers = std::mem::take(&mut vm.headers);
    for h in &headers {
        if h.is_empty() {
            continue;
        }
        // 304 drops Content-Type (cgi_main.c)
        if code == 304 && h.len() > 13 && h[..13].eq_ignore_ascii_case(b"Content-Type:") {
            continue;
        }
        resp.push_header(h);
    }
    vm.headers = headers;
}

fn end_request(conn: &mut Conn, req: &FpmRequest, status: i32) {
    let body = fcgi::end_request_body(status, fcgi::REQUEST_COMPLETE);
    let mut out = Vec::with_capacity(16);
    fcgi::encode_into(&mut out, fcgi::END_REQUEST, req.id, &body);
    let _ = conn.write_all(&out);
}

/// `init_request_info`: SCRIPT_FILENAME/PATH_INFO/PATH_TRANSLATED and every
/// param as a `$_SERVER` entry.
fn request_info(pool: &Pool, req: &FpmRequest, fixed: &ResolvedRequest) -> ServerRequest {
    let mut server: Vec<(Vec<u8>, Vec<u8>)> = req.params.clone();
    let now = super::now();
    push_server(&mut server, b"REQUEST_TIME", now.to_string().as_bytes());
    push_server(
        &mut server,
        b"REQUEST_TIME_FLOAT",
        format!("{now}.000000").as_bytes(),
    );
    push_server(&mut server, b"GATEWAY_INTERFACE", b"FastCGI/1.0");
    if req.param(b"SERVER_SOFTWARE").is_none() {
        push_server(&mut server, b"SERVER_SOFTWARE", b"php-fpm");
    }
    // `init_request_info` runs before the request starts, so the params it
    // rewrites (Oracle ORIG_*/SCRIPT_NAME/PATH_INFO) are what $_SERVER sees
    for (k, v) in &fixed.params {
        push_server(&mut server, k, v);
    }
    // `sapi_cgi_register_variables` (fpm_main.c:559): PHP_SELF is
    // SG(request_info).request_uri + PATH_INFO. The URI is a settled
    // SCRIPT_NAME, not the REQUEST_URI param the client sent.
    let settled_uri = fixed
        .params
        .iter()
        .rev()
        .find(|(k, _)| k == b"SCRIPT_NAME")
        .map(|(_, v)| v.clone())
        .or_else(|| req.param(b"SCRIPT_NAME").map(<[u8]>::to_vec))
        .unwrap_or_default();
    let path_info = server
        .iter()
        .rev()
        .find(|(k, _)| k == b"PATH_INFO")
        .map(|(_, v)| v.clone())
        .or_else(|| req.param(b"PATH_INFO").map(<[u8]>::to_vec))
        .unwrap_or_default();
    // `sapi_cgi_register_variables`: with fix_pathinfo PHP_SELF is request_uri
    // + PATH_INFO, otherwise request_uri alone (which is PATH_INFO's value in
    // that mode, so PHP_SELF is the path info the server sent)
    let php_self = if cfg_fix_pathinfo(pool) {
        let mut uri = settled_uri;
        uri.extend_from_slice(&path_info);
        uri
    } else if let Some(path_info) = req.param(b"PATH_INFO") {
        path_info.to_vec()
    } else {
        settled_uri
    };
    push_server(&mut server, b"PHP_SELF", &php_self);
    // Zend's fcgi_hash_set prepends each PARAM onto `h->list`, so
    // `fcgi_loadenv` / `getallheaders` walk params in reverse arrival order.
    let mut headers = Vec::new();
    let mut original = Vec::new();
    for (k, v) in req.params.iter().rev() {
        let name = header_name(k);
        if let Some(name) = name
            && !headers
                .iter()
                .any(|(n, _): &(Vec<u8>, Vec<u8>)| *n == name.to_ascii_lowercase())
        {
            headers.push((name.to_ascii_lowercase(), v.clone()));
            original.push((name, v.clone()));
        }
    }
    let auth = req.param(b"HTTP_AUTHORIZATION");
    let (auth_user, auth_password) = basic_auth(auth);
    let auth_digest = digest_auth(auth);
    ServerRequest {
        server,
        headers,
        headers_original_case: original,
        query_string: req.param(b"QUERY_STRING").unwrap_or_default().to_vec(),
        // `sapi_cgi_read_post` reads at most `CONTENT_LENGTH` bytes. A missing
        // or zero length leaves `php://input` empty even when the FastCGI
        // stdin records carried bytes.
        body: limited_body(req),
        auth_user,
        auth_password,
        auth_digest,
    }
}

/// Bytes `php://input` can see: `min(CONTENT_LENGTH, stdin)`, or nothing
/// when the parameter is missing or not a positive integer (`fpm_main.c`).
fn limited_body(req: &FpmRequest) -> Vec<u8> {
    let n = req
        .param(b"CONTENT_LENGTH")
        .and_then(|v| std::str::from_utf8(v).ok())
        .and_then(|s| s.trim().parse::<i64>().ok())
        .unwrap_or(0);
    if n <= 0 {
        return Vec::new();
    }
    let n = n as usize;
    req.body.get(..n).unwrap_or(&req.body).to_vec()
}

/// `init_request_info`'s rewrites (sapi/fpm/fpm/fpm_main.c:967): the Apache
/// `proxy:fcgi://` prefix and its query string are stripped from
/// SCRIPT_FILENAME, and with `cgi.fix_pathinfo` (the default) a
/// SCRIPT_FILENAME that does not exist is walked back to the first regular
/// file, which becomes SCRIPT_FILENAME while the rest becomes PATH_INFO.
///
/// The executable path and CGI variables can differ when cgi.discard_path is off.
#[derive(Default)]
struct ResolvedRequest {
    params: Vec<(Vec<u8>, Vec<u8>)>,
    script_path: Option<String>,
}

fn init_request_info(pool: &Pool, req: &FpmRequest) -> ResolvedRequest {
    let mut out = Vec::new();
    let mut set = |k: &[u8], v: &[u8]| out.push((k.to_vec(), v.to_vec()));
    let script_filename = req.param(b"SCRIPT_FILENAME");
    let path_translated = req.param(b"PATH_TRANSLATED");
    let Some(sf) = script_filename.or(path_translated) else {
        return ResolvedRequest::default();
    };
    let mut script = String::from_utf8_lossy(sf).into_owned();
    let mut apache = false;
    for prefix in ["proxy:fcgi://", "proxy:balancer://"] {
        if script_filename.is_some()
            && script
                .as_bytes()
                .get(..prefix.len())
                .is_some_and(|part| part.eq_ignore_ascii_case(prefix.as_bytes()))
        {
            let rest = &script[prefix.len()..];
            if let Some(p) = rest.find('/') {
                script = rest[p..].to_string();
                apache = true;
                if let Some(q) = script.find('?') {
                    script.truncate(q);
                }
            }
            break;
        }
    }
    // `fastcgi.script_path_encoded` defaults to 1: the path stays
    // percent-encoded for the stat (the file may literally be named with
    // `%2B`). Only the off setting decodes the whole SCRIPT_FILENAME.
    // PATH_INFO is decoded later, and only the extra path.
    if apache && !cfg_fcgi_script_path_encoded(pool) {
        script = String::from_utf8_lossy(&php_engine::builtins::string::url_decode(
            script.as_bytes(),
            false,
        ))
        .into_owned();
    }
    if !cfg_fix_pathinfo(pool) {
        // The legacy CGI branch chooses the executable independently of
        // the environment. Apache's proxy normalization is already visible.
        if apache {
            set(b"SCRIPT_FILENAME", script.as_bytes());
        }
        let script_path = if !config_bool(pool, "cgi.discard_path", false) {
            path_translated.map(|value| String::from_utf8_lossy(value).into_owned())
        } else {
            None
        }
        .unwrap_or(script);
        return ResolvedRequest {
            params: out,
            script_path: valid_path(&script_path).then_some(script_path),
        };
    }
    let orig_script_filename = script.clone();
    let orig_path_info = req.param(b"PATH_INFO").map(<[u8]>::to_vec);
    let orig_script_name = req.param(b"SCRIPT_NAME").map(<[u8]>::to_vec);
    // is_valid_path / tsrm_realpath: a path with ".." is refused; one that
    // exists is used as is. With `fastcgi.script_path_encoded` the stat is
    // on the still-encoded path (a file may be named `foo%2B.php`).
    let (mut script_path, exists) = if valid_path(&script) {
        (script.clone(), std::fs::metadata(&script).is_ok())
    } else {
        (script.clone(), false)
    };
    let mut path_info: Option<String> = None;
    if !exists || script_path.ends_with('/') {
        // walk back to the first regular file
        let mut pt = script_path.clone();
        let mut found = false;
        while let Some(i) = pt.rfind('/') {
            pt.truncate(i);
            if pt.is_empty() {
                break;
            }
            if std::fs::metadata(&pt).map(|m| m.is_file()).unwrap_or(false) {
                let slen = script_path.len() - pt.len();
                let raw = script_path[pt.len()..].to_string();
                if apache {
                    // PATH_INFO is the part of SCRIPT_FILENAME after the
                    // script. It is decoded only when it still contains `%`
                    // and `fastcgi.script_path_encoded` is on. SCRIPT_NAME is
                    // stripped by the raw suffix or, failing that, the
                    // decoded one (bug #74129, GH-12996).
                    let differs = slen != 0 && orig_path_info.as_deref() != Some(raw.as_bytes());
                    if differs {
                        let decoded = if cfg_fcgi_script_path_encoded(pool) && raw.contains('%') {
                            Some(php_engine::builtins::string::url_decode(
                                raw.as_bytes(),
                                false,
                            ))
                        } else {
                            None
                        };
                        if orig_path_info.is_none()
                            && let Some(sn) = &orig_script_name
                        {
                            let mut cut = None;
                            if sn.len() > slen && sn.ends_with(raw.as_bytes()) {
                                cut = Some(sn.len() - slen);
                            } else if let Some(dec) = &decoded
                                && sn.len() > dec.len()
                                && sn.ends_with(dec.as_slice())
                            {
                                cut = Some(sn.len() - dec.len());
                            }
                            if let Some(cut) = cut {
                                set(b"ORIG_SCRIPT_NAME", sn);
                                set(b"SCRIPT_NAME", &sn[..cut]);
                            }
                        } else if let Some(op) = &orig_path_info {
                            // the temporary NUL lands in SCRIPT_FILENAME, so
                            // SCRIPT_NAME becomes the original PATH_INFO
                            set(b"ORIG_PATH_INFO", op);
                            if orig_script_name.as_deref() != Some(op.as_slice()) {
                                if let Some(sn) = &orig_script_name {
                                    set(b"ORIG_SCRIPT_NAME", sn);
                                }
                                set(b"SCRIPT_NAME", op);
                            }
                        }
                        let published = decoded.unwrap_or_else(|| raw.as_bytes().to_vec());
                        path_info = Some(String::from_utf8_lossy(&published).into_owned());
                        set(b"PATH_INFO", &published);
                    }
                } else if let Some(op) = &orig_path_info
                    && op.len() > slen
                {
                    // non-Apache: PATH_INFO's tail is the extra path, and
                    // zeroing its first byte makes SCRIPT_NAME the prefix
                    // (balancer-real's empty SCRIPT_NAME becomes the file path)
                    let pi = &op[op.len() - slen..];
                    let prefix = &op[..op.len() - slen];
                    set(b"ORIG_PATH_INFO", op);
                    if orig_script_name.as_deref() != Some(prefix) {
                        if let Some(sn) = &orig_script_name {
                            set(b"ORIG_SCRIPT_NAME", sn);
                        }
                        set(b"SCRIPT_NAME", prefix);
                    }
                    path_info = Some(String::from_utf8_lossy(pi).into_owned());
                    set(b"PATH_INFO", pi);
                }
                if orig_script_filename != pt {
                    set(b"ORIG_SCRIPT_FILENAME", orig_script_filename.as_bytes());
                }
                script_path = pt.clone();
                found = true;
                break;
            }
        }
        if !found {
            set(b"ORIG_SCRIPT_FILENAME", orig_script_filename.as_bytes());
            return ResolvedRequest {
                params: out,
                script_path: None,
            };
        }
    }
    // `init_request_info` always republishes SCRIPT_FILENAME (the file it
    // settled on, or NULL when the walk failed); the worker's lookup follows
    // what the reference's PHP_VALUE left in the parameter
    set(b"SCRIPT_FILENAME", script_path.as_bytes());
    // PATH_TRANSLATED = DOCUMENT_ROOT + PATH_INFO
    if let Some(pi) = &path_info {
        let root = req
            .param(b"DOCUMENT_ROOT")
            .map(|r| {
                let mut r = r.to_vec();
                if r.last() == Some(&b'/') {
                    r.pop();
                }
                r
            })
            .unwrap_or_default();
        let mut t = root;
        t.extend_from_slice(pi.as_bytes());
        if req.param(b"PATH_TRANSLATED").is_some() {
            set(
                b"ORIG_PATH_TRANSLATED",
                req.param(b"PATH_TRANSLATED").unwrap_or_default(),
            );
        }
        set(b"PATH_TRANSLATED", &t);
    }
    ResolvedRequest {
        params: out,
        script_path: valid_path(&script_path).then_some(script_path),
    }
}

fn cfg_fix_pathinfo(pool: &Pool) -> bool {
    // cgi.fix_pathinfo defaults to 1 and the pool's php_admin_value can
    // change it
    config_bool(pool, "cgi.fix_pathinfo", true)
}

fn cfg_fcgi_script_path_encoded(pool: &Pool) -> bool {
    config_bool(pool, "fastcgi.script_path_encoded", true)
}

/// A boolean ini value from the pool's `php_value`/`php_admin_value`, with the
/// reference's default when neither sets it.
fn config_bool(pool: &Pool, key: &str, default: bool) -> bool {
    let c = pool.cfg();
    c.php_admin_values
        .iter()
        .chain(c.php_values.iter())
        .rev()
        .find(|kv| kv.key.eq_ignore_ascii_case(key))
        .map(|kv| !matches!(kv.value.as_str(), "0" | "off" | "Off" | "no" | "false" | ""))
        .unwrap_or(default)
}

/// `is_valid_path`: refuse a path whose `..` segment could escape.
fn valid_path(path: &str) -> bool {
    let b = path.as_bytes();
    let mut i = 0;
    while let Some(p) = path[i..].find("..") {
        let at = i + p;
        let before_ok = at == 0 || b[at - 1] == b'/';
        let after_ok = at + 2 == b.len() || b[at + 2] == b'/';
        if before_ok && after_ok {
            return false;
        }
        i = at + 1;
    }
    true
}

fn push_server(server: &mut Vec<(Vec<u8>, Vec<u8>)>, k: &[u8], v: &[u8]) {
    server.retain(|(n, _)| n != k);
    server.push((k.to_vec(), v.to_vec()));
}

/// `HTTP_FOO_BAR` -> `Foo-Bar`, `CONTENT_TYPE` -> `Content-Type`.
fn header_name(k: &[u8]) -> Option<Vec<u8>> {
    let rest = k.strip_prefix(b"HTTP_").or_else(|| {
        if k == b"CONTENT_TYPE" || k == b"CONTENT_LENGTH" {
            Some(k)
        } else {
            None
        }
    })?;
    let mut out = Vec::with_capacity(rest.len());
    let mut upper = true;
    for &c in rest {
        if c == b'_' {
            out.push(b'-');
            upper = true;
        } else if upper {
            out.push(c.to_ascii_uppercase());
            upper = false;
        } else {
            out.push(c.to_ascii_lowercase());
        }
    }
    Some(out)
}

fn basic_auth(v: Option<&[u8]>) -> (Option<Vec<u8>>, Option<Vec<u8>>) {
    let Some(v) = v else {
        return (None, None);
    };
    if v.len() < 6 || !v[..6].eq_ignore_ascii_case(b"Basic ") {
        return (None, None);
    }
    let decoded =
        php_engine::builtins::hash::base64_decode(v[6..].trim_ascii(), false).unwrap_or_default();
    match decoded.iter().position(|&c| c == b':') {
        Some(i) => (Some(decoded[..i].to_vec()), Some(decoded[i + 1..].to_vec())),
        None => (None, None),
    }
}

fn digest_auth(v: Option<&[u8]>) -> Option<Vec<u8>> {
    let v = v?;
    (v.len() > 7 && v[..7].eq_ignore_ascii_case(b"Digest ")).then(|| v[7..].to_vec())
}

enum Script {
    /// answered by the status/ping pages
    Special,
    Found(String),
    NoInput(String),
    Denied,
    NotFound,
}

/// `memcpy` of the cookie header for `$_COOKIE` and `$_REQUEST` ordering.
#[allow(dead_code)]
fn cookie_value(req: &FpmRequest) -> Option<&[u8]> {
    req.param(b"HTTP_COOKIE")
}
/// The status and ping pages are answered before the script lookup, exactly
/// like `fpm_main.c` calls `fpm_status_handle_request` first — the reference
/// never stats SCRIPT_FILENAME for them.
pub fn is_special(cfg: &PoolConfig, req: &FpmRequest) -> bool {
    let uri = req
        .param(b"SCRIPT_NAME")
        .or_else(|| req.param(b"REQUEST_URI"))
        .unwrap_or_default();
    let path = uri.split(|&c| c == b'?').next().unwrap_or_default();
    cfg.pm_status_path
        .as_ref()
        .is_some_and(|s| path == s.as_bytes())
        || cfg.ping_path.as_ref().is_some_and(|s| path == s.as_bytes())
}

/// Whether a request resolves to a script at all, before the extension and
/// existence checks: `SCRIPT_FILENAME` (or `PATH_TRANSLATED` when the former
/// is absent, as CGI falls back) must be present and valid.
pub fn has_script_name(req: &FpmRequest) -> bool {
    match req
        .param(b"SCRIPT_FILENAME")
        .or_else(|| req.param(b"PATH_TRANSLATED"))
    {
        Some(p) => valid_path(&String::from_utf8_lossy(p)),
        None => false,
    }
}

/// `init_request_info`'s SCRIPT_FILENAME resolution plus
/// `fpm_php_limit_extensions`.
/// `fpm_php_limit_extensions` plus `php_fopen_primary_script`'s outcome, over
/// the SCRIPT_FILENAME `init_request_info` already rewrote.
fn resolve_script(pool: &Pool, cfg: &PoolConfig, request: &ResolvedRequest) -> Script {
    let Some(path) = request
        .script_path
        .as_ref()
        .filter(|path| !path.is_empty())
        .cloned()
    else {
        return Script::NotFound;
    };
    // `php_fopen_primary_script`'s own fallback, independent of
    // `cgi.fix_pathinfo`: a path that does not exist is retried with its last
    // segment stripped, until an existing regular file turns up. The params
    // are left as they were, so SCRIPT_FILENAME keeps the untranslated value
    // while the script that runs is the one found this way.
    let path = if std::path::Path::new(&path).exists() {
        path
    } else {
        let mut walk = path.clone();
        while let Some(i) = walk.rfind('/') {
            walk.truncate(i);
            if walk.is_empty() {
                break;
            }
            if std::fs::metadata(&walk)
                .map(|m| m.is_file())
                .unwrap_or(false)
            {
                break;
            }
        }
        if std::fs::metadata(&walk)
            .map(|m| m.is_file())
            .unwrap_or(false)
        {
            walk
        } else {
            path
        }
    };
    let ext = match std::path::Path::new(&path).extension() {
        Some(e) => format!(".{}", e.to_string_lossy()),
        None => return Script::NoInput(path),
    };
    let allowed = &cfg.limit_extensions;
    if !allowed.is_empty() && !allowed.contains(&ext) {
        pool.shared.log.notice(&format!(
            "Access to the script '{}' has been denied (see security.limit_extensions)",
            path
        ));
        return Script::Denied;
    }
    if !std::path::Path::new(&path).exists() {
        return Script::NoInput(path);
    }
    Script::Found(path)
}

/// `pm.max_requests` retires the worker: the reference's child exits, which
/// closes its stderr pipe and leaves the master's reader to finish the line
/// with ", pipe is closed". The bytes the Vm had not handed over yet are read
/// out here so nothing is lost.
pub fn close_worker_pipe(pool: &Pool, pipe: Option<&php_engine::vm::FpmPipe>) {
    let Some(pipe) = pipe else {
        return;
    };
    let mut data = std::mem::take(&mut *pipe.stdout.borrow_mut());
    data.extend_from_slice(&std::mem::take(&mut *pipe.stderr.borrow_mut()));
    let zlog_lines = php_engine::Vm::take_stderr();
    data.extend_from_slice(&zlog_lines);
    let cfg = pool.cfg();
    if data.is_empty() {
        return;
    }
    if cfg.catch_workers_output {
        super::worker_log::emit(pool, &cfg, false, &data, true);
    } else {
        std::io::stderr().write_all(&data).ok();
    }
}

/// `fpm_log_write(NULL)` with the pool's `access.format`. The file is opened
/// once per request: a `SIGUSR1` reopen may have swapped it.
fn write_access_log(pool: &Pool, cfg: &PoolConfig, req: &FpmRequest, code: i64, took: i64) {
    let Some(path) = &cfg.access_log else {
        return;
    };
    if access_suppressed(cfg, req, code) {
        return;
    }
    let fmt = cfg
        .access_format
        .clone()
        .unwrap_or_else(|| "%R - %u %t \"%m %r\" %s".to_string());
    let line = super::access::format(&fmt, req, code, took);
    // access log wrapping is off: a line that reaches `log_limit` keeps
    // `limit - 1` bytes and the last three of those become `...`
    let limit = pool.shared.log.limit().max(0) as usize;
    let bytes = line.as_bytes();
    let out = if limit > 3 && bytes.len() >= limit {
        pool.shared.log.notice(
            "the log buffer is over the configured limit. The access log request has been truncated.",
        );
        let mut t = bytes[..limit - 1].to_vec();
        let n = t.len();
        t[n - 3..].copy_from_slice(b"...");
        t
    } else {
        bytes.to_vec()
    };
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(path)
    {
        let _ = f.write_all(&out);
        let _ = f.write_all(b"\n");
    }
}

/// `fpm_access_log_suppress`: exact `request_uri` match, and only for a
/// successful GET/HEAD with an empty query string and no request body.
fn access_suppressed(cfg: &PoolConfig, req: &FpmRequest, code: i64) -> bool {
    if cfg.access_suppress_paths.is_empty() {
        return false;
    }
    let query = req.param(b"QUERY_STRING").unwrap_or_default();
    if !query.is_empty() {
        return false;
    }
    let method = req.param(b"REQUEST_METHOD").unwrap_or_default();
    if !method.eq_ignore_ascii_case(b"GET") && !method.eq_ignore_ascii_case(b"HEAD") {
        return false;
    }
    if !(200..300).contains(&code) {
        return false;
    }
    let clen = req
        .param(b"CONTENT_LENGTH")
        .and_then(|v| std::str::from_utf8(v).ok())
        .and_then(|s| s.trim().parse::<i64>().ok())
        .unwrap_or(0);
    if clen > 0 {
        return false;
    }
    let uri = req
        .param(b"SCRIPT_NAME")
        .unwrap_or_else(|| req.param(b"REQUEST_URI").unwrap_or_default());
    cfg.access_suppress_paths
        .iter()
        .any(|p| p.as_bytes() == uri)
}

/// The shared state one pool's workers need.
pub struct Pool {
    pub config: PoolConfig,
    pub shared: Arc<Shared>,
    pub counters: Arc<Counters>,
    /// `pm.status_listen`'s pool reports its parent's scoreboard (`wp->shared`).
    pub parent_scoreboard: std::sync::Mutex<Option<Arc<Counters>>>,
    /// Parent pool name and `pm` printed by that scoreboard's status page.
    pub status_report: std::sync::Mutex<Option<(String, String)>>,
    pub started: i64,
    pub listener: Arc<Listener>,
    /// Command-line `-d` values (`php_getopt`), applied in every worker.
    pub cli_ini: Vec<(String, String)>,
    /// the configuration a `SIGUSR2` reload swapped in; consulted per request
    pub reloadable: std::sync::Mutex<PoolConfig>,
}

pub struct Shared {
    pub log: Arc<Log>,
}

impl Pool {
    /// The counters a status page should print. A `pm.status_listen` pool
    /// shows its parent.
    pub fn scoreboard(&self) -> Arc<Counters> {
        self.parent_scoreboard
            .lock()
            .ok()
            .and_then(|g| g.clone())
            .unwrap_or_else(|| self.counters.clone())
    }

    pub fn status(&self) -> PoolStatus {
        let c = self.scoreboard();
        PoolStatus {
            accepted: c.accepted.load(Ordering::Relaxed),
            max_listen_queue: c.max_listen_queue.load(Ordering::Relaxed),
            listen_queue: c.listen_queue.load(Ordering::Relaxed),
            max_active: c.max_active.load(Ordering::Relaxed),
            max_children_reached: c.max_children_reached.load(Ordering::Relaxed),
            slow_requests: c.slow_requests.load(Ordering::Relaxed),
            idle: c.idle.load(Ordering::Relaxed),
            active: c.active.load(Ordering::Relaxed),
        }
    }

    pub fn listening_fd(&self) -> i32 {
        self.listener.raw_fd()
    }

    /// Swap in the configuration a `SIGUSR2` reload produced. The listener and
    /// the counters stay: they are the running pool.
    pub fn apply_config(&self, pc: PoolConfig) {
        if let Ok(mut c) = self.reloadable.lock() {
            *c = pc;
        }
    }

    /// The pool's current configuration (a reload's copy once one landed).
    pub fn cfg(&self) -> PoolConfig {
        self.reloadable
            .lock()
            .map(|c| c.clone())
            .unwrap_or_else(|_| self.config.clone())
    }
}

pub struct PoolStatus {
    pub accepted: u64,
    pub max_listen_queue: i64,
    pub listen_queue: i64,
    pub max_active: i64,
    pub max_children_reached: i64,
    pub slow_requests: i64,
    pub idle: i64,
    pub active: i64,
}

#[derive(Default)]
pub struct Counters {
    pub accepted: AtomicU64,
    pub max_listen_queue: AtomicI64,
    pub listen_queue: AtomicI64,
    pub max_active: AtomicI64,
    pub max_children_reached: AtomicI64,
    pub slow_requests: AtomicI64,
    pub idle: AtomicI64,
    pub active: AtomicI64,
    pub shutdown: AtomicBool,
    /// `memory peak`, in KB (the reference reports the child's RSS peak)
    pub rss_peak: AtomicI64,
    request_memory_peak: AtomicI64,
    worker_scores: Mutex<Vec<Weak<Mutex<WorkerScore>>>>,
    /// zlog lines the master is forwarding into the open requests'
    /// `FCGI_STDERR` (the reference's external logger mechanism)
    pub fpm_stderr: std::sync::Mutex<Vec<u8>>,
}

impl Counters {
    /// The pool's worker scoreboard rows (the status page's process table).
    pub fn scores(&self) -> Vec<WorkerScore> {
        let rows = self.worker_scores.lock().unwrap();
        rows.iter()
            .filter_map(std::sync::Weak::upgrade)
            .map(|row| row.lock().unwrap().clone())
            .collect()
    }
}

impl Counters {
    /// This process's resident set size, in KB, from `ps`-free sources: the
    /// reference tracks the children's peak; one process serves every worker
    /// here, so its own peak is the closest observable value.
    pub fn rss_kb(&self) -> i64 {
        let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
        unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut usage) };
        // Linux reports KiB, macOS and the BSDs bytes
        if cfg!(target_os = "linux") {
            usage.ru_maxrss as i64
        } else {
            usage.ru_maxrss as i64 / 1024
        }
    }
}

/// A worker thread's bookkeeping, for the process manager and status page.
pub struct WorkerInfo {
    pub index: usize,
    pub requests: u64,
    pub started: i64,
    pub idle_since: i64,
}

/// `pm` policy: how many workers the pool wants right now.
pub fn desired_workers(cfg: &PoolConfig, idle: i64, active: i64) -> i64 {
    use super::conf::Pm;
    match cfg.pm {
        Some(Pm::Static) => cfg.pm_max_children,
        // the reference's master watches the ondemand listener and forks on
        // connection; here one thread must already be waiting to accept it,
        // and it retires again after `pm.process_idle_timeout`
        Some(Pm::Ondemand) => (idle + active).max(1).min(cfg.pm_max_children),
        Some(Pm::Dynamic) => {
            let mut n = idle + active;
            if idle > cfg.pm_max_spare_servers {
                n -= idle - cfg.pm_max_spare_servers;
            } else if idle < cfg.pm_min_spare_servers {
                n += cfg.pm_min_spare_servers - idle;
            }
            n.clamp(cfg.pm_min_spare_servers, cfg.pm_max_children)
        }
        None => 1,
    }
}
