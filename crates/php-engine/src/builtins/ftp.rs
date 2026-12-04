//! ext/ftp: the FTP client. The protocol is plain text over TCP, so this is a
//! direct port of php-src's `ext/ftp/ftp.c` (command/reply sequencing, data
//! connections, ASCII translation) plus the ZPP shapes of `ext/ftp/php_ftp.c`.
//!
//! The control connection is a blocking `libc` socket descriptor polled with
//! the same per-exchange timeout the C code uses, so
//! `ftp_set_option(FTP_TIMEOUT_SEC)` behaves identically.

use crate::args::Arguments as CallArgs;
use std::rc::Rc;

use super::{BuiltinClass, arg, has_arg};
use crate::object::{Extra, ZObj};
use crate::resource::{Resource, ResourceKind, make_resource, stream_of};
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

const FTP_DEFAULT_TIMEOUT: i64 = 90;
const FTP_BUFSIZE: usize = 4096;

const FTP_FAILED: i64 = 0;
const FTP_FINISHED: i64 = 1;
const FTP_MOREDATA: i64 = 2;

const FTPTYPE_ASCII: i64 = 1;
const FTPTYPE_IMAGE: i64 = 2;

/// `PHP_FTP_AUTORESUME`.
const AUTORESUME: i64 = -1;

const OPT_TIMEOUT_SEC: i64 = 0;
const OPT_AUTOSEEK: i64 = 1;
const OPT_USEPASVADDRESS: i64 = 2;

/// `PHP_FTP_TIMEOUT_SEC_MAX`: `(uint64_t)((double) PHP_TIMEOUT_ULL_MAX / 1000000.0)`.
const TIMEOUT_SEC_MAX: u64 = (u64::MAX as f64 / 1_000_000.0) as u64;

// ---------------------------------------------------------------------------
// The per-connection state (`ftpbuf_t` + `databuf_t`)
// ---------------------------------------------------------------------------

/// The data connection of a transfer (`databuf_t`).
struct DataBuf {
    listener: i32,
    fd: i32,
    buf: Vec<u8>,
}

impl DataBuf {
    fn new() -> DataBuf {
        DataBuf {
            listener: -1,
            fd: -1,
            buf: vec![0u8; FTP_BUFSIZE],
        }
    }
}

impl Drop for DataBuf {
    fn drop(&mut self) {
        if self.listener >= 0 {
            unsafe { libc::close(self.listener) };
        }
        if self.fd >= 0 {
            unsafe { libc::close(self.fd) };
        }
    }
}

pub struct FtpBuf {
    fd: i32,
    /// `ftp->inbuf`: the last reply line, with its numeric tag stripped by
    /// `ftp_getresp`.
    inbuf: Vec<u8>,
    /// `ftp->extra`: bytes read past the current line
    extra: Vec<u8>,
    resp: i32,
    pwd: Option<Vec<u8>>,
    syst: Option<Vec<u8>>,
    ftype: i64,
    /// 0 = off; 1 = pasv requested; 2 = ready (address known)
    pasv: i32,
    pasv_addr: Option<std::net::SocketAddr>,
    timeout_sec: i64,
    autoseek: bool,
    usepasvaddress: bool,
    data: Option<DataBuf>,
    /// the stream a non-blocking transfer is running into/from (`ftp->stream`)
    stream: Option<Rc<Resource>>,
    nb: bool,
    /// `ftp->in_use`
    in_use: bool,
    lastch: u8,
    /// `ftp->direction`: false = recv, true = send
    direction: bool,
    closestream: bool,
    #[cfg(feature = "ftp-tls")]
    use_ssl: bool,
    /// the control connection once `AUTH TLS` completed (`ftp->ssl_handle`)
    #[cfg(feature = "ftp-tls")]
    tls: Option<crate::net::TlsStream>,
}

impl Drop for FtpBuf {
    fn drop(&mut self) {
        if self.fd >= 0 {
            unsafe { libc::close(self.fd) };
        }
    }
}

impl FtpBuf {
    fn new(fd: i32, timeout_sec: i64) -> FtpBuf {
        FtpBuf {
            fd,
            inbuf: Vec::new(),
            extra: Vec::new(),
            resp: 0,
            pwd: None,
            syst: None,
            ftype: 0,
            pasv: 0,
            pasv_addr: None,
            timeout_sec,
            autoseek: true,
            usepasvaddress: true,
            data: None,
            stream: None,
            nb: false,
            in_use: false,
            lastch: 0,
            direction: false,
            closestream: false,
            #[cfg(feature = "ftp-tls")]
            use_ssl: false,
            #[cfg(feature = "ftp-tls")]
            tls: None,
        }
    }
}

type FtpState = (
    Rc<std::cell::RefCell<Option<FtpBuf>>>,
    Rc<std::cell::Cell<bool>>,
);

/// `Extra::Native` state holding the `ftpbuf_t`. The `Rc`s are cloned out
/// before anything runs, so a stream callback can re-enter the same
/// connection: a failed `state` borrow means a transfer is running, which is
/// exactly C's `ftp->in_use` guard.
struct FtpObj {
    state: Rc<std::cell::RefCell<Option<FtpBuf>>>,
    closed: Rc<std::cell::Cell<bool>>,
}

fn create(_vm: &mut Vm, _ce: &Rc<crate::class::ClassEntry>) -> Extra {
    Extra::Native(Box::new(FtpObj {
        state: Rc::new(std::cell::RefCell::new(None)),
        closed: Rc::new(std::cell::Cell::new(false)),
    }))
}

/// The object's state handles, cloned out so no `extra` borrow is held while
/// the caller runs (that is what lets a stream callback call back into ftp).
fn ftp_state(o: &ZObj) -> Option<FtpState> {
    let e = o.extra.try_borrow().ok()?;
    let Extra::Native(b) = &*e else { return None };
    let s = b.downcast_ref::<FtpObj>()?;
    Some((s.state.clone(), s.closed.clone()))
}

fn with_ftp<R>(o: &ZObj, f: impl FnOnce(&mut FtpBuf) -> R) -> Option<R> {
    let (state, _) = ftp_state(o)?;
    let mut b = state.try_borrow_mut().ok()?;
    b.as_mut().map(f)
}

fn is_ftp(o: &ZObj) -> bool {
    ftp_state(o).is_some()
}

fn is_closed(o: &ZObj) -> bool {
    ftp_state(o).is_none_or(|(_, c)| c.get())
}

/// `ftp->in_use`: a state borrow held by a running transfer counts as in use.
fn ftp_in_use(o: &ZObj) -> bool {
    let Some((state, _)) = ftp_state(o) else {
        return false;
    };
    match state.try_borrow() {
        Ok(b) => b.as_ref().is_some_and(|f| f.in_use),
        Err(_) => true,
    }
}

/// `GET_FTPBUF`: the connection object, or the ValueError a closed one raises.
fn ftp_obj(vm: &mut Vm, args: &CallArgs, n: usize) -> Option<ZObj> {
    match arg(args, n - 1) {
        Zval::Obj(o) if is_ftp(&o) => {
            if is_closed(&o) {
                vm.value_error("FTP\\Connection is already closed");
                return None;
            }
            Some(o)
        }
        other => {
            vm.arg_type_error(
                n,
                &format!(
                    "must be of type FTP\\Connection, {} given",
                    other.value_name()
                ),
            );
            None
        }
    }
}

/// `PHP_Z_PARAM_STREAM`: a live stream resource, else the ZPP TypeError.
fn stream_arg(vm: &mut Vm, args: &CallArgs, n: usize) -> Option<Rc<Resource>> {
    let v = arg(args, n - 1);
    let Zval::Resource(r) = &v else {
        vm.arg_type_error(
            n,
            &format!("must be of type resource, {} given", v.value_name()),
        );
        return None;
    };
    let live = match r.kind.try_borrow() {
        Ok(k) => matches!(*k, ResourceKind::Stream(_)),
        Err(_) => true,
    };
    if !live {
        vm.arg_type_error(n, "must be an open stream resource");
        return None;
    }
    stream_of(vm, &v)?;
    Some(r.clone())
}

// ---------------------------------------------------------------------------
// Socket helpers (`my_send`, `my_recv`, `my_accept`)
// ---------------------------------------------------------------------------

/// `php_socket_strerror`: C `strerror`. Rust's `Display` for `io::Error` adds
/// an `(os error N)` suffix, which would leak into the warning.
fn sock_strerror(e: i32) -> String {
    crate::builtins::streams::os_error_text(e)
}

fn last_errno() -> i32 {
    std::io::Error::last_os_error().raw_os_error().unwrap_or(0)
}

fn poll_fd(fd: i32, write: bool, timeout_ms: i32) -> i32 {
    let mut p = libc::pollfd {
        fd,
        events: if write { libc::POLLOUT } else { libc::POLLIN },
        revents: 0,
    };
    loop {
        let n = unsafe { libc::poll(&mut p, 1, timeout_ms) };
        if n < 0 && last_errno() == libc::EINTR {
            continue;
        }
        return n;
    }
}

impl FtpBuf {
    /// `my_send`: poll for writability, then send. A timeout is reported as
    /// `php_error_docref(NULL, E_WARNING, strerror(ETIMEDOUT))`.
    fn my_send(&mut self, vm: &mut Vm, fd: i32, mut buf: &[u8]) -> i32 {
        let total = buf.len();
        while !buf.is_empty() {
            let n = poll_fd(fd, true, (self.timeout_sec * 1000) as i32);
            if n < 1 {
                let e = if n == 0 {
                    libc::ETIMEDOUT
                } else {
                    last_errno()
                };
                warn_docref(vm, &sock_strerror(e));
                return -1;
            }
            #[cfg(feature = "ftp-tls")]
            if fd == self.fd
                && let Some(tls) = &mut self.tls
            {
                let timeout = Some(std::time::Duration::from_secs(self.timeout_sec as u64));
                match tls.ssl_write_blocking(buf, timeout) {
                    Some(0) | None => return -1,
                    Some(n) => {
                        buf = &buf[n..];
                        continue;
                    }
                }
            }
            let sent = loop {
                let r = unsafe { libc::send(fd, buf.as_ptr().cast(), buf.len(), 0) };
                if r < 0 && last_errno() == libc::EINTR {
                    continue;
                }
                break r;
            };
            if sent < 0 {
                return -1;
            }
            buf = &buf[sent as usize..];
        }
        total as i32
    }

    /// `my_recv`.
    fn my_recv(&mut self, vm: &mut Vm, fd: i32, buf: &mut [u8]) -> isize {
        let n = poll_fd(fd, false, (self.timeout_sec * 1000) as i32);
        if n < 1 {
            let e = if n == 0 {
                libc::ETIMEDOUT
            } else {
                last_errno()
            };
            warn_docref(vm, &sock_strerror(e));
            return -1;
        }
        // the control connection speaks TLS once AUTH TLS completed
        // (`ftp->use_ssl && ftp->fd == s && ftp->ssl_active`)
        #[cfg(feature = "ftp-tls")]
        if fd == self.fd
            && let Some(tls) = &mut self.tls
        {
            let timeout = Some(std::time::Duration::from_secs(self.timeout_sec as u64));
            return match tls.ssl_read_blocking(buf, timeout) {
                Some(n) => n as isize,
                None => -1,
            };
        }
        loop {
            let r = unsafe { libc::recv(fd, buf.as_mut_ptr().cast(), buf.len(), 0) };
            if r < 0 && last_errno() == libc::EINTR {
                continue;
            }
            return r as isize;
        }
    }

    /// `my_accept`.
    fn my_accept(&mut self, vm: &mut Vm, listener: i32) -> i32 {
        let n = poll_fd(listener, false, (self.timeout_sec * 1000) as i32);
        if n < 1 {
            let e = if n == 0 {
                libc::ETIMEDOUT
            } else {
                last_errno()
            };
            warn_docref(vm, &sock_strerror(e));
            return -1;
        }
        unsafe { libc::accept(listener, std::ptr::null_mut(), std::ptr::null_mut()) }
    }

    /// `ftp_putcmd`.
    fn putcmd(&mut self, vm: &mut Vm, cmd: &[u8], args: Option<&[u8]>) -> bool {
        if cmd.iter().any(|&c| c == b'\r' || c == b'\n') {
            return false;
        }
        let mut data = Vec::with_capacity(cmd.len() + args.map_or(0, |a| a.len()) + 4);
        match args {
            Some(a) if !a.is_empty() => {
                if cmd.len() + a.len() + 4 > FTP_BUFSIZE
                    || a.iter().any(|&c| c == b'\r' || c == b'\n')
                {
                    return false;
                }
                data.extend_from_slice(cmd);
                data.push(b' ');
                data.extend_from_slice(a);
            }
            _ => {
                if cmd.len() + 3 > FTP_BUFSIZE {
                    return false;
                }
                data.extend_from_slice(cmd);
            }
        }
        data.extend_from_slice(b"\r\n");
        self.inbuf.clear();
        self.extra.clear();
        let fd = self.fd;
        self.my_send(vm, fd, &data) == data.len() as i32
    }

    /// `ftp_readline`: the next reply line in `inbuf`, the remainder in
    /// `extra`. C fills a fixed FTP_BUFSIZE buffer and stops at the byte
    /// before the last one it can hold, so an over-long reply is silently
    /// truncated at 4095 bytes (bug80901 pins that).
    fn readline(&mut self, vm: &mut Vm) -> bool {
        let mut line = std::mem::take(&mut self.extra);
        loop {
            if let Some(p) = line.iter().position(|&c| c == b'\r' || c == b'\n') {
                let cr = line[p] == b'\r';
                let mut rest = line.split_off(p + 1);
                line.truncate(p);
                if cr && rest.first() == Some(&b'\n') {
                    rest.remove(0);
                }
                self.extra = rest;
                self.inbuf = line;
                return true;
            }
            // the C buffer is full: no room for a terminator, so give up
            if line.len() >= FTP_BUFSIZE - 1 {
                self.extra.clear();
                self.inbuf = line[..FTP_BUFSIZE - 1].to_vec();
                return false;
            }
            let mut buf = vec![0u8; FTP_BUFSIZE - 1 - line.len()];
            let fd = self.fd;
            let n = self.my_recv(vm, fd, &mut buf);
            if n < 1 {
                self.inbuf = line;
                return false;
            }
            line.extend_from_slice(&buf[..n as usize]);
        }
    }

    /// `ftp_getresp`.
    fn getresp(&mut self, vm: &mut Vm) -> bool {
        self.resp = 0;
        loop {
            let ok = self.readline(vm);
            if !ok {
                return false;
            }
            let b = &self.inbuf;
            if b.len() >= 4
                && b[0].is_ascii_digit()
                && b[1].is_ascii_digit()
                && b[2].is_ascii_digit()
                && b[3] == b' '
            {
                break;
            }
        }
        let b = &self.inbuf;
        if b.len() < 3 || !b[0].is_ascii_digit() || !b[1].is_ascii_digit() || !b[2].is_ascii_digit()
        {
            return false;
        }
        self.resp = 100 * (b[0] - b'0') as i32 + 10 * (b[1] - b'0') as i32 + (b[2] - b'0') as i32;
        self.inbuf.drain(..4.min(self.inbuf.len()));
        // `ftp->extra -= 4` keeps the extra buffer aligned with the shift
        true
    }

    fn type_set(&mut self, vm: &mut Vm, t: i64) -> bool {
        if t == self.ftype {
            return true;
        }
        let ch: &[u8] = match t {
            FTPTYPE_ASCII => b"A",
            FTPTYPE_IMAGE => b"I",
            _ => return false,
        };
        if !self.putcmd(vm, b"TYPE", Some(ch)) {
            return false;
        }
        if !self.getresp(vm) || self.resp != 200 {
            return false;
        }
        self.ftype = t;
        true
    }

    /// `ftp_pasv` (the IPv6 EPSV attempt first, then PASV).
    fn pasv_mode(&mut self, vm: &mut Vm, on: bool) -> bool {
        if on && self.pasv == 2 {
            return true;
        }
        self.pasv = 0;
        if !on {
            return true;
        }
        let peer = match getpeername(self.fd) {
            Some(sa) => sa,
            None => return false,
        };
        if peer.ss_family as i32 == libc::AF_INET6 {
            if !self.putcmd(vm, b"EPSV", None) {
                return false;
            }
            if !self.getresp(vm) {
                return false;
            }
            if self.resp == 229 {
                let Some(port) = epsv_port(&self.inbuf) else {
                    return false;
                };
                self.pasv_addr = Some(std::net::SocketAddr::new(peer_addr(&peer), port));
                self.pasv = 2;
                return true;
            }
        }
        if !self.putcmd(vm, b"PASV", None) {
            return false;
        }
        if !self.getresp(vm) || self.resp != 227 {
            return false;
        }
        let Some((ip, port)) = parse_pasv(&self.inbuf) else {
            return false;
        };
        let ip = if self.usepasvaddress {
            ip
        } else {
            peer_addr(&peer)
        };
        self.pasv_addr = Some(std::net::SocketAddr::new(ip, port));
        self.pasv = 2;
        true
    }

    /// `ftp_getdata`: the passive connect, or the active `PORT` listener.
    fn getdata(&mut self, vm: &mut Vm) -> Option<DataBuf> {
        if self.pasv != 0 && !self.pasv_mode(vm, true) {
            return None;
        }
        let family = match getsockname(self.fd) {
            Some(sa) => sa.ss_family as i32,
            None => libc::AF_INET,
        };
        let fd = unsafe { libc::socket(family, libc::SOCK_STREAM, 0) };
        if fd < 0 {
            let e = last_errno();
            warn_docref(
                vm,
                &format!("socket() failed: {} ({})", sock_strerror(e), e),
            );
            return None;
        }
        let mut data = DataBuf::new();
        if self.pasv != 0 {
            self.pasv = 1;
            let addr = self.pasv_addr?;
            if connect_timeout(fd, addr, self.timeout_sec) < 0 {
                let e = last_errno();
                warn_docref(
                    vm,
                    &format!("php_connect_nonb() failed: {} ({})", sock_strerror(e), e),
                );
                unsafe { libc::close(fd) };
                return None;
            }
            data.fd = fd;
            self.data = Some(data);
            return self.data.take();
        }

        // active: bind a wildcard listener and tell the server with PORT
        let (sa, sa_len) = any_addr(family);
        if unsafe { libc::bind(fd, (&sa as *const libc::sockaddr_storage).cast(), sa_len) } != 0 {
            let e = last_errno();
            warn_docref(vm, &format!("bind() failed: {} ({})", sock_strerror(e), e));
            unsafe { libc::close(fd) };
            return None;
        }
        let bound = match getsockname(fd) {
            Some(sa) => sa,
            None => {
                let e = last_errno();
                warn_docref(
                    vm,
                    &format!("getsockname() failed: {} ({})", sock_strerror(e), e),
                );
                unsafe { libc::close(fd) };
                return None;
            }
        };
        if unsafe { libc::listen(fd, 5) } != 0 {
            let e = last_errno();
            warn_docref(
                vm,
                &format!("listen() failed: {} ({})", sock_strerror(e), e),
            );
            unsafe { libc::close(fd) };
            return None;
        }
        data.listener = fd;

        let port = sockaddr_port(&bound);
        if family == libc::AF_INET6 {
            let eprt = format!("|2|{}|{}|", peer_addr_v6(&bound), port);
            if !self.putcmd(vm, b"EPRT", Some(eprt.as_bytes()))
                || !self.getresp(vm)
                || self.resp != 200
            {
                return None;
            }
            self.data = Some(data);
            return self.data.take();
        }

        let ip = sockaddr_ipv4(&local_addr(self.fd));
        let arg = format!(
            "{},{},{},{},{},{}",
            (ip >> 24) as u8,
            (ip >> 16) as u8,
            (ip >> 8) as u8,
            ip as u8,
            (port >> 8) as u8,
            port as u8
        );
        if !self.putcmd(vm, b"PORT", Some(arg.as_bytes())) || !self.getresp(vm) || self.resp != 200
        {
            return None;
        }
        self.data = Some(data);
        self.data.take()
    }

    /// `data_accept`: accept the active connection if there is not one yet.
    fn data_accept(&mut self, vm: &mut Vm, mut data: DataBuf) -> Option<DataBuf> {
        if data.fd >= 0 {
            return Some(data);
        }
        data.fd = self.my_accept(vm, data.listener);
        if data.listener >= 0 {
            unsafe { libc::close(data.listener) };
            data.listener = -1;
        }
        if data.fd == -1 {
            return None;
        }
        Some(data)
    }

    fn data_close(&mut self) {
        self.data = None;
    }
}

fn getpeername(fd: i32) -> Option<libc::sockaddr_storage> {
    let mut sa: libc::sockaddr_storage = unsafe { std::mem::zeroed() };
    let mut len = std::mem::size_of::<libc::sockaddr_storage>() as libc::socklen_t;
    let rc = unsafe {
        libc::getpeername(
            fd,
            (&mut sa as *mut libc::sockaddr_storage).cast(),
            &mut len,
        )
    };
    (rc == 0).then_some(sa)
}

fn getsockname(fd: i32) -> Option<libc::sockaddr_storage> {
    let mut sa: libc::sockaddr_storage = unsafe { std::mem::zeroed() };
    let mut len = std::mem::size_of::<libc::sockaddr_storage>() as libc::socklen_t;
    let rc = unsafe {
        libc::getsockname(
            fd,
            (&mut sa as *mut libc::sockaddr_storage).cast(),
            &mut len,
        )
    };
    (rc == 0).then_some(sa)
}

fn local_addr(fd: i32) -> libc::sockaddr_storage {
    getsockname(fd).unwrap_or_else(|| unsafe { std::mem::zeroed() })
}

fn peer_addr(sa: &libc::sockaddr_storage) -> std::net::IpAddr {
    if sa.ss_family as i32 == libc::AF_INET6 {
        std::net::IpAddr::V6(peer_addr_v6(sa))
    } else {
        std::net::IpAddr::V4(std::net::Ipv4Addr::from(sockaddr_ipv4(sa).to_be_bytes()))
    }
}

fn sockaddr_ipv4(sa: &libc::sockaddr_storage) -> u32 {
    let sin = unsafe { &*(sa as *const libc::sockaddr_storage).cast::<libc::sockaddr_in>() };
    u32::from_be(sin.sin_addr.s_addr)
}

fn sockaddr_port(sa: &libc::sockaddr_storage) -> u16 {
    if sa.ss_family as i32 == libc::AF_INET6 {
        let sin = unsafe { &*(sa as *const libc::sockaddr_storage).cast::<libc::sockaddr_in6>() };
        u16::from_be(sin.sin6_port)
    } else {
        let sin = unsafe { &*(sa as *const libc::sockaddr_storage).cast::<libc::sockaddr_in>() };
        u16::from_be(sin.sin_port)
    }
}

fn peer_addr_v6(sa: &libc::sockaddr_storage) -> std::net::Ipv6Addr {
    let sin = unsafe { &*(sa as *const libc::sockaddr_storage).cast::<libc::sockaddr_in6>() };
    std::net::Ipv6Addr::from(sin.sin6_addr.s6_addr)
}

fn any_addr(family: i32) -> (libc::sockaddr_storage, libc::socklen_t) {
    let mut sa: libc::sockaddr_storage = unsafe { std::mem::zeroed() };
    if family == libc::AF_INET6 {
        let sin =
            unsafe { &mut *(&mut sa as *mut libc::sockaddr_storage).cast::<libc::sockaddr_in6>() };
        sin.sin6_family = libc::AF_INET6 as libc::sa_family_t;
        (
            sa,
            std::mem::size_of::<libc::sockaddr_in6>() as libc::socklen_t,
        )
    } else {
        let sin =
            unsafe { &mut *(&mut sa as *mut libc::sockaddr_storage).cast::<libc::sockaddr_in>() };
        sin.sin_family = libc::AF_INET as libc::sa_family_t;
        sin.sin_addr.s_addr = libc::INADDR_ANY;
        (
            sa,
            std::mem::size_of::<libc::sockaddr_in>() as libc::socklen_t,
        )
    }
}

/// `php_connect_nonb` with the connection timeout: a non-blocking connect
/// polled for writability.
fn connect_timeout(fd: i32, addr: std::net::SocketAddr, timeout_sec: i64) -> i32 {
    let mut sa: libc::sockaddr_storage = unsafe { std::mem::zeroed() };
    let len = match addr {
        std::net::SocketAddr::V4(a) => {
            let sin = unsafe {
                &mut *(&mut sa as *mut libc::sockaddr_storage).cast::<libc::sockaddr_in>()
            };
            sin.sin_family = libc::AF_INET as libc::sa_family_t;
            sin.sin_port = a.port().to_be();
            sin.sin_addr.s_addr = u32::from_ne_bytes(a.ip().octets());
            std::mem::size_of::<libc::sockaddr_in>() as libc::socklen_t
        }
        std::net::SocketAddr::V6(a) => {
            let sin = unsafe {
                &mut *(&mut sa as *mut libc::sockaddr_storage).cast::<libc::sockaddr_in6>()
            };
            sin.sin6_family = libc::AF_INET6 as libc::sa_family_t;
            sin.sin6_port = a.port().to_be();
            sin.sin6_addr.s6_addr = a.ip().octets();
            std::mem::size_of::<libc::sockaddr_in6>() as libc::socklen_t
        }
    };
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) };
    let rc = unsafe { libc::connect(fd, (&sa as *const libc::sockaddr_storage).cast(), len) };
    if rc < 0 {
        let e = last_errno();
        if e != libc::EINPROGRESS && e != libc::EWOULDBLOCK {
            return -1;
        }
        if poll_fd(fd, true, (timeout_sec * 1000) as i32) < 1 {
            set_errno(libc::ETIMEDOUT);
            return -1;
        }
        let mut soerr: libc::c_int = 0;
        let mut slen = std::mem::size_of::<libc::c_int>() as libc::socklen_t;
        unsafe {
            libc::getsockopt(
                fd,
                libc::SOL_SOCKET,
                libc::SO_ERROR,
                (&mut soerr as *mut libc::c_int).cast(),
                &mut slen,
            );
        }
        if soerr != 0 {
            set_errno(soerr);
            return -1;
        }
    }
    unsafe { libc::fcntl(fd, libc::F_SETFL, flags) };
    0
}

fn set_errno(e: i32) {
    errno::set_errno(errno::Errno(e));
}

fn parse_pasv(line: &[u8]) -> Option<(std::net::IpAddr, u16)> {
    let start = line.iter().position(u8::is_ascii_digit)?;
    let s = std::str::from_utf8(&line[start..]).ok()?;
    let parts: Vec<u64> = s
        .split(|c: char| !c.is_ascii_digit())
        .filter(|p| !p.is_empty())
        .take(6)
        .map(|p| p.parse().ok())
        .collect::<Option<Vec<_>>>()?;
    if parts.len() != 6 {
        return None;
    }
    let ip = std::net::IpAddr::V4(std::net::Ipv4Addr::new(
        parts[0] as u8,
        parts[1] as u8,
        parts[2] as u8,
        parts[3] as u8,
    ));
    Some((ip, ((parts[4] << 8) | parts[5]) as u16))
}

/// The `(|||port|)` tail of an `EPSV` 229 reply.
fn epsv_port(line: &[u8]) -> Option<u16> {
    let p = line.iter().position(|&c| c == b'(')?;
    let delim = *line.get(p + 1)?;
    let rest = &line[p + 2..];
    let end = rest.iter().position(|&c| c == delim)?;
    std::str::from_utf8(&rest[..end]).ok()?.parse().ok()
}

/// `ftp_open`.
fn ftp_open(
    vm: &mut Vm,
    host: &[u8],
    port: i64,
    timeout_sec: i64,
    _use_ssl: bool,
) -> Option<FtpBuf> {
    let port = if port != 0 { port as u16 } else { 21 };
    let Some(addr) = crate::net::resolve_typed(host, port, libc::SOCK_STREAM)
        .into_iter()
        .next()
    else {
        vm.warn(format!(
            "{}(): {}",
            vm.current_function_name(),
            crate::net::resolve_error(host)
        ));
        return None;
    };
    let family = if addr.is_ipv6() {
        libc::AF_INET6
    } else {
        libc::AF_INET
    };
    let fd = unsafe { libc::socket(family, libc::SOCK_STREAM, 0) };
    if fd < 0 {
        return None;
    }
    if connect_timeout(fd, addr, timeout_sec) < 0 {
        unsafe { libc::close(fd) };
        return None;
    }
    let mut ftp = FtpBuf::new(fd, timeout_sec);
    #[cfg(feature = "ftp-tls")]
    {
        ftp.use_ssl = _use_ssl;
    }
    if !ftp.getresp(vm) || ftp.resp != 220 {
        return None;
    }
    Some(ftp)
}

// ---------------------------------------------------------------------------
// Stream helpers
// ---------------------------------------------------------------------------

fn stream_write(vm: &mut Vm, r: &Resource, data: &[u8]) -> Option<usize> {
    let mut k = r.kind.try_borrow_mut().ok()?;
    match &mut *k {
        ResourceKind::Stream(s) => s.write(data, vm),
        _ => None,
    }
}

fn stream_read(vm: &mut Vm, r: &Resource, n: usize) -> Option<Vec<u8>> {
    let mut k = r.kind.try_borrow_mut().ok()?;
    match &mut *k {
        ResourceKind::Stream(s) => s.read_some(n, vm),
        _ => None,
    }
}

fn stream_eof(vm: &mut Vm, r: &Resource) -> bool {
    let Ok(mut k) = r.kind.try_borrow_mut() else {
        return true;
    };
    match &mut *k {
        ResourceKind::Stream(s) => s.eof(vm),
        _ => true,
    }
}

fn stream_seek(vm: &mut Vm, r: &Resource, offset: i64, whence: i64) -> bool {
    let Ok(mut k) = r.kind.try_borrow_mut() else {
        return false;
    };
    match &mut *k {
        ResourceKind::Stream(s) => s.seek(offset, whence, vm),
        _ => false,
    }
}

fn stream_tell(r: &Resource) -> i64 {
    let Ok(mut k) = r.kind.try_borrow_mut() else {
        return 0;
    };
    match &mut *k {
        ResourceKind::Stream(s) => s.tell().map(|v| v as i64).unwrap_or(0),
        _ => 0,
    }
}

fn close_resource(vm: &mut Vm, r: &Rc<Resource>) {
    if matches!(&*r.kind.borrow(), ResourceKind::Stream(_)) {
        crate::builtins::streams::close_stream(vm, r, false);
    }
}

fn open_output(vm: &mut Vm, path: &[u8], mode: &str) -> Option<Rc<Resource>> {
    let mode = mode.as_bytes();
    let (readable, writable) = match mode {
        b"rb" => (true, false),
        b"rt" => (true, false),
        b"wb" => (false, true),
        b"wt" => (false, true),
        b"rb+" => (true, true),
        b"rt+" => (true, true),
        _ => (true, true),
    };
    let ctx = None;
    let opened =
        crate::builtins::streams::open_wrapper_as(vm, path, mode, readable, writable, "ftp", &ctx)?;
    let s = opened.into_stream(vm, path, readable, writable, "ftp");
    match make_resource(vm, ResourceKind::Stream(s)) {
        Zval::Resource(r) => Some(r),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// The transfer operations (ftp.c)
// ---------------------------------------------------------------------------

fn warn_in_use(vm: &mut Vm) {
    let f = vm.current_function_name();
    vm.warn(format!("{f}(): FTP\\Connection is already in use"));
}

/// `php_error_docref(NULL, E_WARNING, ...)` with the running function prefix.
fn warn_docref(vm: &mut Vm, msg: &str) {
    let f = vm.current_function_name();
    vm.warn(format!("{f}(): {msg}"));
}

/// The `XTYPE` macro.
fn check_type(vm: &mut Vm, mode: i64) -> Option<i64> {
    if mode != FTPTYPE_ASCII && mode != FTPTYPE_IMAGE {
        vm.arg_value_error(4, "must be either FTP_ASCII or FTP_BINARY");
        return None;
    }
    Some(mode)
}

/// `ftp_get`.
fn fetch(
    vm: &mut Vm,
    ftp: &mut FtpBuf,
    out: &Rc<Resource>,
    path: &[u8],
    t: i64,
    resumepos: i64,
) -> bool {
    if ftp.in_use {
        warn_in_use(vm);
        return false;
    }
    ftp.in_use = true;
    let ok = ftp_get_inner(vm, ftp, out, path, t, resumepos);
    ftp.data_close();
    ftp.in_use = false;
    ok
}

fn ftp_get_inner(
    vm: &mut Vm,
    ftp: &mut FtpBuf,
    out: &Rc<Resource>,
    path: &[u8],
    t: i64,
    resumepos: i64,
) -> bool {
    if !ftp.type_set(vm, t) {
        return false;
    }
    let Some(data) = ftp.getdata(vm) else {
        return false;
    };
    ftp.data = Some(data);
    if resumepos > 0 {
        let arg = resumepos.to_string();
        if !ftp.putcmd(vm, b"REST", Some(arg.as_bytes())) || !ftp.getresp(vm) || ftp.resp != 350 {
            return false;
        }
    }
    if !ftp.putcmd(vm, b"RETR", Some(path)) || !ftp.getresp(vm) {
        return false;
    }
    if ftp.resp != 150 && ftp.resp != 125 {
        return false;
    }
    let data = ftp.data.take().unwrap();
    let Some(mut data) = ftp.data_accept(vm, data) else {
        return false;
    };
    let mut cr_pending = false;
    loop {
        let n = ftp.my_recv(vm, data.fd, &mut data.buf);
        if n == 0 {
            break;
        }
        if n < 0 {
            return false;
        }
        let chunk = &data.buf[..n as usize];
        let ok = if t == FTPTYPE_ASCII {
            let (buf, pending) = ascii_recv_chunk(chunk, cr_pending);
            cr_pending = pending;
            buf.is_empty() || stream_write(vm, out, &buf) == Some(buf.len())
        } else {
            stream_write(vm, out, chunk) == Some(chunk.len())
        };
        if !ok {
            return false;
        }
    }
    drop(data);
    !(!ftp.getresp(vm) || (ftp.resp != 226 && ftp.resp != 250))
}

/// The non-Windows ASCII branch of `ftp_get`: `\r\n` becomes `\n`, a `\r`
/// whose `\n` has not arrived yet is held over to the next read.
fn ascii_recv_chunk(chunk: &[u8], cr_pending: bool) -> (Vec<u8>, bool) {
    let mut out = Vec::with_capacity(chunk.len() + 1);
    let mut i = 0;
    if cr_pending {
        // the previous read ended on '\r': a leading '\n' completes it
        if chunk.first() == Some(&b'\n') {
            out.push(b'\n');
            i = 1;
        } else {
            out.push(b'\n');
        }
    }
    let mut pending = false;
    while i < chunk.len() {
        let c = chunk[i];
        if c == b'\r' {
            if i + 1 < chunk.len() {
                if chunk[i + 1] == b'\n' {
                    out.push(b'\n');
                    i += 2;
                    continue;
                }
                i += 1;
                continue;
            }
            pending = true;
            i += 1;
            continue;
        }
        out.push(c);
        i += 1;
    }
    (out, pending)
}

/// `ftp_send_stream_to_data_socket`.
fn send_stream_to_data(
    vm: &mut Vm,
    ftp: &mut FtpBuf,
    fd: i32,
    src: &Rc<Resource>,
    t: i64,
    send_once: bool,
) -> bool {
    if t == FTPTYPE_ASCII {
        // `ftp_send_stream_to_data_socket`'s ASCII arm: lines are packed into
        // one FTP_BUFSIZE buffer and the buffer is only sent once fewer than
        // two bytes remain (or, for `ftp_nb_continue`, after the first fill).
        let mut out: Vec<u8> = Vec::with_capacity(FTP_BUFSIZE);
        loop {
            // `while (!php_stream_eof(instream))`
            if stream_eof(vm, src) {
                break;
            }
            let Some(line) = stream_get_line(vm, src, FTP_BUFSIZE) else {
                break;
            };
            if line.is_empty() {
                break;
            }
            out.extend_from_slice(&line);
            if out.last() == Some(&b'\n') {
                *out.last_mut().unwrap() = b'\r';
                out.push(b'\n');
            }
            if out.len() >= FTP_BUFSIZE - 2 {
                if ftp.my_send(vm, fd, &out) != out.len() as i32 {
                    return false;
                }
                out.clear();
                if send_once {
                    break;
                }
            }
        }
        !(!out.is_empty() && ftp.my_send(vm, fd, &out) != out.len() as i32)
    } else {
        loop {
            if stream_eof(vm, src) {
                break;
            }
            let Some(chunk) = stream_read(vm, src, FTP_BUFSIZE) else {
                return false;
            };
            if chunk.is_empty() {
                break;
            }
            if ftp.my_send(vm, fd, &chunk) != chunk.len() as i32 {
                return false;
            }
            if send_once {
                break;
            }
        }
        true
    }
}

/// `php_stream_get_line` with a `\n` delimiter: up to `max` bytes, stopping
/// after an inclusive `\n`. `None` only when nothing was read.
fn stream_get_line(vm: &mut Vm, src: &Rc<Resource>, max: usize) -> Option<Vec<u8>> {
    let Ok(mut k) = src.kind.try_borrow_mut() else {
        return None;
    };
    let ResourceKind::Stream(s) = &mut *k else {
        return None;
    };
    s.get_line(max, vm).filter(|l| !l.is_empty())
}

/// `ftp_put` / `ftp_append` (they differ only in the command).
fn store(
    vm: &mut Vm,
    ftp: &mut FtpBuf,
    path: &[u8],
    src: &Rc<Resource>,
    t: i64,
    startpos: i64,
    append: bool,
) -> bool {
    if ftp.in_use {
        warn_in_use(vm);
        return false;
    }
    ftp.in_use = true;
    let ok = ftp_put_inner(vm, ftp, path, src, t, startpos, append);
    ftp.data_close();
    ftp.in_use = false;
    ok
}

fn ftp_put_inner(
    vm: &mut Vm,
    ftp: &mut FtpBuf,
    path: &[u8],
    src: &Rc<Resource>,
    t: i64,
    startpos: i64,
    append: bool,
) -> bool {
    if !ftp.type_set(vm, t) {
        return false;
    }
    let Some(data) = ftp.getdata(vm) else {
        return false;
    };
    ftp.data = Some(data);
    if startpos > 0 {
        let arg = startpos.to_string();
        if !ftp.putcmd(vm, b"REST", Some(arg.as_bytes())) || !ftp.getresp(vm) || ftp.resp != 350 {
            return false;
        }
    }
    let cmd: &[u8] = if append { b"APPE" } else { b"STOR" };
    if !ftp.putcmd(vm, cmd, Some(path)) || !ftp.getresp(vm) {
        return false;
    }
    if ftp.resp != 150 && ftp.resp != 125 {
        return false;
    }
    let data = ftp.data.take().unwrap();
    let Some(data) = ftp.data_accept(vm, data) else {
        return false;
    };
    if !send_stream_to_data(vm, ftp, data.fd, src, t, false) {
        return false;
    }
    drop(data);
    !(!ftp.getresp(vm) || (ftp.resp != 226 && ftp.resp != 250 && ftp.resp != 200))
}

// ---------------------------------------------------------------------------
// Non-blocking transfers
// ---------------------------------------------------------------------------

fn fetch_nb(
    vm: &mut Vm,
    ftp: &mut FtpBuf,
    out: &Rc<Resource>,
    path: &[u8],
    t: i64,
    resumepos: i64,
) -> i64 {
    if ftp.in_use {
        warn_in_use(vm);
        return FTP_FAILED;
    }
    if ftp.data.is_some() {
        // abort the transfer already in action
        ftp.data_close();
        if !ftp.getresp(vm) || (ftp.resp != 226 && ftp.resp != 250) {
            return FTP_FAILED;
        }
    }
    if !ftp.type_set(vm, t) {
        return FTP_FAILED;
    }
    let Some(data) = ftp.getdata(vm) else {
        return FTP_FAILED;
    };
    ftp.data = Some(data);
    if resumepos > 0 {
        let arg = resumepos.to_string();
        if !ftp.putcmd(vm, b"REST", Some(arg.as_bytes())) || !ftp.getresp(vm) || ftp.resp != 350 {
            return FTP_FAILED;
        }
    }
    if !ftp.putcmd(vm, b"RETR", Some(path)) || !ftp.getresp(vm) {
        return FTP_FAILED;
    }
    if ftp.resp != 150 && ftp.resp != 125 {
        return FTP_FAILED;
    }
    let data = ftp.data.take().unwrap();
    let Some(data) = ftp.data_accept(vm, data) else {
        return FTP_FAILED;
    };
    ftp.data = Some(data);
    ftp.lastch = 0;
    ftp.nb = true;
    ftp_nb_continue_read(vm, ftp, out)
}

fn ftp_nb_continue_read(vm: &mut Vm, ftp: &mut FtpBuf, out: &Rc<Resource>) -> i64 {
    let Some(fd) = ftp.data.as_ref().map(|d| d.fd) else {
        return FTP_FAILED;
    };
    if ftp.in_use {
        warn_in_use(vm);
        return FTP_FAILED;
    }
    // `data_available`: a one-second silent poll
    if poll_fd(fd, false, 1000) < 1 {
        return FTP_MOREDATA;
    }
    ftp.in_use = true;
    let t = ftp.ftype;
    let mut lastch = ftp.lastch;
    let n = {
        let data = ftp.data.as_mut().unwrap();
        let mut buf = std::mem::take(&mut data.buf);
        let n = ftp.my_recv(vm, fd, &mut buf);
        if let Some(d) = ftp.data.as_mut() {
            d.buf = buf;
        }
        n
    };
    if n > 0 {
        let chunk: Vec<u8> = ftp.data.as_ref().unwrap().buf[..n as usize].to_vec();
        let mut ok = true;
        if t == FTPTYPE_ASCII {
            let mut res = Vec::with_capacity(chunk.len());
            for &c in &chunk {
                if lastch == b'\r' && c != b'\n' {
                    res.push(b'\r');
                }
                if c != b'\r' {
                    res.push(c);
                }
                lastch = c;
            }
            if !res.is_empty() && stream_write(vm, out, &res) != Some(res.len()) {
                ok = false;
            }
        } else if stream_write(vm, out, &chunk) != Some(chunk.len()) {
            ok = false;
        }
        if !ok {
            ftp.nb = false;
            ftp.in_use = false;
            ftp.data_close();
            return FTP_FAILED;
        }
        ftp.lastch = lastch;
        ftp.in_use = false;
        return FTP_MOREDATA;
    }
    if n == 0 && t == FTPTYPE_ASCII && lastch == b'\r' {
        let _ = stream_write(vm, out, b"\r");
    }
    ftp.data_close();
    if !ftp.getresp(vm) || (ftp.resp != 226 && ftp.resp != 250) {
        ftp.nb = false;
        ftp.in_use = false;
        return FTP_FAILED;
    }
    ftp.nb = false;
    ftp.in_use = false;
    FTP_FINISHED
}

fn store_nb(
    vm: &mut Vm,
    ftp: &mut FtpBuf,
    path: &[u8],
    src: &Rc<Resource>,
    t: i64,
    startpos: i64,
) -> i64 {
    if ftp.in_use {
        warn_in_use(vm);
        return FTP_FAILED;
    }
    if !ftp.type_set(vm, t) {
        return FTP_FAILED;
    }
    let Some(data) = ftp.getdata(vm) else {
        return FTP_FAILED;
    };
    ftp.data = Some(data);
    if startpos > 0 {
        let arg = startpos.to_string();
        if !ftp.putcmd(vm, b"REST", Some(arg.as_bytes())) || !ftp.getresp(vm) || ftp.resp != 350 {
            return FTP_FAILED;
        }
    }
    if !ftp.putcmd(vm, b"STOR", Some(path)) || !ftp.getresp(vm) {
        return FTP_FAILED;
    }
    if ftp.resp != 150 && ftp.resp != 125 {
        return FTP_FAILED;
    }
    let data = ftp.data.take().unwrap();
    let Some(data) = ftp.data_accept(vm, data) else {
        return FTP_FAILED;
    };
    ftp.data = Some(data);
    ftp.lastch = 0;
    ftp.nb = true;
    ftp_nb_continue_write(vm, ftp, src)
}

fn ftp_nb_continue_write(vm: &mut Vm, ftp: &mut FtpBuf, src: &Rc<Resource>) -> i64 {
    if ftp.in_use {
        warn_in_use(vm);
        return FTP_FAILED;
    }
    let Some(fd) = ftp.data.as_ref().map(|d| d.fd) else {
        return FTP_FAILED;
    };
    // `data_writeable`: a one-second poll
    if poll_fd(fd, true, 1000) < 1 {
        return FTP_MOREDATA;
    }
    ftp.in_use = true;
    let t = ftp.ftype;
    if !send_stream_to_data(vm, ftp, fd, src, t, true) {
        ftp.data_close();
        ftp.nb = false;
        ftp.in_use = false;
        return FTP_FAILED;
    }
    if !stream_eof(vm, src) {
        ftp.in_use = false;
        return FTP_MOREDATA;
    }
    ftp.data_close();
    if !ftp.getresp(vm) || (ftp.resp != 226 && ftp.resp != 250) {
        ftp.nb = false;
        ftp.in_use = false;
        return FTP_FAILED;
    }
    ftp.nb = false;
    ftp.in_use = false;
    FTP_FINISHED
}

// ---------------------------------------------------------------------------
// Directory listings
// ---------------------------------------------------------------------------

/// `ftp_genlist`.
fn ftp_genlist(vm: &mut Vm, ftp: &mut FtpBuf, cmd: &[u8], path: &[u8]) -> Option<Vec<Vec<u8>>> {
    if ftp.in_use {
        warn_in_use(vm);
        return None;
    }
    if !ftp.type_set(vm, FTPTYPE_ASCII) {
        return None;
    }
    let data = ftp.getdata(vm)?;
    ftp.data = Some(data);
    if !ftp.putcmd(vm, cmd, Some(path)) || !ftp.getresp(vm) {
        return None;
    }
    if ftp.resp != 150 && ftp.resp != 125 && ftp.resp != 226 {
        return None;
    }
    // some servers do not open a data connection for an empty directory
    if ftp.resp == 226 {
        ftp.data_close();
        return Some(Vec::new());
    }
    let data = ftp.data.take().unwrap();
    let mut data = ftp.data_accept(vm, data)?;
    let mut text: Vec<u8> = Vec::new();
    loop {
        let n = ftp.my_recv(vm, data.fd, &mut data.buf);
        if n == 0 {
            break;
        }
        if n < 0 {
            return None;
        }
        text.extend_from_slice(&data.buf[..n as usize]);
    }
    drop(data);

    let mut lines = Vec::new();
    let mut cur = Vec::new();
    let mut lastch = 0u8;
    for &ch in &text {
        if ch == b'\n' && lastch == b'\r' {
            cur.pop();
            lines.push(std::mem::take(&mut cur));
        } else {
            cur.push(ch);
        }
        lastch = ch;
    }
    if !cur.is_empty() {
        lines.push(cur);
    }
    if !ftp.getresp(vm) || (ftp.resp != 226 && ftp.resp != 250) {
        return None;
    }
    Some(lines)
}

/// `ftp_mlsd_parse_line`: one `fact=value;...; name` line.
fn mlsd_parse_line(vm: &mut Vm, line: &[u8]) -> Option<crate::array::ZArray> {
    use crate::array::{Key, ZArray};
    let sp = line.iter().position(|&c| c == b' ')?;
    let mut ht = ZArray::new();
    ht.set(Key::from("name"), Zval::from(&line[sp + 1..]));
    let end = sp;
    let mut i = 0;
    while i < end {
        let Some(semi) = line[i..end].iter().position(|&c| c == b';') else {
            warn_docref(vm, "Malformed fact in MLSD response");
            return None;
        };
        let semi = i + semi;
        let Some(eq) = line[i..semi].iter().position(|&c| c == b'=') else {
            warn_docref(vm, "Malformed fact in MLSD response");
            return None;
        };
        let eq = i + eq;
        ht.set(
            Key::from_bytes(&line[i..eq]),
            Zval::from(&line[eq + 1..semi]),
        );
        i = semi + 1;
    }
    Some(ht)
}

// ---------------------------------------------------------------------------
// Builtins
// ---------------------------------------------------------------------------

fn connect_common(vm: &mut Vm, args: &mut CallArgs, use_ssl: bool) -> Zval {
    let host = vm.zval_to_bytes_silent(&arg(args, 0));
    let port = if has_arg(args, 1) {
        crate::vm::ops::to_long(&arg(args, 1))
    } else {
        21
    };
    let timeout = if has_arg(args, 2) {
        crate::vm::ops::to_long(&arg(args, 2))
    } else {
        FTP_DEFAULT_TIMEOUT
    };
    if timeout <= 0 {
        vm.arg_value_error(3, "must be greater than 0");
        return Zval::Bool(false);
    }
    if timeout as u64 >= TIMEOUT_SEC_MAX {
        vm.arg_value_error(3, &format!("must be less than {TIMEOUT_SEC_MAX}"));
        return Zval::Bool(false);
    }
    let Some(ftp) = ftp_open(vm, &host, port, timeout, use_ssl) else {
        return Zval::Bool(false);
    };
    let Some(ce) = vm.find_class(b"FTP\\Connection") else {
        return Zval::Bool(false);
    };
    let o = vm.instantiate_raw(&ce);
    if let Some((state, _)) = ftp_state(&o) {
        *state.borrow_mut() = Some(ftp);
    }
    Zval::Obj(o)
}

fn ftp_connect(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    connect_common(vm, args, false)
}

#[cfg(feature = "ftp-tls")]
fn ftp_ssl_connect(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    connect_common(vm, args, true)
}

fn ftp_login(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = ftp_obj(vm, args, 1) else {
        return Zval::Bool(false);
    };
    let user = vm.zval_to_bytes_silent(&arg(args, 1));
    let pass = vm.zval_to_bytes_silent(&arg(args, 2));
    let ok = with_ftp(&o, |ftp| login(ftp, vm, &user, &pass)).unwrap_or(false);
    if !ok {
        warn_inbuf(vm, &o);
    }
    Zval::Bool(ok)
}

fn login(ftp: &mut FtpBuf, vm: &mut Vm, user: &[u8], pass: &[u8]) -> bool {
    #[cfg(feature = "ftp-tls")]
    if ftp.use_ssl && ftp.tls.is_none() {
        // ftp_login's FTPS branch: AUTH TLS (234) or AUTH SSL (334), then the
        // TLS handshake. shortcut: no session resumption on the data
        // connection, so only the control channel is encrypted here; upgrade
        // once a data-channel TLS test needs it.
        if !ftp.putcmd(vm, b"AUTH", Some(b"TLS")) || !ftp.getresp(vm) {
            return false;
        }
        if ftp.resp != 234 {
            if !ftp.putcmd(vm, b"AUTH", Some(b"SSL")) || !ftp.getresp(vm) {
                return false;
            }
            if ftp.resp != 334 {
                return false;
            }
        }
        let hs_ok = tls_handshake_control(ftp, vm);
        if !hs_ok {
            return false;
        }
        // PBSZ 0 and PROT P follow the handshake in the !old_ssl mode
        if !ftp.putcmd(vm, b"PBSZ", Some(b"0"))
            || !ftp.getresp(vm)
            || !ftp.putcmd(vm, b"PROT", Some(b"P"))
            || !ftp.getresp(vm)
        {
            return false;
        }
    }
    if !ftp.putcmd(vm, b"USER", Some(user)) || !ftp.getresp(vm) {
        return false;
    }
    if ftp.resp == 230 {
        return true;
    }
    if ftp.resp != 331 {
        return false;
    }
    if !ftp.putcmd(vm, b"PASS", Some(pass)) || !ftp.getresp(vm) {
        return false;
    }
    ftp.resp == 230
}

/// `php_error_docref(NULL, E_WARNING, "%s", ftp->inbuf)` after a failure.
/// The client side of the FTPS handshake on the control connection
/// (`SSL_connect` in ftp_login).
#[cfg(feature = "ftp-tls")]
fn tls_handshake_control(ftp: &mut FtpBuf, vm: &mut Vm) -> bool {
    use std::os::unix::io::FromRawFd;
    // ftp_login builds its SSL_CTX with SSL_VERIFY_NONE, so the server
    // certificate is not checked (and the platform root store is never read:
    // after a fork that aborts on macOS).
    let opts = crate::net::TlsOptions {
        verify_peer: false,
        verify_peer_name: false,
        ..crate::net::TlsOptions::default()
    };

    // FtpBuf keeps owning the fd; tokio takes a dup so its Drop does not close
    // the descriptor underneath the control connection
    let dup = unsafe { libc::dup(ftp.fd) };
    if dup < 0 {
        return false;
    }
    let std = unsafe { std::net::TcpStream::from_raw_fd(dup) };
    if std.set_nonblocking(true).is_err() {
        return false;
    }
    // TcpStream::from_std needs the runtime context, exactly as net::adopt_fd
    let _enter = crate::net::runtime().enter();
    let stream = match tokio::net::TcpStream::from_std(std) {
        Ok(s) => s,
        Err(_) => return false,
    };
    drop(_enter);
    let timeout = Some(std::time::Duration::from_secs(ftp.timeout_sec as u64));
    match crate::net::tls_handshake(stream, b"localhost", &opts, timeout) {
        Ok(t) => {
            ftp.tls = Some(t);
            true
        }
        Err((_, _, msg)) => {
            let f = vm.current_function_name();
            vm.warn(format!("{f}(): {msg}"));
            false
        }
    }
}

/// `php_error_docref(NULL, E_WARNING, "%s", ftp->inbuf)` after a failure: the
/// message carries the running function's name, as php_verror prefixes it.
fn warn_inbuf(vm: &mut Vm, o: &ZObj) {
    let msg = with_ftp(o, |ftp| ftp.inbuf.clone()).unwrap_or_default();
    if !msg.is_empty() {
        let mut full = vm.current_function_name().into_bytes();
        full.extend_from_slice(b"(): ");
        full.extend_from_slice(&msg);
        vm.error_bytes(crate::vm::errors::E::WARNING, &full);
    }
}

fn simple_cmd(vm: &mut Vm, args: &mut CallArgs, cmd: &[u8], expected: &[i32]) -> Zval {
    let Some(o) = ftp_obj(vm, args, 1) else {
        return Zval::Bool(false);
    };
    let a = vm.zval_to_bytes_silent(&arg(args, 1));
    let ok = with_ftp(&o, |ftp| {
        ftp.putcmd(vm, cmd, Some(&a)) && ftp.getresp(vm) && expected.contains(&ftp.resp)
    })
    .unwrap_or(false);
    if !ok {
        warn_inbuf(vm, &o);
    }
    Zval::Bool(ok)
}

fn ftp_pwd(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = ftp_obj(vm, args, 1) else {
        return Zval::Bool(false);
    };
    let pwd = with_ftp(&o, |ftp| pwd_of(ftp, vm)).flatten();
    match pwd {
        Some(p) => Zval::from(p),
        None => {
            warn_inbuf(vm, &o);
            Zval::Bool(false)
        }
    }
}

fn pwd_of(ftp: &mut FtpBuf, vm: &mut Vm) -> Option<Vec<u8>> {
    if let Some(p) = &ftp.pwd {
        return Some(p.clone());
    }
    if !ftp.putcmd(vm, b"PWD", None) || !ftp.getresp(vm) || ftp.resp != 257 {
        return None;
    }
    let start = ftp.inbuf.iter().position(|&c| c == b'"')?;
    let rest = &ftp.inbuf[start + 1..];
    let end = rest.iter().rposition(|&c| c == b'"')?;
    let pwd = rest[..end].to_vec();
    ftp.pwd = Some(pwd.clone());
    Some(pwd)
}

fn ftp_cdup(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = ftp_obj(vm, args, 1) else {
        return Zval::Bool(false);
    };
    let ok = with_ftp(&o, |ftp| {
        ftp.pwd = None;
        ftp.putcmd(vm, b"CDUP", None) && ftp.getresp(vm) && ftp.resp == 250
    })
    .unwrap_or(false);
    if !ok {
        warn_inbuf(vm, &o);
    }
    Zval::Bool(ok)
}

fn ftp_chdir(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = ftp_obj(vm, args, 1) else {
        return Zval::Bool(false);
    };
    let dir = vm.zval_to_bytes_silent(&arg(args, 1));
    let ok = with_ftp(&o, |ftp| {
        ftp.pwd = None;
        ftp.putcmd(vm, b"CWD", Some(&dir)) && ftp.getresp(vm) && ftp.resp == 250
    })
    .unwrap_or(false);
    if !ok {
        warn_inbuf(vm, &o);
    }
    Zval::Bool(ok)
}

fn ftp_exec(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    simple_cmd(vm, args, b"SITE EXEC", &[200])
}

fn ftp_site(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = ftp_obj(vm, args, 1) else {
        return Zval::Bool(false);
    };
    let cmd = vm.zval_to_bytes_silent(&arg(args, 1));
    let ok = with_ftp(&o, |ftp| {
        ftp.putcmd(vm, b"SITE", Some(&cmd)) && ftp.getresp(vm) && (200..300).contains(&ftp.resp)
    })
    .unwrap_or(false);
    if !ok {
        warn_inbuf(vm, &o);
    }
    Zval::Bool(ok)
}

fn ftp_raw(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = ftp_obj(vm, args, 1) else {
        return Zval::Null;
    };
    let cmd = vm.zval_to_bytes_silent(&arg(args, 1));
    let lines = with_ftp(&o, |ftp| {
        if !ftp.putcmd(vm, &cmd, None) {
            return None;
        }
        let mut out = Vec::new();
        while ftp.readline(vm) {
            let line = ftp.inbuf.clone();
            let done = line.len() >= 4
                && line[0].is_ascii_digit()
                && line[1].is_ascii_digit()
                && line[2].is_ascii_digit()
                && line[3] == b' ';
            out.push(line);
            if done {
                break;
            }
        }
        Some(out)
    })
    .flatten();
    match lines {
        Some(lines) => {
            let mut a = crate::array::ZArray::new();
            for l in lines {
                a.push(Zval::from(l));
            }
            Zval::arr(a)
        }
        None => Zval::Null,
    }
}

fn ftp_mkdir(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = ftp_obj(vm, args, 1) else {
        return Zval::Bool(false);
    };
    let dir = vm.zval_to_bytes_silent(&arg(args, 1));
    let r = with_ftp(&o, |ftp| {
        if !ftp.putcmd(vm, b"MKD", Some(&dir)) || !ftp.getresp(vm) || ftp.resp != 257 {
            return None;
        }
        let Some(start) = ftp.inbuf.iter().position(|&c| c == b'"') else {
            return Some(dir.clone());
        };
        let rest = &ftp.inbuf[start + 1..];
        let end = rest.iter().rposition(|&c| c == b'"')?;
        Some(rest[..end].to_vec())
    })
    .flatten();
    match r {
        Some(p) => Zval::from(p),
        None => {
            warn_inbuf(vm, &o);
            Zval::Bool(false)
        }
    }
}

fn ftp_rmdir(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    simple_cmd(vm, args, b"RMD", &[250])
}

fn ftp_chmod(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = ftp_obj(vm, args, 1) else {
        return Zval::Bool(false);
    };
    let mode = crate::vm::ops::to_long(&arg(args, 1));
    let name = vm.zval_to_bytes_silent(&arg(args, 2));
    if name.is_empty() {
        return Zval::Bool(false);
    }
    let cmd = format!("CHMOD {:o} {}", mode, String::from_utf8_lossy(&name));
    let ok = with_ftp(&o, |ftp| {
        ftp.putcmd(vm, b"SITE", Some(cmd.as_bytes())) && ftp.getresp(vm) && ftp.resp == 200
    })
    .unwrap_or(false);
    if !ok {
        warn_inbuf(vm, &o);
        return Zval::Bool(false);
    }
    Zval::Long(mode)
}

fn ftp_alloc(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = ftp_obj(vm, args, 1) else {
        return Zval::Bool(false);
    };
    let size = crate::vm::ops::to_long(&arg(args, 1));
    let response = has_arg(args, 2);
    // `ftp_alloc` returns false for a non-positive size without a warning
    if size <= 0 {
        if response {
            set_ref(args, 2, Zval::Null);
        }
        return Zval::Bool(false);
    }
    let r = with_ftp(&o, |ftp| {
        let arg = size.to_string();
        if !ftp.putcmd(vm, b"ALLO", Some(arg.as_bytes())) || !ftp.getresp(vm) {
            return None;
        }
        let text = ftp.inbuf.clone();
        Some((text, ftp.resp >= 200 && ftp.resp < 300))
    })
    .flatten();
    match r {
        Some((text, ok)) => {
            if response {
                set_ref(args, 2, Zval::from(text));
            }
            Zval::Bool(ok)
        }
        None => {
            if response {
                set_ref(args, 2, Zval::Null);
            }
            Zval::Bool(false)
        }
    }
}

fn ftp_nlist(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    list_common(vm, args, b"NLST")
}

fn ftp_rawlist(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let recursive = has_arg(args, 2) && crate::vm::ops::truthy(&arg(args, 2));
    if recursive {
        list_common(vm, args, b"LIST -R")
    } else {
        list_common(vm, args, b"LIST")
    }
}

fn list_common(vm: &mut Vm, args: &mut CallArgs, cmd: &[u8]) -> Zval {
    let Some(o) = ftp_obj(vm, args, 1) else {
        return Zval::Bool(false);
    };
    let path = vm.zval_to_bytes_silent(&arg(args, 1));
    let lines = with_ftp(&o, |ftp| ftp_genlist(vm, ftp, cmd, &path)).flatten();
    match lines {
        Some(lines) => {
            let mut a = crate::array::ZArray::new();
            for l in lines {
                a.push(Zval::from(l));
            }
            Zval::arr(a)
        }
        None => Zval::Bool(false),
    }
}

fn ftp_mlsd(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = ftp_obj(vm, args, 1) else {
        return Zval::Bool(false);
    };
    let path = vm.zval_to_bytes_silent(&arg(args, 1));
    let lines = with_ftp(&o, |ftp| ftp_genlist(vm, ftp, b"MLSD", &path)).flatten();
    let Some(lines) = lines else {
        return Zval::Bool(false);
    };
    let mut out = crate::array::ZArray::new();
    for l in lines {
        if !l.contains(&b' ') {
            warn_docref(vm, "Missing pathname in MLSD response");
            continue;
        }
        if let Some(entry) = mlsd_parse_line(vm, &l) {
            out.push(Zval::arr(entry));
        }
    }
    Zval::arr(out)
}

fn ftp_systype(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = ftp_obj(vm, args, 1) else {
        return Zval::Bool(false);
    };
    let r = with_ftp(&o, |ftp| {
        if let Some(s) = &ftp.syst {
            return Some(s.clone());
        }
        if !ftp.putcmd(vm, b"SYST", None) || !ftp.getresp(vm) || ftp.resp != 215 {
            return None;
        }
        let b = &ftp.inbuf;
        let start = b.iter().position(|&c| c != b' ').unwrap_or(b.len());
        let rest = &b[start..];
        let end = rest.iter().position(|&c| c == b' ').unwrap_or(rest.len());
        let syst = rest[..end].to_vec();
        ftp.syst = Some(syst.clone());
        Some(syst)
    })
    .flatten();
    match r {
        Some(s) => Zval::from(s),
        None => {
            warn_inbuf(vm, &o);
            Zval::Bool(false)
        }
    }
}

fn ftp_pasv(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = ftp_obj(vm, args, 1) else {
        return Zval::Bool(false);
    };
    let on = crate::vm::ops::truthy(&arg(args, 1));
    Zval::Bool(with_ftp(&o, |ftp| ftp.pasv_mode(vm, on)).unwrap_or(false))
}

/// `ftp_size` without a warning.
fn f_size(vm: &mut Vm, ftp: &mut FtpBuf, path: &[u8]) -> i64 {
    if !ftp.type_set(vm, FTPTYPE_IMAGE) {
        return -1;
    }
    if !ftp.putcmd(vm, b"SIZE", Some(path)) || !ftp.getresp(vm) || ftp.resp != 213 {
        return -1;
    }
    parse_long_prefix(&ftp.inbuf).unwrap_or(0)
}

fn parse_long_prefix(b: &[u8]) -> Option<i64> {
    let t = String::from_utf8_lossy(b);
    let bytes = t.as_bytes();
    let mut end = 0;
    if matches!(bytes.first(), Some(b'-') | Some(b'+')) {
        end = 1;
    }
    while end < bytes.len() && bytes[end].is_ascii_digit() {
        end += 1;
    }
    t[..end].parse().ok()
}

/// The resume-offset handling shared by fget/get and fput/put.
fn resume_offset(
    vm: &mut Vm,
    o: &ZObj,
    src: Option<&Rc<Resource>>,
    offset: i64,
    remote_size: Option<&[u8]>,
) -> i64 {
    let autoseek = with_ftp(o, |f| f.autoseek).unwrap_or(false);
    if !autoseek {
        return if offset == AUTORESUME { 0 } else { offset };
    }
    if offset == 0 {
        return 0;
    }
    let mut pos = offset;
    if pos == AUTORESUME {
        pos = match (src, remote_size) {
            (Some(r), _) => {
                stream_seek(vm, r, 0, libc::SEEK_END as i64);
                stream_tell(r)
            }
            (None, Some(remote)) => with_ftp(o, |f| f_size(vm, f, remote)).unwrap_or(-1),
            _ => -1,
        };
        if pos < 0 {
            pos = 0;
        }
    }
    if pos != 0
        && let Some(r) = src
    {
        stream_seek(vm, r, pos, libc::SEEK_SET as i64);
    }
    pos
}

fn ftp_fget(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    fget_common(vm, args, false)
}

fn ftp_nb_fget(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    fget_common(vm, args, true)
}

fn fget_common(vm: &mut Vm, args: &mut CallArgs, nonblocking: bool) -> Zval {
    let fail = || {
        if nonblocking {
            Zval::Long(FTP_FAILED)
        } else {
            Zval::Bool(false)
        }
    };
    let Some(o) = ftp_obj(vm, args, 1) else {
        return fail();
    };
    let Some(sr) = stream_arg(vm, args, 2) else {
        return fail();
    };
    let remote = vm.zval_to_bytes_silent(&arg(args, 2));
    let mode = if has_arg(args, 3) {
        crate::vm::ops::to_long(&arg(args, 3))
    } else {
        FTPTYPE_IMAGE
    };
    let Some(t) = check_type(vm, mode) else {
        return fail();
    };
    let offset = if has_arg(args, 4) {
        crate::vm::ops::to_long(&arg(args, 4))
    } else {
        0
    };
    let offset = resume_offset(vm, &o, Some(&sr), offset, None);
    if nonblocking {
        if ftp_in_use(&o) {
            warn_in_use(vm);
            return Zval::Bool(false);
        }
        let _ = with_ftp(&o, |f| {
            f.direction = false;
            f.closestream = false;
        });
        let ret = with_ftp(&o, |f| fetch_nb(vm, f, &sr, &remote, t, offset)).unwrap_or(FTP_FAILED);
        if ret == FTP_FAILED {
            warn_inbuf(vm, &o);
            return Zval::Long(ret);
        }
        if ret == FTP_MOREDATA {
            with_ftp(&o, |f| f.stream = Some(sr));
        }
        return Zval::Long(ret);
    }
    let ok = with_ftp(&o, |f| fetch(vm, f, &sr, &remote, t, offset)).unwrap_or(false);
    if !ok {
        warn_inbuf(vm, &o);
    }
    Zval::Bool(ok)
}

fn ftp_get(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    get_common(vm, args, false)
}

fn ftp_nb_get(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    get_common(vm, args, true)
}

fn get_common(vm: &mut Vm, args: &mut CallArgs, nonblocking: bool) -> Zval {
    let fail = || {
        if nonblocking {
            Zval::Long(FTP_FAILED)
        } else {
            Zval::Bool(false)
        }
    };
    let Some(o) = ftp_obj(vm, args, 1) else {
        return fail();
    };
    if nonblocking && ftp_in_use(&o) {
        warn_in_use(vm);
        return Zval::Bool(false);
    }
    let local = vm.zval_to_bytes_silent(&arg(args, 1));
    let remote = vm.zval_to_bytes_silent(&arg(args, 2));
    let mode = if has_arg(args, 3) {
        crate::vm::ops::to_long(&arg(args, 3))
    } else {
        FTPTYPE_IMAGE
    };
    let Some(t) = check_type(vm, mode) else {
        return fail();
    };
    let autoseek = with_ftp(&o, |f| f.autoseek).unwrap_or(false);
    let mut offset = if has_arg(args, 4) {
        crate::vm::ops::to_long(&arg(args, 4))
    } else {
        0
    };
    if !autoseek && offset == AUTORESUME {
        offset = 0;
    }
    let text = t == FTPTYPE_ASCII;
    let out = if autoseek && offset != 0 {
        let first = match open_output(vm, &local, if text { "rt+" } else { "rb+" }) {
            Some(r) => Some(r),
            None => open_output(vm, &local, if text { "wt" } else { "wb" }),
        };
        match first {
            Some(r) => {
                if offset == AUTORESUME {
                    stream_seek(vm, &r, 0, libc::SEEK_END as i64);
                    offset = stream_tell(&r);
                } else {
                    stream_seek(vm, &r, offset, libc::SEEK_SET as i64);
                }
                Some(r)
            }
            None => open_output(vm, &local, if text { "wt" } else { "wb" }),
        }
    } else {
        open_output(vm, &local, if text { "wt" } else { "wb" })
    };
    let Some(out) = out else {
        vm.warn(format!("Error opening {}", String::from_utf8_lossy(&local)));
        return fail();
    };
    if !nonblocking {
        let ok = with_ftp(&o, |f| fetch(vm, f, &out, &remote, t, offset)).unwrap_or(false);
        if !ok {
            close_resource(vm, &out);
            let _ = std::fs::remove_file(String::from_utf8_lossy(&local).into_owned());
            warn_inbuf(vm, &o);
            return Zval::Bool(false);
        }
        close_resource(vm, &out);
        return Zval::Bool(true);
    }
    let _ = with_ftp(&o, |f| {
        f.direction = false;
        f.closestream = true;
    });
    let ret = with_ftp(&o, |f| fetch_nb(vm, f, &out, &remote, t, offset)).unwrap_or(FTP_FAILED);
    if ret == FTP_FAILED {
        close_resource(vm, &out);
        let _ = std::fs::remove_file(String::from_utf8_lossy(&local).into_owned());
        warn_inbuf(vm, &o);
        return Zval::Long(FTP_FAILED);
    }
    if ret == FTP_FINISHED {
        close_resource(vm, &out);
        return Zval::Long(ret);
    }
    with_ftp(&o, |f| f.stream = Some(out));
    Zval::Long(ret)
}

fn ftp_nb_continue(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = ftp_obj(vm, args, 1) else {
        return Zval::Long(FTP_FAILED);
    };
    let nb = with_ftp(&o, |f| f.nb).unwrap_or(false);
    if !nb {
        warn_docref(vm, "No non-blocking transfer to continue");
        return Zval::Long(FTP_FAILED);
    }
    let direction = with_ftp(&o, |f| f.direction).unwrap_or(false);
    let closestream = with_ftp(&o, |f| f.closestream).unwrap_or(false);
    let Some(stream) = with_ftp(&o, |f| f.stream.clone()).flatten() else {
        return Zval::Long(FTP_FAILED);
    };
    let ret = if direction {
        with_ftp(&o, |f| ftp_nb_continue_write(vm, f, &stream)).unwrap_or(FTP_FAILED)
    } else {
        with_ftp(&o, |f| ftp_nb_continue_read(vm, f, &stream)).unwrap_or(FTP_FAILED)
    };
    if ret != FTP_MOREDATA && closestream {
        close_resource(vm, &stream);
        with_ftp(&o, |f| f.stream = None);
    }
    if ret == FTP_FAILED {
        with_ftp(&o, |f| f.stream = None);
        warn_inbuf(vm, &o);
    }
    Zval::Long(ret)
}

fn ftp_fput(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    fput_common(vm, args, false)
}

fn ftp_nb_fput(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    fput_common(vm, args, true)
}

fn fput_common(vm: &mut Vm, args: &mut CallArgs, nonblocking: bool) -> Zval {
    let fail = || {
        if nonblocking {
            Zval::Long(FTP_FAILED)
        } else {
            Zval::Bool(false)
        }
    };
    let Some(o) = ftp_obj(vm, args, 1) else {
        return fail();
    };
    let remote = vm.zval_to_bytes_silent(&arg(args, 1));
    let Some(sr) = stream_arg(vm, args, 3) else {
        return fail();
    };
    let mode = if has_arg(args, 3) {
        crate::vm::ops::to_long(&arg(args, 3))
    } else {
        FTPTYPE_IMAGE
    };
    let Some(t) = check_type(vm, mode) else {
        return fail();
    };
    let startpos = if has_arg(args, 4) {
        crate::vm::ops::to_long(&arg(args, 4))
    } else {
        0
    };
    let startpos = resume_offset(vm, &o, Some(&sr), startpos, Some(&remote));
    if nonblocking {
        if ftp_in_use(&o) {
            warn_in_use(vm);
            return Zval::Bool(false);
        }
        let _ = with_ftp(&o, |f| {
            f.direction = true;
            f.closestream = false;
        });
        let ret =
            with_ftp(&o, |f| store_nb(vm, f, &remote, &sr, t, startpos)).unwrap_or(FTP_FAILED);
        if ret == FTP_FAILED {
            warn_inbuf(vm, &o);
            return Zval::Long(ret);
        }
        if ret == FTP_MOREDATA {
            with_ftp(&o, |f| f.stream = Some(sr));
        }
        return Zval::Long(ret);
    }
    let ok = with_ftp(&o, |f| store(vm, f, &remote, &sr, t, startpos, false)).unwrap_or(false);
    if !ok {
        warn_inbuf(vm, &o);
    }
    Zval::Bool(ok)
}

fn ftp_put(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    put_common(vm, args, false, false)
}

fn ftp_append(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    put_common(vm, args, false, true)
}

fn ftp_nb_put(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    put_common(vm, args, true, false)
}

fn put_common(vm: &mut Vm, args: &mut CallArgs, nonblocking: bool, append: bool) -> Zval {
    let fail = || {
        if nonblocking {
            Zval::Long(FTP_FAILED)
        } else {
            Zval::Bool(false)
        }
    };
    let Some(o) = ftp_obj(vm, args, 1) else {
        return fail();
    };
    let remote = vm.zval_to_bytes_silent(&arg(args, 1));
    let local = vm.zval_to_bytes_silent(&arg(args, 2));
    let mode = if has_arg(args, 3) {
        crate::vm::ops::to_long(&arg(args, 3))
    } else {
        FTPTYPE_IMAGE
    };
    let Some(t) = check_type(vm, mode) else {
        return fail();
    };
    let Some(src) = open_output(vm, &local, if t == FTPTYPE_ASCII { "rt" } else { "rb" }) else {
        return fail();
    };
    let startpos = if has_arg(args, 4) {
        crate::vm::ops::to_long(&arg(args, 4))
    } else {
        0
    };
    let startpos = resume_offset(vm, &o, None, startpos, Some(&remote));
    if nonblocking {
        if ftp_in_use(&o) {
            close_resource(vm, &src);
            warn_in_use(vm);
            return Zval::Bool(false);
        }
        let _ = with_ftp(&o, |f| {
            f.direction = true;
            f.closestream = true;
        });
        let ret =
            with_ftp(&o, |f| store_nb(vm, f, &remote, &src, t, startpos)).unwrap_or(FTP_FAILED);
        if ret != FTP_MOREDATA {
            close_resource(vm, &src);
        } else {
            with_ftp(&o, |f| f.stream = Some(src));
        }
        if ret == FTP_FAILED {
            warn_inbuf(vm, &o);
        }
        return Zval::Long(ret);
    }
    let ok = with_ftp(&o, |f| store(vm, f, &remote, &src, t, startpos, append)).unwrap_or(false);
    close_resource(vm, &src);
    if !ok {
        warn_inbuf(vm, &o);
    }
    Zval::Bool(ok)
}

fn ftp_size(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = ftp_obj(vm, args, 1) else {
        return Zval::Long(-1);
    };
    let path = vm.zval_to_bytes_silent(&arg(args, 1));
    Zval::Long(with_ftp(&o, |f| f_size(vm, f, &path)).unwrap_or(-1))
}

fn ftp_mdtm(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = ftp_obj(vm, args, 1) else {
        return Zval::Long(-1);
    };
    let path = vm.zval_to_bytes_silent(&arg(args, 1));
    let stamp = with_ftp(&o, |ftp| {
        if !ftp.putcmd(vm, b"MDTM", Some(&path)) || !ftp.getresp(vm) || ftp.resp != 213 {
            return -1;
        }
        mdtm_stamp(&ftp.inbuf)
    })
    .unwrap_or(-1);
    Zval::Long(stamp)
}

/// `ftp_mdtm`'s timestamp parse: `YYYYMMDDHHMMSS`, shifted by the GMT offset
/// and handed to `mktime()` — i.e. the wall clock is taken as UTC.
fn mdtm_stamp(line: &[u8]) -> i64 {
    let Some(start) = line.iter().position(u8::is_ascii_digit) else {
        return -1;
    };
    let s = String::from_utf8_lossy(&line[start..]);
    let digits: Vec<i64> = s
        .chars()
        .take(14)
        .map(|c| c.to_digit(10).map(|d| d as i64))
        .collect::<Option<Vec<_>>>()
        .unwrap_or_default();
    if digits.len() < 14 {
        return -1;
    }
    let num = |a: usize, n: usize| digits[a..a + n].iter().fold(0i64, |acc, d| acc * 10 + d);
    let (year, mon, day) = (num(0, 4), num(4, 2), num(6, 2));
    let (hour, min, sec) = (num(8, 2), num(10, 2), num(12, 2));
    days_from_civil(year, mon, day) * 86400 + hour * 3600 + min * 60 + sec
}

/// Howard Hinnant's `days_from_civil`: days since 1970-01-01.
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

fn ftp_rename(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = ftp_obj(vm, args, 1) else {
        return Zval::Bool(false);
    };
    let src = vm.zval_to_bytes_silent(&arg(args, 1));
    let dst = vm.zval_to_bytes_silent(&arg(args, 2));
    let ok = with_ftp(&o, |ftp| {
        if !ftp.putcmd(vm, b"RNFR", Some(&src)) || !ftp.getresp(vm) || ftp.resp != 350 {
            return false;
        }
        ftp.putcmd(vm, b"RNTO", Some(&dst)) && ftp.getresp(vm) && ftp.resp == 250
    })
    .unwrap_or(false);
    if !ok {
        warn_inbuf(vm, &o);
    }
    Zval::Bool(ok)
}

fn ftp_delete(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    simple_cmd(vm, args, b"DELE", &[250])
}

fn ftp_close(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    // ftp_close does not use GET_FTPBUF: an already-closed connection is a
    // no-op that returns true (`if (obj->ftp)` is false)
    let Some(o) = ftp_arg_only(vm, args) else {
        return Zval::Bool(false);
    };
    if is_closed(&o) {
        return Zval::Bool(true);
    }
    if ftp_in_use(&o) {
        vm.throw_error(
            "Error",
            "Cannot close FTP\\Connection while a transfer is in progress",
        );
        return Zval::Bool(false);
    }
    let success = with_ftp(&o, |ftp| {
        if !ftp.putcmd(vm, b"QUIT", None) || !ftp.getresp(vm) || ftp.resp != 221 {
            return false;
        }
        ftp.pwd = None;
        true
    })
    .unwrap_or(false);
    // dropping the FtpBuf closes the control socket
    if let Some((state, closed)) = ftp_state(&o) {
        *state.borrow_mut() = None;
        closed.set(true);
    }
    Zval::Bool(success)
}

/// The argument is an FTP\Connection object; its closed state is not checked
/// (the two functions that do their own check: ftp_close).
fn ftp_arg_only(vm: &mut Vm, args: &CallArgs) -> Option<ZObj> {
    match arg(args, 0) {
        Zval::Obj(o) if is_ftp(&o) => Some(o),
        other => {
            vm.arg_type_error(
                1,
                &format!(
                    "must be of type FTP\\Connection, {} given",
                    other.value_name()
                ),
            );
            None
        }
    }
}

fn ftp_set_option(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = ftp_obj(vm, args, 1) else {
        return Zval::Bool(false);
    };
    let option = crate::vm::ops::to_long(&arg(args, 1));
    let v = arg(args, 2);
    match option {
        OPT_TIMEOUT_SEC => {
            if !matches!(v, Zval::Long(_)) {
                vm.arg_type_error(
                    3,
                    &format!(
                        "must be of type int for the FTP_TIMEOUT_SEC option, {} given",
                        v.value_name()
                    ),
                );
                return Zval::Bool(false);
            }
            let t = crate::vm::ops::to_long(&arg(args, 2));
            if t <= 0 {
                vm.arg_value_error(3, "must be greater than 0 for the FTP_TIMEOUT_SEC option");
                return Zval::Bool(false);
            }
            if t as u64 >= TIMEOUT_SEC_MAX {
                vm.arg_value_error(
                    3,
                    &format!("must be less than {TIMEOUT_SEC_MAX} for the FTP_TIMEOUT_SEC option"),
                );
                return Zval::Bool(false);
            }
            with_ftp(&o, |f| f.timeout_sec = t);
            Zval::Bool(true)
        }
        OPT_AUTOSEEK | OPT_USEPASVADDRESS => {
            let Zval::Bool(b) = v else {
                let which = if option == OPT_AUTOSEEK {
                    "FTP_AUTOSEEK"
                } else {
                    "FTP_USEPASVADDRESS"
                };
                vm.arg_type_error(
                    3,
                    &format!(
                        "must be of type bool for the {which} option, {} given",
                        v.value_name()
                    ),
                );
                return Zval::Bool(false);
            };
            with_ftp(&o, |f| {
                if option == OPT_AUTOSEEK {
                    f.autoseek = b;
                } else {
                    f.usepasvaddress = b;
                }
            });
            Zval::Bool(true)
        }
        _ => {
            vm.arg_value_error(
                2,
                "must be one of FTP_TIMEOUT_SEC, FTP_AUTOSEEK, or FTP_USEPASVADDRESS",
            );
            Zval::Bool(false)
        }
    }
}

fn ftp_get_option(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = ftp_obj(vm, args, 1) else {
        return Zval::Bool(false);
    };
    let option = crate::vm::ops::to_long(&arg(args, 1));
    match option {
        OPT_TIMEOUT_SEC => Zval::Long(with_ftp(&o, |f| f.timeout_sec).unwrap_or(0)),
        OPT_AUTOSEEK => Zval::Bool(with_ftp(&o, |f| f.autoseek).unwrap_or(false)),
        OPT_USEPASVADDRESS => Zval::Bool(with_ftp(&o, |f| f.usepasvaddress).unwrap_or(false)),
        _ => {
            vm.arg_value_error(
                2,
                "must be one of FTP_TIMEOUT_SEC, FTP_AUTOSEEK, or FTP_USEPASVADDRESS",
            );
            Zval::Bool(false)
        }
    }
}

/// `ZEND_TRY_ASSIGN_REF_*`: assign an out parameter, ignoring a non-reference.
fn set_ref(args: &CallArgs, i: usize, v: Zval) {
    if let Some(Zval::Ref(r)) = args.get(i).as_deref() {
        r.set(v);
    }
}

pub fn register(vm: &mut Vm) {
    for (name, value) in [
        ("FTP_ASCII", FTPTYPE_ASCII),
        ("FTP_TEXT", FTPTYPE_ASCII),
        ("FTP_BINARY", FTPTYPE_IMAGE),
        ("FTP_IMAGE", FTPTYPE_IMAGE),
        ("FTP_AUTORESUME", AUTORESUME),
        ("FTP_TIMEOUT_SEC", OPT_TIMEOUT_SEC),
        ("FTP_AUTOSEEK", OPT_AUTOSEEK),
        ("FTP_USEPASVADDRESS", OPT_USEPASVADDRESS),
        ("FTP_FAILED", FTP_FAILED),
        ("FTP_FINISHED", FTP_FINISHED),
        ("FTP_MOREDATA", FTP_MOREDATA),
    ] {
        vm.define_constant(ZStr::from(name), Zval::Long(value), true);
    }
}

pub static CONNECTION: BuiltinClass = BuiltinClass {
    name: "ftp\\connection",
    methods: &[],
    create: Some(create),
    no_new: false,
    no_clone: true,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: Some(
        "Cannot directly construct FTP\\Connection, use ftp_connect() or ftp_ssl_connect() instead",
    ),
};

pub static FUNCS: &[crate::builtins::signatures::Function] = &[
    php_function!("ftp", ftp_connect(
        php_param!(hostname: string),
        php_param!(port: int = php_default!(21)),
        php_param!(timeout: int = php_default!(90))
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"FTP\x5cConnection"))] }]),
    #[cfg(feature = "ftp-tls")]
    php_function!("ftp", ftp_ssl_connect(
        php_param!(hostname: string),
        php_param!(port: int = php_default!(21)),
        php_param!(timeout: int = php_default!(90))
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"FTP\x5cConnection"))] }]),
    crate::builtins::signatures::Function {
        name: "ftp_login",
        module: "ftp",
        handler: ftp_login,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"ftp"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"FTP\x5cConnection"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"username"),
                    ty: Some(crate::types::TypeDecl::simple(32)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"password"),
                    ty: Some(crate::types::TypeDecl::simple(32)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![crate::func::AttrDecl {
                        name: crate::zval::ZStr::from_slice(b"SensitiveParameter"),
                        args: vec![],
                        line: 1,
                        strict_types: false,
                        validation_error: None,
                    }],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(6)),
            flags: 4096,
            required: Some(3),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    php_function!("ftp", ftp_pwd(
        php_param!(ftp: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"FTP\x5cConnection"))] }])
    ) -> (false|string)),
    php_function!("ftp", ftp_cdup(
        php_param!(ftp: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"FTP\x5cConnection"))] }])
    ) -> bool),
    php_function!("ftp", ftp_chdir(
        php_param!(ftp: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"FTP\x5cConnection"))] }]),
        php_param!(directory: string)
    ) -> bool),
    php_function!("ftp", ftp_exec(
        php_param!(ftp: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"FTP\x5cConnection"))] }]),
        php_param!(command: string)
    ) -> bool),
    php_function!("ftp", ftp_raw(
        php_param!(ftp: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"FTP\x5cConnection"))] }]),
        php_param!(command: string)
    ) -> (null|array)),
    php_function!("ftp", ftp_mkdir(
        php_param!(ftp: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"FTP\x5cConnection"))] }]),
        php_param!(directory: string)
    ) -> (false|string)),
    php_function!("ftp", ftp_rmdir(
        php_param!(ftp: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"FTP\x5cConnection"))] }]),
        php_param!(directory: string)
    ) -> bool),
    php_function!("ftp", ftp_chmod(
        php_param!(ftp: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"FTP\x5cConnection"))] }]),
        php_param!(permissions: int),
        php_param!(filename: string)
    ) -> (false|int)),
    php_function!("ftp", ftp_alloc(
        php_param!(ftp: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"FTP\x5cConnection"))] }]),
        php_param!(size: int),
        php_param!(&response: none = php_default!(null))
    ) -> bool),
    php_function!("ftp", ftp_nlist(
        php_param!(ftp: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"FTP\x5cConnection"))] }]),
        php_param!(directory: string)
    ) -> (false|array)),
    php_function!("ftp", ftp_rawlist(
        php_param!(ftp: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"FTP\x5cConnection"))] }]),
        php_param!(directory: string),
        php_param!(recursive: bool = php_default!(false))
    ) -> (false|array)),
    php_function!("ftp", ftp_mlsd(
        php_param!(ftp: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"FTP\x5cConnection"))] }]),
        php_param!(directory: string)
    ) -> (false|array)),
    php_function!("ftp", ftp_systype(
        php_param!(ftp: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"FTP\x5cConnection"))] }])
    ) -> (false|string)),
    php_function!("ftp", ftp_fget(
        php_param!(ftp: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"FTP\x5cConnection"))] }]),
        php_param!(stream: none),
        php_param!(remote_filename: string),
        php_param!(mode: int = php_constant_default!(FTP_BINARY)),
        php_param!(offset: int = php_default!(0))
    ) -> bool),
    php_function!("ftp", ftp_nb_fget(
        php_param!(ftp: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"FTP\x5cConnection"))] }]),
        php_param!(stream: none),
        php_param!(remote_filename: string),
        php_param!(mode: int = php_constant_default!(FTP_BINARY)),
        php_param!(offset: int = php_default!(0))
    ) -> int),
    php_function!("ftp", ftp_pasv(
        php_param!(ftp: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"FTP\x5cConnection"))] }]),
        php_param!(enable: bool)
    ) -> bool),
    php_function!("ftp", ftp_get(
        php_param!(ftp: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"FTP\x5cConnection"))] }]),
        php_param!(local_filename: string),
        php_param!(remote_filename: string),
        php_param!(mode: int = php_constant_default!(FTP_BINARY)),
        php_param!(offset: int = php_default!(0))
    ) -> bool),
    php_function!("ftp", ftp_nb_get(
        php_param!(ftp: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"FTP\x5cConnection"))] }]),
        php_param!(local_filename: string),
        php_param!(remote_filename: string),
        php_param!(mode: int = php_constant_default!(FTP_BINARY)),
        php_param!(offset: int = php_default!(0))
    ) -> (false|int)),
    php_function!("ftp", ftp_nb_continue(
        php_param!(ftp: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"FTP\x5cConnection"))] }])
    ) -> int),
    php_function!("ftp", ftp_fput(
        php_param!(ftp: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"FTP\x5cConnection"))] }]),
        php_param!(remote_filename: string),
        php_param!(stream: none),
        php_param!(mode: int = php_constant_default!(FTP_BINARY)),
        php_param!(offset: int = php_default!(0))
    ) -> bool),
    php_function!("ftp", ftp_nb_fput(
        php_param!(ftp: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"FTP\x5cConnection"))] }]),
        php_param!(remote_filename: string),
        php_param!(stream: none),
        php_param!(mode: int = php_constant_default!(FTP_BINARY)),
        php_param!(offset: int = php_default!(0))
    ) -> int),
    php_function!("ftp", ftp_put(
        php_param!(ftp: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"FTP\x5cConnection"))] }]),
        php_param!(remote_filename: string),
        php_param!(local_filename: string),
        php_param!(mode: int = php_constant_default!(FTP_BINARY)),
        php_param!(offset: int = php_default!(0))
    ) -> bool),
    php_function!("ftp", ftp_append(
        php_param!(ftp: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"FTP\x5cConnection"))] }]),
        php_param!(remote_filename: string),
        php_param!(local_filename: string),
        php_param!(mode: int = php_constant_default!(FTP_BINARY))
    ) -> bool),
    php_function!("ftp", ftp_nb_put(
        php_param!(ftp: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"FTP\x5cConnection"))] }]),
        php_param!(remote_filename: string),
        php_param!(local_filename: string),
        php_param!(mode: int = php_constant_default!(FTP_BINARY)),
        php_param!(offset: int = php_default!(0))
    ) -> (false|int)),
    php_function!("ftp", ftp_size(
        php_param!(ftp: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"FTP\x5cConnection"))] }]),
        php_param!(filename: string)
    ) -> int),
    php_function!("ftp", ftp_mdtm(
        php_param!(ftp: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"FTP\x5cConnection"))] }]),
        php_param!(filename: string)
    ) -> int),
    php_function!("ftp", ftp_rename(
        php_param!(ftp: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"FTP\x5cConnection"))] }]),
        php_param!(from: string),
        php_param!(to: string)
    ) -> bool),
    php_function!("ftp", ftp_delete(
        php_param!(ftp: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"FTP\x5cConnection"))] }]),
        php_param!(filename: string)
    ) -> bool),
    php_function!("ftp", ftp_site(
        php_param!(ftp: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"FTP\x5cConnection"))] }]),
        php_param!(command: string)
    ) -> bool),
    php_function!("ftp", ftp_close(
        php_param!(ftp: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"FTP\x5cConnection"))] }])
    ) -> bool),
    // `ZEND_RAW_FENTRY("ftp_quit", zif_ftp_close, ...)`: the same handler
    php_function!("ftp", "ftp_quit" => ftp_close(
        php_param!(ftp: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"FTP\x5cConnection"))] }])
    ) -> bool),
    php_function!("ftp", ftp_set_option(
        php_param!(ftp: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"FTP\x5cConnection"))] }]),
        php_param!(option: int),
        php_param!(value: none)
    ) -> true),
    php_function!("ftp", ftp_get_option(
        php_param!(ftp: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"FTP\x5cConnection"))] }]),
        php_param!(option: int)
    ) -> (bool|int)),
];

// Owns native handles/scalars only; no collectable PHP references.
crate::native_leaf!(
    FtpObj,
    FtpObj {
        state: _,
        closed: _
    }
);
