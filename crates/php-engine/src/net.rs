//! Tokio-owned networking: the runtime, DNS, and the socket stream ops.
//!
//! # Design
//!
//! `Vm` is single-threaded and `!Send` (it is built on `Rc`).  The concurrency
//! model is **N independent VMs, one per worker thread** — php-fpm's
//! share-nothing shape (php-fpm is multi-process, the ZTS/Apache worker MPM is
//! the multi-thread case; same architecture either way).
//!
//! So the runtime is **not** a field of `Vm`: it lives in a process-wide
//! `OnceLock<Runtime>` ([`runtime()`]) and every worker thread shares it.  It is
//! created lazily on first socket use, so a script that never networks pays
//! nothing — no thread pool, no extra RSS.
//!
//! Every socket builtin is synchronous and runs on a PHP thread (never inside a
//! tokio task), so `Handle::block_on` is legal: tokio's worker threads and
//! PHP's worker threads are disjoint sets.  Never call `block_on` from inside
//! `spawn_blocking` or a tokio task — it panics.
//!
//! Options considered:
//!  (a) one multi-threaded runtime + `block_on` per operation — **chosen**: the
//!      smallest change that routes every network operation through tokio while
//!      keeping every builtin synchronous, and it maps onto the
//!      worker-per-request endgame.
//!  (b) a current-thread runtime with a "drive until done" loop — same visible
//!      behaviour, but every blocking read needs re-entrant polling and an
//!      explicit reactor tick; more code, no gain.
//!  (c) tokio for DNS only plus raw fds — does not give one I/O foundation.
//!
//! Out of scope: a single VM serving several concurrent requests
//! (Swoole/AMPHP).  That needs async or stackful coroutines through the whole
//! interpreter and is a separate, much larger project.
//!
//! # What goes through tokio
//!
//! `tcp://`, `udp://`, `unix://`, `udg://`, the `tls://` family and `ssl://`
//! (on `tokio-rustls`) all use [`NetSocket`] over tokio sockets, and so do the
//! DNS lookups they need.  Two deliberate exceptions:
//!
//! * `gethostbyname`/`gethostbynamel` stay on libc: php-src's
//!   `php_network_getaddresses` uses getaddrinfo, and the observable output
//!   (address order, `gethostbyaddr` PTR shape) is libc's.
//! * `curl` stays on libcurl.  It drives its own event loop and connection
//!   pool; moving it onto tokio means the curl multi API and changes no output.
//!
//! # Blocking semantics
//!
//! The fd is always O_NONBLOCK (tokio requires it); PHP's blocking mode is
//! emulated by polling the same fd before each operation, which is what
//! xp_socket.c does (`MSG_DONTWAIT` + `php_pollfd_for`).  So `fread` blocks,
//! `stream_set_timeout` bounds it, and `stream_set_blocking($h, false)` makes a
//! read return "" instead of parking — the same three outcomes as the C.

use std::io;
use std::net::{IpAddr, SocketAddr};
use std::sync::OnceLock;

use crate::zval::{ZStr, Zval};
use openssl::ssl::ErrorCode;
use openssl::ssl::SslVersion;
use tokio::net::{
    TcpListener, TcpSocket, TcpStream, UdpSocket, UnixDatagram, UnixListener, UnixStream,
};
use tokio::runtime::Runtime;

/// `FG(default_socket_timeout)`: the fallback for a null `$timeout`.
pub const DEFAULT_SOCKET_TIMEOUT: i64 = 60;

/// The shared runtime.  Created on first use; the thread-pool size knob is
/// tokio's `worker_threads`, left at its default (one per core).
pub fn runtime() -> &'static Runtime {
    static RT: OnceLock<Runtime> = OnceLock::new();
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("failed to start the tokio runtime")
    })
}

/// Run `fut` to completion on this thread's runtime, from a PHP thread.
pub fn block_on<F: std::future::Future>(fut: F) -> F::Output {
    // after a fork the child drives its own current-thread runtime, and only
    // `Runtime::block_on` drives that runtime's IO and timer drivers
    // (`Handle::block_on` would not)
    if CHILD_RT.with(|c| c.get().is_some()) {
        return CHILD_RT.with(|c| c.get().unwrap().block_on(fut));
    }
    runtime().handle().block_on(fut)
}

/// The runtime this thread must drive sockets with: the shared one, or the
/// child's own after a `pcntl_fork()`.
fn handle() -> tokio::runtime::Handle {
    if let Some(h) = CHILD_RT.with(|c| c.get().map(|rt| rt.handle().clone())) {
        return h;
    }
    runtime().handle().clone()
}

/// `pcntl_fork()` in the child: only the forking thread survives, so the
/// multi-thread runtime's worker threads are gone (in the child) and a socket
/// driven by them would never wake. The child gets a fresh current-thread
/// runtime of its own.
///
/// The old runtime is *not* dropped: dropping it joins worker threads that do
/// not exist in this process.
///
/// Sockets must additionally be re-adopted on the new runtime; see
/// [`reopen_in_child`].
pub fn after_fork() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("failed to start the tokio runtime after fork");
    CHILD_RT.with(|c| {
        let _ = c.set(rt);
    });
}

thread_local! {
    /// The runtime this thread uses after a fork.
    static CHILD_RT: std::cell::OnceCell<Runtime> = const { std::cell::OnceCell::new() };
}

/// `pcntl_fork()` in the child: a socket inherits the parent's fd but not the
/// tokio registration that woke the parent's reader, so re-adopt it on the
/// child's runtime. TLS streams are left alone (their rustls state cannot be
/// rebuilt from an fd).
pub fn reopen_in_child(sock: &mut Sock) {
    use std::os::unix::io::FromRawFd;
    let fd = sock.fd();
    if fd < 0 {
        return;
    }
    // SAFETY: the fd is live and owned by the old Sock; the old value is
    // forgotten so only the new one closes it.
    unsafe {
        let _g = handle().enter();
        match std::mem::replace(sock, Sock::None) {
            Sock::Tcp(old) => {
                let std = std::net::TcpStream::from_raw_fd(fd);
                std::mem::forget(old);
                if let Ok(t) = TcpStream::from_std(std) {
                    *sock = Sock::Tcp(t);
                }
            }
            Sock::Udp(old) => {
                let std = std::net::UdpSocket::from_raw_fd(fd);
                std::mem::forget(old);
                if let Ok(t) = UdpSocket::from_std(std) {
                    *sock = Sock::Udp(t);
                }
            }
            Sock::Unix(old) => {
                let std = std::os::unix::net::UnixStream::from_raw_fd(fd);
                std::mem::forget(old);
                if let Ok(t) = UnixStream::from_std(std) {
                    *sock = Sock::Unix(t);
                }
            }
            Sock::UnixDgram(old) => {
                let std = std::os::unix::net::UnixDatagram::from_raw_fd(fd);
                std::mem::forget(old);
                if let Ok(t) = UnixDatagram::from_std(std) {
                    *sock = Sock::UnixDgram(t);
                }
            }
            Sock::ListenerTcp(old) => {
                let std = std::net::TcpListener::from_raw_fd(fd);
                std::mem::forget(old);
                if let Ok(t) = TcpListener::from_std(std) {
                    *sock = Sock::ListenerTcp(t);
                }
            }
            Sock::ListenerUnix(old) => {
                let std = std::os::unix::net::UnixListener::from_raw_fd(fd);
                std::mem::forget(old);
                if let Ok(t) = UnixListener::from_std(std) {
                    *sock = Sock::ListenerUnix(t);
                }
            }
            // TLS keeps its rustls session; a plain fd is not enough to
            // rebuild it
            other @ Sock::Tls(_) => *sock = other,
            Sock::None => {}
        }
    }
}

/// `struct timeval` -> Duration. `Duration::new`'s second argument is
/// **nanoseconds**, the timeval's is microseconds.
pub fn dur(secs: i64, usecs: i64) -> std::time::Duration {
    let usecs = usecs.max(0);
    std::time::Duration::new(secs.max(0) as u64, (usecs % 1_000_000) as u32 * 1_000)
        .saturating_add(std::time::Duration::from_micros((usecs / 1_000_000) as u64))
}

/// A short human label for an errno, as `strerror` gives it.
pub fn err_text(code: i32) -> String {
    crate::builtins::streams::os_error_text(code)
}

// ---------------------------------------------------------------------------
// Address parsing (xp_socket.c:parse_ip_address_ex, network.c)
// ---------------------------------------------------------------------------

/// "host:port" or "[v6]:port".  On failure the string is the reference's
/// `Failed to parse ...` text (empty when `get_err` is false).
pub fn parse_host_port(s: &[u8], get_err: bool) -> Result<(Vec<u8>, u16), String> {
    if s.contains(&0) {
        return Err("The hostname must not contain null bytes".into());
    }
    let port = |bytes: &[u8]| {
        let n = crate::builtins::math::strtol_base(bytes, 10);
        u16::try_from(n).map_err(|_| {
            if get_err {
                format!(
                    "Failed to parse port of address \"{}\"",
                    String::from_utf8_lossy(s)
                )
            } else {
                String::new()
            }
        })
    };
    if s.first() == Some(&b'[') && s.len() > 1 {
        match s[1..].iter().position(|&c| c == b']').map(|i| i + 1) {
            Some(p) if s.get(p + 1) == Some(&b':') => {
                return Ok((s[1..p].to_vec(), port(&s[p + 2..])?));
            }
            _ if get_err => {
                return Err(format!(
                    "Failed to parse IPv6 address \"{}\"",
                    String::from_utf8_lossy(s)
                ));
            }
            _ => return Err(String::new()),
        }
    }
    if s.is_empty() {
        return Err(if get_err {
            format!("Failed to parse address \"{}\"", String::from_utf8_lossy(s))
        } else {
            String::new()
        });
    }
    match s[..s.len() - 1].iter().position(|&c| c == b':') {
        Some(c) => Ok((s[..c].to_vec(), port(&s[c + 1..])?)),
        None if get_err => Err(format!(
            "Failed to parse address \"{}\"",
            String::from_utf8_lossy(s)
        )),
        None => Err(String::new()),
    }
}

/// C `atoi`: leading whitespace, optional sign, digits, stop at the first
/// non-digit, truncate to `unsigned short` like the C caller's int->port cast.
pub fn atoi(s: &[u8]) -> u16 {
    let mut i = 0;
    while i < s.len() && s[i].is_ascii_whitespace() {
        i += 1;
    }
    let mut neg = false;
    if i < s.len() && (s[i] == b'+' || s[i] == b'-') {
        neg = s[i] == b'-';
        i += 1;
    }
    let start = i;
    while i < s.len() && s[i].is_ascii_digit() {
        i += 1;
    }
    if start == i {
        return 0;
    }
    let mut v: i64 = 0;
    for &c in &s[start..i] {
        v = v.saturating_mul(10).saturating_add((c - b'0') as i64);
    }
    if neg {
        v = -v
    }
    (v & 0xffff) as u16
}

/// getaddrinfo order for `host:port` (both families, like AF_UNSPEC).
/// `socktype` is libc's SOCK_STREAM/SOCK_DGRAM: it changes the address list
/// for a few hosts, which is visible through `gethostbynamel`-style output.
pub fn resolve_typed(host: &[u8], port: u16, socktype: i32) -> Vec<SocketAddr> {
    // parse_url keeps an IPv6 literal's brackets, and the http/ftp wrappers
    // pass its `host` straight here; the sockaddr wants the bare address.
    let host = host
        .strip_prefix(b"[")
        .and_then(|h| h.strip_suffix(b"]"))
        .unwrap_or(host);
    let name = String::from_utf8_lossy(host);
    if let Ok(ip) = name.parse::<IpAddr>() {
        return vec![SocketAddr::new(ip, port)];
    }
    // std's resolver is getaddrinfo with AF_UNSPEC; the socktype hint only
    // matters for the rare host that has service-specific records.
    let _ = socktype;
    use std::net::ToSocketAddrs;
    match (name.as_ref(), port).to_socket_addrs() {
        Ok(it) => it.collect(),
        Err(_) => Vec::new(),
    }
}

/// getaddrinfo order for `host:port` (both families, like AF_UNSPEC).
pub fn resolve(host: &[u8], port: u16) -> Vec<SocketAddr> {
    resolve_typed(host, port, libc::SOCK_STREAM)
}

/// `php_network_getaddresses`'s error string, verbatim.
pub fn resolve_error(host: &[u8]) -> String {
    let name = String::from_utf8_lossy(host);
    format!(
        "php_network_getaddresses: getaddrinfo for {name} failed: {}",
        gai_strerror(&name)
    )
}

/// Ask libc for the EAI code and its text; Rust's resolver hides both and the
/// reference prints exactly `gai_strerror`'s wording.
fn gai_strerror(host: &str) -> String {
    use std::ffi::{CStr, CString};
    let Ok(c) = CString::new(host) else {
        return "Name or service not known".into();
    };
    let mut hints: libc::addrinfo = unsafe { std::mem::zeroed() };
    hints.ai_family = libc::AF_UNSPEC;
    hints.ai_socktype = libc::SOCK_STREAM;
    let mut res: *mut libc::addrinfo = std::ptr::null_mut();
    let rc = unsafe { libc::getaddrinfo(c.as_ptr(), std::ptr::null(), &hints, &mut res) };
    if !res.is_null() {
        unsafe { libc::freeaddrinfo(res) };
    }
    if rc == 0 {
        return "Name or service not known".into();
    }
    let p = unsafe { libc::gai_strerror(rc) };
    if p.is_null() {
        return "Name or service not known".into();
    }
    unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
}

/// A socket kind, named by the wrapper that created it.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Family {
    Tcp,
    Udp,
    Unix,
    UnixDgram,
}

impl Family {
    /// `stream->ops->label` (xp_socket.c:553+, xp_ssl.c:2648).
    pub fn label(self) -> &'static str {
        match self {
            Family::Tcp => "tcp_socket/ssl",
            Family::Udp => "udp_socket",
            Family::Unix => "unix_socket",
            Family::UnixDgram => "udg_socket",
        }
    }
}

/// The tokio socket behind a stream.
pub enum Sock {
    /// `sock->socket == -1`: the transport was created but never bound or
    /// connected (`stream_socket_server($a, $e, $m, 0)`), so every op fails.
    None,
    Tcp(TcpStream),
    Udp(UdpSocket),
    Unix(UnixStream),
    UnixDgram(UnixDatagram),
    /// a bound socket; `stream_socket_server` only
    ListenerTcp(TcpListener),
    ListenerUnix(UnixListener),
    /// TLS over an already-connected `TcpStream`; the handshake already ran.
    /// The session is OpenSSL's own (the library the reference links), so its
    /// error queue, alerts and session metadata are the reference's.
    Tls(Box<TlsStream>),
}

impl Sock {
    fn fd(&self) -> std::os::unix::io::RawFd {
        use std::os::unix::io::AsRawFd;
        match self {
            Sock::None => -1,
            Sock::Tcp(s) => s.as_raw_fd(),
            Sock::Udp(s) => s.as_raw_fd(),
            Sock::Unix(s) => s.as_raw_fd(),
            Sock::UnixDgram(s) => s.as_raw_fd(),
            Sock::ListenerTcp(s) => s.as_raw_fd(),
            Sock::ListenerUnix(s) => s.as_raw_fd(),
            Sock::Tls(s) => {
                use std::os::unix::io::AsRawFd;
                s.get_ref().as_raw_fd()
            }
        }
    }

    /// `stream->ops->label` (xp_socket.c:553+, xp_ssl.c:2648).
    pub fn label(&self) -> &'static str {
        match self {
            Sock::None => "tcp_socket",
            Sock::Tcp(_) | Sock::ListenerTcp(_) | Sock::Tls(_) => "tcp_socket/ssl",
            Sock::Udp(_) => "udp_socket",
            Sock::Unix(_) | Sock::ListenerUnix(_) => "unix_socket",
            Sock::UnixDgram(_) => "udg_socket",
        }
    }

    pub fn is_listener(&self) -> bool {
        matches!(self, Sock::ListenerTcp(_) | Sock::ListenerUnix(_))
    }
}

/// `PHP_STREAM_OPTION_CHECK_LIVENESS` with a zero timeout (xp_socket.c:342):
/// with `MSG_DONTWAIT` available PHP skips the poll and peeks one byte. A
/// closed peer or a queued socket error means the persistent stream is dead.
pub fn check_liveness(sock: &Sock) -> bool {
    let fd = sock.fd();
    if fd == -1 {
        return false;
    }
    let mut buf = 0u8;
    let ret = unsafe {
        libc::recv(
            fd,
            &mut buf as *mut u8 as *mut libc::c_void,
            1,
            libc::MSG_PEEK | libc::MSG_DONTWAIT,
        )
    };
    if ret == 0 {
        return false;
    }
    if ret < 0 {
        // EWOULDBLOCK is EAGAIN on every Unix target PHP supports
        let err = io::Error::last_os_error().raw_os_error().unwrap_or(0);
        return err == libc::EAGAIN || err == libc::EMSGSIZE;
    }
    true
}

/// `poll(2)` the fd.  `None` timeout waits forever — that is PHP's `tv_sec ==
/// -1`, not "no wait".  Returns whether it became ready.
pub fn poll_ready(
    fd: std::os::unix::io::RawFd,
    write: bool,
    timeout: Option<std::time::Duration>,
) -> io::Result<bool> {
    let mut pfd = libc::pollfd {
        fd,
        events: if write { libc::POLLOUT } else { libc::POLLIN },
        revents: 0,
    };
    let ms = match timeout {
        None => -1,
        Some(d) => d.as_millis().min(i32::MAX as u128) as i32,
    };
    loop {
        let n = unsafe { libc::poll(&mut pfd, 1, ms) };
        if n < 0 {
            let e = io::Error::last_os_error();
            if e.raw_os_error() == Some(libc::EINTR) {
                continue;
            }
            return Err(e);
        }
        return Ok(n > 0);
    }
}

// ---------------------------------------------------------------------------
// Connect / bind / accept
// ---------------------------------------------------------------------------

/// Connect, trying each resolved address, with one deadline across all of them
/// (network.c:php_network_connect_socket_to_host).  Err is (errno, message).
pub fn tcp_connect(
    host: &[u8],
    port: u16,
    timeout: Option<std::time::Duration>,
) -> Result<TcpStream, (i32, String)> {
    let addrs = resolve(host, port);
    if addrs.is_empty() {
        return Err((0, resolve_error(host)));
    }
    let deadline = timeout.map(|t| std::time::Instant::now() + t);
    let mut last = (0, String::new());
    for addr in addrs {
        let left = deadline.map(|d| d.saturating_duration_since(std::time::Instant::now()));
        if left.is_some_and(|r| r.is_zero()) {
            return Err((libc::ETIMEDOUT, err_text(libc::ETIMEDOUT)));
        }
        let res = block_on(async {
            match left {
                Some(r) => tokio::time::timeout(r, TcpStream::connect(addr))
                    .await
                    .unwrap_or_else(|_| Err(io::Error::from_raw_os_error(libc::ETIMEDOUT))),
                None => TcpStream::connect(addr).await,
            }
        });
        match res {
            Ok(s) => return Ok(s),
            Err(e) => {
                let code = e.raw_os_error().unwrap_or(libc::ECONNREFUSED);
                last = (code, err_text(code));
                if code == libc::ETIMEDOUT {
                    return Err(last); // PHP_TIMEOUT_ERROR_VALUE stops the loop
                }
            }
        }
    }
    Err(last)
}

/// `setsockopt(IPPROTO_TCP, TCP_NODELAY, 1)` on a connected socket.
pub fn set_nodelay(s: &Sock) {
    use std::os::unix::io::AsRawFd;
    if let Sock::Tcp(t) = s {
        let one: libc::c_int = 1;
        unsafe {
            libc::setsockopt(
                t.as_raw_fd(),
                libc::IPPROTO_TCP,
                libc::TCP_NODELAY,
                (&one as *const libc::c_int).cast(),
                std::mem::size_of::<libc::c_int>() as libc::socklen_t,
            );
        }
    }
}

/// `STREAM_CLIENT_ASYNC_CONNECT`: a non-blocking `connect` that reports
/// success for EINPROGRESS and lets the later read/write surface the error.
pub fn tcp_connect_async(host: &[u8], port: u16) -> Result<TcpStream, (i32, String)> {
    use std::os::unix::io::FromRawFd;
    let Some(addr) = resolve(host, port).into_iter().next() else {
        return Err((0, resolve_error(host)));
    };
    let sa = sockaddr_of(&addr);
    let fd = unsafe { libc::socket(sa.0 as i32, libc::SOCK_STREAM, libc::IPPROTO_TCP) };
    if fd < 0 {
        let c = io::Error::last_os_error().raw_os_error().unwrap_or(0);
        return Err((c, err_text(c)));
    }
    // the socket must be non-blocking before connect for EINPROGRESS
    unsafe { libc::fcntl(fd, libc::F_SETFL, libc::O_NONBLOCK) };
    let rc = unsafe { libc::connect(fd, sa.1.as_ptr().cast(), sa.2) };
    if rc != 0 {
        let e = io::Error::last_os_error();
        let c = e.raw_os_error().unwrap_or(0);
        if c != libc::EINPROGRESS {
            unsafe { libc::close(fd) };
            return Err((c, err_text(c)));
        }
    }
    let _enter = handle().enter();
    // SAFETY: the fd is a fresh non-blocking TCP socket owned by this call
    let std = unsafe { std::net::TcpStream::from_raw_fd(fd) };
    TcpStream::from_std(std).map_err(|e| {
        let c = e.raw_os_error().unwrap_or(0);
        (c, err_text(c))
    })
}

/// The `(family, sockaddr storage, len)` a libc call wants.
fn sockaddr_of(a: &SocketAddr) -> (u8, [u8; 128], libc::socklen_t) {
    let mut buf = [0u8; 128];
    match a {
        SocketAddr::V4(v4) => {
            let sin = unsafe { &mut *buf.as_mut_ptr().cast::<libc::sockaddr_in>() };
            sin.sin_family = libc::AF_INET as libc::sa_family_t;
            sin.sin_port = v4.port().to_be();
            sin.sin_addr.s_addr = u32::from_ne_bytes(v4.ip().octets());
            (
                libc::AF_INET as u8,
                buf,
                std::mem::size_of::<libc::sockaddr_in>() as _,
            )
        }
        SocketAddr::V6(v6) => {
            let sin = unsafe { &mut *buf.as_mut_ptr().cast::<libc::sockaddr_in6>() };
            sin.sin6_family = libc::AF_INET6 as libc::sa_family_t;
            sin.sin6_port = v6.port().to_be();
            sin.sin6_addr.s6_addr = v6.ip().octets();
            sin.sin6_flowinfo = v6.flowinfo();
            sin.sin6_scope_id = v6.scope_id();
            (
                libc::AF_INET6 as u8,
                buf,
                std::mem::size_of::<libc::sockaddr_in6>() as _,
            )
        }
    }
}

/// Connect a Unix-domain stream socket (xp_socket.c's AF_UNIX branch).
pub fn unix_connect(
    path: &[u8],
    timeout: Option<std::time::Duration>,
) -> Result<UnixStream, (i32, String)> {
    use std::os::unix::ffi::OsStrExt;
    let fut = UnixStream::connect(std::ffi::OsStr::from_bytes(path));
    let res = block_on(async {
        match timeout {
            Some(t) => tokio::time::timeout(t, fut)
                .await
                .unwrap_or_else(|_| Err(io::Error::from_raw_os_error(libc::ETIMEDOUT))),
            None => fut.await,
        }
    });
    res.map_err(|e| {
        let code = e.raw_os_error().unwrap_or(libc::ECONNREFUSED);
        (code, err_text(code))
    })
}

/// Turn a raw fd into a tokio socket (`stream_socket_pair`).
pub fn adopt_fd(fd: std::os::unix::io::RawFd) -> Option<Sock> {
    use std::os::unix::io::FromRawFd;
    let _enter = handle().enter();
    let std = unsafe { std::net::TcpStream::from_raw_fd(fd) };
    std.set_nonblocking(true).ok()?;
    // SAFETY: the fd is owned by the returned std socket, which tokio takes
    TcpStream::from_std(std).ok().map(Sock::Tcp)
}

/// Client-side connect for one transport (`STREAM_XPORT_CONNECT`).  The
/// error text is `php_socket_error_str`, i.e. plain `strerror`, except for a
/// resolution failure, which carries the `php_network_getaddresses` text the
/// C layer also prints as its own warning.
pub fn connect(
    family: Family,
    host: &[u8],
    port: u16,
    timeout: Option<std::time::Duration>,
) -> Result<Sock, (i32, String)> {
    connect_opt(family, host, port, timeout, false)
}

/// `connect` with the `socket.tcp_nodelay` option (xp_socket.c:813 sets
/// STREAM_SOCKOP_TCP_NODELAY before connecting).
pub fn connect_opt(
    family: Family,
    host: &[u8],
    port: u16,
    timeout: Option<std::time::Duration>,
    nodelay: bool,
) -> Result<Sock, (i32, String)> {
    use std::os::unix::ffi::OsStrExt;
    let _enter = handle().enter();
    match family {
        Family::Tcp => {
            let s = tcp_connect(host, port, timeout).map(Sock::Tcp)?;
            if nodelay {
                set_nodelay(&s);
            }
            Ok(s)
        }
        Family::Unix => unix_connect(host, timeout).map(Sock::Unix),
        Family::Udp => {
            let Some(addr) = resolve_typed(host, port, libc::SOCK_DGRAM)
                .into_iter()
                .next()
            else {
                return Err((0, resolve_error(host)));
            };
            // PHP lets connect select the local address. Explicit wildcard
            // binding before connect can make Darwin reject loopback sends.
            use std::os::fd::FromRawFd;
            let domain = if addr.is_ipv4() {
                libc::AF_INET
            } else {
                libc::AF_INET6
            };
            let fd = unsafe { libc::socket(domain, libc::SOCK_DGRAM, libc::IPPROTO_UDP) };
            if fd < 0 {
                let c = io::Error::last_os_error().raw_os_error().unwrap_or(0);
                return Err((c, err_text(c)));
            }
            // Ownership transfers immediately so all subsequent error paths close fd.
            let s = unsafe { std::net::UdpSocket::from_raw_fd(fd) };
            // socket() does not set close-on-exec on Darwin, unlike std's bind.
            if unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) } < 0 {
                let c = io::Error::last_os_error().raw_os_error().unwrap_or(0);
                return Err((c, err_text(c)));
            }
            s.set_nonblocking(true).map_err(|e| {
                let c = e.raw_os_error().unwrap_or(0);
                (c, err_text(c))
            })?;
            s.connect(addr).map_err(|e| {
                let c = e.raw_os_error().unwrap_or(0);
                (c, err_text(c))
            })?;
            let u = UdpSocket::from_std(s).map_err(|e| {
                let c = e.raw_os_error().unwrap_or(0);
                (c, err_text(c))
            })?;
            Ok(Sock::Udp(u))
        }
        Family::UnixDgram => {
            let s = UnixDatagram::unbound().map_err(|e| {
                let c = e.raw_os_error().unwrap_or(0);
                (c, err_text(c))
            })?;
            s.connect(std::ffi::OsStr::from_bytes(host)).map_err(|e| {
                let c = e.raw_os_error().unwrap_or(0);
                (c, err_text(c))
            })?;
            Ok(Sock::UnixDgram(s))
        }
    }
}

/// The `ssl` context options that change TLS setup (xp_ssl.c).
#[derive(Default, Clone)]
pub struct TlsOptions {
    pub verify_peer: bool,
    pub verify_peer_name: bool,
    /// `local_cert`: a PEM file (or `file://` path) holding the certificate.
    pub local_cert: Option<String>,
    /// `local_pk`: the private key, when it is not in `local_cert`.
    pub local_pk: Option<String>,
    /// `passphrase` for an encrypted key.
    pub passphrase: Option<String>,
    /// `SNI_enabled` (default on) and `peer_name` / `SNI_server_name`.
    pub sni_enabled: bool,
    pub peer_name: Option<String>,
    /// `cafile` / `capath`; without them the default store paths are used.
    pub cafile: Option<String>,
    pub capath: Option<String>,
    /// `security_level` (xp_ssl.c:1658) and the `crypto_method` bitmask,
    /// which bounds the protocol versions.
    pub security_level: Option<i64>,
    pub crypto_method: Option<i64>,
    /// `capture_peer_cert` / `capture_peer_cert_chain` stream metadata.
    pub capture_peer_cert: bool,
    pub capture_peer_cert_chain: bool,
    /// `peer_fingerprint`: a hash name or `[name => hash]` pairs.
    pub peer_fingerprint: Option<Zval>,
    /// `alpn_protocols`, comma separated.
    pub alpn_protocols: Option<String>,
    /// Enables the implicit verify_peer/verify_peer_name defaults of a client,
    /// and names the function the policy warnings come from.
    pub is_client: bool,
    pub fname: &'static str,
}

impl TlsOptions {
    /// OpenSSL's defaults: a client verifies both the chain and the name.
    pub fn client_default() -> TlsOptions {
        TlsOptions {
            verify_peer: true,
            verify_peer_name: true,
            sni_enabled: true,
            is_client: true,
            fname: "stream_socket_client",
            ..Default::default()
        }
    }

    /// A server does not verify the client unless `verify_peer` is set.
    pub fn server_default() -> TlsOptions {
        TlsOptions {
            sni_enabled: true,
            fname: "stream_socket_accept",
            ..Default::default()
        }
    }
}

/// The `STREAM_CRYPTO_METHOD_*` bits (ext/standard/php_network.h).
// php_stream_transport.h: the protocol bits start at 1<<1, and bit 0 marks a
// client.
const CRYPTO_SSL2: i64 = 1 << 1;
const CRYPTO_SSL3: i64 = 1 << 2;
const CRYPTO_TLS10: i64 = 1 << 3;
const CRYPTO_TLS11: i64 = 1 << 4;
const CRYPTO_TLS12: i64 = 1 << 5;
const CRYPTO_TLS13: i64 = 1 << 6;
const CRYPTO_IS_CLIENT: i64 = 1;
const CRYPTO_ANY: i64 = (1 << 1) | (1 << 2) | (1 << 3) | (1 << 4) | (1 << 5) | (1 << 6);

/// `php_openssl_get_min_proto_version` / `_max_` (xp_ssl.c:1150): the enabled
/// versions become one inclusive range; SSLv2 has no bound in OpenSSL 3.
fn proto_range(method: i64) -> (Option<SslVersion>, Option<SslVersion>) {
    let has = |b: i64| method & b != 0;
    let min = if has(CRYPTO_SSL2) || has(CRYPTO_SSL3) {
        // SSLv2/SSLv3 are not compiled into OpenSSL 3: a range that starts
        // there simply has no lower bound, and OpenSSL refuses the handshake
        // (which is exactly what the reference's test expectations record).
        None
    } else if has(CRYPTO_TLS10) {
        Some(SslVersion::TLS1)
    } else if has(CRYPTO_TLS11) {
        Some(SslVersion::TLS1_1)
    } else if has(CRYPTO_TLS12) {
        Some(SslVersion::TLS1_2)
    } else if has(CRYPTO_TLS13) {
        Some(SslVersion::TLS1_3)
    } else {
        None
    };
    let max = if has(CRYPTO_TLS13) {
        Some(SslVersion::TLS1_3)
    } else if has(CRYPTO_TLS12) {
        Some(SslVersion::TLS1_2)
    } else if has(CRYPTO_TLS11) {
        Some(SslVersion::TLS1_1)
    } else if has(CRYPTO_TLS10) {
        Some(SslVersion::TLS1)
    } else if has(CRYPTO_SSL3) {
        Some(SslVersion::SSL3)
    } else if has(CRYPTO_SSL2) {
        Some(SslVersion::SSL3)
    } else {
        None
    };
    (min, max)
}

/// A connected, handshaken TLS session over a plain socket.  Reads and writes
/// complete synchronously; a zero timeout means "the caller already polled
/// the socket", so a `WANT_*` retries instead of failing.
pub struct TlsStream {
    inner: openssl::ssl::SslStream<std::net::TcpStream>,
}

impl TlsStream {
    pub fn get_ref(&self) -> &std::net::TcpStream {
        self.inner.get_ref()
    }

    pub fn ssl(&self) -> &openssl::ssl::SslRef {
        self.inner.ssl()
    }

    /// `php_openssl_sockop_io` for ftp's own read loop: `SSL_read`, and on
    /// WANT_READ/WANT_WRITE wait for the event the session asked for and
    /// retry (xp_ssl.c:2085).  A close_notify is EOF; anything else is None.
    pub fn ssl_read_blocking(
        &mut self,
        buf: &mut [u8],
        timeout: Option<std::time::Duration>,
    ) -> Option<usize> {
        loop {
            match self.inner.ssl_read(buf) {
                Ok(n) => return Some(n),
                Err(e) => match e.code() {
                    ErrorCode::ZERO_RETURN => return Some(0),
                    ErrorCode::WANT_READ | ErrorCode::WANT_WRITE => {
                        let write = e.code() == ErrorCode::WANT_WRITE;
                        if !wait_tls(self, !write, timeout).unwrap_or(false) {
                            return None;
                        }
                    }
                    _ => return None,
                },
            }
        }
    }

    /// The write half of the same loop.
    pub fn ssl_write_blocking(
        &mut self,
        data: &[u8],
        timeout: Option<std::time::Duration>,
    ) -> Option<usize> {
        loop {
            match self.inner.ssl_write(data) {
                Ok(n) => return Some(n),
                Err(e) => match e.code() {
                    ErrorCode::WANT_READ | ErrorCode::WANT_WRITE => {
                        let write = e.code() == ErrorCode::WANT_WRITE;
                        if !wait_tls(self, !write, timeout).unwrap_or(false) {
                            return None;
                        }
                    }
                    _ => return None,
                },
            }
        }
    }

    /// `SSL_pending`: decrypted bytes already buffered inside the session.
    /// A plain `poll` on the descriptor cannot see them, so a caller that
    /// waits for readability must check this first (xp_ssl.c does the same in
    /// its PHP_STREAM_AS_FD_FOR_SELECT cast).
    pub fn pending(&self) -> usize {
        self.inner.ssl().pending()
    }

    /// Perform the handshake.
    pub fn connect(&mut self) -> Result<(), openssl::ssl::Error> {
        self.inner.connect()
    }

    pub fn accept(&mut self) -> Result<(), openssl::ssl::Error> {
        self.inner.accept()
    }

    /// `SSL_shutdown` (xp_ssl.c's crypto_enable(0)): send close_notify.  A
    /// first call returns "sent, waiting for the peer", which is success.
    pub fn shutdown_to_peer(&mut self) -> bool {
        match self.inner.shutdown() {
            Ok(_) => true,
            Err(e) => matches!(
                e.code(),
                ErrorCode::WANT_READ | ErrorCode::WANT_WRITE | ErrorCode::ZERO_RETURN
            ),
        }
    }

    /// The captured peer certificate as PEM, for `capture_peer_cert`.
    pub fn peer_cert_pem(&self) -> Option<Vec<u8>> {
        self.inner
            .ssl()
            .peer_certificate()
            .and_then(|c| c.to_pem().ok())
            .map(|b| b.to_vec())
    }

    /// Every certificate in the peer's chain, as PEM (`SSL_get_peer_cert_chain`).
    pub fn peer_chain_pem(&self) -> Option<Vec<Vec<u8>>> {
        let ssl = self.inner.ssl();
        ssl.peer_cert_chain().map(|chain| {
            chain
                .iter()
                .filter_map(|c| c.to_pem().ok().map(|b| b.to_vec()))
                .collect()
        })
    }

    /// xp_ssl.c's `META_DATA_API`: the `crypto` child array describing the
    /// negotiated session.
    pub fn crypto_meta(&self) -> Vec<(&'static str, Zval)> {
        let ssl = self.inner.ssl();
        let mut out: Vec<(&'static str, Zval)> = Vec::new();
        let proto = match ssl.version2() {
            Some(openssl::ssl::SslVersion::TLS1_3) => "TLSv1.3",
            Some(openssl::ssl::SslVersion::TLS1_2) => "TLSv1.2",
            Some(openssl::ssl::SslVersion::TLS1_1) => "TLSv1.1",
            Some(openssl::ssl::SslVersion::TLS1) => "TLSv1",
            Some(openssl::ssl::SslVersion::SSL3) => "SSLv3",
            _ => "UNKNOWN",
        };
        out.push(("protocol", Zval::Str(ZStr::from(proto))));
        if let Some(c) = ssl.current_cipher() {
            out.push(("cipher_name", Zval::Str(ZStr::from(c.name()))));
            out.push(("cipher_bits", Zval::Long(c.bits().secret as i64)));
            out.push((
                "cipher_version",
                Zval::Str(ZStr::from(c.standard_name().unwrap_or(""))),
            ));
        }
        if let Some(alpn) = ssl.selected_alpn_protocol() {
            out.push((
                "alpn_protocol",
                Zval::Str(ZStr::from(String::from_utf8_lossy(alpn).into_owned())),
            ));
        }
        out
    }
}

impl std::io::Read for TlsStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        std::io::Read::read(&mut self.inner, buf)
    }
}

impl std::io::Write for TlsStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        std::io::Write::write(&mut self.inner, buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        std::io::Write::flush(&mut self.inner)
    }
}

/// Retry a non-blocking SSL operation until it completes: a zero timeout
/// means "as long as the socket stays readable/writable" (the caller already
/// polled it), any other timeout is a per-syscall bound that
/// `stream_set_timeout` re-applies.
fn ssl_retry<T>(
    fd: std::os::unix::io::RawFd,
    mut f: impl FnMut() -> Result<T, openssl::ssl::Error>,
    timeout: Option<std::time::Duration>,
) -> io::Result<T> {
    loop {
        match f() {
            Ok(v) => return Ok(v),
            Err(e) => match e.code() {
                // the descriptor is non-blocking, so wait for the event the
                // session asked for (xp_ssl.c's php_pollfd_for)
                ErrorCode::WANT_READ | ErrorCode::WANT_WRITE => {
                    let write = e.code() == ErrorCode::WANT_WRITE;
                    // a zero timeout means "the caller already polled"; any
                    // other bound is how long the wait may last
                    let wait = timeout.unwrap_or(std::time::Duration::from_secs(
                        DEFAULT_SOCKET_TIMEOUT as u64,
                    ));
                    if wait.is_zero() {
                        if !poll_ready(fd, write, Some(std::time::Duration::ZERO))? {
                            return Err(io::Error::from_raw_os_error(libc::EAGAIN));
                        }
                        continue;
                    }
                    if !poll_ready(fd, write, Some(wait))? {
                        return Err(io::Error::from_raw_os_error(libc::ETIMEDOUT));
                    }
                }
                ErrorCode::ZERO_RETURN => {
                    return Err(io::Error::from_raw_os_error(libc::ECONNRESET));
                }
                _ => {
                    return Err(e
                        .into_io_error()
                        .unwrap_or_else(|e| io::Error::other(format!("{e:?}"))));
                }
            },
        }
    }
}

/// A TLS read.  The descriptor is non-blocking, so a blocking stream waits for
/// readability first (xp_socket.c's `php_sock_stream_wait_for_data`) and
/// retries; a non-blocking one reports the transient error.
fn tls_read(
    s: &mut TlsStream,
    blocked: bool,
    timeout: Option<std::time::Duration>,
    buf: &mut [u8],
) -> io::Result<usize> {
    loop {
        // the crate's io::Read already retries WANT_READ internally and maps
        // a close_notify to EOF; only a resumed *write* comes back here
        match std::io::Read::read(s, buf) {
            Ok(n) => return Ok(n),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                if !blocked {
                    return Err(e);
                }
                if !wait_tls(s, true, timeout)? {
                    return Err(io::Error::from_raw_os_error(libc::ETIMEDOUT));
                }
            }
            Err(e) => return Err(e),
        }
    }
}

fn tls_write(
    s: &mut TlsStream,
    blocked: bool,
    timeout: Option<std::time::Duration>,
    data: &[u8],
) -> io::Result<usize> {
    // The crate's io::Write loop swallows WANT_READ and turns WANT_WRITE into
    // a hard error, so drive SSL_write here and retry on either.
    loop {
        match s.inner.ssl_write(data) {
            Ok(n) => return Ok(n),
            Err(e) => match e.code() {
                ErrorCode::WANT_READ | ErrorCode::WANT_WRITE => {
                    if !blocked {
                        return Err(io::Error::from_raw_os_error(libc::EAGAIN));
                    }
                    let write = e.code() == ErrorCode::WANT_WRITE;
                    if !wait_tls(s, !write, timeout)? {
                        return Err(io::Error::from_raw_os_error(libc::ETIMEDOUT));
                    }
                }
                _ => return Err(io::Error::other(format!("{e:?}"))),
            },
        }
    }
}

fn wait_tls(s: &TlsStream, read: bool, timeout: Option<std::time::Duration>) -> io::Result<bool> {
    let fd = {
        use std::os::unix::io::AsRawFd;
        s.get_ref().as_raw_fd()
    };
    poll_ready(fd, !read, timeout)
}

/// `php_openssl_alpn_protos_parse`: comma-separated names become the
/// length-prefixed wire list.  None is the C's NULL (a name longer than 255).
pub fn alpn_wire(list: &str) -> Option<Vec<u8>> {
    let b = list.as_bytes();
    if b.len() >= 65535 {
        return None;
    }
    let mut out = vec![0u8; b.len() + 1];
    let mut start = 0usize;
    for i in 0..=b.len() {
        if i == b.len() || b[i] == b',' {
            if i - start > 255 {
                return None;
            }
            out[start] = (i - start) as u8;
            start = i + 1;
        } else {
            out[i + 1] = b[i];
        }
    }
    Some(out)
}

/// Build the client `Ssl` with the context options applied.  Verification
/// follows xp_ssl.c: the chain is checked by OpenSSL's verifier
/// (`SSL_VERIFY_PEER`); the host name, fingerprint and the policy warnings
/// are applied after the handshake by `verify_peer_policy`.
fn client_ssl(o: &TlsOptions) -> Result<openssl::ssl::Ssl, String> {
    use openssl::ssl::{SslMethod, SslVerifyMode};
    let mut ctx = openssl::ssl::SslContext::builder(SslMethod::tls_client())
        .map_err(|e| format!("SSL context creation failure: {e}"))?;
    let mut store = openssl::x509::store::X509StoreBuilder::new()
        .map_err(|e| format!("SSL context creation failure: {e}"))?;
    let mut loaded = false;
    if let Some(f) = &o.cafile
        && store
            .add_lookup(openssl::x509::store::X509Lookup::file())
            .and_then(|l| l.load_cert_file(std::path::Path::new(f), openssl::ssl::SslFiletype::PEM))
            .is_ok()
    {
        loaded = true;
    }
    if let Some(d) = &o.capath
        && let Ok(lookup) = store.add_lookup(openssl::x509::store::X509Lookup::hash_dir())
        && lookup.add_dir(d, openssl::ssl::SslFiletype::PEM).is_ok()
    {
        loaded = true;
    }
    if !loaded {
        let _ = store.set_default_paths();
    }
    ctx.set_cert_store(store.build());
    if o.verify_peer {
        ctx.set_verify(SslVerifyMode::PEER);
    } else {
        // SSL_VERIFY_NONE: the handshake continues past a bad chain; the
        // policy check below reports what PHP itself verifies.
        ctx.set_verify(SslVerifyMode::NONE);
    }
    if let Some(level) = o.security_level {
        ctx.set_security_level(level.clamp(0, 5) as u32);
    }
    let (min, max) = proto_range(o.crypto_method.unwrap_or(CRYPTO_ANY) & !CRYPTO_IS_CLIENT);
    if let Some(v) = min {
        ctx.set_min_proto_version(Some(v)).ok();
    }
    if let Some(v) = max {
        ctx.set_max_proto_version(Some(v)).ok();
    }
    if let Some(list) = &o.alpn_protocols {
        let Some(wire) = alpn_wire(list) else {
            return Err("Failed parsing comma-separated TLS ALPN protocol string".to_string());
        };
        if ctx.set_alpn_protos(&wire).is_err() {
            return Err(
                "Failed setting TLS ALPN protocols, protocol names must not be empty".to_string(),
            );
        }
    }
    let mut ssl = openssl::ssl::Ssl::new(&ctx.build())
        .map_err(|e| format!("SSL handle creation failure: {e}"))?;
    if o.sni_enabled
        && let Some(name) = &o.peer_name
        && !name.is_empty()
    {
        ssl.set_hostname(name).ok();
    }
    Ok(ssl)
}

/// Build the server `Ssl`; `local_cert` (/ `local_pk`) must load.
fn server_ssl(o: &TlsOptions) -> Result<openssl::ssl::Ssl, String> {
    use openssl::ssl::{SslFiletype, SslMethod, SslVerifyMode};
    let cert = o.local_cert.as_deref().unwrap_or("");
    // the crate's file setters unwrap a CString: a NUL path is reported by
    // the caller instead of panicking here
    if cert.len() > 1024 || cert.contains('\0') {
        return Err(format!(
            "Unable to get real path of certificate file `{cert}'"
        ));
    }
    let mut ctx = openssl::ssl::SslContext::builder(SslMethod::tls_server())
        .map_err(|e| format!("SSL context creation failure: {e}"))?;
    if !cert.is_empty() {
        let cert_path = std::path::Path::new(cert);
        ctx.set_certificate_chain_file(cert_path).map_err(|_| {
            format!(
                "Unable to set local cert chain file `{cert}'; Check that your cafile/capath \
                 settings include details of your certificate and its issuer"
            )
        })?;
        // xp_ssl.c loads the key from local_pk when set, else from the
        // certificate path it just resolved
        let key = o.local_pk.as_deref().unwrap_or(cert);
        ctx.set_private_key_file(std::path::Path::new(key), SslFiletype::PEM)
            .map_err(|_| format!("Unable to set private key file `{key}'"))?;
    }
    if o.verify_peer {
        ctx.set_verify(SslVerifyMode::PEER);
    }
    if let Some(level) = o.security_level {
        ctx.set_security_level(level.clamp(0, 5) as u32);
    }
    let (min, max) = proto_range(o.crypto_method.unwrap_or(CRYPTO_ANY) & !CRYPTO_IS_CLIENT);
    if let Some(v) = min {
        ctx.set_min_proto_version(Some(v)).ok();
    }
    if let Some(v) = max {
        ctx.set_max_proto_version(Some(v)).ok();
    }
    openssl::ssl::Ssl::new(&ctx.build()).map_err(|e| format!("SSL handle creation failure: {e}"))
}

/// Wrap a connected TCP stream in TLS.  `Err` carries the failure the
/// reference would print: (errno, OpenSSL error text, outer message).
pub fn tls_handshake(
    stream: TcpStream,
    server_name: &[u8],
    o: &TlsOptions,
    timeout: Option<std::time::Duration>,
) -> Result<TlsStream, (i32, String, String)> {
    let std_stream = match stream.into_std() {
        Ok(s) => s,
        Err(e) => return Err((0, String::new(), format!("{e}"))),
    };
    // when the context names no peer, the URL's host is the SNI name
    let mut o2 = o.clone();
    if o2.peer_name.is_none() {
        o2.peer_name = Some(String::from_utf8_lossy(server_name).into_owned());
    }
    let ssl = match client_ssl(&o2) {
        Ok(s) => s,
        Err(e) => return Err((0, String::new(), e)),
    };
    let mut s = match openssl::ssl::SslStream::new(ssl, std_stream) {
        Ok(s) => s,
        Err(e) => return Err((0, error_text(&e), "SSL operation failed".to_string())),
    };
    let fd = {
        use std::os::unix::io::AsRawFd;
        s.get_ref().as_raw_fd()
    };
    match ssl_retry(
        fd,
        || {
            s.connect()?;
            Ok(())
        },
        timeout,
    ) {
        Ok(()) => Ok(TlsStream { inner: s }),
        Err(err) => {
            if err.raw_os_error() == Some(libc::ETIMEDOUT) {
                return Err((
                    libc::ETIMEDOUT,
                    String::new(),
                    "SSL: Handshake timed out".to_string(),
                ));
            }
            let (_, text) = take_error_queue();
            Err((0, text, "SSL operation failed".to_string()))
        }
    }
}

/// The server side of `tls_handshake`, used by `stream_socket_accept` on an
/// `ssl://` listener.
pub fn tls_accept(
    stream: TcpStream,
    o: &TlsOptions,
    timeout: Option<std::time::Duration>,
) -> Result<TlsStream, (i32, String, String)> {
    let std_stream = match stream.into_std() {
        Ok(s) => s,
        Err(e) => return Err((0, String::new(), format!("{e}"))),
    };
    let ssl = match server_ssl(o) {
        Ok(s) => s,
        Err(e) => {
            return Err((0, String::new(), e));
        }
    };
    let mut s = match openssl::ssl::SslStream::new(ssl, std_stream) {
        Ok(s) => s,
        Err(e) => return Err((0, error_text(&e), "SSL operation failed".to_string())),
    };
    let fd = {
        use std::os::unix::io::AsRawFd;
        s.get_ref().as_raw_fd()
    };
    match ssl_retry(
        fd,
        || {
            s.accept()?;
            Ok(())
        },
        timeout,
    ) {
        Ok(()) => Ok(TlsStream { inner: s }),
        Err(err) => {
            if err.raw_os_error() == Some(libc::ETIMEDOUT) {
                return Err((
                    libc::ETIMEDOUT,
                    String::new(),
                    "SSL: Handshake timed out".to_string(),
                ));
            }
            let (_, text) = take_error_queue();
            Err((0, text, "SSL operation failed".to_string()))
        }
    }
}

/// Drain OpenSSL's error queue into xp_ssl.c's shape: one line per error,
/// joined by newlines, plus the errno of the last system error.
pub fn take_error_queue() -> (i32, String) {
    let mut lines = Vec::new();
    while let Some(e) = openssl::error::Error::get() {
        lines.push(format!("{e}"));
    }
    (0, lines.join("\n"))
}

fn error_text(e: &openssl::error::ErrorStack) -> String {
    e.errors()
        .iter()
        .map(|x| format!("{x}"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Bind a socket.  `Err` is (errno, message).  `backlog` is the
/// `STREAM_XPORT_LISTEN` step: TCP listens only when it is `Some`, and a
/// datagram socket cannot listen at all (xp_socket.c's LISTEN op is a bare
/// `listen(2)`, so it fails and leaves the error text NULL).
pub fn bind_socket(
    family: Family,
    host: &[u8],
    port: u16,
    backlog: Option<i32>,
) -> Result<Sock, (i32, String)> {
    use std::os::unix::ffi::OsStrExt;
    // every tokio socket registers with the reactor, which needs the
    // runtime *entered* (`Handle::current()`), not merely created
    let _enter = handle().enter();
    let os = std::ffi::OsStr::from_bytes(host);
    match family {
        Family::Unix => {
            // a unix listener is always listening; BIND-only streams carry
            // PHP_STREAM_FLAG_NO_IO, so reads/writes fail either way
            // xp_socket.c's AF_UNIX bind returns bind(2)'s result directly:
            // no error text reaches transports.c, so the caller prints
            // "Unknown error" with errno 0
            let l = UnixListener::bind(os).map_err(|_| (0, String::new()))?;
            Ok(Sock::ListenerUnix(l))
        }
        Family::UnixDgram => {
            let s = UnixDatagram::bind(os).map_err(|_| (0, String::new()))?;
            Ok(Sock::UnixDgram(s))
        }
        Family::Udp => {
            let addrs = resolve_typed(host, port, libc::SOCK_DGRAM);
            let Some(addr) = addrs.into_iter().next() else {
                return Err((0, resolve_error(host)));
            };
            let s = std::net::UdpSocket::bind(addr).map_err(|e| {
                let c = e.raw_os_error().unwrap_or(0);
                (c, err_text(c))
            })?;
            s.set_nonblocking(true).ok();
            let u = UdpSocket::from_std(s).map_err(|e| {
                let c = e.raw_os_error().unwrap_or(0);
                (c, err_text(c))
            })?;
            Ok(Sock::Udp(u))
        }
        Family::Tcp => {
            let addrs = resolve_typed(host, port, libc::SOCK_STREAM);
            if addrs.is_empty() {
                return Err((0, resolve_error(host)));
            }
            let mut last = (0, String::new());
            for addr in addrs {
                let sock = match addr {
                    SocketAddr::V4(_) => TcpSocket::new_v4(),
                    SocketAddr::V6(_) => TcpSocket::new_v6(),
                };
                let Ok(sock) = sock else { continue };
                // network.c:php_network_bind_socket_to_local_addr sets
                // SO_REUSEADDR before bind
                let _ = sock.set_reuseaddr(true);
                if let Err(e) = sock.bind(addr) {
                    let c = e.raw_os_error().unwrap_or(0);
                    last = (c, err_text(c));
                    continue;
                }
                match backlog {
                    Some(b) => match sock.listen(b.max(0) as u32) {
                        Ok(l) => return Ok(Sock::ListenerTcp(l)),
                        Err(e) => {
                            let c = e.raw_os_error().unwrap_or(0);
                            last = (c, err_text(c));
                        }
                    },
                    // BIND only: PHP marks the stream NO_IO, so keep it as a
                    // listener with an unstarted accept queue
                    None => match sock.listen(0) {
                        Ok(l) => return Ok(Sock::ListenerTcp(l)),
                        Err(e) => {
                            let c = e.raw_os_error().unwrap_or(0);
                            last = (c, err_text(c));
                        }
                    },
                }
            }
            Err(last)
        }
    }
}

/// Accept one connection; `None` timeout waits forever.
pub fn accept(
    s: &Sock,
    timeout: Option<std::time::Duration>,
) -> Result<(Sock, Option<SocketAddr>), (i32, String)> {
    // php_network_accept_incoming: poll, then accept
    let wait = poll_ready(s.fd(), false, timeout).map_err(|e| {
        let c = e.raw_os_error().unwrap_or(0);
        (c, err_text(c))
    })?;
    if !wait {
        return Err((libc::ETIMEDOUT, err_text(libc::ETIMEDOUT)));
    }
    match s {
        Sock::ListenerTcp(l) => block_on(l.accept())
            .map(|(st, peer)| (Sock::Tcp(st), Some(peer)))
            .map_err(|e| {
                let c = e.raw_os_error().unwrap_or(0);
                (c, err_text(c))
            }),
        Sock::ListenerUnix(l) => block_on(l.accept())
            .map(|(st, _)| (Sock::Unix(st), None))
            .map_err(|e| {
                let c = e.raw_os_error().unwrap_or(0);
                (c, err_text(c))
            }),
        _ => Err((libc::EINVAL, String::new())),
    }
}

/// `php_network_populate_name_from_sockaddr`'s text form; IPv6 keeps brackets.
pub fn sockaddr_text(a: &SocketAddr) -> Vec<u8> {
    match a {
        SocketAddr::V4(v) => format!("{}:{}", v.ip(), v.port()).into_bytes(),
        SocketAddr::V6(v) => format!("[{}]:{}", v.ip(), v.port()).into_bytes(),
    }
}

fn path_of(a: tokio::net::unix::SocketAddr) -> Option<Vec<u8>> {
    use std::os::unix::ffi::OsStrExt;
    a.as_pathname().map(|p| p.as_os_str().as_bytes().to_vec())
}

/// Local address text (`stream_socket_get_name($s, false)`).
pub fn local_name(s: &Sock) -> Option<Vec<u8>> {
    match s {
        Sock::None => None,
        Sock::Tcp(x) => x.local_addr().ok().map(|a| sockaddr_text(&a)),
        Sock::Udp(x) => x.local_addr().ok().map(|a| sockaddr_text(&a)),
        Sock::Unix(x) => x.local_addr().ok().and_then(path_of),
        Sock::UnixDgram(x) => x.local_addr().ok().and_then(path_of),
        Sock::ListenerTcp(x) => x.local_addr().ok().map(|a| sockaddr_text(&a)),
        Sock::ListenerUnix(x) => x.local_addr().ok().and_then(path_of),
        Sock::Tls(x) => x.get_ref().local_addr().ok().map(|a| sockaddr_text(&a)),
    }
}

/// Peer address text (`stream_socket_get_name($s, true)`).
pub fn peer_name(s: &Sock) -> Option<Vec<u8>> {
    match s {
        Sock::None | Sock::ListenerTcp(_) | Sock::ListenerUnix(_) => None,
        Sock::Tcp(x) => x.peer_addr().ok().map(|a| sockaddr_text(&a)),
        Sock::Udp(x) => x.peer_addr().ok().map(|a| sockaddr_text(&a)),
        Sock::Unix(x) => x.peer_addr().ok().and_then(path_of),
        Sock::UnixDgram(x) => x.peer_addr().ok().and_then(path_of),
        Sock::Tls(x) => x.get_ref().peer_addr().ok().map(|a| sockaddr_text(&a)),
    }
}

// ---------------------------------------------------------------------------
// The socket behind a PHP stream
// ---------------------------------------------------------------------------

/// One socket with xp_socket.c's per-stream state.
pub struct NetSocket {
    pub sock: Sock,
    /// `sock->is_blocked`
    pub blocked: bool,
    /// `sock->timeout`; `None` is the C `tv_sec == -1` (never time out)
    pub timeout: Option<std::time::Duration>,
    /// `sock->timeout_event`
    pub timed_out: bool,
    /// `stream->eof`
    pub eof: bool,
    /// `stream->fatal_error`: after a hard read error every later read fails
    pub fatal: bool,
    /// `stream->has_buffered_data` (xp_socket.c:php_sockop_read)
    pub buffered: bool,
    /// an `ssl://`/`tls://` transport: a listener runs the handshake in
    /// ACCEPT, and `tls_connect` has already wrapped a client connection
    pub tls: bool,
    /// the protocol pin a named transport carries (`tlsv1.2://`), applied to
    /// the listener's ACCEPT handshake
    pub tls_version: Option<i64>,
    /// `capture_peer_cert`: the peer certificate captured at handshake time,
    /// as PEM (the metadata API hands out an OpenSSLCertificate object)
    pub peer_cert: Option<Vec<u8>>,
    /// `capture_peer_cert_chain`
    pub peer_chain: Option<Vec<Vec<u8>>>,
    /// `tls_stream: Some(true)` marks an ssl transport, so the stream metadata
    /// adds its `crypto` array (xp_ssl.c's META_DATA_API)
    pub tls_stream: bool,
}

impl NetSocket {
    /// CHECK_LIVENESS must not consume data or block, even for blocking streams.
    pub fn check_eof(&mut self) -> bool {
        if matches!(self.sock, Sock::Tcp(_) | Sock::Unix(_)) {
            let mut byte = 0u8;
            // The fd remains owned by self.sock; recv only writes one byte.
            let n = unsafe {
                libc::recv(
                    self.sock.fd(),
                    (&mut byte as *mut u8).cast(),
                    1,
                    libc::MSG_PEEK | libc::MSG_DONTWAIT,
                )
            };
            if n == 0 {
                self.eof = true;
            } else if n < 0 {
                let error = io::Error::last_os_error().raw_os_error().unwrap_or(0);
                if error != libc::EWOULDBLOCK && error != libc::EAGAIN && error != libc::EMSGSIZE {
                    self.eof = true;
                }
            }
        }
        self.eof
    }
    pub fn new(sock: Sock) -> NetSocket {
        NetSocket {
            sock,
            blocked: true,
            timeout: Some(std::time::Duration::from_secs(
                DEFAULT_SOCKET_TIMEOUT as u64,
            )),
            timed_out: false,
            eof: false,
            fatal: false,
            buffered: false,
            tls: false,
            tls_version: None,
            peer_cert: None,
            peer_chain: None,
            tls_stream: false,
        }
    }

    /// The poll timeout for the next operation: a non-blocking stream, or one
    /// whose caller already took buffered bytes, uses a zero timeout
    /// (`php_sock_stream_wait_for_data`).
    fn op_timeout(&self) -> Option<std::time::Duration> {
        if !self.blocked || self.buffered {
            Some(std::time::Duration::ZERO)
        } else {
            self.timeout
        }
    }

    /// `php_sockop_read` (xp_socket.c:159): one `recv`, waiting first only
    /// when the stream is blocking and nothing is buffered.  `Err(0)` is the
    /// C's -1; `Ok` may be empty, which is "0 bytes, temporary end of data".
    pub fn read(&mut self, n: usize) -> Result<Vec<u8>, i32> {
        if self.fatal {
            return Err(0);
        }
        let timeout = self.op_timeout();
        self.timed_out = false;
        let mut buf = vec![0u8; n.max(1)];
        let r = match &mut self.sock {
            // xp_socket.c: `sock->socket == -1` makes read return -1
            Sock::None => Err(io::Error::from_raw_os_error(libc::EBADF)),
            Sock::Tcp(s) => timed(timeout, tokio::io::AsyncReadExt::read(s, &mut buf)),
            Sock::Unix(s) => timed(timeout, tokio::io::AsyncReadExt::read(s, &mut buf)),
            Sock::Udp(s) => timed(timeout, s.recv(&mut buf)),
            Sock::UnixDgram(s) => timed(timeout, s.recv(&mut buf)),
            Sock::Tls(s) => tls_read(s, self.blocked, timeout, &mut buf),
            Sock::ListenerTcp(_) | Sock::ListenerUnix(_) => {
                Err(io::Error::from_raw_os_error(libc::ENOTCONN))
            }
        };
        match r {
            Ok(0) => {
                self.eof = true;
                Ok(Vec::new())
            }
            Ok(k) => {
                buf.truncate(k);
                Ok(buf)
            }
            // "not now": a non-blocking stream reports 0 bytes, a blocking one
            // that ran out of time reports -1 with timed_out set
            Err(e) if is_would_block(&e) => Ok(Vec::new()),
            Err(e) if e.raw_os_error() == Some(libc::ETIMEDOUT) => {
                if self.blocked && !self.buffered {
                    self.timed_out = true;
                }
                if self.timed_out {
                    Err(0)
                } else {
                    Ok(Vec::new())
                }
            }
            // rustls reports a peer close without close_notify as UnexpectedEof;
            // OpenSSL's SSL_read just returns 0 there, so it is a normal eof
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => {
                self.eof = true;
                Ok(Vec::new())
            }
            Err(_) => {
                self.eof = true;
                Err(0)
            }
        }
    }

    /// `php_sockop_write` (xp_socket.c:57): one `send`; a blocking stream that
    /// gets a transient error waits for writability and retries once.
    pub fn write(&mut self, data: &[u8]) -> Result<usize, i32> {
        let timeout = self.op_timeout();
        self.timed_out = false;
        let r = match &mut self.sock {
            // xp_socket.c: `sock->socket == -1` makes write return 0
            Sock::None => return Ok(0),
            Sock::Tcp(s) => timed(timeout, tokio::io::AsyncWriteExt::write(s, data)),
            Sock::Unix(s) => timed(timeout, tokio::io::AsyncWriteExt::write(s, data)),
            Sock::Udp(s) => timed(timeout, s.send(data)),
            Sock::UnixDgram(s) => timed(timeout, s.send(data)),
            Sock::Tls(s) => match tls_write(s, self.blocked, timeout, data) {
                Ok(k) => {
                    std::io::Write::flush(s).ok();
                    Ok(k)
                }
                Err(e) => Err(e),
            },
            Sock::ListenerTcp(_) | Sock::ListenerUnix(_) => {
                Err(io::Error::from_raw_os_error(libc::ENOTCONN))
            }
        };
        match r {
            Ok(k) => Ok(k),
            Err(e) if is_would_block(&e) => {
                if self.blocked {
                    Err(libc::EAGAIN)
                } else {
                    Ok(0) // non-blocking: 0 bytes, no notice
                }
            }
            // a non-blocking stream never polls: EWOULDBLOCK is a 0-byte write
            Err(e) if e.raw_os_error() == Some(libc::ETIMEDOUT) && !self.blocked => Ok(0),
            Err(e) if e.raw_os_error() == Some(libc::ETIMEDOUT) => {
                self.timed_out = true;
                Err(libc::EAGAIN) // the C reports the poll's EAGAIN
            }
            Err(e) => Err(io_code(e)),
        }
    }

    /// `stream_socket_sendto` with an explicit address: `sock_sendto`
    /// (xp_socket.c:275) is a bare `sendto`/`send`.  Our fds are non-blocking,
    /// so a blocking stream polls for writability and retries like
    /// `php_sockop_write`; a non-blocking one returns the transient errno.
    pub fn send_to(&mut self, data: &[u8], addr: &[u8]) -> Result<usize, i32> {
        let (host, port) = parse_host_port(addr, false).map_err(|_| libc::EINVAL)?;
        let fd = self.sock.fd();
        // Some(_) is the sendto(2) target; None means a connected send(2)
        let target: Option<([u8; 128], libc::socklen_t)> = match &mut self.sock {
            Sock::Udp(_) => {
                let a = resolve(&host, port)
                    .into_iter()
                    .next()
                    .ok_or(libc::EHOSTUNREACH)?;
                let (_, buf, len) = sockaddr_of(&a);
                Some((buf, len))
            }
            Sock::UnixDgram(_) => {
                let (sa, len) = crate::builtins::sockext::sockaddr_un(&host);
                let mut buf = [0u8; 128];
                unsafe { std::ptr::write(buf.as_mut_ptr().cast::<libc::sockaddr_un>(), sa) };
                Some((buf, len))
            }
            Sock::None | Sock::ListenerTcp(_) | Sock::ListenerUnix(_) => return Err(libc::EBADF),
            Sock::Tls(s) => {
                return std::io::Write::write(s, data).map_err(io_code);
            }
            Sock::Tcp(_) | Sock::Unix(_) => None,
        };
        let timeout = self.op_timeout();
        self.timed_out = false;
        loop {
            let rc = unsafe {
                match &target {
                    Some((buf, len)) => libc::sendto(
                        fd,
                        data.as_ptr().cast(),
                        data.len(),
                        0,
                        buf.as_ptr().cast(),
                        *len,
                    ),
                    None => libc::send(fd, data.as_ptr().cast(), data.len(), 0),
                }
            };
            if rc >= 0 {
                return Ok(rc as usize);
            }
            let code = io::Error::last_os_error()
                .raw_os_error()
                .unwrap_or(libc::EIO);
            // EWOULDBLOCK is EAGAIN on every platform we build for
            if !self.blocked || !matches!(code, libc::EAGAIN | libc::EINTR) {
                return Err(code);
            }
            match poll_ready(fd, true, timeout) {
                Ok(true) => {}
                Ok(false) => {
                    self.timed_out = true;
                    return Err(libc::EAGAIN);
                }
                Err(e) => return Err(io_code(e)),
            }
        }
    }

    /// `stream_socket_recvfrom`: the bytes plus the sender's text address.
    /// `flags` carries STREAM_PEEK/STREAM_OOB, which are `MSG_*` on the wire.
    pub fn recv_from(&mut self, n: usize, _flags: i64) -> Result<(Vec<u8>, Option<Vec<u8>>), i32> {
        let timeout = self.op_timeout();
        self.timed_out = false;
        let mut buf = vec![0u8; n.max(1)];
        let r = match &mut self.sock {
            Sock::Udp(s) => timed(timeout, s.recv_from(&mut buf)).map(|(k, a)| {
                buf.truncate(k);
                (buf, Some(sockaddr_text(&a)))
            }),
            Sock::UnixDgram(s) => timed(timeout, s.recv_from(&mut buf)).map(|(k, a)| {
                buf.truncate(k);
                (buf, path_of(a))
            }),
            _ => {
                // connected streams ignore the address entirely
                return self.read(n).map(|b| (b, None));
            }
        };
        match r {
            Ok(x) => Ok(x),
            Err(e) if is_would_block(&e) => Err(0),
            Err(e) if e.raw_os_error() == Some(libc::ETIMEDOUT) => {
                self.timed_out = true;
                Err(0)
            }
            Err(_) => Err(0),
        }
    }

    /// `php_openssl_sockop_close`: a completed TLS session sends a
    /// close_notify before the socket is closed.
    pub fn close_tls(&mut self) {
        if let Sock::Tls(t) = &mut self.sock {
            t.shutdown_to_peer();
        }
    }

    /// `stream_socket_shutdown`; `how` is STREAM_SHUT_*.
    pub fn shutdown(&mut self, how: i64) -> bool {
        let sh = match how {
            0 => libc::SHUT_RD,
            1 => libc::SHUT_WR,
            2 => libc::SHUT_RDWR,
            _ => return false,
        };
        unsafe { libc::shutdown(self.sock.fd(), sh) == 0 }
    }

    /// `stream_select` readiness: `POLLIN` for read, `POLLOUT` for write.
    pub fn ready(&self, write: bool) -> bool {
        poll_ready(self.sock.fd(), write, Some(std::time::Duration::ZERO)).unwrap_or(false)
    }

    /// The raw fd, for stream_select's fd_set.
    pub fn raw_fd(&self) -> std::os::unix::io::RawFd {
        self.sock.fd()
    }
}

/// "not now", not a failure.
fn is_would_block(e: &io::Error) -> bool {
    e.kind() == io::ErrorKind::WouldBlock
        || matches!(e.raw_os_error(), Some(c) if c == libc::EAGAIN || c == libc::EWOULDBLOCK)
}

/// Run one socket future, bounded by `timeout` (`None` waits forever).
fn timed<F: std::future::Future<Output = io::Result<T>>, T>(
    timeout: Option<std::time::Duration>,
    fut: F,
) -> io::Result<T> {
    block_on(async {
        match timeout {
            Some(t) => tokio::time::timeout(t, fut)
                .await
                .unwrap_or_else(|_| Err(io::Error::from_raw_os_error(libc::ETIMEDOUT))),
            None => fut.await,
        }
    })
}

fn io_code(e: io::Error) -> i32 {
    e.raw_os_error().unwrap_or(libc::EIO)
}
