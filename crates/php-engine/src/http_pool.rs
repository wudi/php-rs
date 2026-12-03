//! Native structured-concurrency async HTTP/1.1 client pool (`phprs_http_*`).
//!
//! Reuses `php-engine`'s shared multi-threaded Tokio runtime ([`crate::net::runtime`])
//! to execute single or fanned-out concurrent HTTP/HTTPS requests with a
//! process-wide Keep-Alive connection pool shared across all PHP worker threads.
//!
//! # Key Properties
//! - **Structured Concurrency**: `phprs_http_multi(array $requests, array $options = [])`
//!   fans out N requests concurrently on Tokio tasks bounded by a semaphore
//!   (`max_concurrency`), enforces per-request timeouts independently (never
//!   aborting siblings when one upstream fails), and awaits all tasks before
//!   returning an array with the exact original PHP keys.
//! - **Cross-Worker Keep-Alive Pool**: Idle HTTP/1.1 (and HTTPS when built with
//!   `native-openssl`) sockets are pooled LIFO per `(host, port, tls)` with
//!   automatic stale-socket detection & one-shot retry on fresh connection.
//! - **Sandbox & Parity**: Every outbound URL host is verified through
//!   [`crate::sandbox::check_net`] on the PHP thread before dispatching to Tokio.
//!   Functions are lazily resolved in `Vm::find_function` *only* when
//!   `vm.http_pool.is_some()`, preserving 100% `php -n` differential parity.
//! - **Memory Accounting**: Pool and Tokio allocations run inside
//!   `crate::mem::pause()`; returned PHP response arrays are built outside
//!   `mem::pause()` so request heap accounting remains symmetric.

#![forbid(unsafe_code)]

use std::collections::{HashMap, VecDeque};
use std::io;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::Semaphore;

use crate::array::{Key, ZArray};
use crate::constexpr::CExpr;
use crate::func::{BuiltinFn, Func, FuncBody, FuncRef, ParamInfo, acc};
use crate::types::{TypeDecl, mask};
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

const DEFAULT_MAX_IDLE_PER_HOST: usize = 32;
const DEFAULT_MAX_IDLE_TOTAL: usize = 256;
const DEFAULT_IDLE_TIMEOUT_SECS: u64 = 30;
const DEFAULT_TIMEOUT_MS: u64 = 10_000;
const DEFAULT_MAX_CONCURRENCY: usize = 64;
const DEFAULT_MAX_RESPONSE_BYTES: usize = 16 * 1024 * 1024;
const MAX_HEADER_BYTES: usize = 64 * 1024;

/// Configuration bounds for [`HttpPool`].
#[derive(Clone, Copy, Debug)]
pub struct HttpPoolConfig {
    pub max_idle_per_host: usize,
    pub max_idle_total: usize,
    pub idle_timeout: Duration,
    pub default_timeout_ms: u64,
    pub default_max_concurrency: usize,
    pub max_response_bytes: usize,
}

impl Default for HttpPoolConfig {
    fn default() -> Self {
        Self {
            max_idle_per_host: DEFAULT_MAX_IDLE_PER_HOST,
            max_idle_total: DEFAULT_MAX_IDLE_TOTAL,
            idle_timeout: Duration::from_secs(DEFAULT_IDLE_TIMEOUT_SECS),
            default_timeout_ms: DEFAULT_TIMEOUT_MS,
            default_max_concurrency: DEFAULT_MAX_CONCURRENCY,
            max_response_bytes: DEFAULT_MAX_RESPONSE_BYTES,
        }
    }
}

/// Snapshot of runtime metrics for [`HttpPool`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HttpPoolStats {
    pub requests: u64,
    pub reused: u64,
    pub new_conns: u64,
    pub errors: u64,
    pub timeouts: u64,
    pub idle_conns: usize,
    pub hosts: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct PoolKey {
    host: String,
    port: u16,
    is_https: bool,
}

#[cfg(feature = "native-openssl")]
#[derive(Debug)]
struct TokioTcpAdapter(TcpStream);

#[cfg(feature = "native-openssl")]
impl io::Read for TokioTcpAdapter {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.try_read(buf)
    }
}

#[cfg(feature = "native-openssl")]
impl io::Write for TokioTcpAdapter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.try_write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

enum ConnStream {
    Plain(TcpStream),
    #[cfg(feature = "native-openssl")]
    Tls(Box<openssl::ssl::SslStream<TokioTcpAdapter>>),
}

impl ConnStream {
    async fn write_all(&mut self, buf: &[u8]) -> io::Result<()> {
        match self {
            ConnStream::Plain(s) => AsyncWriteExt::write_all(s, buf).await,
            #[cfg(feature = "native-openssl")]
            ConnStream::Tls(tls) => {
                let mut buf = buf;
                while !buf.is_empty() {
                    match io::Write::write(tls, buf) {
                        Ok(0) => {
                            return Err(io::Error::new(
                                io::ErrorKind::WriteZero,
                                "TLS connection closed during write",
                            ));
                        }
                        Ok(n) => buf = &buf[n..],
                        Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                            tls.get_ref().0.writable().await?;
                        }
                        Err(e) => return Err(e),
                    }
                }
                Ok(())
            }
        }
    }

    async fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            ConnStream::Plain(s) => AsyncReadExt::read(s, buf).await,
            #[cfg(feature = "native-openssl")]
            ConnStream::Tls(tls) => loop {
                match io::Read::read(tls, buf) {
                    Ok(n) => return Ok(n),
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                        tls.get_ref().0.readable().await?;
                    }
                    Err(e) => return Err(e),
                }
            },
        }
    }

    fn is_probably_alive(&self) -> bool {
        #[cfg(not(feature = "native-openssl"))]
        let ConnStream::Plain(tcp) = self;
        #[cfg(feature = "native-openssl")]
        let tcp = match self {
            ConnStream::Plain(s) => s,
            ConnStream::Tls(tls) => &tls.get_ref().0,
        };
        let mut peek = [0u8; 1];
        matches!(tcp.try_read(&mut peek), Err(e) if e.kind() == io::ErrorKind::WouldBlock)
    }
}

struct IdleConn {
    stream: ConnStream,
    parked_at: Instant,
}

struct PoolInner {
    buckets: HashMap<PoolKey, VecDeque<IdleConn>>,
    total_idle: usize,
}

/// Process-wide Tokio HTTP/1.1 + HTTPS Keep-Alive connection pool.
pub struct HttpPool {
    config: HttpPoolConfig,
    inner: Mutex<PoolInner>,
    requests: AtomicU64,
    reused: AtomicU64,
    new_conns: AtomicU64,
    errors: AtomicU64,
    timeouts: AtomicU64,
    idle_gauge: AtomicUsize,
}

impl Drop for HttpPool {
    fn drop(&mut self) {
        let _paused = crate::mem::pause();
        if let Ok(mut guard) = self.inner.lock() {
            guard.buckets.clear();
            guard.total_idle = 0;
        }
    }
}

impl HttpPool {
    pub fn new(config: HttpPoolConfig) -> Self {
        let _paused = crate::mem::pause();
        Self {
            config,
            inner: Mutex::new(PoolInner {
                buckets: HashMap::new(),
                total_idle: 0,
            }),
            requests: AtomicU64::new(0),
            reused: AtomicU64::new(0),
            new_conns: AtomicU64::new(0),
            errors: AtomicU64::new(0),
            timeouts: AtomicU64::new(0),
            idle_gauge: AtomicUsize::new(0),
        }
    }

    pub fn with_default_config() -> Self {
        Self::new(HttpPoolConfig::default())
    }

    fn pop_idle(&self, key: &PoolKey) -> Option<ConnStream> {
        let _paused = crate::mem::pause();
        let now = Instant::now();
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let inner = &mut *guard;
        let deque = inner.buckets.get_mut(key)?;
        let mut picked = None;
        while let Some(cand) = deque.pop_back() {
            inner.total_idle = inner.total_idle.saturating_sub(1);
            if now.duration_since(cand.parked_at) < self.config.idle_timeout
                && cand.stream.is_probably_alive()
            {
                picked = Some(cand.stream);
                break;
            }
        }
        if deque.is_empty() {
            inner.buckets.remove(key);
        }
        self.idle_gauge.store(inner.total_idle, Ordering::Relaxed);
        picked
    }

    fn put_idle(&self, key: PoolKey, stream: ConnStream) {
        let _paused = crate::mem::pause();
        let now = Instant::now();
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let inner = &mut *guard;
        if inner.total_idle >= self.config.max_idle_total {
            // Evict expired connections first.
            let mut removed = 0usize;
            inner.buckets.retain(|_, dq| {
                let before = dq.len();
                dq.retain(|c| now.duration_since(c.parked_at) < self.config.idle_timeout);
                removed += before - dq.len();
                !dq.is_empty()
            });
            inner.total_idle = inner.total_idle.saturating_sub(removed);
            if inner.total_idle >= self.config.max_idle_total {
                self.idle_gauge.store(inner.total_idle, Ordering::Relaxed);
                return;
            }
        }
        let deque = inner.buckets.entry(key).or_default();
        if deque.len() >= self.config.max_idle_per_host {
            deque.pop_front();
            inner.total_idle = inner.total_idle.saturating_sub(1);
        }
        deque.push_back(IdleConn {
            stream,
            parked_at: now,
        });
        inner.total_idle += 1;
        self.idle_gauge.store(inner.total_idle, Ordering::Relaxed);
    }

    pub fn clear(&self) -> usize {
        let _paused = crate::mem::pause();
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let closed = guard.total_idle;
        guard.buckets.clear();
        guard.total_idle = 0;
        self.idle_gauge.store(0, Ordering::Relaxed);
        closed
    }

    pub fn stats(&self) -> HttpPoolStats {
        let (idle_conns, hosts) = {
            let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            (guard.total_idle, guard.buckets.len())
        };
        HttpPoolStats {
            requests: self.requests.load(Ordering::Relaxed),
            reused: self.reused.load(Ordering::Relaxed),
            new_conns: self.new_conns.load(Ordering::Relaxed),
            errors: self.errors.load(Ordering::Relaxed),
            timeouts: self.timeouts.load(Ordering::Relaxed),
            idle_conns,
            hosts,
        }
    }

    /// Execute one HTTP/1.1 request asynchronously using the pool.
    async fn execute_one(&self, spec: RequestSpec) -> ResponseData {
        let started = Instant::now();
        self.requests.fetch_add(1, Ordering::Relaxed);
        let timeout = Duration::from_millis(spec.timeout_ms.max(1));
        match tokio::time::timeout(timeout, self.execute_one_inner(&spec)).await {
            Ok(Ok(mut resp)) => {
                resp.duration_ms = started.elapsed().as_secs_f64() * 1000.0;
                resp
            }
            Ok(Err(msg)) => {
                self.errors.fetch_add(1, Ordering::Relaxed);
                ResponseData::error(msg, started.elapsed().as_secs_f64() * 1000.0)
            }
            Err(_) => {
                self.errors.fetch_add(1, Ordering::Relaxed);
                self.timeouts.fetch_add(1, Ordering::Relaxed);
                ResponseData::error(
                    format!("request timed out after {}ms", spec.timeout_ms),
                    started.elapsed().as_secs_f64() * 1000.0,
                )
            }
        }
    }

    async fn execute_one_inner(&self, spec: &RequestSpec) -> Result<ResponseData, String> {
        let wire = build_http11_request(spec);
        let key = PoolKey {
            host: spec.host.clone(),
            port: spec.port,
            is_https: spec.is_https,
        };

        // 1. Try a pooled idle Keep-Alive connection first; if stale on write/first read,
        // transparently retry once on a brand-new connection.
        if spec.keep_alive
            && let Some(mut stream) = self.pop_idle(&key)
        {
            match send_and_read(
                &mut stream,
                &wire,
                spec.method == "HEAD",
                self.config.max_response_bytes,
            )
            .await
            {
                Ok((mut resp, can_reuse)) => {
                    self.reused.fetch_add(1, Ordering::Relaxed);
                    resp.reused_conn = true;
                    if spec.keep_alive && can_reuse {
                        self.put_idle(key, stream);
                    }
                    return Ok(resp);
                }
                Err(SendReadErr::Retryable(_)) => {
                    // Pooled socket was closed by peer; fall through to fresh connect.
                }
                Err(SendReadErr::Fatal(e)) => return Err(e),
            }
        }

        // 2. Dial a fresh TCP (and optional TLS) connection.
        let mut stream = connect_stream(&spec.host, spec.port, spec.is_https, spec.verify_peer)
            .await
            .map_err(|e| format!("connect {}:{}: {e}", spec.host, spec.port))?;
        self.new_conns.fetch_add(1, Ordering::Relaxed);

        match send_and_read(
            &mut stream,
            &wire,
            spec.method == "HEAD",
            self.config.max_response_bytes,
        )
        .await
        {
            Ok((resp, can_reuse)) => {
                if spec.keep_alive && can_reuse {
                    self.put_idle(key, stream);
                }
                Ok(resp)
            }
            Err(SendReadErr::Retryable(e) | SendReadErr::Fatal(e)) => Err(e),
        }
    }

    /// Structured-concurrency fan-out: executes all `specs` concurrently on
    /// Tokio bounded by `max_concurrency`, preserving exact index order.
    pub fn run_multi(
        self: &Arc<Self>,
        specs: Vec<RequestSpec>,
        max_concurrency: usize,
    ) -> Vec<ResponseData> {
        let _paused = crate::mem::pause();
        if specs.is_empty() {
            return Vec::new();
        }
        if specs.len() == 1 {
            let spec = specs.into_iter().next().unwrap();
            let pool = self.clone();
            return vec![crate::net::block_on(
                async move { pool.execute_one(spec).await },
            )];
        }
        let pool = self.clone();
        let limit = max_concurrency.clamp(1, 512);
        crate::net::block_on(async move {
            let sem = Arc::new(Semaphore::new(limit));
            let mut handles = Vec::with_capacity(specs.len());
            for spec in specs {
                let permit_sem = sem.clone();
                let p = pool.clone();
                handles.push(tokio::spawn(async move {
                    let _permit = permit_sem.acquire_owned().await.ok();
                    p.execute_one(spec).await
                }));
            }
            let mut out = Vec::with_capacity(handles.len());
            for h in handles {
                match h.await {
                    Ok(resp) => out.push(resp),
                    Err(e) => out.push(ResponseData::error(format!("task failed: {e}"), 0.0)),
                }
            }
            out
        })
    }
}

#[derive(Clone, Debug)]
pub struct RequestSpec {
    pub method: String,
    pub host: String,
    pub port: u16,
    pub is_https: bool,
    pub target: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    pub timeout_ms: u64,
    pub keep_alive: bool,
    pub verify_peer: bool,
}

#[derive(Debug)]
pub struct ResponseData {
    pub ok: bool,
    pub status: i64,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    pub error: Option<String>,
    pub reused_conn: bool,
    pub duration_ms: f64,
}

impl ResponseData {
    fn error(msg: String, duration_ms: f64) -> Self {
        Self {
            ok: false,
            status: 0,
            headers: Vec::new(),
            body: Vec::new(),
            error: Some(msg),
            reused_conn: false,
            duration_ms,
        }
    }

    fn to_zval(&self) -> Zval {
        let mut a = ZArray::with_capacity(7);
        a.set(Key::from("ok"), Zval::Bool(self.ok));
        a.set(Key::from("status"), Zval::Long(self.status));
        let mut hdrs = ZArray::with_capacity(self.headers.len());
        for (k, v) in &self.headers {
            hdrs.set(Key::from_bytes(k.as_bytes()), Zval::str(v.as_str()));
        }
        a.set(Key::from("headers"), Zval::arr(hdrs));
        a.set(Key::from("body"), Zval::Str(ZStr::from_slice(&self.body)));
        a.set(
            Key::from("error"),
            match &self.error {
                Some(e) => Zval::str(e.as_str()),
                None => Zval::Null,
            },
        );
        a.set(Key::from("reused_conn"), Zval::Bool(self.reused_conn));
        a.set(Key::from("duration_ms"), Zval::Double(self.duration_ms));
        Zval::arr(a)
    }
}

enum SendReadErr {
    Retryable(String),
    Fatal(String),
}

async fn connect_stream(
    host: &str,
    port: u16,
    is_https: bool,
    verify_peer: bool,
) -> Result<ConnStream, String> {
    let tcp = TcpStream::connect((host, port))
        .await
        .map_err(|e| e.to_string())?;
    let _ = tcp.set_nodelay(true);
    if !is_https {
        return Ok(ConnStream::Plain(tcp));
    }
    #[cfg(feature = "native-openssl")]
    {
        use openssl::ssl::{HandshakeError, SslConnector, SslMethod, SslVerifyMode};
        let mut builder = SslConnector::builder(SslMethod::tls()).map_err(|e| e.to_string())?;
        if !verify_peer {
            builder.set_verify(SslVerifyMode::NONE);
        }
        let connector = builder.build();
        let mut res = connector.connect(host, TokioTcpAdapter(tcp));
        loop {
            match res {
                Ok(tls) => return Ok(ConnStream::Tls(Box::new(tls))),
                Err(HandshakeError::WouldBlock(mid)) => {
                    mid.get_ref()
                        .0
                        .readable()
                        .await
                        .map_err(|e| e.to_string())?;
                    res = mid.handshake();
                }
                Err(e) => return Err(format!("TLS handshake failed: {e}")),
            }
        }
    }
    #[cfg(not(feature = "native-openssl"))]
    {
        let _ = verify_peer;
        Err("HTTPS requires php-engine built with native-openssl".to_string())
    }
}

fn build_http11_request(spec: &RequestSpec) -> Vec<u8> {
    use std::fmt::Write as _;
    let mut head = String::with_capacity(256 + spec.headers.len() * 32);
    let _ = write!(head, "{} {} HTTP/1.1\r\n", spec.method, spec.target);
    let mut has_host = false;
    let mut has_ua = false;
    let mut has_conn = false;
    let mut has_cl = false;
    for (k, v) in &spec.headers {
        if k.eq_ignore_ascii_case("host") {
            has_host = true;
        } else if k.eq_ignore_ascii_case("user-agent") {
            has_ua = true;
        } else if k.eq_ignore_ascii_case("connection") {
            has_conn = true;
        } else if k.eq_ignore_ascii_case("content-length") {
            has_cl = true;
        }
        let _ = write!(head, "{k}: {v}\r\n");
    }
    if !has_host {
        let default_port = if spec.is_https { 443 } else { 80 };
        let host_fmt = if spec.host.contains(':') {
            format!("[{}]", spec.host)
        } else {
            spec.host.clone()
        };
        if spec.port == default_port {
            let _ = write!(head, "Host: {host_fmt}\r\n");
        } else {
            let _ = write!(head, "Host: {host_fmt}:{}\r\n", spec.port);
        }
    }
    if !has_ua {
        let _ = write!(
            head,
            "User-Agent: php-rs/{}\r\n",
            crate::builtins::constants::PHP_VERSION
        );
    }
    if !has_conn {
        let _ = write!(
            head,
            "Connection: {}\r\n",
            if spec.keep_alive {
                "keep-alive"
            } else {
                "close"
            }
        );
    }
    if !has_cl
        && (!spec.body.is_empty() || matches!(spec.method.as_str(), "POST" | "PUT" | "PATCH"))
    {
        let _ = write!(head, "Content-Length: {}\r\n", spec.body.len());
    }
    head.push_str("\r\n");
    let mut out = head.into_bytes();
    out.extend_from_slice(&spec.body);
    out
}

async fn send_and_read(
    stream: &mut ConnStream,
    wire: &[u8],
    is_head: bool,
    max_body: usize,
) -> Result<(ResponseData, bool), SendReadErr> {
    if let Err(e) = stream.write_all(wire).await {
        return Err(SendReadErr::Retryable(format!("write failed: {e}")));
    }

    let mut buf = Vec::with_capacity(4096);
    let mut tmp = [0u8; 8192];
    let (head_end, body_start) = loop {
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break (pos, pos + 4);
        }
        if buf.len() > MAX_HEADER_BYTES {
            return Err(SendReadErr::Fatal(
                "response headers exceeded 64 KiB limit".to_string(),
            ));
        }
        match stream.read(&mut tmp).await {
            Ok(0) => {
                if buf.is_empty() {
                    return Err(SendReadErr::Retryable(
                        "peer closed idle connection".to_string(),
                    ));
                }
                return Err(SendReadErr::Fatal(
                    "unexpected EOF while reading response headers".to_string(),
                ));
            }
            Ok(n) => buf.extend_from_slice(&tmp[..n]),
            Err(e) => {
                if buf.is_empty() {
                    return Err(SendReadErr::Retryable(format!("read failed: {e}")));
                }
                return Err(SendReadErr::Fatal(format!("read failed: {e}")));
            }
        }
    };

    let head_str = String::from_utf8_lossy(&buf[..head_end]);
    let mut lines = head_str.split("\r\n");
    let Some(status_line) = lines.next() else {
        return Err(SendReadErr::Fatal("empty HTTP status line".to_string()));
    };
    let mut parts = status_line.split_whitespace();
    let proto = parts.next().unwrap_or("");
    let status: i64 = parts
        .next()
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| SendReadErr::Fatal(format!("invalid HTTP status line: {status_line}")))?;

    let is_http11 = proto.eq_ignore_ascii_case("HTTP/1.1");
    let mut headers: Vec<(String, String)> = Vec::new();
    let mut content_length: Option<usize> = None;
    let mut chunked = false;
    let mut conn_close = !is_http11;
    let mut conn_keep_alive = false;

    for line in lines {
        if line.is_empty() {
            continue;
        }
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim().to_string();
            if key == "content-length" {
                if let Ok(cl) = val.parse::<usize>() {
                    content_length = Some(cl);
                }
            } else if key == "transfer-encoding" && val.to_ascii_lowercase().contains("chunked") {
                chunked = true;
            } else if key == "connection" {
                let lc = val.to_ascii_lowercase();
                if lc.split(',').any(|t| t.trim() == "close") {
                    conn_close = true;
                }
                if lc.split(',').any(|t| t.trim() == "keep-alive") {
                    conn_keep_alive = true;
                }
            }
            headers.push((key, val));
        }
    }

    let no_body = is_head || (100..200).contains(&status) || status == 204 || status == 304;
    let (body, can_reuse) = if no_body {
        (Vec::new(), !conn_close || conn_keep_alive)
    } else if chunked {
        let mut raw = buf[body_start..].to_vec();
        let decoded = read_chunked_body(stream, &mut raw, max_body).await?;
        (decoded, !conn_close || conn_keep_alive)
    } else if let Some(cl) = content_length {
        if cl > max_body {
            return Err(SendReadErr::Fatal(format!(
                "response body ({cl} bytes) exceeds limit ({max_body})"
            )));
        }
        let mut body = Vec::with_capacity(cl);
        let avail = &buf[body_start..];
        let take = avail.len().min(cl);
        body.extend_from_slice(&avail[..take]);
        while body.len() < cl {
            let need = (cl - body.len()).min(tmp.len());
            match stream.read(&mut tmp[..need]).await {
                Ok(0) => {
                    return Err(SendReadErr::Fatal(
                        "unexpected EOF while reading response body".to_string(),
                    ));
                }
                Ok(n) => body.extend_from_slice(&tmp[..n]),
                Err(e) => return Err(SendReadErr::Fatal(format!("body read failed: {e}"))),
            }
        }
        (body, !conn_close || conn_keep_alive)
    } else {
        // Close-delimited body: read until EOF (cannot reuse connection).
        let mut body = buf[body_start..].to_vec();
        loop {
            match stream.read(&mut tmp).await {
                Ok(0) => break,
                Ok(n) => {
                    if body.len().saturating_add(n) > max_body {
                        return Err(SendReadErr::Fatal(format!(
                            "response body exceeds limit ({max_body})"
                        )));
                    }
                    body.extend_from_slice(&tmp[..n]);
                }
                Err(e) => return Err(SendReadErr::Fatal(format!("body read failed: {e}"))),
            }
        }
        (body, false)
    };

    Ok((
        ResponseData {
            ok: true,
            status,
            headers,
            body,
            error: None,
            reused_conn: false,
            duration_ms: 0.0,
        },
        can_reuse,
    ))
}

async fn read_chunked_body(
    stream: &mut ConnStream,
    buf: &mut Vec<u8>,
    max_body: usize,
) -> Result<Vec<u8>, SendReadErr> {
    let mut out = Vec::new();
    let mut tmp = [0u8; 8192];
    let mut pos = 0usize;

    loop {
        // Read chunk-size line terminated by `\r\n`.
        let eol = loop {
            if let Some(rel) = buf[pos..].windows(2).position(|w| w == b"\r\n") {
                break pos + rel;
            }
            match stream.read(&mut tmp).await {
                Ok(0) => {
                    return Err(SendReadErr::Fatal(
                        "unexpected EOF in chunked response".to_string(),
                    ));
                }
                Ok(n) => buf.extend_from_slice(&tmp[..n]),
                Err(e) => return Err(SendReadErr::Fatal(format!("chunked read failed: {e}"))),
            }
        };
        let size_line = &buf[pos..eol];
        let hex = match size_line.iter().position(|&b| b == b';') {
            Some(p) => &size_line[..p],
            None => size_line,
        };
        let size_str = std::str::from_utf8(hex)
            .map_err(|_| SendReadErr::Fatal("invalid chunk size encoding".to_string()))?;
        let size = usize::from_str_radix(size_str.trim(), 16)
            .map_err(|_| SendReadErr::Fatal(format!("invalid chunk size: '{size_str}'")))?;
        pos = eol + 2;

        if size == 0 {
            // Drain terminating `\r\n` (or trailers + `\r\n\r\n`).
            loop {
                if buf[pos..].starts_with(b"\r\n")
                    || buf[pos..].windows(4).any(|w| w == b"\r\n\r\n")
                {
                    return Ok(out);
                }
                match stream.read(&mut tmp).await {
                    Ok(0) => return Ok(out),
                    Ok(n) => buf.extend_from_slice(&tmp[..n]),
                    Err(e) => {
                        return Err(SendReadErr::Fatal(format!(
                            "chunked trailer read failed: {e}"
                        )));
                    }
                }
            }
        }

        if out.len().saturating_add(size) > max_body {
            return Err(SendReadErr::Fatal(format!(
                "chunked response body exceeds limit ({max_body})"
            )));
        }
        while buf.len() < pos + size + 2 {
            match stream.read(&mut tmp).await {
                Ok(0) => {
                    return Err(SendReadErr::Fatal(
                        "unexpected EOF inside chunk data".to_string(),
                    ));
                }
                Ok(n) => buf.extend_from_slice(&tmp[..n]),
                Err(e) => return Err(SendReadErr::Fatal(format!("chunked read failed: {e}"))),
            }
        }
        out.extend_from_slice(&buf[pos..pos + size]);
        pos += size + 2;

        // Compact consumed prefix occasionally so large chunked streams stay bounded.
        if pos > 32 * 1024 {
            buf.drain(..pos);
            pos = 0;
        }
    }
}

fn parse_http_url(url: &str) -> Result<(bool, String, u16, String), String> {
    let (is_https, rest) = if let Some(r) = url.strip_prefix("http://") {
        (false, r)
    } else if let Some(r) = url.strip_prefix("https://") {
        (true, r)
    } else {
        return Err(format!(
            "unsupported URL scheme (expected http:// or https://): '{url}'"
        ));
    };
    let (authority, target) = match rest.find(['/', '?']) {
        Some(i) if rest.as_bytes()[i] == b'/' => (&rest[..i], rest[i..].to_string()),
        Some(i) => (&rest[..i], format!("/{}", &rest[i..])),
        None => (rest, "/".to_string()),
    };
    // Strip fragment `#...` from wire target.
    let target = match target.find('#') {
        Some(i) => target[..i].to_string(),
        None => target,
    };
    let authority = match authority.rfind('@') {
        Some(i) => &authority[i + 1..],
        None => authority,
    };
    if authority.is_empty() {
        return Err(format!("missing host in URL: '{url}'"));
    }
    let default_port = if is_https { 443 } else { 80 };
    let (host, port) = if let Some(after_open) = authority.strip_prefix('[') {
        let Some(close) = after_open.find(']') else {
            return Err(format!("unclosed IPv6 host in URL: '{url}'"));
        };
        let host = after_open[..close].to_string();
        let rem = &after_open[close + 1..];
        let port = if let Some(pstr) = rem.strip_prefix(':') {
            pstr.parse::<u16>()
                .map_err(|_| format!("invalid port in URL: '{url}'"))?
        } else if rem.is_empty() {
            default_port
        } else {
            return Err(format!("invalid authority in URL: '{url}'"));
        };
        (host, port)
    } else if let Some((h, pstr)) = authority.rsplit_once(':') {
        let port = pstr
            .parse::<u16>()
            .map_err(|_| format!("invalid port in URL: '{url}'"))?;
        (h.to_string(), port)
    } else {
        (authority.to_string(), default_port)
    };
    if host.is_empty() {
        return Err(format!("empty host in URL: '{url}'"));
    }
    Ok((is_https, host, port, target))
}

// ============================================================================
// PHP Builtin Surface (`phprs_http_*`)
// ============================================================================

/// Fast O(1) check used by `CompileEnv::function_exists` / `function_is_builtin`.
pub fn is_http_pool_fn(lcname: &[u8]) -> bool {
    matches!(
        lcname,
        b"phprs_http_request"
            | b"phprs_http_multi"
            | b"phprs_http_pool_stats"
            | b"phprs_http_pool_clear"
    )
}

fn param_req(name: &str, ty: Option<TypeDecl>) -> ParamInfo {
    let mut p = ParamInfo::new(name);
    p.ty = ty;
    p
}

fn param_opt(name: &str, ty: Option<TypeDecl>, default: CExpr, text: &str) -> ParamInfo {
    let mut p = ParamInfo::new(name);
    p.ty = ty;
    p.default = Some(default);
    p.default_text = Some(text.to_string());
    p
}

fn build_func(
    name: &'static [u8],
    params: Vec<ParamInfo>,
    required: u32,
    ret_type: Option<TypeDecl>,
    handler: BuiltinFn,
) -> FuncRef {
    let flags = acc::USER_ARG_INFO
        | if ret_type.is_some() {
            acc::HAS_RETURN_TYPE
        } else {
            0
        };
    FuncRef::new(Func {
        name: ZStr::from_slice(name),
        scope: None,
        flags,
        params,
        required,
        ret_type,
        body: FuncBody::Builtin(handler),
        attrs: Vec::new(),
        doc: None,
        line_start: 0,
        line_end: 0,
        trait_scope: None,
        hook: None,
        statics: Default::default(),
    })
}

/// Materialize a `phprs_http_*` `Func` with full parameter names, types, and defaults.
pub fn make_http_pool_func(lcname: &[u8]) -> Option<FuncRef> {
    let str_t = Some(TypeDecl::simple(mask::STRING));
    let arr_t = Some(TypeDecl::simple(mask::ARRAY));
    let int_t = Some(TypeDecl::simple(mask::LONG));

    match lcname {
        b"phprs_http_request" => Some(build_func(
            b"phprs_http_request",
            vec![
                param_req("url", str_t),
                param_opt("options", arr_t.clone(), CExpr::Array(Vec::new(), 0), "[]"),
            ],
            1,
            arr_t,
            fn_http_request,
        )),
        b"phprs_http_multi" => Some(build_func(
            b"phprs_http_multi",
            vec![
                param_req("requests", arr_t.clone()),
                param_opt("options", arr_t.clone(), CExpr::Array(Vec::new(), 0), "[]"),
            ],
            1,
            arr_t,
            fn_http_multi,
        )),
        b"phprs_http_pool_stats" => Some(build_func(
            b"phprs_http_pool_stats",
            vec![],
            0,
            arr_t,
            fn_http_pool_stats,
        )),
        b"phprs_http_pool_clear" => Some(build_func(
            b"phprs_http_pool_clear",
            vec![],
            0,
            int_t,
            fn_http_pool_clear,
        )),
        _ => None,
    }
}

fn require_pool(vm: &mut Vm) -> Option<Arc<HttpPool>> {
    match &vm.http_pool {
        Some(p) => Some(p.clone()),
        None => {
            vm.throw_error(
                "RuntimeException",
                "Async HTTP client pool is not enabled for this VM",
            );
            None
        }
    }
}

fn parse_request_spec(
    vm: &mut Vm,
    url: &str,
    opts: Option<&ZArray>,
    default_timeout_ms: u64,
) -> Result<RequestSpec, String> {
    let (is_https, host, port, target) = parse_http_url(url)?;
    let mut method = "GET".to_string();
    let mut headers: Vec<(String, String)> = Vec::new();
    let mut body: Vec<u8> = Vec::new();
    let mut timeout_ms = default_timeout_ms;
    let mut keep_alive = true;
    let mut verify_peer = true;

    if let Some(arr) = opts {
        if let Some(m) = arr.get_str(b"method") {
            let s = String::from_utf8_lossy(&vm.zval_to_bytes_silent(&m.deref()))
                .trim()
                .to_ascii_uppercase();
            if !s.is_empty() {
                method = s;
            }
        }
        if let Some(b) = arr.get_str(b"body") {
            body = vm.zval_to_bytes_silent(&b.deref());
        }
        if let Some(t) = arr.get_str(b"timeout_ms") {
            let v = crate::vm::ops::to_long(&t.deref());
            if v <= 0 {
                return Err("timeout_ms must be greater than 0".to_string());
            }
            timeout_ms = v as u64;
        }
        if let Some(ka) = arr.get_str(b"keep_alive") {
            keep_alive = crate::vm::ops::truthy(&ka.deref());
        }
        if let Some(vp) = arr.get_str(b"verify_peer") {
            verify_peer = crate::vm::ops::truthy(&vp.deref());
        }
        if let Some(h) = arr.get_str(b"headers")
            && let Zval::Arr(harr) = h.deref()
        {
            for (k, v) in harr.iter() {
                let val_bytes = vm.zval_to_bytes_silent(&v.deref());
                let val_str = String::from_utf8_lossy(&val_bytes).into_owned();
                match &*k {
                    Key::Str(ks) => {
                        headers.push((ks.to_string_lossy(), val_str));
                    }
                    Key::Int(_) => {
                        if let Some((hk, hv)) = val_str.split_once(':') {
                            headers.push((hk.trim().to_string(), hv.trim().to_string()));
                        }
                    }
                }
            }
        }
    }

    Ok(RequestSpec {
        method,
        host,
        port,
        is_https,
        target,
        headers,
        body,
        timeout_ms,
        keep_alive,
        verify_peer,
    })
}

fn fn_http_request(vm: &mut Vm, args: &mut crate::args::Arguments) -> Zval {
    let Some(pool) = require_pool(vm) else {
        return Zval::new_arr();
    };
    let url_bytes = vm.zval_to_bytes_silent(&crate::builtins::arg(args, 0));
    let url = String::from_utf8_lossy(&url_bytes).into_owned();
    let opts_arr = match args.get(1).map(|v| v.deref()) {
        Some(Zval::Arr(rc)) => Some(rc),
        _ => None,
    };
    let spec = match parse_request_spec(
        vm,
        &url,
        opts_arr.as_deref(),
        pool.config.default_timeout_ms,
    ) {
        Ok(s) => s,
        Err(msg) => {
            vm.arg_value_error(1, &msg);
            return Zval::new_arr();
        }
    };
    if !crate::sandbox::check_net(vm, spec.host.as_bytes()) {
        return Zval::new_arr();
    }
    let mut res = pool.run_multi(vec![spec], 1);
    let data = res.pop().unwrap();
    let zv = data.to_zval();
    {
        let _paused = crate::mem::pause();
        drop(data);
    }
    zv
}

fn fn_http_multi(vm: &mut Vm, args: &mut crate::args::Arguments) -> Zval {
    let Some(pool) = require_pool(vm) else {
        return Zval::new_arr();
    };
    let Zval::Arr(reqs_arr) = crate::builtins::arg(args, 0) else {
        vm.arg_type_error(1, "must be of type array");
        return Zval::new_arr();
    };
    let mut default_timeout_ms = pool.config.default_timeout_ms;
    let mut max_concurrency = pool.config.default_max_concurrency;
    if let Some(Zval::Arr(opts)) = args.get(1).map(|v| v.deref()) {
        if let Some(t) = opts.get_str(b"timeout_ms") {
            let v = crate::vm::ops::to_long(&t.deref());
            if v <= 0 {
                vm.arg_value_error(2, "timeout_ms must be greater than 0");
                return Zval::new_arr();
            }
            default_timeout_ms = v as u64;
        }
        if let Some(mc) = opts.get_str(b"max_concurrency") {
            let v = crate::vm::ops::to_long(&mc.deref());
            if v <= 0 {
                vm.arg_value_error(2, "max_concurrency must be greater than 0");
                return Zval::new_arr();
            }
            max_concurrency = (v as usize).min(512);
        }
    }

    let mut keys: Vec<Key> = Vec::with_capacity(reqs_arr.len());
    let mut specs: Vec<RequestSpec> = Vec::with_capacity(reqs_arr.len());
    for (k, v) in reqs_arr.iter() {
        let dv = v.deref();
        let spec = match dv {
            Zval::Str(s) => parse_request_spec(vm, &s.to_string_lossy(), None, default_timeout_ms),
            Zval::Arr(spec_arr) => {
                let Some(url_zv) = spec_arr.get_str(b"url") else {
                    vm.arg_value_error(1, "each request array must contain a 'url' key");
                    return Zval::new_arr();
                };
                let url_bytes = vm.zval_to_bytes_silent(&url_zv.deref());
                let url = String::from_utf8_lossy(&url_bytes).into_owned();
                parse_request_spec(vm, &url, Some(&spec_arr), default_timeout_ms)
            }
            _ => {
                vm.arg_value_error(
                    1,
                    "each request entry must be a URL string or options array",
                );
                return Zval::new_arr();
            }
        };
        let spec = match spec {
            Ok(s) => s,
            Err(msg) => {
                vm.arg_value_error(1, &msg);
                return Zval::new_arr();
            }
        };
        // Enforce package capability sandbox on the PHP call stack BEFORE spawning Tokio tasks!
        if !crate::sandbox::check_net(vm, spec.host.as_bytes()) {
            return Zval::new_arr();
        }
        keys.push((*k).clone());
        specs.push(spec);
    }

    let responses = pool.run_multi(specs, max_concurrency);
    let mut out = ZArray::with_capacity(keys.len());
    for (k, resp) in keys.into_iter().zip(responses.iter()) {
        out.set(k, resp.to_zval());
    }
    {
        let _paused = crate::mem::pause();
        drop(responses);
    }
    Zval::arr(out)
}

fn fn_http_pool_stats(vm: &mut Vm, _args: &mut crate::args::Arguments) -> Zval {
    let Some(pool) = require_pool(vm) else {
        return Zval::new_arr();
    };
    let st = pool.stats();
    let mut a = ZArray::with_capacity(7);
    a.set(Key::from("requests"), Zval::Long(st.requests as i64));
    a.set(Key::from("reused"), Zval::Long(st.reused as i64));
    a.set(Key::from("new_conns"), Zval::Long(st.new_conns as i64));
    a.set(Key::from("errors"), Zval::Long(st.errors as i64));
    a.set(Key::from("timeouts"), Zval::Long(st.timeouts as i64));
    a.set(Key::from("idle_conns"), Zval::Long(st.idle_conns as i64));
    a.set(Key::from("hosts"), Zval::Long(st.hosts as i64));
    Zval::arr(a)
}

fn fn_http_pool_clear(vm: &mut Vm, _args: &mut crate::args::Arguments) -> Zval {
    let Some(pool) = require_pool(vm) else {
        return Zval::Long(0);
    };
    Zval::Long(pool.clear() as i64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_parser_handles_http_https_ipv6_and_query() {
        assert_eq!(
            parse_http_url("http://127.0.0.1:8080/api/v1?x=1#frag").unwrap(),
            (
                false,
                "127.0.0.1".to_string(),
                8080,
                "/api/v1?x=1".to_string()
            )
        );
        assert_eq!(
            parse_http_url("https://example.com").unwrap(),
            (true, "example.com".to_string(), 443, "/".to_string())
        );
        assert_eq!(
            parse_http_url("http://[::1]:9000/ping").unwrap(),
            (false, "::1".to_string(), 9000, "/ping".to_string())
        );
        assert!(parse_http_url("ftp://example.com/file").is_err());
    }
}
