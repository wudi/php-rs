//! The sockets extension (ext/sockets/sockets.c): `socket_*` functions and
//! the `Socket` / `AddressInfo` classes.
//!
//! A `Socket` object owns a raw fd in its `Extra::Native` state, like
//! `php_socket`.  Unlike the `stream_socket_*` transports (sockets.rs) these
//! calls go straight to libc so the errno and `strerror` text match the
//! reference exactly.

use std::cell::RefCell;
use std::rc::Rc;

use super::{BuiltinClass, arg, has_arg};
use crate::array::{Key, ZArray};
use crate::class::ClassEntry;
use crate::func::BuiltinFn;
use crate::object::{Extra, ZObj};
use crate::resource::{ResourceKind, StreamData, make_resource, stream_of};
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

// libc's crate has no bindings for these on macOS
unsafe extern "C" {
    fn inet_pton(af: libc::c_int, src: *const libc::c_char, dst: *mut libc::c_void) -> libc::c_int;
    fn inet_ntop(
        af: libc::c_int,
        src: *const libc::c_void,
        dst: *mut libc::c_char,
        size: libc::socklen_t,
    ) -> *const libc::c_char;
    fn gethostbyname(name: *const libc::c_char) -> *mut libc::hostent;
    /// macOS's `h_errno` global
    static h_errno: libc::c_int;
    fn sockatmark(fd: libc::c_int) -> libc::c_int;
}

const INET6_ADDRSTRLEN: usize = 46;
/// `SOCK_CLOEXEC | SOCK_NONBLOCK` (not in libc for macOS)
const SOCK_CLOEXEC_NONBLOCK: libc::c_int = 0;

/// `php_socket` (ext/sockets/php_sockets.h).
struct SockState {
    /// `bsd_socket`; -1 is `IS_INVALID_SOCKET`
    fd: i32,
    /// the domain the socket was created with (`php_socket->type`)
    domain: i32,
    /// `php_socket->error`, what `socket_last_error($sock)` returns
    error: i32,
    blocking: bool,
    /// `php_socket->zstream`: the imported/exported stream, if any
    zstream: Option<Zval>,
}

impl Drop for SockState {
    fn drop(&mut self) {
        if self.zstream.is_none() && self.fd >= 0 {
            unsafe { libc::close(self.fd) };
        }
    }
}

/// `php_addrinfo`: one `getaddrinfo` result kept for the AddressInfo object.
struct AddrState {
    family: i32,
    socktype: i32,
    protocol: i32,
    flags: i32,
    canonname: Option<Vec<u8>>,
    /// the raw `sockaddr`
    addr: Vec<u8>,
}

fn with_sock<R>(o: &ZObj, f: impl FnOnce(&mut SockState) -> R) -> Option<R> {
    match &mut *o.extra.borrow_mut() {
        Extra::Native(b) => b
            .downcast_mut::<RefCell<SockState>>()
            .map(|c| f(&mut c.borrow_mut())),
        _ => None,
    }
}

fn with_addr<R>(o: &ZObj, f: impl FnOnce(&AddrState) -> R) -> Option<R> {
    match &*o.extra.borrow() {
        Extra::Native(b) => b.downcast_ref::<AddrState>().map(f),
        _ => None,
    }
}

fn is_socket(o: &ZObj) -> bool {
    matches!(&*o.extra.borrow(), Extra::Native(b) if b.is::<RefCell<SockState>>())
}

fn is_addrinfo(o: &ZObj) -> bool {
    matches!(&*o.extra.borrow(), Extra::Native(b) if b.is::<AddrState>())
}

/// `SOCKETS_G(last_error)`.
fn last_error(vm: &mut Vm) -> &mut i32 {
    &mut vm.ext.sockets_last_error
}

/// `gethostbyname` returns a pointer to static storage, `hstrerror` to a
/// static message, and this binding reads `h_errno` as a plain global:
/// serialize them so two workers cannot read each other's result.
static HOST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// `sockets_strerror` (sockets.c:421).
fn strerror(code: i32) -> String {
    if code < -10000 {
        let h = if code == i32::MIN {
            2147473648
        } else {
            -code - 10000
        };
        let _guard = HOST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let p = unsafe { libc::hstrerror(h) };
        return if p.is_null() {
            String::new()
        } else {
            unsafe { std::ffi::CStr::from_ptr(p) }
                .to_string_lossy()
                .into_owned()
        };
    }
    super::streams::os_error_text(code)
}

/// `PHP_SOCKET_ERROR`: record on the socket and globally, warn unless the
/// errno is one of the transient ones.
fn socket_error(vm: &mut Vm, st: &mut SockState, msg: &str, err: i32) {
    st.error = err;
    *last_error(vm) = err;
    if err != libc::EAGAIN && err != libc::EWOULDBLOCK && err != libc::EINPROGRESS {
        let fname = vm.current_function_name();
        vm.warn(format!("{fname}(): {msg} [{err}]: {}", strerror(err)));
    }
}

/// The object inside a `Zval::Obj` (callers that just built one).
fn as_obj(v: &Zval) -> &ZObj {
    match v {
        Zval::Obj(o) => o,
        _ => unreachable!("new_socket always returns an object"),
    }
}

/// Read a `sockaddr_storage` as a plain `sockaddr`.
fn sa_as_sockaddr(sa: &libc::sockaddr_storage) -> *const libc::sockaddr {
    sa as *const _ as *const libc::sockaddr
}

fn errno() -> i32 {
    std::io::Error::last_os_error().raw_os_error().unwrap_or(0)
}

/// `Z_PARAM_OBJECT_OF_CLASS(arg1, socket_ce)` + `ENSURE_SOCKET_VALID`.
fn sock_arg(vm: &mut Vm, args: &[Zval], i: usize) -> Option<ZObj> {
    let v = arg(args, i);
    match &v {
        Zval::Obj(o) if is_socket(o) => {
            let closed = with_sock(o, |st| st.fd < 0).unwrap_or(true);
            if closed {
                vm.arg_error("Error", 1, "has already been closed");
                return None;
            }
            Some(o.clone())
        }
        other => {
            vm.arg_type_error(
                i + 1,
                &format!("must be of type Socket, {} given", other.value_name()),
            );
            None
        }
    }
}

fn addr_arg(vm: &mut Vm, args: &[Zval], i: usize) -> Option<ZObj> {
    let v = arg(args, i);
    match &v {
        Zval::Obj(o) if is_addrinfo(o) => Some(o.clone()),
        other => {
            vm.arg_type_error(
                i + 1,
                &format!("must be of type AddressInfo, {} given", other.value_name()),
            );
            None
        }
    }
}

fn new_socket(vm: &mut Vm, fd: i32, domain: i32) -> Zval {
    let ce = vm.find_class(b"Socket").expect("Socket class");
    let o = vm.instantiate_raw(&ce);
    *o.extra.borrow_mut() = Extra::Native(Box::new(RefCell::new(SockState {
        fd,
        domain,
        error: 0,
        blocking: true,
        zstream: None,
    })));
    Zval::Obj(o)
}

fn create(_vm: &mut Vm, _ce: &Rc<ClassEntry>) -> Extra {
    Extra::Native(Box::new(RefCell::new(SockState {
        fd: -1,
        domain: libc::PF_UNSPEC as i32,
        error: 0,
        blocking: true,
        zstream: None,
    })))
}

fn create_addr(_vm: &mut Vm, _ce: &Rc<ClassEntry>) -> Extra {
    Extra::Native(Box::new(AddrState {
        family: 0,
        socktype: 0,
        protocol: 0,
        flags: 0,
        canonname: None,
        addr: Vec::new(),
    }))
}

fn to_i64(v: &Zval) -> i64 {
    crate::vm::ops::to_long(v)
}

// ---------------------------------------------------------------------------
// Address helpers (ext/sockets/sockaddr_conv.c)
// ---------------------------------------------------------------------------

/// `inet_pton` for one family into a `sockaddr_in`/`sockaddr_in6`.
fn pton(family: i32, s: &[u8]) -> Option<Vec<u8>> {
    let mut buf = [0u8; 16];
    let n = unsafe {
        inet_pton(
            family,
            std::ffi::CString::new(s).ok()?.as_ptr(),
            buf.as_mut_ptr().cast(),
        )
    };
    (n == 1).then(|| buf[..if family == libc::AF_INET { 4 } else { 16 }].to_vec())
}

/// `php_set_inet_addr` (sockaddr_conv.c:87): the literal, else a host lookup.
/// Returns the 4 address bytes.
fn set_inet_addr(vm: &mut Vm, st: &mut SockState, s: &[u8]) -> Option<[u8; 4]> {
    if let Some(v) = pton(libc::AF_INET, s) {
        return Some([v[0], v[1], v[2], v[3]]);
    }
    let c = std::ffi::CString::new(s).ok()?;
    enum Lookup {
        Addr([u8; 4]),
        NoAddr,
        WrongFamily,
        Failed(i32),
    }
    // hold the lock only across the call and copy the answer out (strerror
    // takes the same lock, so it must not be held here)
    let got = {
        let _guard = HOST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let he = unsafe { gethostbyname(c.as_ptr()) };
        if he.is_null() {
            Lookup::Failed(unsafe { h_errno })
        } else if unsafe { (*he).h_addrtype } != libc::AF_INET {
            Lookup::WrongFamily
        } else {
            let p = unsafe { *(*he).h_addr_list };
            if p.is_null() {
                Lookup::NoAddr
            } else {
                Lookup::Addr(unsafe {
                    [*p as u8, *p.add(1) as u8, *p.add(2) as u8, *p.add(3) as u8]
                })
            }
        }
    };
    match got {
        Lookup::Addr(a) => Some(a),
        Lookup::NoAddr => None,
        Lookup::WrongFamily => {
            vm.warn("Host lookup failed: Non AF_INET domain returned on AF_INET socket");
            None
        }
        Lookup::Failed(h) => {
            socket_error(vm, st, "Host lookup failed", -10000 - h);
            None
        }
    }
}

/// `php_set_inet6_addr` (sockaddr_conv.c:16). Returns the 16 address bytes
/// and the scope id.
fn set_inet6_addr(vm: &mut Vm, st: &mut SockState, s: &[u8]) -> Option<([u8; 16], u32)> {
    let (host, scope) = match s.iter().position(|&c| c == b'%') {
        Some(i) => (&s[..i], Some(&s[i + 1..])),
        None => (s, None),
    };
    let mut addr = [0u8; 16];
    if let Some(v) = pton(libc::AF_INET6, host) {
        addr.copy_from_slice(&v);
    } else {
        let mut hints: libc::addrinfo = unsafe { std::mem::zeroed() };
        hints.ai_family = libc::AF_INET6;
        hints.ai_flags = libc::AI_V4MAPPED | libc::AI_ADDRCONFIG;
        let mut res: *mut libc::addrinfo = std::ptr::null_mut();
        let ch = std::ffi::CString::new(host).ok()?;
        unsafe { libc::getaddrinfo(ch.as_ptr(), std::ptr::null(), &hints, &mut res) };
        if res.is_null() {
            let h = {
                let _guard = HOST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
                unsafe { h_errno }
            };
            socket_error(vm, st, "Host lookup failed", -10000 - h);
            return None;
        }
        let ok = unsafe { (*res).ai_family == libc::AF_INET6 };
        if !ok {
            vm.warn("Host lookup failed: Non AF_INET6 domain returned on AF_INET6 socket");
            unsafe { libc::freeaddrinfo(res) };
            return None;
        }
        let sa = unsafe { &*((*res).ai_addr as *const libc::sockaddr_in6) };
        addr.copy_from_slice(&sa.sin6_addr.s6_addr);
        unsafe { libc::freeaddrinfo(res) };
    }
    let scope_id = match scope {
        Some(sc) => {
            let t = String::from_utf8_lossy(sc);
            match t.parse::<i64>() {
                Ok(l) if l > 0 && l <= u32::MAX as i64 => l as u32,
                _ => if_index(vm, sc).unwrap_or(0),
            }
        }
        None => 0,
    };
    Some((addr, scope_id))
}

/// `php_string_to_if_index` (multicast.c:66): warns when the name is unknown.
fn if_index(vm: &mut Vm, name: &[u8]) -> Option<u32> {
    let Ok(c) = std::ffi::CString::new(name) else {
        return Some(0);
    };
    let i = unsafe { libc::if_nametoindex(c.as_ptr()) };
    if i == 0 {
        vm.warn(format!(
            "No interface with name \"{}\" could be found",
            String::from_utf8_lossy(name)
        ));
        None
    } else {
        Some(i)
    }
}

/// `php_get_if_index_from_zval` (multicast.c:86).
fn get_if_index(vm: &mut Vm, v: &Zval) -> Option<u32> {
    match v {
        Zval::Long(l) if *l < 0 || *l > u32::MAX as i64 => {
            vm.value_error("Index must be between 0 and 4294967295");
            None
        }
        Zval::Long(l) => Some(*l as u32),
        other => {
            // zval_try_get_tmp_string: objects that can't become strings throw
            let s = vm.to_zstr(other)?;
            if_index(vm, s.as_bytes())
        }
    }
}

/// `php_if_index_to_addr4` (multicast.c:729): INADDR_ANY or the interface's
/// first IPv4 address, via SIOCGIFNAME/SIOCGIFADDR.
fn if_index_to_addr4(vm: &mut Vm, st: &mut SockState, index: u32) -> Option<u32> {
    if index == 0 {
        return Some(libc::INADDR_ANY);
    }
    let mut req: libc::ifreq = unsafe { std::mem::zeroed() };
    let name = unsafe { libc::if_indextoname(index, req.ifr_name.as_mut_ptr()) };
    if name.is_null() {
        let e = errno();
        vm.warn(format!(
            "Failed obtaining address for interface {index}: error {e}"
        ));
        return None;
    }
    if unsafe { libc::ioctl(st.fd, libc::SIOCGIFADDR, &mut req) } == -1 {
        let e = errno();
        vm.warn(format!(
            "Failed obtaining address for interface {index}: error {e}"
        ));
        return None;
    }
    let sa = unsafe { &req.ifr_ifru.ifru_addr as *const libc::sockaddr };
    Some(unsafe { (*(sa as *const libc::sockaddr_in)).sin_addr.s_addr })
}

/// `php_add4_to_if_index` (multicast.c:680): the interface index owning an
/// IPv4 address, via getifaddrs. Warns on failure.
fn add4_to_if_index(vm: &mut Vm, addr: u32) -> Option<u32> {
    if addr == libc::INADDR_ANY {
        return Some(0);
    }
    let mut ifs: *mut libc::ifaddrs = std::ptr::null_mut();
    if unsafe { libc::getifaddrs(&mut ifs) } != 0 {
        let e = errno();
        vm.warn(format!("Failed obtaining interfaces list: error {e}"));
        return None;
    }
    let mut cur = ifs;
    while !cur.is_null() {
        let ifa = unsafe { &*cur };
        let sa = ifa.ifa_addr;
        if !sa.is_null()
            && unsafe { (*sa).sa_family as i32 } == libc::AF_INET
            && unsafe { (*(sa as *const libc::sockaddr_in)).sin_addr.s_addr } == addr
        {
            let name = unsafe { std::ffi::CStr::from_ptr(ifa.ifa_name) };
            let i = if_index(vm, name.to_bytes());
            unsafe { libc::freeifaddrs(ifs) };
            return match i {
                Some(i) => Some(i),
                // php_string_to_if_index already warned
                None => None,
            };
        }
        cur = ifa.ifa_next;
    }
    unsafe { libc::freeifaddrs(ifs) };
    let s = ntop(libc::AF_INET, &addr.to_ne_bytes());
    vm.warn(format!("The interface with IP address {s} was not found"));
    None
}

fn sockaddr_in(addr: [u8; 4], port: u16) -> libc::sockaddr_in {
    let mut sa: libc::sockaddr_in = unsafe { std::mem::zeroed() };
    sa.sin_family = libc::AF_INET as libc::sa_family_t;
    sa.sin_port = port.to_be();
    sa.sin_addr.s_addr = u32::from_ne_bytes(addr);
    sa
}

fn sockaddr_in6(addr: [u8; 16], port: u16, scope: u32) -> libc::sockaddr_in6 {
    let mut sa: libc::sockaddr_in6 = unsafe { std::mem::zeroed() };
    sa.sin6_family = libc::AF_INET6 as libc::sa_family_t;
    sa.sin6_port = port.to_be();
    sa.sin6_addr.s6_addr = addr;
    sa.sin6_scope_id = scope;
    sa
}

fn sockaddr_un(path: &[u8]) -> (libc::sockaddr_un, libc::socklen_t) {
    let mut sa: libc::sockaddr_un = unsafe { std::mem::zeroed() };
    sa.sun_family = libc::AF_UNIX as libc::sa_family_t;
    let n = path.len().min(sa.sun_path.len() - 1);
    for (i, &b) in path[..n].iter().enumerate() {
        sa.sun_path[i] = b as libc::c_char;
    }
    // XtOffsetOf(struct sockaddr_un, sun_path) + len, like the C
    let base = std::mem::offset_of!(libc::sockaddr_un, sun_path);
    (sa, (base + path.len()) as libc::socklen_t)
}

fn un_path(sa: &libc::sockaddr_un) -> Vec<u8> {
    let bytes: Vec<u8> = sa
        .sun_path
        .iter()
        .map(|&c| c as u8)
        .take_while(|&c| c != 0)
        .collect();
    bytes
}

fn ntop(family: i32, addr: &[u8]) -> String {
    let mut buf = [0u8; INET6_ADDRSTRLEN];
    let r = unsafe {
        inet_ntop(
            family,
            addr.as_ptr().cast(),
            buf.as_mut_ptr().cast(),
            buf.len() as libc::socklen_t,
        )
    };
    if r.is_null() {
        return String::new();
    }
    unsafe { std::ffi::CStr::from_ptr(buf.as_ptr().cast()) }
        .to_string_lossy()
        .into_owned()
}

// ---------------------------------------------------------------------------
// Functions
// ---------------------------------------------------------------------------

fn socket_create(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let domain = to_i64(&arg(args, 0)) as libc::c_int;
    let ty = to_i64(&arg(args, 1)) as libc::c_int;
    let protocol = to_i64(&arg(args, 2)) as libc::c_int;

    if domain != libc::AF_UNIX && domain != libc::AF_INET6 && domain != libc::AF_INET {
        vm.arg_value_error(1, "must be one of AF_UNIX, AF_PACKET, AF_INET6, or AF_INET");
        return Zval::Null;
    }
    if ty & !SOCK_CLOEXEC_NONBLOCK > 10 {
        vm.arg_value_error(
            2,
            "must be one of SOCK_STREAM, SOCK_DGRAM, SOCK_SEQPACKET, SOCK_RAW, or SOCK_RDM",
        );
        return Zval::Null;
    }
    let fd = unsafe { libc::socket(domain, ty, protocol) };
    if fd < 0 {
        let e = errno();
        *last_error(vm) = e;
        let fname = vm.current_function_name();
        vm.warn(format!(
            "{fname}(): Unable to create socket [{e}]: {}",
            strerror(e)
        ));
        return Zval::Bool(false);
    }
    new_socket(vm, fd, domain)
}

fn socket_close(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(o) = sock_arg(vm, args, 0) else {
        return Zval::Null;
    };
    with_sock(&o, |st| {
        // an imported/exported stream owns the fd through its own resource
        if st.zstream.is_none() && st.fd >= 0 {
            unsafe { libc::close(st.fd) };
        }
        st.zstream = None;
        st.fd = -1;
    });
    Zval::Null
}

fn socket_bind(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(o) = sock_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let addr = vm.zval_to_bytes_silent(&arg(args, 1));
    let port = if has_arg(args, 2) {
        to_i64(&arg(args, 2))
    } else {
        0
    };
    if !(0..=65535).contains(&port) {
        vm.arg_value_error(3, "must be between 0 and 65535");
        return Zval::Null;
    }
    with_sock(&o, |st| {
        let r = match st.domain {
            libc::AF_UNIX => {
                if addr.len() >= 104 {
                    vm.arg_value_error(2, "must be less than 104");
                    return Zval::Null;
                }
                let (sa, len) = sockaddr_un(&addr);
                unsafe { libc::bind(st.fd, &sa as *const _ as *const libc::sockaddr, len) }
            }
            libc::AF_INET => {
                let Some(a) = set_inet_addr(vm, st, &addr) else {
                    return Zval::Bool(false);
                };
                let sa = sockaddr_in(a, port as u16);
                unsafe {
                    libc::bind(
                        st.fd,
                        &sa as *const _ as *const libc::sockaddr,
                        std::mem::size_of::<libc::sockaddr_in>() as libc::socklen_t,
                    )
                }
            }
            libc::AF_INET6 => {
                let Some((a, scope)) = set_inet6_addr(vm, st, &addr) else {
                    return Zval::Bool(false);
                };
                let sa = sockaddr_in6(a, port as u16, scope);
                unsafe {
                    libc::bind(
                        st.fd,
                        &sa as *const _ as *const libc::sockaddr,
                        std::mem::size_of::<libc::sockaddr_in6>() as libc::socklen_t,
                    )
                }
            }
            _ => {
                vm.arg_value_error(1, "must be one of AF_UNIX, AF_PACKET, AF_INET, or AF_INET6");
                return Zval::Null;
            }
        };
        if r != 0 {
            let e = errno();
            socket_error(vm, st, "Unable to bind address", e);
            return Zval::Bool(false);
        }
        Zval::Bool(true)
    })
    .unwrap_or(Zval::Null)
}

fn socket_connect(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(o) = sock_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let addr = vm.zval_to_bytes_silent(&arg(args, 1));
    let has_port = has_arg(args, 2);
    let port = if has_port { to_i64(&arg(args, 2)) } else { 0 };
    with_sock(&o, |st| {
        let r = match st.domain {
            libc::AF_INET => {
                if !has_port {
                    vm.arg_value_error(3, "cannot be null when the socket type is AF_INET");
                    return Zval::Null;
                }
                let Some(a) = set_inet_addr(vm, st, &addr) else {
                    return Zval::Bool(false);
                };
                let sa = sockaddr_in(a, port as u16);
                unsafe {
                    libc::connect(
                        st.fd,
                        &sa as *const _ as *const libc::sockaddr,
                        std::mem::size_of::<libc::sockaddr_in>() as libc::socklen_t,
                    )
                }
            }
            libc::AF_INET6 => {
                if !has_port {
                    vm.arg_value_error(3, "cannot be null when the socket type is AF_INET6");
                    return Zval::Null;
                }
                let Some((a, scope)) = set_inet6_addr(vm, st, &addr) else {
                    return Zval::Bool(false);
                };
                let sa = sockaddr_in6(a, port as u16, scope);
                unsafe {
                    libc::connect(
                        st.fd,
                        &sa as *const _ as *const libc::sockaddr,
                        std::mem::size_of::<libc::sockaddr_in6>() as libc::socklen_t,
                    )
                }
            }
            libc::AF_UNIX => {
                if addr.len() >= 104 {
                    vm.arg_value_error(2, "must be less than 104");
                    return Zval::Null;
                }
                let (sa, len) = sockaddr_un(&addr);
                unsafe { libc::connect(st.fd, &sa as *const _ as *const libc::sockaddr, len) }
            }
            _ => {
                vm.arg_value_error(1, "must be one of AF_UNIX, AF_INET, or AF_INET6");
                return Zval::Null;
            }
        };
        if r != 0 {
            let e = errno();
            socket_error(vm, st, "unable to connect", e);
            return Zval::Bool(false);
        }
        Zval::Bool(true)
    })
    .unwrap_or(Zval::Null)
}

fn socket_listen(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(o) = sock_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let backlog = if has_arg(args, 1) {
        to_i64(&arg(args, 1)) as libc::c_int
    } else {
        0
    };
    with_sock(&o, |st| {
        if unsafe { libc::listen(st.fd, backlog) } != 0 {
            let e = errno();
            socket_error(vm, st, "unable to listen on socket", e);
            return Zval::Bool(false);
        }
        Zval::Bool(true)
    })
    .unwrap_or(Zval::Null)
}

/// `php_open_listen_sock` (sockets.c:243): 0.0.0.0, SOCK_STREAM.
fn socket_create_listen(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let port = to_i64(&arg(args, 0));
    let backlog = if has_arg(args, 1) {
        to_i64(&arg(args, 1)) as libc::c_int
    } else {
        libc::SOMAXCONN
    };
    if !(0..=65535).contains(&port) {
        vm.arg_value_error(1, "must be between 0 and 65535");
        return Zval::Null;
    }
    let fd = unsafe { libc::socket(libc::PF_INET, libc::SOCK_STREAM, 0) };
    let o = new_socket(vm, fd, libc::PF_INET);
    if fd < 0 {
        let e = errno();
        *last_error(vm) = e;
        let fname = vm.current_function_name();
        vm.warn(format!(
            "{fname}(): unable to create listening socket [{e}]: {}",
            strerror(e)
        ));
        return Zval::Bool(false);
    }
    let ok = with_sock(as_obj(&o), |st| {
        let sa = sockaddr_in([0, 0, 0, 0], port as u16);
        if unsafe {
            libc::bind(
                st.fd,
                &sa as *const _ as *const libc::sockaddr,
                std::mem::size_of::<libc::sockaddr_in>() as libc::socklen_t,
            )
        } != 0
        {
            let e = errno();
            socket_error(vm, st, "unable to bind to given address", e);
            return false;
        }
        if unsafe { libc::listen(st.fd, backlog) } != 0 {
            let e = errno();
            socket_error(vm, st, "unable to listen on socket", e);
            return false;
        }
        true
    })
    .unwrap_or(false);
    if !ok {
        return Zval::Bool(false);
    }
    o
}

/// `php_accept_connect` (sockets.c:286).
fn socket_accept(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(o) = sock_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let (fd, blocking) = with_sock(&o, |st| (st.fd, st.blocking)).unwrap_or((-1, true));
    let mut sa: libc::sockaddr_storage = unsafe { std::mem::zeroed() };
    let mut len = std::mem::size_of::<libc::sockaddr_storage>() as libc::socklen_t;
    let nfd = unsafe { libc::accept(fd, &mut sa as *mut _ as *mut libc::sockaddr, &mut len) };
    if nfd < 0 {
        let e = errno();
        let fname = vm.current_function_name();
        *last_error(vm) = e;
        if e != libc::EAGAIN && e != libc::EWOULDBLOCK && e != libc::EINPROGRESS {
            vm.warn(format!(
                "{fname}(): unable to accept incoming connection [{e}]: {}",
                strerror(e)
            ));
        }
        return Zval::Bool(false);
    }
    // FD_CLOEXEC, like the accept4 path on Linux
    let flags = unsafe { libc::fcntl(nfd, libc::F_GETFD) };
    if flags >= 0 {
        unsafe { libc::fcntl(nfd, libc::F_SETFD, flags | libc::FD_CLOEXEC) };
    }
    let domain = unsafe { (*sa_as_sockaddr(&sa)).sa_family as i32 };
    let r = new_socket(vm, nfd, domain);
    if let Zval::Obj(no) = &r {
        with_sock(no, |st| st.blocking = blocking);
    }
    r
}

fn socket_set_nonblock(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(o) = sock_arg(vm, args, 0) else {
        return Zval::Null;
    };
    with_sock(&o, |st| {
        if let Some(z) = st.zstream.clone() {
            // a stream imported/exported from this socket takes the call
            if let Some(mut s) = stream_mut(&z)
                && let StreamData::Net(n) = &mut s.data
            {
                n.blocked = false;
                st.blocking = false;
                return Zval::Bool(true);
            }
        }
        if set_blocking(st.fd, false) {
            st.blocking = false;
            Zval::Bool(true)
        } else {
            let e = errno();
            socket_error(vm, st, "unable to set nonblocking mode", e);
            Zval::Bool(false)
        }
    })
    .unwrap_or(Zval::Null)
}

fn socket_set_block(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(o) = sock_arg(vm, args, 0) else {
        return Zval::Null;
    };
    with_sock(&o, |st| {
        if let Some(z) = st.zstream.clone()
            && let Some(mut s) = stream_mut(&z)
            && let StreamData::Net(n) = &mut s.data
        {
            n.blocked = true;
            st.blocking = true;
            return Zval::Bool(true);
        }
        if set_blocking(st.fd, true) {
            st.blocking = true;
            Zval::Bool(true)
        } else {
            let e = errno();
            socket_error(vm, st, "unable to set blocking mode", e);
            Zval::Bool(false)
        }
    })
    .unwrap_or(Zval::Null)
}

/// `php_set_sock_blocking`: O_NONBLOCK on the fd.
fn set_blocking(fd: i32, block: bool) -> bool {
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 {
        return false;
    }
    let nf = if block {
        flags & !libc::O_NONBLOCK
    } else {
        flags | libc::O_NONBLOCK
    };
    unsafe { libc::fcntl(fd, libc::F_SETFL, nf) == 0 }
}

/// The stream resource inside a `zstream` zval, if it is still open.
fn stream_mut(z: &Zval) -> Option<std::cell::RefMut<'_, crate::resource::Stream>> {
    let Zval::Resource(r) = z else {
        return None;
    };
    if !matches!(*r.kind.borrow(), ResourceKind::Stream(_)) {
        return None;
    }
    Some(std::cell::RefMut::map(r.kind.borrow_mut(), |k| match k {
        ResourceKind::Stream(s) => s,
        _ => unreachable!(),
    }))
}

fn socket_shutdown(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(o) = sock_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let how = if has_arg(args, 1) {
        to_i64(&arg(args, 1))
    } else {
        2
    };
    if !(libc::SHUT_RD as i64..=libc::SHUT_RDWR as i64).contains(&how) {
        vm.arg_value_error(2, "must be one of SHUT_RD, SHUT_WR or SHUT_RDWR");
        return Zval::Null;
    }
    with_sock(&o, |st| {
        if unsafe { libc::shutdown(st.fd, how as libc::c_int) } != 0 {
            let e = errno();
            socket_error(vm, st, "Unable to shutdown socket", e);
            return Zval::Bool(false);
        }
        Zval::Bool(true)
    })
    .unwrap_or(Zval::Null)
}

fn socket_write(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(o) = sock_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let data = vm.zval_to_bytes_silent(&arg(args, 1));
    let mut len = data.len();
    if has_arg(args, 2) {
        let l = to_i64(&arg(args, 2));
        if l < 0 {
            vm.arg_value_error(3, "must be greater than or equal to 0");
            return Zval::Null;
        }
        len = (l as usize).min(data.len());
    }
    with_sock(&o, |st| {
        let n = unsafe { libc::write(st.fd, data.as_ptr().cast(), len) };
        if n < 0 {
            let e = errno();
            socket_error(vm, st, "unable to write to socket", e);
            return Zval::Bool(false);
        }
        Zval::Long(n as i64)
    })
    .unwrap_or(Zval::Null)
}

/// `php_read` (sockets.c:340): read up to a CR/LF.
fn php_read(fd: i32, maxlen: usize) -> Result<Vec<u8>, i32> {
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 {
        return Err(errno());
    }
    let nonblock = flags & libc::O_NONBLOCK != 0;
    let mut out: Vec<u8> = Vec::new();
    let mut m: isize = 0;
    let mut no_read = 0;
    loop {
        if m > 0 {
            // the byte recv() wrote is appended below when it arrives
            no_read = 0;
        } else if m == 0 {
            no_read += 1;
            if nonblock && no_read >= 2 {
                return Ok(out);
            }
            if no_read > 200 {
                return Err(libc::ECONNRESET);
            }
        }
        if out.len() < maxlen {
            let mut b = 0u8;
            m = unsafe { libc::recv(fd, (&mut b as *mut u8).cast(), 1, 0) };
            let e = errno();
            if m > 0 {
                out.push(b);
            }
            if e != 0 && e != libc::ESPIPE && e != libc::EAGAIN {
                return Err(e);
            }
        } else {
            break;
        }
        if out.last().is_some_and(|&c| c == b'\n' || c == b'\r') || out.len() >= maxlen {
            break;
        }
    }
    Ok(out)
}

fn socket_read(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(o) = sock_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let length = to_i64(&arg(args, 1));
    let mode = if has_arg(args, 2) {
        to_i64(&arg(args, 2))
    } else {
        2 // PHP_BINARY_READ
    };
    if length <= 0 || length == i64::MAX {
        return Zval::Bool(false);
    }
    let len = length as usize;
    with_sock(&o, |st| {
        let r = if mode == 1 {
            php_read(st.fd, len)
        } else {
            let mut buf = vec![0u8; len];
            let n = unsafe { libc::recv(st.fd, buf.as_mut_ptr().cast(), len, 0) };
            if n < 0 {
                Err(errno())
            } else {
                buf.truncate(n as usize);
                Ok(buf)
            }
        };
        match r {
            Ok(b) if b.is_empty() => Zval::Str(ZStr::new(Vec::new())),
            Ok(b) => Zval::Str(ZStr::new(b)),
            Err(e) => {
                // a non-blocking empty read is normal, not an error
                if e == libc::EAGAIN || e == libc::EWOULDBLOCK {
                    st.error = e;
                    *last_error(vm) = e;
                } else {
                    socket_error(vm, st, "unable to read from socket", e);
                }
                Zval::Bool(false)
            }
        }
    })
    .unwrap_or(Zval::Null)
}

fn socket_recv(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(o) = sock_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let len = to_i64(&arg(args, 2));
    let flags = to_i64(&arg(args, 3)) as libc::c_int;
    if len <= 0 || len == i64::MAX {
        return Zval::Bool(false);
    }
    with_sock(&o, |st| {
        let mut buf = vec![0u8; len as usize];
        let n = unsafe { libc::recv(st.fd, buf.as_mut_ptr().cast(), len as usize, flags) };
        if n < 1 {
            set_ref(args, 1, Zval::Null);
        } else {
            buf.truncate(n as usize);
            set_ref(args, 1, Zval::Str(ZStr::new(buf)));
        }
        if n == -1 {
            let e = errno();
            socket_error(vm, st, "Unable to read from socket", e);
            return Zval::Bool(false);
        }
        Zval::Long(n as i64)
    })
    .unwrap_or(Zval::Null)
}

fn socket_send(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(o) = sock_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let data = vm.zval_to_bytes_silent(&arg(args, 1));
    let len = to_i64(&arg(args, 2));
    let flags = to_i64(&arg(args, 3)) as libc::c_int;
    if len < 0 {
        vm.arg_value_error(3, "must be greater than or equal to 0");
        return Zval::Null;
    }
    let n = (len as usize).min(data.len());
    with_sock(&o, |st| {
        let r = unsafe { libc::send(st.fd, data.as_ptr().cast(), n, flags) };
        if r < 0 {
            let e = errno();
            socket_error(vm, st, "Unable to write to socket", e);
            return Zval::Bool(false);
        }
        Zval::Long(r as i64)
    })
    .unwrap_or(Zval::Null)
}

fn socket_sendto(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(o) = sock_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let data = vm.zval_to_bytes_silent(&arg(args, 1));
    let len = to_i64(&arg(args, 2));
    let flags = to_i64(&arg(args, 3)) as libc::c_int;
    let addr = vm.zval_to_bytes_silent(&arg(args, 4));
    let has_port = has_arg(args, 5);
    let port = if has_port { to_i64(&arg(args, 5)) } else { 0 };
    if !(0..=65535).contains(&port) {
        vm.arg_value_error(6, "must be between 0 and 65535");
        return Zval::Null;
    }
    if len < 0 {
        vm.arg_value_error(3, "must be greater than or equal to 0");
        return Zval::Null;
    }
    let n = (len as usize).min(data.len());
    with_sock(&o, |st| {
        let (sa, slen): (*const libc::sockaddr, libc::socklen_t) = match st.domain {
            libc::AF_UNIX => {
                if addr.len() >= 104 {
                    vm.arg_value_error(5, "must be less than 104");
                    return Zval::Null;
                }
                let (sa, _) = sockaddr_un(&addr);
                // SUN_LEN: offsetof(sun_path) + strlen, same as sockaddr_un
                let base = std::mem::offset_of!(libc::sockaddr_un, sun_path);
                let boxed = Box::new(sa);
                let len = (base + addr.len()) as libc::socklen_t;
                (Box::into_raw(boxed) as *const libc::sockaddr, len)
            }
            libc::AF_INET => {
                if !has_port {
                    vm.arg_value_error(6, "cannot be null when the socket type is AF_INET");
                    return Zval::Null;
                }
                let Some(a) = set_inet_addr(vm, st, &addr) else {
                    return Zval::Bool(false);
                };
                let boxed = Box::new(sockaddr_in(a, port as u16));
                (
                    Box::into_raw(boxed) as *const libc::sockaddr,
                    std::mem::size_of::<libc::sockaddr_in>() as libc::socklen_t,
                )
            }
            libc::AF_INET6 => {
                if !has_port {
                    vm.arg_value_error(6, "cannot be null when the socket type is AF_INET6");
                    return Zval::Null;
                }
                let Some((a, scope)) = set_inet6_addr(vm, st, &addr) else {
                    return Zval::Bool(false);
                };
                let boxed = Box::new(sockaddr_in6(a, port as u16, scope));
                (
                    Box::into_raw(boxed) as *const libc::sockaddr,
                    std::mem::size_of::<libc::sockaddr_in6>() as libc::socklen_t,
                )
            }
            _ => {
                vm.arg_value_error(1, "must be one of AF_UNIX, AF_INET, or AF_INET6");
                return Zval::Null;
            }
        };
        let r = unsafe { libc::sendto(st.fd, data.as_ptr().cast(), n, flags, sa, slen) };
        // the sockaddr was boxed only to get a stable pointer
        unsafe { drop(Box::from_raw(sa as *mut libc::sockaddr)) };
        if r < 0 {
            let e = errno();
            socket_error(vm, st, "Unable to write to socket", e);
            return Zval::Bool(false);
        }
        Zval::Long(r as i64)
    })
    .unwrap_or(Zval::Null)
}

fn socket_recvfrom(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(o) = sock_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let len = to_i64(&arg(args, 2));
    let flags = to_i64(&arg(args, 3)) as libc::c_int;
    let has_port = has_arg(args, 5);
    if len <= 0 || len == i64::MAX {
        return Zval::Bool(false);
    }
    with_sock(&o, |st| {
        let mut buf = vec![0u8; len as usize];
        let mut sa: libc::sockaddr_storage = unsafe { std::mem::zeroed() };
        let mut slen = std::mem::size_of::<libc::sockaddr_storage>() as libc::socklen_t;
        if matches!(st.domain, libc::AF_INET | libc::AF_INET6) && !has_port {
            vm.throw_error(
                "ArgumentCountError",
                format!(
                    "{}() expects at least 6 arguments, 5 given",
                    vm.current_function_name()
                ),
            );
            return Zval::Null;
        }
        let n = unsafe {
            libc::recvfrom(
                st.fd,
                buf.as_mut_ptr().cast(),
                len as usize,
                flags,
                &mut sa as *mut _ as *mut libc::sockaddr,
                &mut slen,
            )
        };
        if n < 0 {
            let e = errno();
            let msg = if st.domain == libc::AF_INET6 {
                "unable to recvfrom"
            } else {
                "Unable to recvfrom"
            };
            socket_error(vm, st, msg, e);
            return Zval::Bool(false);
        }
        buf.truncate(n as usize);
        match st.domain {
            libc::AF_UNIX => {
                set_ref(args, 1, Zval::Str(ZStr::new(buf)));
                let un = unsafe { &*(&sa as *const _ as *const libc::sockaddr_un) };
                set_ref(args, 4, Zval::Str(ZStr::new(un_path(un))));
            }
            libc::AF_INET => {
                let sin = unsafe { &*(&sa as *const _ as *const libc::sockaddr_in) };
                let ip = ntop(libc::AF_INET, &sin.sin_addr.s_addr.to_ne_bytes());
                set_ref(args, 1, Zval::Str(ZStr::new(buf)));
                set_ref(args, 4, Zval::Str(ZStr::from(ip.as_str())));
                set_ref(args, 5, Zval::Long(u16::from_be(sin.sin_port) as i64));
            }
            libc::AF_INET6 => {
                let sin6 = unsafe { &*(&sa as *const _ as *const libc::sockaddr_in6) };
                let ip = ntop(libc::AF_INET6, &sin6.sin6_addr.s6_addr);
                set_ref(args, 1, Zval::Str(ZStr::new(buf)));
                set_ref(args, 4, Zval::Str(ZStr::from(ip.as_str())));
                set_ref(args, 5, Zval::Long(u16::from_be(sin6.sin6_port) as i64));
            }
            _ => {
                vm.arg_value_error(1, "must be one of AF_UNIX, AF_INET, or AF_INET6");
                return Zval::Null;
            }
        }
        Zval::Long(n as i64)
    })
    .unwrap_or(Zval::Null)
}

fn socket_getsockname(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    sock_name(vm, args, false)
}

fn socket_getpeername(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    sock_name(vm, args, true)
}

fn sock_name(vm: &mut Vm, args: &mut [Zval], peer: bool) -> Zval {
    let Some(o) = sock_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let has_port = has_arg(args, 2);
    with_sock(&o, |st| {
        let mut sa: libc::sockaddr_storage = unsafe { std::mem::zeroed() };
        let mut salen = std::mem::size_of::<libc::sockaddr_storage>() as libc::socklen_t;
        let rc = unsafe {
            if peer {
                libc::getpeername(st.fd, &mut sa as *mut _ as *mut libc::sockaddr, &mut salen)
            } else {
                libc::getsockname(st.fd, &mut sa as *mut _ as *mut libc::sockaddr, &mut salen)
            }
        };
        if rc != 0 {
            let e = errno();
            let msg = if peer {
                "unable to retrieve peer name"
            } else {
                "unable to retrieve socket name"
            };
            socket_error(vm, st, msg, e);
            return Zval::Bool(false);
        }
        let fam = unsafe { (*sa_as_sockaddr(&sa)).sa_family as i32 };
        match fam {
            libc::AF_INET => {
                let sin = unsafe { &*(&sa as *const _ as *const libc::sockaddr_in) };
                let ip = ntop(libc::AF_INET, &sin.sin_addr.s_addr.to_ne_bytes());
                set_ref(args, 1, Zval::Str(ZStr::from(ip.as_str())));
                if has_port {
                    set_ref(args, 2, Zval::Long(u16::from_be(sin.sin_port) as i64));
                }
                Zval::Bool(true)
            }
            libc::AF_INET6 => {
                let sin6 = unsafe { &*(&sa as *const _ as *const libc::sockaddr_in6) };
                let ip = ntop(libc::AF_INET6, &sin6.sin6_addr.s6_addr);
                set_ref(args, 1, Zval::Str(ZStr::from(ip.as_str())));
                if has_port {
                    set_ref(args, 2, Zval::Long(u16::from_be(sin6.sin6_port) as i64));
                }
                Zval::Bool(true)
            }
            libc::AF_UNIX => {
                let un = unsafe { &*(&sa as *const _ as *const libc::sockaddr_un) };
                set_ref(args, 1, Zval::Str(ZStr::new(un_path(un))));
                Zval::Bool(true)
            }
            _ => {
                vm.arg_value_error(1, "must be one of AF_UNIX, AF_PACKET, AF_INET, or AF_INET6");
                Zval::Null
            }
        }
    })
    .unwrap_or(Zval::Null)
}

/// One `php_do_mcast_opt` group/source request.
fn mcast_req(
    vm: &mut Vm,
    st: &mut SockState,
    level: libc::c_int,
    optname: libc::c_int,
    v: &Zval,
) -> Result<(), ()> {
    let ht = match v {
        Zval::Arr(a) => (**a).clone(),
        Zval::Obj(o) => props_of(o),
        other => {
            let opt = mcast_opt_name(optname);
            vm.arg_type_error(
                4,
                &format!(
                    "must be of type array when argument #3 ($option) is {opt}, {} given",
                    other.value_name()
                ),
            );
            return Err(());
        }
    };
    // php_get_address_from_array
    let mut get_addr = |vm: &mut Vm,
                        key: &str|
     -> Result<(libc::sockaddr_storage, libc::socklen_t), ()> {
        let Some(val) = ht.get_str(key.as_bytes()).map(|v| v.deref()) else {
            vm.value_error(format!("No key \"{key}\" passed in optval"));
            return Err(());
        };
        let s = vm.to_zstr(&val).ok_or(())?;
        let mut ss: libc::sockaddr_storage = unsafe { std::mem::zeroed() };
        let len = match st.domain {
            libc::AF_INET => {
                let Some(a) = set_inet_addr(vm, st, s.as_bytes()) else {
                    return Err(());
                };
                let sa = sockaddr_in(a, 0);
                unsafe {
                    std::ptr::copy_nonoverlapping(
                        &sa as *const _ as *const u8,
                        &mut ss as *mut _ as *mut u8,
                        std::mem::size_of::<libc::sockaddr_in>(),
                    )
                };
                std::mem::size_of::<libc::sockaddr_in>() as libc::socklen_t
            }
            libc::AF_INET6 => {
                let Some((a, scope)) = set_inet6_addr(vm, st, s.as_bytes()) else {
                    return Err(());
                };
                let sa = sockaddr_in6(a, 0, scope);
                unsafe {
                    std::ptr::copy_nonoverlapping(
                        &sa as *const _ as *const u8,
                        &mut ss as *mut _ as *mut u8,
                        std::mem::size_of::<libc::sockaddr_in6>(),
                    )
                };
                std::mem::size_of::<libc::sockaddr_in6>() as libc::socklen_t
            }
            _ => {
                vm.value_error("IP address used in the context of an unexpected type of socket");
                return Err(());
            }
        };
        Ok((ss, len))
    };
    let (group, _glen) = get_addr(vm, "group")?;
    // php_get_if_index_from_array: absent means interface 0
    let if_index = match ht.get_str(b"interface").map(|v| v.deref()) {
        Some(iv) => get_if_index(vm, &iv).ok_or(())?,
        None => 0,
    };

    let join = matches!(optname, libc::IP_ADD_MEMBERSHIP);
    // _php_mcast_join_leave (multicast.c:470); macOS uses the ip_mreq path
    let ret = match st.domain {
        libc::AF_INET => {
            let mut mreq: libc::ip_mreq = unsafe { std::mem::zeroed() };
            mreq.imr_interface.s_addr = if if_index != 0 {
                match if_index_to_addr4(vm, st, if_index) {
                    Some(a) => a,
                    None => return Err(()),
                }
            } else {
                libc::INADDR_ANY
            };
            let sin = unsafe { &*(&group as *const _ as *const libc::sockaddr_in) };
            mreq.imr_multiaddr = sin.sin_addr;
            let op = if join {
                libc::IP_ADD_MEMBERSHIP
            } else {
                libc::IP_DROP_MEMBERSHIP
            };
            unsafe {
                libc::setsockopt(
                    st.fd,
                    level,
                    op,
                    &mreq as *const _ as *const libc::c_void,
                    std::mem::size_of::<libc::ip_mreq>() as libc::socklen_t,
                )
            }
        }
        libc::AF_INET6 => {
            let mut mreq: libc::ipv6_mreq = unsafe { std::mem::zeroed() };
            let sin6 = unsafe { &*(&group as *const _ as *const libc::sockaddr_in6) };
            mreq.ipv6mr_multiaddr = sin6.sin6_addr;
            mreq.ipv6mr_interface = if_index;
            let op = if join {
                libc::IPV6_JOIN_GROUP
            } else {
                libc::IPV6_LEAVE_GROUP
            };
            unsafe {
                libc::setsockopt(
                    st.fd,
                    level,
                    op,
                    &mreq as *const _ as *const libc::c_void,
                    std::mem::size_of::<libc::ipv6_mreq>() as libc::socklen_t,
                )
            }
        }
        _ => {
            vm.value_error(format!(
                "Option {} is inapplicable to this socket type",
                if join {
                    "MCAST_JOIN_GROUP"
                } else {
                    "MCAST_LEAVE_GROUP"
                }
            ));
            return Err(());
        }
    };
    if ret != 0 {
        let e = errno();
        socket_error(vm, st, "Unable to set socket option", e);
        return Err(());
    }
    Ok(())
}

/// `err_msg_dispose`: `php_error_docref(NULL, E_WARNING, ...)` of a
/// conversion error.
fn conv_warn(vm: &mut Vm, path: &str, msg: &str) {
    let fname = vm.current_function_name();
    vm.warn(format!(
        "{fname}(): error converting user data (path: {path}): {msg}"
    ));
}

fn mcast_opt_name(optname: libc::c_int) -> &'static str {
    if optname == libc::IP_ADD_MEMBERSHIP {
        "MCAST_JOIN_GROUP"
    } else {
        "MCAST_LEAVE_GROUP"
    }
}

fn socket_get_option(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(o) = sock_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let level = to_i64(&arg(args, 1)) as libc::c_int;
    let optname = to_i64(&arg(args, 2)) as libc::c_int;
    with_sock(&o, |st| {
        let mut arr = |st: &mut SockState, keys: [&str; 2], vals: [i64; 2]| {
            let mut a = ZArray::new();
            a.set(Key::from(keys[0]), Zval::Long(vals[0]));
            a.set(Key::from(keys[1]), Zval::Long(vals[1]));
            let _ = st;
            Zval::arr(a)
        };
        if level == libc::SOL_SOCKET && optname == libc::SO_LINGER {
            let mut lv: libc::linger = unsafe { std::mem::zeroed() };
            let mut len = std::mem::size_of::<libc::linger>() as libc::socklen_t;
            if unsafe {
                libc::getsockopt(
                    st.fd,
                    level,
                    optname,
                    &mut lv as *mut _ as *mut libc::c_void,
                    &mut len,
                )
            } != 0
            {
                let e = errno();
                socket_error(vm, st, "Unable to retrieve socket option", e);
                return Zval::Bool(false);
            }
            return arr(
                st,
                ["l_onoff", "l_linger"],
                [lv.l_onoff as i64, lv.l_linger as i64],
            );
        }
        if level == libc::SOL_SOCKET
            && (optname == libc::SO_RCVTIMEO || optname == libc::SO_SNDTIMEO)
        {
            let mut tv: libc::timeval = unsafe { std::mem::zeroed() };
            let mut len = std::mem::size_of::<libc::timeval>() as libc::socklen_t;
            if unsafe {
                libc::getsockopt(
                    st.fd,
                    level,
                    optname,
                    &mut tv as *mut _ as *mut libc::c_void,
                    &mut len,
                )
            } != 0
            {
                let e = errno();
                socket_error(vm, st, "Unable to retrieve socket option", e);
                return Zval::Bool(false);
            }
            return arr(st, ["sec", "usec"], [tv.tv_sec as i64, tv.tv_usec as i64]);
        }
        if level == libc::IPPROTO_IP && optname == libc::IP_MULTICAST_IF {
            let mut addr: libc::in_addr = unsafe { std::mem::zeroed() };
            let mut len = std::mem::size_of::<libc::in_addr>() as libc::socklen_t;
            if unsafe {
                libc::getsockopt(
                    st.fd,
                    level,
                    optname,
                    &mut addr as *mut _ as *mut libc::c_void,
                    &mut len,
                )
            } != 0
            {
                let e = errno();
                socket_error(vm, st, "Unable to retrieve socket option", e);
                return Zval::Bool(false);
            }
            return match add4_to_if_index(vm, addr.s_addr) {
                Some(i) => Zval::Long(i as i64),
                None => Zval::Bool(false),
            };
        }
        if level == libc::IPPROTO_IPV6 && optname == libc::IPV6_PKTINFO {
            let mut pi: libc::in6_pktinfo = unsafe { std::mem::zeroed() };
            let mut len = std::mem::size_of::<libc::in6_pktinfo>() as libc::socklen_t;
            if unsafe {
                libc::getsockopt(
                    st.fd,
                    level,
                    optname,
                    &mut pi as *mut _ as *mut libc::c_void,
                    &mut len,
                )
            } != 0
            {
                let e = errno();
                socket_error(vm, st, "unable to get socket option", e);
                return Zval::Bool(false);
            }
            let mut a = ZArray::new();
            a.set(
                Key::from("addr"),
                Zval::Str(ZStr::from(
                    ntop(libc::AF_INET6, &pi.ipi6_addr.s6_addr).as_str(),
                )),
            );
            a.set(Key::from("ifindex"), Zval::Long(pi.ipi6_ifindex as i64));
            return Zval::arr(a);
        }
        let mut val: libc::c_int = 0;
        let mut len = std::mem::size_of::<libc::c_int>() as libc::socklen_t;
        if unsafe {
            libc::getsockopt(
                st.fd,
                level,
                optname,
                &mut val as *mut _ as *mut libc::c_void,
                &mut len,
            )
        } != 0
        {
            let e = errno();
            socket_error(vm, st, "Unable to retrieve socket option", e);
            return Zval::Bool(false);
        }
        if len == 1 {
            val = (val as u8) as libc::c_int;
        }
        Zval::Long(val as i64)
    })
    .unwrap_or(Zval::Null)
}

fn socket_set_option(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(o) = sock_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let level = to_i64(&arg(args, 1)) as libc::c_int;
    let optname = to_i64(&arg(args, 2)) as libc::c_int;
    let val = arg(args, 3);
    with_sock(&o, |st| {
        let set = |st: &mut SockState,
                   ptr: *const libc::c_void,
                   len: libc::socklen_t|
         -> Result<(), i32> {
            let r = unsafe { libc::setsockopt(st.fd, level, optname, ptr, len) };
            if r != 0 { Err(errno()) } else { Ok(()) }
        };
        let failed = |vm: &mut Vm, st: &mut SockState, e: i32| {
            socket_error(vm, st, "Unable to set socket option", e);
            Zval::Bool(false)
        };
        if level == libc::IPPROTO_IP
            && (optname == libc::IP_ADD_MEMBERSHIP || optname == libc::IP_DROP_MEMBERSHIP)
        {
            return match mcast_req(vm, st, level, optname, &val) {
                Ok(()) => Zval::Bool(true),
                Err(()) => {
                    if vm.exception.is_some() {
                        Zval::Null
                    } else {
                        Zval::Bool(false)
                    }
                }
            };
        }
        if level == libc::IPPROTO_IP
            && (optname == libc::IP_MULTICAST_IF
                || optname == libc::IP_MULTICAST_LOOP
                || optname == libc::IP_MULTICAST_TTL)
        {
            // php_do_setsockopt_ip_mcast (multicast.c:257)
            if optname == libc::IP_MULTICAST_IF {
                let Some(i) = get_if_index(vm, &val) else {
                    return Zval::Null;
                };
                let Some(addr) = if_index_to_addr4(vm, st, i) else {
                    return Zval::Bool(false);
                };
                return match set(
                    st,
                    &addr as *const _ as *const libc::c_void,
                    std::mem::size_of::<libc::in_addr>() as libc::socklen_t,
                ) {
                    Ok(()) => Zval::Bool(true),
                    Err(e) => failed(vm, st, e),
                };
            }
            let byte: u8 = if optname == libc::IP_MULTICAST_LOOP {
                crate::vm::ops::truthy(&val) as u8
            } else {
                let l = vm.to_long_cast(&val);
                if !(0..=255).contains(&l) {
                    vm.arg_value_error(4, "must be between 0 and 255");
                    return Zval::Null;
                }
                l as u8
            };
            return match set(
                st,
                &byte as *const _ as *const libc::c_void,
                std::mem::size_of::<u8>() as libc::socklen_t,
            ) {
                Ok(()) => Zval::Bool(true),
                Err(e) => failed(vm, st, e),
            };
        }
        if level == libc::IPPROTO_IPV6
            && (optname == libc::IPV6_MULTICAST_IF
                || optname == libc::IPV6_MULTICAST_HOPS
                || optname == libc::IPV6_MULTICAST_LOOP)
        {
            let ov: libc::c_int = if optname == libc::IPV6_MULTICAST_IF {
                let Some(i) = get_if_index(vm, &val) else {
                    return Zval::Null;
                };
                i as libc::c_int
            } else if optname == libc::IPV6_MULTICAST_LOOP {
                crate::vm::ops::truthy(&val) as libc::c_int
            } else {
                let l = vm.to_long_cast(&val);
                if !(-1..=255).contains(&l) {
                    vm.arg_value_error(4, "must be between -1 and 255");
                    return Zval::Null;
                }
                l as libc::c_int
            };
            return match set(
                st,
                &ov as *const _ as *const libc::c_void,
                std::mem::size_of::<libc::c_int>() as libc::socklen_t,
            ) {
                Ok(()) => Zval::Bool(true),
                Err(e) => failed(vm, st, e),
            };
        }
        if level == libc::IPPROTO_IPV6 && optname == libc::IPV6_PKTINFO {
            // php_do_setsockopt_ipv6_rfc3542 (sendrecvmsg.c:330)
            let mut pi: libc::in6_pktinfo = unsafe { std::mem::zeroed() };
            let Zval::Arr(a) = &val else {
                conv_warn(vm, "in6_pktinfo", "expected an array here");
                return Zval::Bool(false);
            };
            let a = (**a).clone();
            let Some(addr) = a.get_str(b"addr").map(|v| v.deref()) else {
                conv_warn(vm, "in6_pktinfo", "The key 'addr' is required");
                return Zval::Bool(false);
            };
            let Some(s) = vm.to_zstr(&addr) else {
                return Zval::Null;
            };
            let Some((bytes, _)) = set_inet6_addr(vm, st, s.as_bytes()) else {
                conv_warn(
                    vm,
                    "in6_pktinfo > addr",
                    &format!(
                        "could not resolve address '{}' to get an AF_INET6 address",
                        String::from_utf8_lossy(s.as_bytes())
                    ),
                );
                return Zval::Bool(false);
            };
            pi.ipi6_addr.s6_addr = bytes;
            if let Some(ifidx) = a.get_str(b"ifindex").map(|v| v.deref()) {
                match get_if_index(vm, &ifidx) {
                    Some(i) => pi.ipi6_ifindex = i,
                    None => return Zval::Null,
                }
            }
            return match set(
                st,
                &pi as *const _ as *const libc::c_void,
                std::mem::size_of::<libc::in6_pktinfo>() as libc::socklen_t,
            ) {
                Ok(()) => Zval::Bool(true),
                Err(e) => failed(vm, st, e),
            };
        }
        if optname == 4404 {
            // SO_BINDTODEVICE (sockets.c:2257); libc has no constant for it
            let Zval::Str(s) = &val else {
                vm.arg_type_error(
                    4,
                    &format!(
                        "must be of type string when argument #3 ($option) is \
                         SO_BINDTODEVICE, {} given",
                        val.value_name()
                    ),
                );
                return Zval::Null;
            };
            return match set(
                st,
                s.as_bytes().as_ptr() as *const libc::c_void,
                s.as_bytes().len() as libc::socklen_t,
            ) {
                Ok(()) => Zval::Bool(true),
                Err(e) => failed(vm, st, e),
            };
        }
        if level == libc::SOL_SOCKET && optname == libc::SO_LINGER {
            let ht = match &val {
                Zval::Arr(a) => (**a).clone(),
                Zval::Obj(o) => props_of(o),
                other => {
                    vm.arg_type_error(
                        4,
                        &format!(
                            "must be of type array when argument #3 ($option) is SO_LINGER, \
                             {} given",
                            other.value_name()
                        ),
                    );
                    return Zval::Null;
                }
            };
            let (Some(onoff), Some(linger)) = (
                ht.get_str(b"l_onoff").map(|v| v.deref()),
                ht.get_str(b"l_linger").map(|v| v.deref()),
            ) else {
                let key = if ht.get_str(b"l_onoff").is_none() {
                    "l_onoff"
                } else {
                    "l_linger"
                };
                vm.arg_value_error(4, &format!("must have key \"{key}\""));
                return Zval::Null;
            };
            // zval_get_long, with the object-conversion warning
            let onoff = vm.to_long_cast(&onoff);
            let linger = vm.to_long_cast(&linger);
            if !(0..=65535).contains(&onoff) {
                vm.arg_value_error(4, "\"l_onoff\" must be between 0 and 65535");
                return Zval::Null;
            }
            if !(0..=65535).contains(&linger) {
                vm.arg_value_error(4, "\"l_linger\" must be between 0 and 65535");
                return Zval::Null;
            }
            let lv = libc::linger {
                l_onoff: onoff as libc::c_int,
                l_linger: linger as libc::c_int,
            };
            return match set(
                st,
                &lv as *const _ as *const libc::c_void,
                std::mem::size_of::<libc::linger>() as libc::socklen_t,
            ) {
                Ok(()) => Zval::Bool(true),
                Err(e) => failed(vm, st, e),
            };
        }
        if level == libc::SOL_SOCKET
            && (optname == libc::SO_RCVTIMEO || optname == libc::SO_SNDTIMEO)
        {
            let name = if optname == libc::SO_RCVTIMEO {
                "SO_RCVTIMEO"
            } else {
                "SO_SNDTIMEO"
            };
            let ht = match &val {
                Zval::Arr(a) => (**a).clone(),
                Zval::Obj(o) => props_of(o),
                other => {
                    vm.arg_type_error(
                        4,
                        &format!(
                            "must be of type array when argument #3 ($option) is {name}, \
                             {} given",
                            other.value_name()
                        ),
                    );
                    return Zval::Null;
                }
            };
            let (Some(sec), Some(usec)) = (
                ht.get_str(b"sec").map(|v| v.deref()),
                ht.get_str(b"usec").map(|v| v.deref()),
            ) else {
                let key = if ht.get_str(b"sec").is_none() {
                    "sec"
                } else {
                    "usec"
                };
                vm.arg_value_error(4, &format!("must have key \"{key}\""));
                return Zval::Null;
            };
            let tv = libc::timeval {
                tv_sec: vm.to_long_cast(&sec) as libc::time_t,
                tv_usec: vm.to_long_cast(&usec) as libc::suseconds_t,
            };
            return match set(
                st,
                &tv as *const _ as *const libc::c_void,
                std::mem::size_of::<libc::timeval>() as libc::socklen_t,
            ) {
                Ok(()) => Zval::Bool(true),
                Err(e) => failed(vm, st, e),
            };
        }
        let ov = vm.to_long_cast(&val) as libc::c_int;
        match set(
            st,
            &ov as *const _ as *const libc::c_void,
            std::mem::size_of::<libc::c_int>() as libc::socklen_t,
        ) {
            Ok(()) => Zval::Bool(true),
            Err(e) => failed(vm, st, e),
        }
    })
    .unwrap_or(Zval::Null)
}

fn socket_create_pair(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let domain = to_i64(&arg(args, 0)) as libc::c_int;
    let ty = to_i64(&arg(args, 1)) as libc::c_int;
    let protocol = to_i64(&arg(args, 2)) as libc::c_int;
    if domain != libc::AF_INET && domain != libc::AF_INET6 && domain != libc::AF_UNIX {
        vm.arg_value_error(1, "must be one of AF_UNIX, AF_INET6, or AF_INET");
        return Zval::Null;
    }
    if ty & !SOCK_CLOEXEC_NONBLOCK > 10 {
        vm.arg_value_error(
            2,
            "must be one of SOCK_STREAM, SOCK_DGRAM, SOCK_SEQPACKET, SOCK_RAW, or SOCK_RDM",
        );
        return Zval::Null;
    }
    let mut fds = [0 as libc::c_int; 2];
    if unsafe { libc::socketpair(domain, ty, protocol, fds.as_mut_ptr()) } != 0 {
        let e = errno();
        *last_error(vm) = e;
        let fname = vm.current_function_name();
        vm.warn(format!(
            "{fname}(): Unable to create socket pair [{e}]: {}",
            strerror(e)
        ));
        return Zval::Bool(false);
    }
    let a = new_socket(vm, fds[0], domain);
    let b = new_socket(vm, fds[1], domain);
    let mut arr = ZArray::new();
    arr.push(a);
    arr.push(b);
    set_ref(args, 3, Zval::arr(arr));
    Zval::Bool(true)
}

fn socket_last_error(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    if has_arg(args, 0) && !matches!(arg(args, 0), Zval::Null) {
        let Some(o) = sock_arg(vm, args, 0) else {
            return Zval::Null;
        };
        return with_sock(&o, |st| Zval::Long(st.error as i64)).unwrap_or(Zval::Null);
    }
    Zval::Long(*last_error(vm) as i64)
}

fn socket_clear_error(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    if has_arg(args, 0) && !matches!(arg(args, 0), Zval::Null) {
        let Some(o) = sock_arg(vm, args, 0) else {
            return Zval::Null;
        };
        with_sock(&o, |st| st.error = 0);
    } else {
        *last_error(vm) = 0;
    }
    Zval::Null
}

fn socket_strerror(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let code = to_i64(&arg(args, 0));
    if code < i32::MIN as i64 || code > i32::MAX as i64 {
        vm.arg_value_error(1, "must be between -2147483648 and 2147483647");
        return Zval::Null;
    }
    Zval::Str(ZStr::from(strerror(code as i32).as_str()))
}

fn socket_atmark(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(o) = sock_arg(vm, args, 0) else {
        return Zval::Null;
    };
    with_sock(&o, |st| {
        let r = unsafe { sockatmark(st.fd) };
        if r < 0 {
            let e = errno();
            socket_error(vm, st, "Unable to apply sockmark", e);
            return Zval::Bool(false);
        }
        Zval::Bool(r != 0)
    })
    .unwrap_or(Zval::Null)
}

/// `socket_import_stream`: take the fd of a socket stream.
fn socket_import_stream(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let v = arg(args, 0);
    let Zval::Resource(r) = &v else {
        vm.arg_type_error(
            1,
            &format!("must be of type resource, {} given", v.value_name()),
        );
        return Zval::Null;
    };
    let fd = {
        let k = r.kind.borrow();
        match &*k {
            ResourceKind::Stream(s) => match &s.data {
                StreamData::Net(n) => n.raw_fd(),
                _ => {
                    let fname = vm.current_function_name();
                    vm.warn(format!(
                        "{fname}(): Cannot represent a stream of type {} as a Socket Descriptor",
                        s.stream_type
                    ));
                    return Zval::Bool(false);
                }
            },
            _ => {
                let fname = vm.current_function_name();
                vm.throw_error(
                    "TypeError",
                    format!("{fname}(): supplied resource is not a valid stream resource"),
                );
                return Zval::Bool(false);
            }
        }
    };
    let domain = unsafe {
        let mut sa: libc::sockaddr_storage = std::mem::zeroed();
        let mut len = std::mem::size_of::<libc::sockaddr_storage>() as libc::socklen_t;
        if libc::getsockname(fd, &mut sa as *mut _ as *mut libc::sockaddr, &mut len) == 0 {
            (*sa_as_sockaddr(&sa)).sa_family as i32
        } else {
            libc::PF_UNSPEC as i32
        }
    };
    let blocking = unsafe { libc::fcntl(fd, libc::F_GETFL) } & libc::O_NONBLOCK == 0;
    let out = new_socket(vm, fd, domain);
    if let Zval::Obj(o) = &out {
        with_sock(o, |st| {
            st.blocking = blocking;
            st.zstream = Some(v.clone());
        });
    }
    out
}

/// `socket_export_stream`: a stream resource sharing the socket's fd.
fn socket_export_stream(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(o) = sock_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let existing = with_sock(&o, |st| st.zstream.clone()).flatten();
    if let Some(z) = existing {
        return z;
    }
    let (fd, domain, blocking) =
        with_sock(&o, |st| (st.fd, st.domain, st.blocking)).unwrap_or((-1, 0, true));
    let kind = unsafe {
        let mut ty: libc::c_int = 0;
        let mut len = std::mem::size_of::<libc::c_int>() as libc::socklen_t;
        if libc::getsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_TYPE,
            &mut ty as *mut _ as *mut libc::c_void,
            &mut len,
        ) == 0
        {
            ty
        } else {
            0
        }
    };
    let label = match (domain, kind) {
        (libc::PF_INET | libc::PF_INET6, libc::SOCK_STREAM) => "tcp_socket/ssl",
        (libc::PF_INET | libc::PF_INET6, libc::SOCK_DGRAM) => "udp_socket",
        (libc::PF_UNIX, libc::SOCK_STREAM) => "unix_socket",
        (libc::PF_UNIX, libc::SOCK_DGRAM) => "udg_socket",
        _ => "tcp_socket/ssl",
    };
    let Some(sock) = crate::net::adopt_fd(fd) else {
        vm.warn(format!(
            "{}(): Failed to create stream",
            vm.current_function_name()
        ));
        return Zval::Bool(false);
    };
    let mut s = crate::net::NetSocket::new(sock);
    s.blocked = blocking;
    let stream = make_resource(
        vm,
        ResourceKind::Stream(crate::resource::Stream {
            data: StreamData::Net(s),
            path: ZStr::new(Vec::new()),
            mode: ZStr::from("r+"),
            readable: true,
            writable: true,
            eof: false,
            position: 0,
            stream_type: label,
            wrapper_type: None,
            wrapper_data: None,
            rbuf: Vec::new(),
            readpos: 0,
            writepos: 0,
            pending_read: None,
            buffered: false,
            context: None,
            persistent: false,
        }),
    );
    with_sock(&o, |st| st.zstream = Some(stream.clone()));
    stream
}

fn socket_select(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let arrays: [Option<ZArray>; 3] = [
        match &arg(args, 0) {
            Zval::Arr(a) => Some((**a).clone()),
            Zval::Null => None,
            v => {
                vm.arg_type_error(
                    1,
                    &format!("must be of type ?array, {} given", v.value_name()),
                );
                return Zval::Null;
            }
        },
        match &arg(args, 1) {
            Zval::Arr(a) => Some((**a).clone()),
            Zval::Null => None,
            v => {
                vm.arg_type_error(
                    2,
                    &format!("must be of type ?array, {} given", v.value_name()),
                );
                return Zval::Null;
            }
        },
        match &arg(args, 2) {
            Zval::Arr(a) => Some((**a).clone()),
            Zval::Null => None,
            v => {
                vm.arg_type_error(
                    3,
                    &format!("must be of type ?array, {} given", v.value_name()),
                );
                return Zval::Null;
            }
        },
    ];
    let mut fds: [Vec<i32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
    let mut max_set_count = 0usize;
    for (i, a) in arrays.iter().enumerate() {
        let Some(a) = a else { continue };
        for (_, el) in a.iter() {
            let el = el.deref();
            let Zval::Obj(o) = &el else {
                vm.arg_type_error(
                    i + 1,
                    &format!(
                        "must only have elements of type Socket, {} given",
                        el.value_name()
                    ),
                );
                return Zval::Null;
            };
            if !is_socket(o) {
                vm.arg_type_error(
                    i + 1,
                    &format!(
                        "must only have elements of type Socket, {} given",
                        el.value_name()
                    ),
                );
                return Zval::Null;
            }
            let Some(fd) = with_sock(o, |st| st.fd) else {
                continue;
            };
            if fd < 0 {
                vm.arg_type_error(i + 1, "contains a closed socket");
                return Zval::Null;
            }
            fds[i].push(fd);
            max_set_count += 1;
        }
    }
    if max_set_count == 0 {
        vm.value_error("socket_select(): At least one array argument must be passed");
        return Zval::Null;
    }
    let mut tv: Option<libc::timeval> = None;
    if !(has_arg(args, 3) && matches!(arg(args, 3), Zval::Null)) {
        let sec = to_i64(&arg(args, 3));
        let usec = if has_arg(args, 4) {
            to_i64(&arg(args, 4))
        } else {
            0
        };
        let (s, u) = if usec > 999999 {
            (sec + usec / 1_000_000, usec % 1_000_000)
        } else {
            (sec, usec)
        };
        tv = Some(libc::timeval {
            tv_sec: s as libc::time_t,
            tv_usec: u as libc::suseconds_t,
        });
    }
    let mut sets: [libc::fd_set; 3] = unsafe { std::mem::zeroed() };
    for i in 0..3 {
        unsafe { libc::FD_ZERO(&mut sets[i]) };
        for &fd in &fds[i] {
            unsafe { libc::FD_SET(fd, &mut sets[i]) };
        }
    }
    let max_fd = fds.iter().flatten().copied().max().unwrap_or(0);
    let ret = unsafe {
        libc::select(
            max_fd + 1,
            &mut sets[0],
            &mut sets[1],
            &mut sets[2],
            tv.as_mut()
                .map(|t| t as *mut libc::timeval)
                .unwrap_or(std::ptr::null_mut()),
        )
    };
    if ret < 0 {
        let e = errno();
        *last_error(vm) = e;
        let fname = vm.current_function_name();
        vm.warn(format!(
            "{fname}(): Unable to select [{e}]: {}",
            strerror(e)
        ));
        return Zval::Bool(false);
    }
    for i in 0..3 {
        let Some(a) = &arrays[i] else { continue };
        let mut kept = ZArray::new();
        for (k, el) in a.iter() {
            let Zval::Obj(o) = &el.deref() else { continue };
            let Some(fd) = with_sock(o, |st| st.fd) else {
                continue;
            };
            if fd >= 0 && unsafe { libc::FD_ISSET(fd, &sets[i]) } {
                match k {
                    Key::Str(s) => {
                        kept.set(Key::from_zstr(&s), el.clone());
                    }
                    Key::Int(n) => {
                        kept.set(Key::Int(*n), el.clone());
                    }
                }
            }
        }
        set_ref(args, i, Zval::arr(kept));
    }
    Zval::Long(ret as i64)
}

fn socket_addrinfo_lookup(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let host = vm.zval_to_bytes_silent(&arg(args, 0));
    let service = if has_arg(args, 1) && !matches!(arg(args, 1), Zval::Null) {
        Some(vm.zval_to_bytes_silent(&arg(args, 1)))
    } else {
        None
    };
    let mut hints: libc::addrinfo = unsafe { std::mem::zeroed() };
    if let Zval::Arr(h) = arg(args, 2) {
        if h.is_packed() {
            vm.arg_value_error(
                3,
                "must only contain array keys \"ai_flags\", \"ai_socktype\", \"ai_protocol\", \
                 or \"ai_family\"",
            );
            return Zval::Null;
        }
        for (k, v) in h.iter() {
            let Key::Str(k) = k else {
                vm.arg_value_error(
                    3,
                    "must only contain array keys \"ai_flags\", \"ai_socktype\", \
                     \"ai_protocol\", or \"ai_family\"",
                );
                return Zval::Null;
            };
            let name = k.as_bytes();
            let key = match name {
                b"ai_flags" | b"ai_socktype" | b"ai_protocol" | b"ai_family" => name,
                _ => {
                    vm.arg_value_error(
                        3,
                        "must only contain array keys \"ai_flags\", \"ai_socktype\", \
                         \"ai_protocol\", or \"ai_family\"",
                    );
                    return Zval::Null;
                }
            };
            let val = v.deref();
            let n = match &val {
                Zval::Long(n) => *n,
                other => {
                    vm.arg_type_error(
                        3,
                        &format!(
                            "\"{}\" key must be of type int, {} given",
                            String::from_utf8_lossy(key),
                            other.value_name()
                        ),
                    );
                    return Zval::Null;
                }
            };
            if key == b"ai_family" {
                if n != libc::AF_INET as i64 && n != libc::AF_INET6 as i64 {
                    vm.arg_value_error(3, "\"ai_family\" key must be AF_INET or AF_INET6");
                    return Zval::Null;
                }
            } else if !(0..=i32::MAX as i64).contains(&n) {
                vm.arg_value_error(
                    3,
                    &format!(
                        "\"{}\" key must be between 0 and 2147483647",
                        String::from_utf8_lossy(key)
                    ),
                );
                return Zval::Null;
            }
            let n = n as libc::c_int;
            match key {
                b"ai_flags" => hints.ai_flags = n,
                b"ai_socktype" => hints.ai_socktype = n,
                b"ai_protocol" => hints.ai_protocol = n,
                _ => hints.ai_family = n,
            }
        }
    }
    let ch = std::ffi::CString::new(host.clone()).unwrap_or_default();
    let cs = service
        .as_ref()
        .and_then(|s| std::ffi::CString::new(s.clone()).ok());
    let mut res: *mut libc::addrinfo = std::ptr::null_mut();
    let rc = unsafe {
        libc::getaddrinfo(
            ch.as_ptr(),
            cs.as_ref().map(|c| c.as_ptr()).unwrap_or(std::ptr::null()),
            &hints,
            &mut res,
        )
    };
    if rc != 0 {
        return Zval::Bool(false);
    }
    let ce = vm.find_class(b"AddressInfo").expect("AddressInfo class");
    let mut out = ZArray::new();
    let mut cur = res;
    while !cur.is_null() {
        let ai = unsafe { &*cur };
        if ai.ai_family != libc::AF_UNSPEC as libc::c_int {
            let o = vm.instantiate_raw(&ce);
            let addr = unsafe {
                std::slice::from_raw_parts(ai.ai_addr as *const u8, ai.ai_addrlen as usize).to_vec()
            };
            let canon = if ai.ai_canonname.is_null() {
                None
            } else {
                Some(
                    unsafe { std::ffi::CStr::from_ptr(ai.ai_canonname) }
                        .to_bytes()
                        .to_vec(),
                )
            };
            *o.extra.borrow_mut() = Extra::Native(Box::new(AddrState {
                family: ai.ai_family,
                socktype: ai.ai_socktype,
                protocol: ai.ai_protocol,
                flags: ai.ai_flags,
                canonname: canon,
                addr,
            }));
            out.push(Zval::Obj(o));
        }
        cur = ai.ai_next;
    }
    unsafe { libc::freeaddrinfo(res) };
    Zval::arr(out)
}

fn addr_open(vm: &mut Vm, args: &[Zval], connect: bool) -> Zval {
    let Some(o) = addr_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let st = with_addr(&o, |a| (a.family, a.socktype, a.protocol, a.addr.clone()));
    let Some((family, socktype, protocol, addr)) = st else {
        return Zval::Null;
    };
    let fd = unsafe { libc::socket(family, socktype, protocol) };
    if fd < 0 {
        let e = errno();
        *last_error(vm) = e;
        let fname = vm.current_function_name();
        vm.warn(format!(
            "{fname}(): Unable to create socket [{e}]: {}",
            strerror(e)
        ));
        return Zval::Bool(false);
    }
    let out = new_socket(vm, fd, family);
    let ok = with_sock(as_obj(&out), |s| {
        let r = unsafe {
            if connect {
                libc::connect(fd, addr.as_ptr().cast(), addr.len() as libc::socklen_t)
            } else {
                libc::bind(fd, addr.as_ptr().cast(), addr.len() as libc::socklen_t)
            }
        };
        if r != 0 {
            let e = errno();
            let msg = if connect {
                "Unable to connect address"
            } else {
                "Unable to bind address"
            };
            socket_error(vm, s, msg, e);
            return false;
        }
        true
    })
    .unwrap_or(false);
    if !ok {
        with_sock(as_obj(&out), |s| {
            unsafe { libc::close(s.fd) };
            s.fd = -1;
        });
        return Zval::Bool(false);
    }
    out
}

fn socket_addrinfo_bind(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    addr_open(vm, args, false)
}

fn socket_addrinfo_connect(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    addr_open(vm, args, true)
}

fn socket_addrinfo_explain(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(o) = addr_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let info = with_addr(&o, |a| {
        (
            a.flags,
            a.family,
            a.socktype,
            a.protocol,
            a.canonname.clone(),
            a.addr.clone(),
        )
    });
    let Some((flags, family, socktype, protocol, canon, addr)) = info else {
        return Zval::Null;
    };
    let mut a = ZArray::new();
    a.set(Key::from("ai_flags"), Zval::Long(flags as i64));
    a.set(Key::from("ai_family"), Zval::Long(family as i64));
    a.set(Key::from("ai_socktype"), Zval::Long(socktype as i64));
    a.set(Key::from("ai_protocol"), Zval::Long(protocol as i64));
    if let Some(c) = canon {
        a.set(Key::from("ai_canonname"), Zval::Str(ZStr::new(c)));
    }
    let mut sa = ZArray::new();
    match family {
        libc::AF_INET => {
            let sin = unsafe { &*(addr.as_ptr() as *const libc::sockaddr_in) };
            sa.set(
                Key::from("sin_port"),
                Zval::Long(u16::from_be(sin.sin_port) as i64),
            );
            sa.set(
                Key::from("sin_addr"),
                Zval::Str(ZStr::from(
                    ntop(libc::AF_INET, &sin.sin_addr.s_addr.to_ne_bytes()).as_str(),
                )),
            );
        }
        libc::AF_INET6 => {
            let sin6 = unsafe { &*(addr.as_ptr() as *const libc::sockaddr_in6) };
            sa.set(
                Key::from("sin6_port"),
                Zval::Long(u16::from_be(sin6.sin6_port) as i64),
            );
            sa.set(
                Key::from("sin6_addr"),
                Zval::Str(ZStr::from(
                    ntop(libc::AF_INET6, &sin6.sin6_addr.s6_addr).as_str(),
                )),
            );
        }
        _ => {}
    }
    a.set(Key::from("ai_addr"), Zval::arr(sa));
    Zval::arr(a)
}

/// `socket_cmsg_space`: `CMSG_SPACE`, 0 for an unknown level/type.
fn socket_cmsg_space(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let level = to_i64(&arg(args, 0)) as libc::c_int;
    let ty = to_i64(&arg(args, 1)) as libc::c_int;
    let num = if has_arg(args, 2) {
        to_i64(&arg(args, 2))
    } else {
        0
    };
    if num < 0 {
        vm.arg_value_error(3, "must be greater than or equal to 0");
        return Zval::Null;
    }
    let data = match (level, ty) {
        (libc::SOL_SOCKET, libc::SCM_RIGHTS) => (num as usize) * std::mem::size_of::<libc::c_int>(),
        (libc::SOL_SOCKET, libc::SCM_CREDS) => 0,
        (libc::IPPROTO_IP, libc::IP_PKTINFO) => std::mem::size_of::<libc::in_pktinfo>(),
        (libc::IPPROTO_IPV6, libc::IPV6_PKTINFO) => std::mem::size_of::<libc::in6_pktinfo>(),
        (libc::IPPROTO_IPV6, libc::IPV6_HOPLIMIT) => std::mem::size_of::<libc::c_int>(),
        (libc::IPPROTO_IPV6, libc::IPV6_TCLASS) => std::mem::size_of::<libc::c_int>(),
        _ => return Zval::Null,
    };
    // CMSG_SPACE: cmsghdr + data, aligned
    let hdr = std::mem::size_of::<libc::cmsghdr>();
    let align = std::mem::size_of::<usize>();
    let space = ((hdr + data) + align - 1) & !(align - 1);
    Zval::Long(space as i64)
}

fn not_implemented(vm: &mut Vm, _args: &mut [Zval]) -> Zval {
    let name = vm.current_function_name();
    vm.plain_error(format!("{name}() is not implemented in php-rs"));
    Zval::Null
}

/// The object's properties as an array (`Z_OBJPROP`).
fn props_of(o: &ZObj) -> ZArray {
    let mut a = ZArray::new();
    let props = o.props.borrow();
    for info in &o.ce().slots {
        let v = &props[info.slot as usize];
        if !v.is_undef() {
            a.set(Key::Str(info.name.clone()), v.clone());
        }
    }
    drop(props);
    if let Some(d) = &*o.dyn_props.borrow() {
        for (k, v) in d.iter() {
            a.set(k.clone(), v.clone());
        }
    }
    a
}

/// `$arr[$k] = $v` on a by-ref argument.
fn set_ref(args: &[Zval], i: usize, v: Zval) {
    if let Some(Zval::Ref(r)) = args.get(i) {
        r.set(v);
    }
}

pub static SOCKET: BuiltinClass = BuiltinClass {
    name: "socket",
    methods: &[],
    create: Some(create),
    no_new: false,
    no_clone: true,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: Some("Cannot directly construct Socket, use socket_create() instead"),
};

pub static ADDRESS_INFO: BuiltinClass = BuiltinClass {
    name: "addressinfo",
    methods: &[],
    create: Some(create_addr),
    no_new: false,
    no_clone: true,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: Some("Cannot directly construct AddressInfo, use socket_addrinfo_lookup() instead"),
};

pub static FUNCS: &[(&str, BuiltinFn)] = &[
    ("socket_select", socket_select),
    ("socket_create_listen", socket_create_listen),
    ("socket_accept", socket_accept),
    ("socket_set_nonblock", socket_set_nonblock),
    ("socket_set_block", socket_set_block),
    ("socket_listen", socket_listen),
    ("socket_close", socket_close),
    ("socket_write", socket_write),
    ("socket_read", socket_read),
    ("socket_getsockname", socket_getsockname),
    ("socket_getpeername", socket_getpeername),
    ("socket_create", socket_create),
    ("socket_connect", socket_connect),
    ("socket_strerror", socket_strerror),
    ("socket_bind", socket_bind),
    ("socket_recv", socket_recv),
    ("socket_send", socket_send),
    ("socket_recvfrom", socket_recvfrom),
    ("socket_sendto", socket_sendto),
    ("socket_get_option", socket_get_option),
    ("socket_getopt", socket_get_option),
    ("socket_set_option", socket_set_option),
    ("socket_setopt", socket_set_option),
    ("socket_create_pair", socket_create_pair),
    ("socket_shutdown", socket_shutdown),
    ("socket_atmark", socket_atmark),
    ("socket_last_error", socket_last_error),
    ("socket_clear_error", socket_clear_error),
    ("socket_import_stream", socket_import_stream),
    ("socket_export_stream", socket_export_stream),
    ("socket_sendmsg", not_implemented),
    ("socket_recvmsg", not_implemented),
    ("socket_cmsg_space", socket_cmsg_space),
    ("socket_addrinfo_lookup", socket_addrinfo_lookup),
    ("socket_addrinfo_connect", socket_addrinfo_connect),
    ("socket_addrinfo_bind", socket_addrinfo_bind),
    ("socket_addrinfo_explain", socket_addrinfo_explain),
];
