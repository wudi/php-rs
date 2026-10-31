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
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};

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
                Some(Conn::Tcp(s, peer.ip().to_string()))
            }
            Err(_) => None,
        },
        Listener::Uds(x) => match x.accept() {
            Ok((s, _)) => {
                s.set_nonblocking(false).ok();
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
fn read_request(reader: &mut fcgi::Reader, buf: &mut [u8], conn: &mut Conn) -> Read {
    loop {
        let Some(rec) = next_record(reader, buf, conn) else {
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
                return read_params(reader, buf, conn, req);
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
fn next_record(reader: &mut fcgi::Reader, buf: &mut [u8], conn: &mut Conn) -> Option<fcgi::Record> {
    loop {
        if reader.desynced() {
            return None;
        }
        if let Some(r) = reader.next_record() {
            return Some(r);
        }
        match conn.read(buf) {
            Ok(0) => return None,
            Ok(n) => reader.feed(&buf[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return None,
        }
    }
}

fn read_params(
    reader: &mut fcgi::Reader,
    buf: &mut [u8],
    conn: &mut Conn,
    mut req: FpmRequest,
) -> Read {
    loop {
        let Some(rec) = next_record(reader, buf, conn) else {
            return Read::Close;
        };
        match rec.ty {
            fcgi::PARAMS => {
                if rec.content.is_empty() {
                    return read_stdin(reader, buf, conn, req);
                }
                match fcgi::parse_nvpair(&rec.content) {
                    Ok(kv) => req.params.extend(kv),
                    Err(()) => return Read::Close,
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
) -> Read {
    loop {
        let Some(rec) = next_record(reader, buf, conn) else {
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
pub struct WorkerState {
    pub vm: php_engine::Vm,
    pub reader: fcgi::Reader,
    pub buf: Vec<u8>,
    pub requests: u64,
    /// `-d` from the command line, applied once when the `Vm` is built
    pub ini: Vec<(String, String)>,
}

impl WorkerState {
    pub fn new(ini: Vec<(String, String)>) -> WorkerState {
        WorkerState {
            vm: crate::worker::build_vm(&crate::worker::Job {
                path: String::new(),
                argv: Vec::new(),
                ini: ini.clone(),
            }),
            reader: fcgi::Reader::default(),
            buf: vec![0u8; 65536],
            requests: 0,
            ini,
        }
    }
}

impl Default for WorkerState {
    fn default() -> Self {
        WorkerState::new(Vec::new())
    }
}

/// `fpm_get_status()`'s fields, snapshotted when the request starts.
fn status_fields(pool: &Pool, cfg: &PoolConfig) -> Vec<(String, php_engine::zval::Zval)> {
    use php_engine::zval::{ZStr, Zval};
    let s = pool.status();
    let start = pool.started;
    let mut v: Vec<(String, Zval)> = Vec::new();
    let mut push = |k: &str, x: Zval| v.push((k.to_string(), x));
    push("pool", Zval::Str(ZStr::from(cfg.name.as_str())));
    push(
        "process manager",
        Zval::Str(ZStr::from(cfg.pm.map(|p| p.name()).unwrap_or("static"))),
    );
    // `full` in the reference lists the process table; the worker cannot see
    // the other threads, so it reports the pool-wide `processes` count only
    push("start time", Zval::Long(start));
    push("start since", Zval::Long(super::now() - start));
    push("accepted conn", Zval::Long(s.accepted as i64));
    push("listen queue", Zval::Long(s.listen_queue));
    push("max listen queue", Zval::Long(s.max_listen_queue));
    push(
        "listen queue len",
        Zval::Long(if cfg.listen_backlog < 0 {
            511
        } else {
            cfg.listen_backlog
        }),
    );
    push("idle processes", Zval::Long(s.idle));
    push("active processes", Zval::Long(s.active));
    push("total processes", Zval::Long(s.idle + s.active));
    push("max active processes", Zval::Long(s.max_active));
    push("max children reached", Zval::Long(s.max_children_reached));
    push("slow requests", Zval::Long(s.slow_requests));
    v
}

/// Serve one connection to completion. Returns false when it must be closed.
pub fn serve_connection(pool: &Pool, st: &mut WorkerState, conn: &mut Conn) -> bool {
    let req = match read_request(&mut st.reader, &mut st.buf, conn) {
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
fn handle(pool: &Pool, st: &mut WorkerState, conn: &mut Conn, req: FpmRequest) {
    php_engine::reset_thread_state();
    let started = super::now();
    pool.counters.accepted.fetch_add(1, Ordering::Relaxed);

    let vm = &mut st.vm;
    let cfg = pool.cfg();
    // request startup installs the worker's stdout/stderr pipe (the master
    // reads it and logs what the child wrote)
    let pipe_stderr = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let pipe_external = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let pipe_flush = std::rc::Rc::new(std::cell::Cell::new(false));
    vm.fpm_pipe = Some(php_engine::vm::FpmPipe {
        fd: conn.fd(),
        log_limit: pool.shared.log.limit().max(0) as usize,
        stderr: pipe_stderr.clone(),
        external: pipe_external.clone(),
        flush: pipe_flush.clone(),
    });
    vm.sapi_name = "fpm-fcgi";
    // the SAPI name decides the additional functions, so re-register them
    php_engine::builtins::register(vm);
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
    vm.fpm_status = Some(status_fields(pool, &cfg));
    vm.server_request = Some(request_info(pool, &req));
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

    if let Some(special) = super::specials::handle(pool, &cfg, &req) {
        // `fpm_status_handle_request` sends its headers directly and skips
        // the script, but the request still ends: same bookkeeping, no VM
        let mut resp = Response::new(conn, req.id);
        resp.header_block = special.headers;
        resp.send_headers();
        resp.write(&special.body);
        resp.end();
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
        resolve_script(pool, &cfg, &req)
    };
    let status = match path {
        Script::Special => unreachable!("handled above"),
        Script::Found(p) => vm.run_main_in_request(&p),
        Script::NoInput(p) => {
            pool.shared.log.error(&format!(
                "Unable to open primary script: {} (No such file or directory)",
                p
            ));
            vm.response_code = 404;
            resp.write(b"No input file specified.\n");
            0
        }
        Script::Denied => {
            vm.response_code = 403;
            resp.write(b"Access denied.\n");
            0
        }
        Script::NotFound => {
            vm.response_code = 404;
            resp.write(b"File not found.\n");
            0
        }
    };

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
        resp.write(&body);
    }
    resp.end();

    // What zlog wrote during the request (the child's log lines) also went to
    // the worker's stderr pipe; the master's reader is what logs it.
    let zlog_lines = php_engine::Vm::take_stderr();
    let flush_requested = pipe_flush.get();
    if !zlog_lines.is_empty() {
        // The external logger already forwarded these lines to FCGI_STDERR,
        // and the pipe reader only re-frames what it receives; a CLI build's
        // plain log line has no pipe reader in front of it, so drop it here
        // when the pool does not catch worker output.
        let _ = zlog_lines;
    }
    // `fpm_stdio_flush_child` runs after the script; `fastcgi_finish_request`
    // marks its own flush earlier
    let mut pipe_data = std::mem::take(&mut *pipe_stderr.borrow_mut());
    // The marker only exists on the pipe the master reads, which a pool has
    // only with `catch_workers_output` (fpm_stdio_prepare_pipes)
    if cfg.catch_workers_output && (vm.sapi_finished || flush_requested) {
        pipe_data.extend_from_slice(b"\0fscf\0");
    }
    // the master turns the pipe bytes into log lines (or drops them)
    if !pipe_data.is_empty() {
        if cfg.catch_workers_output {
            super::worker_log::emit(pool, &cfg, false, &pipe_data, true);
        } else {
            std::io::stderr().write_all(&pipe_data).ok();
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
    let took = super::now() - started;
    write_access_log(pool, &cfg, &req, vm.response_code, took);
    finish_request(pool, &cfg, &req, vm.response_code, started);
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
                // `Status:%s` when the line is an HTTP/ status line
                if line.len() > 5
                    && line[..5].eq_ignore_ascii_case(b"HTTP/")
                    && let Some(sp) = line.iter().position(|&c| c == b' ')
                {
                    let mut l = b"Status:".to_vec();
                    l.extend_from_slice(&line[sp..]);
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
fn request_info(pool: &Pool, req: &FpmRequest) -> ServerRequest {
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
    let fixed = init_request_info(pool, req);
    for (k, v) in &fixed {
        push_server(&mut server, k, v);
    }
    // `sapi_cgi_register_variables` (fpm_main.c:559): PHP_SELF is
    // request_uri + PATH_INFO, and request_uri is the SCRIPT_NAME
    // `init_request_info` settled on (the stripped one when PATH_INFO was
    // split off), not the param the client sent
    let request_uri = fixed
        .iter()
        .rev()
        .find(|(k, _)| k == b"REQUEST_URI")
        .map(|(_, v)| v.clone())
        .or_else(|| {
            fixed
                .iter()
                .rev()
                .find(|(k, _)| k == b"SCRIPT_NAME")
                .map(|(_, v)| v.clone())
        })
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
    let mut php_self = request_uri;
    if cfg_fix_pathinfo(pool) {
        php_self.extend_from_slice(&path_info);
    }
    push_server(&mut server, b"PHP_SELF", &php_self);
    let mut headers = Vec::new();
    let mut original = Vec::new();
    for (k, v) in &req.params {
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
        body: req.body.clone(),
        auth_user,
        auth_password,
        auth_digest,
    }
}

/// `init_request_info`'s rewrites (sapi/fpm/fpm/fpm_main.c:967): the Apache
/// `proxy:fcgi://` prefix and its query string are stripped from
/// SCRIPT_FILENAME, and with `cgi.fix_pathinfo` (the default) a
/// SCRIPT_FILENAME that does not exist is walked back to the first regular
/// file, which becomes SCRIPT_FILENAME while the rest becomes PATH_INFO.
///
/// Returns the params that changed or were added, in the order the reference
/// would have set them; `[[script]]` is the resulting script path.
fn init_request_info(pool: &Pool, req: &FpmRequest) -> Vec<(Vec<u8>, Vec<u8>)> {
    let mut out: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
    let mut set = |k: &[u8], v: &[u8]| out.push((k.to_vec(), v.to_vec()));
    let Some(sf) = req.param(b"SCRIPT_FILENAME") else {
        return out;
    };
    let mut script = String::from_utf8_lossy(sf).into_owned();
    let mut apache = false;
    let mut decoded_for_stat: Option<String> = None;
    for prefix in ["proxy:fcgi://", "proxy:balancer://"] {
        if script.len() >= prefix.len() && script[..prefix.len()].eq_ignore_ascii_case(prefix) {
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
    if apache && !cfg_fcgi_script_path_encoded(pool) {
        script = String::from_utf8_lossy(&php_engine::builtins::string::url_decode(
            script.as_bytes(),
            false,
        ))
        .into_owned();
    } else if apache && cfg_fcgi_script_path_encoded(pool) && script.contains('%') {
        // `fastcgi.script_path_encoded` defaults to 1: the path stays
        // percent-encoded, but the filesystem lookup needs the decoded bytes
        // (PHP's own stream layer decodes the wrapper path; here the stat is
        // done by hand), while SCRIPT_FILENAME keeps what the client sent
        decoded_for_stat = Some(
            String::from_utf8_lossy(&php_engine::builtins::string::url_decode(
                script.as_bytes(),
                false,
            ))
            .into_owned(),
        );
    }
    if !cfg_fix_pathinfo(pool) {
        // `fpm_main.c`'s pre-4.3 branch: the params are used as the server
        // sent them, except PATH_TRANSLATED, which comes from
        // SCRIPT_FILENAME and the PATH_INFO the server sent when it is
        // absent. PHP_SELF is then PATH_INFO or SCRIPT_NAME alone.
        if req.param(b"PATH_TRANSLATED").is_none()
            && let Some(pi) = req.param(b"PATH_INFO")
        {
            let mut t = req
                .param(b"SCRIPT_FILENAME")
                .map(<[u8]>::to_vec)
                .unwrap_or_default();
            t.extend_from_slice(pi);
            set(b"PATH_TRANSLATED", &t);
        }
        // `SG(request_info).request_uri` is PATH_INFO, or SCRIPT_NAME when
        // the server sent none; PHP_SELF is that value alone
        match req.param(b"PATH_INFO") {
            Some(pi) => set(b"REQUEST_URI", pi),
            None => {
                if let Some(sn) = req.param(b"SCRIPT_NAME") {
                    set(b"REQUEST_URI", sn);
                }
            }
        }
        return out;
    }
    let orig_script_filename = script.clone();
    let orig_path_info = req.param(b"PATH_INFO").map(<[u8]>::to_vec);
    let orig_script_name = req.param(b"SCRIPT_NAME").map(<[u8]>::to_vec);
    // is_valid_path / tsrm_realpath: a path with ".." or one that exists is
    // used as is (the existence probe uses the decoded path, the value kept
    // is the client's)
    let (mut script_path, exists) = if valid_path(&script) {
        let probe = decoded_for_stat.as_deref().unwrap_or(&script);
        (script.clone(), std::fs::metadata(probe).is_ok())
    } else {
        (script.clone(), false)
    };
    let walk_path = decoded_for_stat
        .clone()
        .unwrap_or_else(|| script_path.clone());
    let mut path_info: Option<String> = None;
    let mut new_path_info: Option<Vec<u8>> = None;
    if !exists || script_path.ends_with('/') {
        // walk back to the first regular file
        let mut pt = walk_path.clone();
        let mut found = false;
        loop {
            let Some(i) = pt.rfind('/') else { break };
            pt.truncate(i);
            if std::fs::metadata(&pt).map(|m| m.is_file()).unwrap_or(false) {
                let slen = script_path.len() - pt.len();
                if apache {
                    // with the proxy prefix PATH_INFO need not exist, and it
                    // is the part of SCRIPT_FILENAME after the script
                    let raw = script_path[pt.len()..].to_string();
                    let decoded_raw = String::from_utf8_lossy(
                        &php_engine::builtins::string::url_decode(raw.as_bytes(), false),
                    )
                    .into_owned();
                    let pi = decoded_raw.clone();
                    if !pi.is_empty() && orig_path_info.as_deref() != Some(pi.as_bytes()) {
                        let decoded = if cfg_fcgi_script_path_encoded(pool) && raw.contains('%') {
                            decoded_raw.clone().into_bytes()
                        } else {
                            raw.as_bytes().to_vec()
                        };
                        new_path_info = Some(decoded);
                        path_info = Some(pi);
                    }
                } else if let Some(op) = &orig_path_info
                    && op.len() > slen
                {
                    let pi = &op[op.len() - slen..];
                    if orig_path_info.as_deref() != Some(pi) {
                        new_path_info = Some(pi.to_vec());
                        path_info = Some(String::from_utf8_lossy(pi).into_owned());
                    }
                }
                if let Some(pi) = &new_path_info {
                    // ORIG_PATH_INFO, then SCRIPT_NAME trimmed of PATH_INFO
                    if let Some(op) = &orig_path_info {
                        set(b"ORIG_PATH_INFO", op);
                        if let Some(sn) = &orig_script_name {
                            if sn.ends_with(pi.as_slice()) && sn.len() > pi.len() {
                                if orig_script_name.as_deref() != Some(sn.as_slice()) {
                                    set(b"ORIG_SCRIPT_NAME", sn);
                                }
                                let cut = sn.len() - pi.len();
                                set(b"SCRIPT_NAME", &sn[..cut]);
                            } else {
                                set(b"SCRIPT_NAME", sn);
                            }
                        }
                    } else if apache && let Some(sn) = &orig_script_name {
                        // Apache cannot set PATH_INFO; it is inside SCRIPT_NAME
                        if sn.len() > slen && sn.ends_with(pi.as_slice()) {
                            set(b"ORIG_SCRIPT_NAME", sn);
                            set(b"SCRIPT_NAME", &sn[..sn.len() - slen]);
                        }
                    }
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
            return out;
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
    // request_uri is the env_script_name the walk settled on: the path with
    // PATH_INFO stripped when it was split off, otherwise the one the client
    // sent (the redirect_url case is not modelled)
    if !out.iter().any(|(k, _)| k == b"REQUEST_URI") {
        let sn = out
            .iter()
            .rev()
            .find(|(k, _)| k == b"SCRIPT_NAME")
            .map(|(_, v)| v.clone())
            .or_else(|| req.param(b"SCRIPT_NAME").map(<[u8]>::to_vec));
        if let Some(sn) = sn {
            out.push((b"REQUEST_URI".to_vec(), sn));
        }
    }
    out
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
fn cookie_value<'a>(req: &'a FpmRequest) -> Option<&'a [u8]> {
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
fn resolve_script(pool: &Pool, cfg: &PoolConfig, req: &FpmRequest) -> Script {
    let fixed = init_request_info(pool, req);
    let sf = fixed
        .iter()
        .rev()
        .find(|(k, _)| k == b"SCRIPT_FILENAME")
        .map(|(_, v)| String::from_utf8_lossy(v).into_owned())
        .or_else(|| req.param_str(b"SCRIPT_FILENAME"));
    let Some(path) = sf.filter(|s| !s.is_empty()) else {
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
        loop {
            let Some(i) = walk.rfind('/') else { break };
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
    if !allowed.is_empty() && !allowed.iter().any(|e| *e == ext) {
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
pub fn close_worker_pipe(pool: &Pool, vm: &php_engine::Vm) {
    let Some(pipe) = &vm.fpm_pipe else {
        return;
    };
    let mut data = std::mem::take(&mut *pipe.stderr.borrow_mut());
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
    let fmt = cfg
        .access_format
        .clone()
        .unwrap_or_else(|| "%R - %u %t \"%m %r\" %s".to_string());
    let line = super::access::format(&fmt, req, code, took);
    let _ = pool;
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(path)
    {
        let _ = f.write_all(line.as_bytes());
        let _ = f.write_all(b"\n");
    }
}

/// The shared state one pool's workers need.
pub struct Pool {
    pub config: PoolConfig,
    pub shared: Arc<Shared>,
    pub counters: Arc<Counters>,
    pub started: i64,
    pub listener: Arc<Listener>,
    /// the configuration a `SIGUSR2` reload swapped in; consulted per request
    pub reloadable: std::sync::Mutex<PoolConfig>,
}

pub struct Shared {
    pub log: Arc<Log>,
}

impl Pool {
    pub fn status(&self) -> PoolStatus {
        PoolStatus {
            accepted: self.counters.accepted.load(Ordering::Relaxed),
            max_listen_queue: self.counters.max_listen_queue.load(Ordering::Relaxed),
            listen_queue: self.counters.listen_queue.load(Ordering::Relaxed),
            max_active: self.counters.max_active.load(Ordering::Relaxed),
            max_children_reached: self.counters.max_children_reached.load(Ordering::Relaxed),
            slow_requests: self.counters.slow_requests.load(Ordering::Relaxed),
            idle: self.counters.idle.load(Ordering::Relaxed),
            active: self.counters.active.load(Ordering::Relaxed),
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
    /// zlog lines the master is forwarding into the open requests'
    /// `FCGI_STDERR` (the reference's external logger mechanism)
    pub fpm_stderr: std::sync::Mutex<Vec<u8>>,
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
