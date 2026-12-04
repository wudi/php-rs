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
//! (with the optional OpenSSL backend) all use [`NetSocket`] over tokio sockets, and so do the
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

#![deny(unsafe_code)]

use std::io;
use std::net::{IpAddr, SocketAddr};
use std::sync::OnceLock;

#[cfg(feature = "native-openssl")]
mod tls;
#[cfg(feature = "native-openssl")]
pub use tls::{
    HandshakeStep, PendingTls, TlsOptions, TlsStream, alpn_wire, take_error_queue, tls_accept,
    tls_handshake,
};
#[cfg(feature = "native-openssl")]
use tls::{tls_read, tls_write};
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
#[allow(
    unsafe_code,
    reason = "adopt the inherited socket descriptor after fork"
)]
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
            #[cfg(feature = "native-openssl")]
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
    parse_host_port_inner(s, get_err, false)
}

pub(crate) fn parse_send_host_port(s: &[u8]) -> Result<(Vec<u8>, u16), String> {
    parse_host_port_inner(s, false, true)
}

fn parse_host_port_inner(
    s: &[u8],
    get_err: bool,
    allow_empty_port: bool,
) -> Result<(Vec<u8>, u16), String> {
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
    let host_end = if allow_empty_port {
        s.len()
    } else {
        s.len() - 1
    };
    match s[..host_end].iter().position(|&c| c == b':') {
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
#[allow(unsafe_code, reason = "query and release libc resolver diagnostics")]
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
            Family::Tcp => {
                if cfg!(feature = "ext-openssl") {
                    "tcp_socket/ssl"
                } else {
                    "tcp_socket"
                }
            }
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
    #[cfg(feature = "native-openssl")]
    Tls(Box<TlsStream>),
}

impl Sock {
    pub(crate) fn is_tls(&self) -> bool {
        match self {
            #[cfg(feature = "native-openssl")]
            Self::Tls(_) => true,
            _ => false,
        }
    }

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
            #[cfg(feature = "native-openssl")]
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
            Sock::Tcp(_) | Sock::ListenerTcp(_) => {
                if cfg!(feature = "ext-openssl") {
                    "tcp_socket/ssl"
                } else {
                    "tcp_socket"
                }
            }
            #[cfg(feature = "native-openssl")]
            Sock::Tls(_) => "tcp_socket/ssl",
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
#[allow(unsafe_code, reason = "peek one byte through the OS socket ABI")]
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
    let events = if write { libc::POLLOUT } else { libc::POLLIN };
    poll_for(fd, events, timeout)
}

#[allow(unsafe_code, reason = "poll the OS descriptor")]
fn poll_for(
    fd: std::os::unix::io::RawFd,
    events: libc::c_short,
    timeout: Option<std::time::Duration>,
) -> io::Result<bool> {
    let mut pfd = libc::pollfd {
        fd,
        events,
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

#[allow(
    unsafe_code,
    reason = "read the kernel send or receive timeout for a nonblocking descriptor"
)]
fn socket_timeout(
    fd: std::os::unix::io::RawFd,
    option: libc::c_int,
) -> Option<std::time::Duration> {
    let mut timeout: libc::timeval = unsafe { std::mem::zeroed() };
    let mut len = std::mem::size_of_val(&timeout) as libc::socklen_t;
    let result = unsafe {
        libc::getsockopt(
            fd,
            libc::SOL_SOCKET,
            option,
            std::ptr::from_mut(&mut timeout).cast(),
            &mut len,
        )
    };
    if result != 0 || (timeout.tv_sec == 0 && timeout.tv_usec == 0) {
        return None;
    }
    let secs = u64::try_from(timeout.tv_sec).ok()?;
    let micros = u64::try_from(timeout.tv_usec).ok()?;
    Some(std::time::Duration::from_secs(secs) + std::time::Duration::from_micros(micros))
}

/// The transport uses the OS timeout instead of the PHP stream timeout.
/// Start the deadline on the first wait and keep it across wakeups.
fn wait_for_socket(
    fd: std::os::unix::io::RawFd,
    events: libc::c_short,
    timeout_option: libc::c_int,
    deadline: &std::cell::OnceCell<Option<std::time::Instant>>,
) -> io::Result<bool> {
    let deadline = deadline.get_or_init(|| {
        socket_timeout(fd, timeout_option)
            .and_then(|timeout| std::time::Instant::now().checked_add(timeout))
    });
    let wait = deadline.map(|end| {
        let remaining = end.saturating_duration_since(std::time::Instant::now());
        std::time::Duration::from_millis(
            remaining.as_micros().div_ceil(1000).min(u64::MAX as u128) as u64
        )
    });
    poll_for(fd, events, wait)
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
#[allow(unsafe_code, reason = "set the TCP socket option through libc")]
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
#[allow(unsafe_code, reason = "create and adopt a nonblocking OS socket")]
pub fn tcp_connect_async(host: &[u8], port: u16) -> Result<TcpStream, (i32, String)> {
    use std::os::unix::io::FromRawFd;
    let Some(addr) = resolve(host, port).into_iter().next() else {
        return Err((0, resolve_error(host)));
    };
    let family = if addr.is_ipv4() {
        libc::AF_INET
    } else {
        libc::AF_INET6
    };
    let address = SocketAddress::ip(&addr);
    let (address_ptr, len) = address.raw_parts();
    let fd = unsafe { libc::socket(family, libc::SOCK_STREAM, libc::IPPROTO_TCP) };
    if fd < 0 {
        let c = io::Error::last_os_error().raw_os_error().unwrap_or(0);
        return Err((c, err_text(c)));
    }
    // the socket must be non-blocking before connect for EINPROGRESS
    unsafe { libc::fcntl(fd, libc::F_SETFL, libc::O_NONBLOCK) };
    let rc = unsafe { libc::connect(fd, address_ptr, len) };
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

/// Keep the C address in its aligned structure until the socket call.
enum SocketAddress {
    V4(libc::sockaddr_in),
    V6(libc::sockaddr_in6),
}

impl SocketAddress {
    fn ip(addr: &SocketAddr) -> Self {
        match addr {
            SocketAddr::V4(addr) => Self::V4(crate::builtins::sockext::sockaddr_in(
                addr.ip().octets(),
                addr.port(),
            )),
            SocketAddr::V6(addr) => {
                let mut address = crate::builtins::sockext::sockaddr_in6(
                    addr.ip().octets(),
                    addr.port(),
                    addr.scope_id(),
                );
                address.sin6_flowinfo = addr.flowinfo();
                Self::V6(address)
            }
        }
    }

    fn raw_parts(&self) -> (*const libc::sockaddr, libc::socklen_t) {
        match self {
            Self::V4(addr) => (
                std::ptr::from_ref(addr).cast(),
                std::mem::size_of_val(addr) as _,
            ),
            Self::V6(addr) => (
                std::ptr::from_ref(addr).cast(),
                std::mem::size_of_val(addr) as _,
            ),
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
#[allow(
    unsafe_code,
    reason = "adopt a descriptor returned by the OS socket-pair call"
)]
pub fn adopt_fd(fd: std::os::unix::io::RawFd) -> Option<Sock> {
    use std::os::unix::io::FromRawFd;
    let _enter = handle().enter();
    let std = unsafe { std::net::TcpStream::from_raw_fd(fd) };
    std.set_nonblocking(true).ok()?;
    // SAFETY: the fd is owned by the returned std socket, which tokio takes
    TcpStream::from_std(std).ok().map(Sock::Tcp)
}

/// A php://fd stream over a listening socket retains its accept operation.
#[cfg(feature = "ext-parallel")]
pub(crate) fn listener_family(file: &std::fs::File) -> Option<Family> {
    use std::os::fd::AsRawFd;
    listening_family_fd(file.as_raw_fd())
}

/// `php://stdin` (and `php://fd`) on a listening socket: `S_IFSOCK` plus no
/// peer, so `stream_socket_accept` still works after proc_open dups it onto
/// the child (sapi/cli 022.phpt). `Ok` takes ownership of `fd`.
#[allow(
    unsafe_code,
    reason = "adopt a listening descriptor into a tokio socket"
)]
pub fn adopt_listening_socket(
    fd: std::os::unix::io::RawFd,
) -> Result<Sock, std::os::unix::io::RawFd> {
    use std::os::fd::{FromRawFd, IntoRawFd};
    let Some(family) = listening_family_fd(fd) else {
        return Err(fd);
    };
    let _enter = handle().enter();
    // SAFETY: the caller owns `fd` and transfers it on the Ok path. A negative
    // error means the descriptor was already closed.
    let owned = unsafe { std::os::unix::io::OwnedFd::from_raw_fd(fd) };
    let adopted = match family {
        Family::Tcp => {
            let socket = std::net::TcpListener::from(owned);
            if socket.set_nonblocking(true).is_err() {
                return Err(socket.into_raw_fd());
            }
            TcpListener::from_std(socket).ok().map(Sock::ListenerTcp)
        }
        Family::Unix => {
            let socket = std::os::unix::net::UnixListener::from(owned);
            if socket.set_nonblocking(true).is_err() {
                return Err(socket.into_raw_fd());
            }
            UnixListener::from_std(socket).ok().map(Sock::ListenerUnix)
        }
        Family::Udp | Family::UnixDgram => None,
    };
    match adopted {
        Some(sock) => Ok(sock),
        None => Err(-1),
    }
}

#[allow(
    unsafe_code,
    reason = "inspect the socket type and local address of a live descriptor"
)]
fn listening_family_fd(fd: std::os::unix::io::RawFd) -> Option<Family> {
    let mut listening: libc::c_int = 0;
    let mut len = std::mem::size_of_val(&listening) as libc::socklen_t;
    let status = unsafe {
        libc::getsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_ACCEPTCONN,
            (&mut listening as *mut libc::c_int).cast(),
            &mut len,
        )
    };
    let mut address = std::mem::MaybeUninit::<libc::sockaddr_storage>::zeroed();
    let mut len = std::mem::size_of::<libc::sockaddr_storage>() as libc::socklen_t;
    if status != 0 {
        // Darwin does not implement SO_ACCEPTCONN. Only a stream socket
        // without a peer can be a listener.
        let mut kind: libc::c_int = 0;
        let mut kind_len = std::mem::size_of_val(&kind) as libc::socklen_t;
        let status = unsafe {
            libc::getsockopt(
                fd,
                libc::SOL_SOCKET,
                libc::SO_TYPE,
                (&mut kind as *mut libc::c_int).cast(),
                &mut kind_len,
            )
        };
        if status != 0 || kind != libc::SOCK_STREAM {
            return None;
        }
        let peer = unsafe { libc::getpeername(fd, address.as_mut_ptr().cast(), &mut len) };
        if peer == 0 || std::io::Error::last_os_error().raw_os_error() != Some(libc::ENOTCONN) {
            return None;
        }
        len = std::mem::size_of::<libc::sockaddr_storage>() as libc::socklen_t;
    } else if listening == 0 {
        return None;
    }
    let status = unsafe { libc::getsockname(fd, address.as_mut_ptr().cast(), &mut len) };
    if status != 0 {
        return None;
    }
    match unsafe { address.assume_init() }.ss_family as libc::c_int {
        libc::AF_INET | libc::AF_INET6 => Some(Family::Tcp),
        libc::AF_UNIX => Some(Family::Unix),
        _ => None,
    }
}

#[cfg(feature = "ext-parallel")]
pub(crate) fn adopt_listener(file: std::fs::File, family: Family) -> std::io::Result<Sock> {
    let _enter = handle().enter();
    let fd: std::os::fd::OwnedFd = file.into();
    match family {
        Family::Tcp => {
            let socket = std::net::TcpListener::from(fd);
            socket.set_nonblocking(true)?;
            TcpListener::from_std(socket).map(Sock::ListenerTcp)
        }
        Family::Unix => {
            let socket = std::os::unix::net::UnixListener::from(fd);
            socket.set_nonblocking(true)?;
            UnixListener::from_std(socket).map(Sock::ListenerUnix)
        }
        Family::Udp | Family::UnixDgram => unreachable!("only stream sockets can listen"),
    }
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
#[allow(unsafe_code, reason = "create and configure an OS UDP socket")]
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

#[allow(unsafe_code, reason = "decode the aligned storage written by recvfrom")]
fn recv_address_text(address: &libc::sockaddr_storage, len: libc::socklen_t) -> Option<Vec<u8>> {
    if len == 0 {
        return Some(Vec::new());
    }
    let raw = std::ptr::from_ref(address);
    match libc::c_int::from(address.ss_family) {
        libc::AF_INET => {
            let address = unsafe { &*raw.cast::<libc::sockaddr_in>() };
            let ip = std::net::Ipv4Addr::from(address.sin_addr.s_addr.to_ne_bytes());
            Some(sockaddr_text(&SocketAddr::from((
                ip,
                u16::from_be(address.sin_port),
            ))))
        }
        libc::AF_INET6 => {
            let address = unsafe { &*raw.cast::<libc::sockaddr_in6>() };
            let ip = std::net::Ipv6Addr::from(address.sin6_addr.s6_addr);
            Some(sockaddr_text(&SocketAddr::from((
                ip,
                u16::from_be(address.sin6_port),
            ))))
        }
        libc::AF_UNIX => {
            let address = unsafe { &*raw.cast::<libc::sockaddr_un>() };
            let path_len =
                (len as usize).saturating_sub(std::mem::offset_of!(libc::sockaddr_un, sun_path));
            let path = &address.sun_path[..path_len.min(address.sun_path.len())];
            let path_end = if path.first() == Some(&0) {
                // Linux abstract names retain their leading and embedded NUL bytes.
                path.len()
            } else {
                path.iter()
                    .position(|byte| *byte == 0)
                    .unwrap_or(path.len())
            };
            Some(
                path[..path_end]
                    .iter()
                    .map(|byte| byte.to_ne_bytes()[0])
                    .collect(),
            )
        }
        _ => None,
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
        #[cfg(feature = "native-openssl")]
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
        #[cfg(feature = "native-openssl")]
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
    /// A plain descriptor stream can change the OS blocking mode without
    /// changing xp_socket.c's cached `is_blocked` for this socket stream.
    #[cfg(all(unix, feature = "ext-ev"))]
    pub(crate) ev_fd_blocked: Option<bool>,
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
    /// A TLS session whose handshake is being driven one poll at a time by
    /// `stream_socket_enable_crypto` on a non-blocking stream; `sock` is
    /// `Sock::None` while it lives here.
    #[cfg(feature = "native-openssl")]
    pub pending_tls: Option<tls::PendingTls>,
    /// `sslsock->connect_timeout`: the connect-time timeout, used as the
    /// client handshake deadline by `stream_socket_enable_crypto`.
    pub connect_timeout: Option<std::time::Duration>,
    /// The PHP resource id of the stream that owns this socket, so a TLS
    /// renegotiation callback can be handed that same resource.
    pub owner_id: i64,
}

impl NetSocket {
    /// An idle HTTP connection has neither pending application data nor EOF.
    #[allow(
        unsafe_code,
        reason = "peek one byte from the owned nonblocking TCP socket"
    )]
    pub(crate) fn is_idle_http_connection(&mut self) -> bool {
        if self.eof || self.fatal || self.timed_out {
            return false;
        }
        match &mut self.sock {
            Sock::Tcp(_) => {
                let mut byte = 0u8;
                let received = unsafe {
                    libc::recv(
                        self.sock.fd(),
                        (&mut byte as *mut u8).cast(),
                        1,
                        libc::MSG_PEEK | libc::MSG_DONTWAIT,
                    )
                };
                received < 0 && is_would_block(&io::Error::last_os_error())
            }
            #[cfg(feature = "native-openssl")]
            Sock::Tls(stream) => stream.is_idle(),
            _ => false,
        }
    }

    /// CHECK_LIVENESS must not consume data or block, even for blocking streams.
    #[allow(unsafe_code, reason = "query the OS socket without consuming data")]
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
    pub(crate) fn set_stream_blocking(&mut self, block: bool) {
        self.blocked = block;
        #[cfg(all(unix, feature = "ext-ev"))]
        {
            self.ev_fd_blocked = None;
        }
    }

    pub fn new(sock: Sock) -> NetSocket {
        NetSocket {
            sock,
            blocked: true,
            #[cfg(all(unix, feature = "ext-ev"))]
            ev_fd_blocked: None,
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
            #[cfg(feature = "native-openssl")]
            pending_tls: None,
            connect_timeout: None,
            owner_id: 0,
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
            #[cfg(feature = "native-openssl")]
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
            #[cfg(feature = "native-openssl")]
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

    /// `sock_sendto` sends through the transport without writing to the stream buffer.
    #[allow(unsafe_code, reason = "send a byte slice through the OS socket ABI")]
    pub fn send_to(&self, data: &[u8], oob: bool, target: Option<SocketAddr>) -> io::Result<usize> {
        let fd = self.raw_fd();
        let target = target.as_ref().map(SocketAddress::ip);
        let mut flags = libc::MSG_DONTWAIT | libc::MSG_NOSIGNAL;
        if oob {
            flags |= libc::MSG_OOB;
        }
        let deadline = std::cell::OnceCell::new();
        loop {
            let rc = unsafe {
                match &target {
                    Some(address) => {
                        let (address, len) = address.raw_parts();
                        libc::sendto(fd, data.as_ptr().cast(), data.len(), flags, address, len)
                    }
                    None => libc::send(fd, data.as_ptr().cast(), data.len(), flags),
                }
            };
            if rc >= 0 {
                return Ok(rc as usize);
            }
            let error = io::Error::last_os_error();
            if !self.blocked || !is_would_block(&error) {
                return Err(error);
            }
            if !wait_for_socket(fd, libc::POLLOUT, libc::SO_SNDTIMEO, &deadline)? {
                return Err(error);
            }
        }
    }

    /// The transport receive bypasses stream buffers and their timeout bookkeeping.
    #[allow(
        unsafe_code,
        reason = "receive bytes and an optional address through the OS socket ABI"
    )]
    pub fn recv_from(
        &self,
        n: usize,
        flags: i64,
        want_address: bool,
    ) -> io::Result<(Vec<u8>, Option<Vec<u8>>)> {
        const STREAM_OOB: i64 = 1;
        const STREAM_PEEK: i64 = 2;

        let fd = self.raw_fd();
        let mut recv_flags = libc::MSG_DONTWAIT;
        let events = if flags & STREAM_OOB != 0 {
            recv_flags |= libc::MSG_OOB;
            libc::POLLPRI
        } else {
            libc::POLLIN
        };
        if flags & STREAM_PEEK != 0 {
            recv_flags |= libc::MSG_PEEK;
        }
        let mut buf = vec![0; n];
        let mut address: libc::sockaddr_storage = unsafe { std::mem::zeroed() };
        let deadline = std::cell::OnceCell::new();
        loop {
            let mut len = std::mem::size_of_val(&address) as libc::socklen_t;
            let count = unsafe {
                if want_address {
                    libc::recvfrom(
                        fd,
                        buf.as_mut_ptr().cast(),
                        buf.len(),
                        recv_flags,
                        std::ptr::from_mut(&mut address).cast(),
                        &mut len,
                    )
                } else {
                    libc::recv(fd, buf.as_mut_ptr().cast(), buf.len(), recv_flags)
                }
            };
            if count >= 0 {
                buf.truncate(count as usize);
                let peer = if want_address {
                    recv_address_text(&address, len)
                } else {
                    None
                };
                return Ok((buf, peer));
            }
            let error = io::Error::last_os_error();
            if !self.blocked || !is_would_block(&error) {
                return Err(error);
            }
            if !wait_for_socket(fd, events, libc::SO_RCVTIMEO, &deadline)? {
                return Err(error);
            }
        }
    }

    /// `php_openssl_sockop_close`: a completed TLS session sends a
    /// close_notify before the socket is closed.
    pub fn close_tls(&mut self) {
        #[cfg(feature = "native-openssl")]
        if let Sock::Tls(t) = &mut self.sock {
            t.shutdown_to_peer();
        }
    }

    /// `stream_socket_shutdown`; `how` is STREAM_SHUT_*.
    #[allow(unsafe_code, reason = "shut down the OS socket")]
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
        #[cfg(feature = "native-openssl")]
        if let Some(p) = &self.pending_tls {
            return p.raw_fd();
        }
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
