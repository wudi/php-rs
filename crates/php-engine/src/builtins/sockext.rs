//! The sockets extension (ext/sockets/sockets.c): `socket_*` functions and
//! the `Socket` / `AddressInfo` classes.
//!
//! A `Socket` object owns a raw fd in its `Extra::Native` state, like
//! `php_socket`.  Unlike the `stream_socket_*` transports (sockets.rs) these
//! calls go straight to libc so the errno and `strerror` text match the
//! reference exactly.

use crate::args::Arguments as CallArgs;
use std::cell::RefCell;
use std::rc::Rc;

use super::{BuiltinClass, arg, has_arg};
use crate::array::{Key, ZArray};
use crate::class::ClassEntry;
use crate::object::{Extra, ZObj};
use crate::resource::{ResourceKind, StreamData, make_resource};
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
    fn sockatmark(fd: libc::c_int) -> libc::c_int;
}

const INET6_ADDRSTRLEN: usize = 46;
/// `SOCK_CLOEXEC | SOCK_NONBLOCK`; php-src masks these bits out of the type
/// check only where the constants exist (`#ifdef SOCK_NONBLOCK`).
#[cfg(target_os = "linux")]
const SOCK_CLOEXEC_NONBLOCK: libc::c_int = libc::SOCK_CLOEXEC | libc::SOCK_NONBLOCK;
#[cfg(not(target_os = "linux"))]
const SOCK_CLOEXEC_NONBLOCK: libc::c_int = 0;
/// The `#ifdef SOCK_NONBLOCK` tail of the socket type ValueError.
#[cfg(target_os = "linux")]
const SOCK_TYPE_SUFFIX: &str = " optionally OR'ed with SOCK_CLOEXEC, SOCK_NONBLOCK";
#[cfg(not(target_os = "linux"))]
const SOCK_TYPE_SUFFIX: &str = "";

/// `SO_BINDTODEVICE`, which the libc crate does not bind on either platform.
#[cfg(target_os = "linux")]
const SO_BINDTODEVICE_OPT: libc::c_int = 25;
#[cfg(not(target_os = "linux"))]
const SO_BINDTODEVICE_OPT: libc::c_int = 4404;

/// Linux-only options the libc crate does not bind.
#[cfg(target_os = "linux")]
const SO_MEMINFO_OPT: libc::c_int = 55;
#[cfg(target_os = "linux")]
const SO_ATTACH_REUSEPORT_CBPF_OPT: libc::c_int = 51;
#[cfg(target_os = "linux")]
const SO_DETACH_BPF_OPT: libc::c_int = 27;
#[cfg(target_os = "linux")]
const UDP_SEGMENT_OPT: libc::c_int = 103;
#[cfg(target_os = "linux")]
const SKF_AD_OFF: libc::c_int = -0x1000;
#[cfg(target_os = "linux")]
const SKF_AD_W_ABS_CODE: libc::c_ushort = 0x20; // BPF_LD | BPF_W | BPF_ABS
#[cfg(target_os = "linux")]
const SKF_RET_A_CODE: libc::c_ushort = 0x16; // BPF_RET | BPF_A

#[cfg(all(unix, feature = "ext-ev"))]
pub(super) type EvStreamLink = Rc<RefCell<std::rc::Weak<crate::resource::Resource>>>;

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
    #[cfg(all(unix, feature = "ext-ev"))]
    /// A borrowed Ev descriptor can outlive the Socket that exported its stream.
    ev_stream: Option<EvStreamLink>,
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

#[cfg(all(unix, feature = "ext-ev"))]
pub(super) fn ev_fd(object: &ZObj) -> Option<(i32, EvStreamLink)> {
    with_sock(object, |socket| {
        (socket.fd >= 0
            && (socket.error == 0 || (!socket.blocking && socket.error == libc::EINPROGRESS)))
            .then(|| {
                let link = socket.ev_stream.get_or_insert_with(|| {
                    let stream = match &socket.zstream {
                        Some(Zval::Resource(stream)) => Rc::downgrade(stream),
                        _ => std::rc::Weak::new(),
                    };
                    Rc::new(RefCell::new(stream))
                });
                (socket.fd, link.clone())
            })
    })
    .flatten()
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
fn last_error<'a>(vm: &'a mut Vm<'_>) -> &'a mut i32 {
    &mut vm.ext.sockets_last_error
}

/// `gethostbyname` returns a pointer to static storage, `hstrerror` to a
/// static message, and macOS exposes `h_errno` as a plain global:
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
fn sock_arg(vm: &mut Vm, args: &CallArgs, i: usize) -> Option<ZObj> {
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

fn addr_arg(vm: &mut Vm, args: &CallArgs, i: usize) -> Option<ZObj> {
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
        #[cfg(all(unix, feature = "ext-ev"))]
        ev_stream: None,
    })));
    Zval::Obj(o)
}

fn create(_vm: &mut Vm, _ce: &Rc<ClassEntry>) -> Extra {
    Extra::Native(Box::new(RefCell::new(SockState {
        fd: -1,
        domain: libc::PF_UNSPEC,
        error: 0,
        blocking: true,
        zstream: None,
        #[cfg(all(unix, feature = "ext-ev"))]
        ev_stream: None,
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
            Lookup::Failed(super::netfuncs::resolver_error())
        } else if unsafe { (*he).h_addrtype } != libc::AF_INET {
            Lookup::WrongFamily
        } else {
            let p = unsafe { *(*he).h_addr_list };
            if p.is_null() {
                Lookup::NoAddr
            } else {
                Lookup::Addr(unsafe { *p.cast::<[u8; 4]>() })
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
                super::netfuncs::resolver_error()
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
            return i;
        }
        cur = ifa.ifa_next;
    }
    unsafe { libc::freeifaddrs(ifs) };
    let s = ntop(libc::AF_INET, &addr.to_ne_bytes());
    vm.warn(format!("The interface with IP address {s} was not found"));
    None
}

pub(crate) fn sockaddr_in(addr: [u8; 4], port: u16) -> libc::sockaddr_in {
    libc::sockaddr_in {
        #[cfg(target_vendor = "apple")]
        sin_len: 0,
        sin_family: libc::AF_INET as libc::sa_family_t,
        sin_port: port.to_be(),
        sin_addr: libc::in_addr {
            s_addr: u32::from_ne_bytes(addr),
        },
        sin_zero: [0; 8],
    }
}

pub(crate) fn sockaddr_in6(addr: [u8; 16], port: u16, scope: u32) -> libc::sockaddr_in6 {
    libc::sockaddr_in6 {
        #[cfg(target_vendor = "apple")]
        sin6_len: 0,
        sin6_family: libc::AF_INET6 as libc::sa_family_t,
        sin6_port: port.to_be(),
        sin6_flowinfo: 0,
        sin6_addr: libc::in6_addr { s6_addr: addr },
        sin6_scope_id: scope,
    }
}

pub(crate) fn sockaddr_un(path: &[u8]) -> (libc::sockaddr_un, libc::socklen_t) {
    let mut sa = libc::sockaddr_un {
        #[cfg(target_vendor = "apple")]
        sun_len: 0,
        sun_family: libc::AF_UNIX as libc::sa_family_t,
        sun_path: [0; sun_path_limit()],
    };
    let n = path.len().min(sa.sun_path.len() - 1);
    for (i, &b) in path[..n].iter().enumerate() {
        sa.sun_path[i] = b as libc::c_char;
    }
    // XtOffsetOf(struct sockaddr_un, sun_path) + len, like the C
    let base = std::mem::offset_of!(libc::sockaddr_un, sun_path);
    (sa, (base + path.len()) as libc::socklen_t)
}

/// `sizeof(sockaddr_un.sun_path)`: the AF_UNIX path limit php reports (104 on
/// macOS, 108 on Linux).
const fn sun_path_limit() -> usize {
    std::mem::size_of::<libc::sockaddr_un>() - std::mem::offset_of!(libc::sockaddr_un, sun_path)
}

fn un_path(sa: &libc::sockaddr_un) -> Vec<u8> {
    let bytes: Vec<u8> = sa
        .sun_path
        .iter()
        .map(|&c| c.to_ne_bytes()[0])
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

fn socket_create(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let domain = to_i64(&arg(args, 0)) as libc::c_int;
    let ty = to_i64(&arg(args, 1)) as libc::c_int;
    let protocol = to_i64(&arg(args, 2));

    #[cfg(target_os = "linux")]
    let af_packet = libc::AF_PACKET;
    #[cfg(not(target_os = "linux"))]
    let af_packet = -1;
    if domain != libc::AF_UNIX
        && domain != af_packet
        && domain != libc::AF_INET6
        && domain != libc::AF_INET
    {
        vm.arg_value_error(1, "must be one of AF_UNIX, AF_PACKET, AF_INET6, or AF_INET");
        return Zval::Null;
    }
    if ty & !SOCK_CLOEXEC_NONBLOCK > 10 {
        vm.arg_value_error(
            2,
            &format!(
                "must be one of SOCK_STREAM, SOCK_DGRAM, SOCK_SEQPACKET, SOCK_RAW, \
                 or SOCK_RDM{SOCK_TYPE_SUFFIX}"
            ),
        );
        return Zval::Null;
    }
    // PHP_ETH_PROTO_CHECK: an AF_PACKET ethertype goes to socket() in network order.
    #[cfg(target_os = "linux")]
    let protocol = if domain == libc::AF_PACKET && protocol <= u16::MAX as i64 {
        (protocol as u16).to_be() as libc::c_int
    } else {
        protocol as libc::c_int
    };
    #[cfg(not(target_os = "linux"))]
    let protocol = protocol as libc::c_int;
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

fn socket_close(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = sock_arg(vm, args, 0) else {
        return Zval::Null;
    };
    with_sock(&o, |st| {
        // an imported/exported stream owns the fd through its own resource;
        // sockets.c:883 frees it (KEEP_RSRC), closing the fd
        if let Some(Zval::Resource(r)) = &st.zstream {
            *r.kind.borrow_mut() = ResourceKind::Closed;
        } else if st.fd >= 0 {
            unsafe { libc::close(st.fd) };
        }
        st.zstream = None;
        st.fd = -1;
    });
    Zval::Null
}

fn socket_bind(vm: &mut Vm, args: &mut CallArgs) -> Zval {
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
                let max = sun_path_limit();
                if addr.len() >= max {
                    vm.arg_value_error(2, &format!("must be less than {max}"));
                    return Zval::Null;
                }
                let (sa, len) = sockaddr_un(&addr);
                unsafe { libc::bind(st.fd, &sa as *const _ as *const libc::sockaddr, len) }
            }
            libc::AF_INET => {
                if addr.contains(&0) {
                    vm.arg_value_error(2, "must not contain any null bytes");
                    return Zval::Null;
                }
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
                if addr.contains(&0) {
                    vm.arg_value_error(2, "must not contain any null bytes");
                    return Zval::Null;
                }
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
            // Raw packet sockets bind to an interface name; only the
            // family/protocol/ifindex prefix of sockaddr_ll is read back.
            #[cfg(target_os = "linux")]
            libc::AF_PACKET => {
                let mut sa: libc::sockaddr_ll = unsafe { std::mem::zeroed() };
                // sockets.c passes sizeof(sa), the pointer, not the struct
                let mut len = std::mem::size_of::<*const libc::sockaddr_ll>() as libc::socklen_t;
                let rc = unsafe {
                    libc::getsockname(st.fd, &mut sa as *mut _ as *mut libc::sockaddr, &mut len)
                };
                if rc < 0 {
                    vm.value_error("invalid AF_PACKET socket");
                    return Zval::Null;
                }
                sa.sll_ifindex = match std::ffi::CString::new(&addr[..]) {
                    Ok(c) => unsafe { libc::if_nametoindex(c.as_ptr()) as libc::c_int },
                    Err(_) => 0,
                };
                unsafe {
                    libc::bind(
                        st.fd,
                        &sa as *const _ as *const libc::sockaddr,
                        std::mem::size_of::<libc::sockaddr_ll>() as libc::socklen_t,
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

fn socket_connect(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = sock_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let addr = vm.zval_to_bytes_silent(&arg(args, 1));
    if vm.sandbox.is_some() && !crate::sandbox::check_net(vm, &addr) {
        return Zval::Bool(false);
    }
    // Z_PARAM_LONG_OR_NULL: a default-filled null is "not passed"
    let port_is_null = !has_arg(args, 2) || matches!(arg(args, 2), Zval::Null);
    let port = if port_is_null {
        0
    } else {
        to_i64(&arg(args, 2))
    };
    with_sock(&o, |st| {
        let r = match st.domain {
            libc::AF_INET => {
                if port_is_null {
                    vm.arg_value_error(3, "cannot be null when the socket type is AF_INET");
                    return Zval::Null;
                }
                if addr.contains(&0) {
                    vm.arg_value_error(2, "must not contain any null bytes");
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
                if port_is_null {
                    vm.arg_value_error(3, "cannot be null when the socket type is AF_INET6");
                    return Zval::Null;
                }
                if addr.contains(&0) {
                    vm.arg_value_error(2, "must not contain any null bytes");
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
                let max = sun_path_limit();
                if addr.len() >= max {
                    vm.arg_value_error(2, &format!("must be less than {max}"));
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

fn socket_listen(vm: &mut Vm, args: &mut CallArgs) -> Zval {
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
fn socket_create_listen(vm: &mut Vm, args: &mut CallArgs) -> Zval {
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
fn socket_accept(vm: &mut Vm, args: &mut CallArgs) -> Zval {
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

fn socket_set_nonblock(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = sock_arg(vm, args, 0) else {
        return Zval::Null;
    };
    with_sock(&o, |st| {
        if let Some(z) = st.zstream.clone() {
            // a stream imported/exported from this socket takes the call
            if let Some(mut s) = stream_mut(&z)
                && let StreamData::Net(n) = &mut s.data
            {
                n.set_stream_blocking(false);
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

fn socket_set_block(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = sock_arg(vm, args, 0) else {
        return Zval::Null;
    };
    with_sock(&o, |st| {
        if let Some(z) = st.zstream.clone()
            && let Some(mut s) = stream_mut(&z)
            && let StreamData::Net(n) = &mut s.data
        {
            n.set_stream_blocking(true);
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

fn socket_shutdown(vm: &mut Vm, args: &mut CallArgs) -> Zval {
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

fn socket_write(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = sock_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let data = vm.zval_to_bytes_silent(&arg(args, 1));
    // Z_PARAM_LONG_OR_NULL: an omitted or null length means the whole string.
    // The VM fills a defaulted param with its null default, so test the value.
    let mut len = data.len();
    if has_arg(args, 2) && !matches!(arg(args, 2), Zval::Null) {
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

fn socket_read(vm: &mut Vm, args: &mut CallArgs) -> Zval {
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

fn socket_recv(vm: &mut Vm, args: &mut CallArgs) -> Zval {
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

fn socket_send(vm: &mut Vm, args: &mut CallArgs) -> Zval {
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

fn socket_sendto(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = sock_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let data = vm.zval_to_bytes_silent(&arg(args, 1));
    let len = to_i64(&arg(args, 2));
    let flags = to_i64(&arg(args, 3)) as libc::c_int;
    let addr = vm.zval_to_bytes_silent(&arg(args, 4));
    // Z_PARAM_LONG_OR_NULL: a default-filled null is "not passed"
    let has_port = has_arg(args, 5) && !matches!(arg(args, 5), Zval::Null);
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
                let max = sun_path_limit();
                if addr.len() >= max {
                    vm.arg_value_error(5, &format!("must be less than {max}"));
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
                if addr.contains(&0) {
                    vm.arg_value_error(5, "must not contain any null bytes");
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
                if addr.contains(&0) {
                    vm.arg_value_error(5, "must not contain any null bytes");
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

fn socket_recvfrom(vm: &mut Vm, args: &mut CallArgs) -> Zval {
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

fn socket_getsockname(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    sock_name(vm, args, false)
}

fn socket_getpeername(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    sock_name(vm, args, true)
}

fn sock_name(vm: &mut Vm, args: &mut CallArgs, peer: bool) -> Zval {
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
            // A packet socket names its interface instead of an address.
            #[cfg(target_os = "linux")]
            libc::AF_PACKET => {
                let sll = unsafe { &*(&sa as *const _ as *const libc::sockaddr_ll) };
                let mut req: libc::ifreq = unsafe { std::mem::zeroed() };
                if unsafe {
                    libc::if_indextoname(sll.sll_ifindex as libc::c_uint, req.ifr_name.as_mut_ptr())
                }
                .is_null()
                {
                    vm.throw_error("Error", "invalid interface index");
                    return Zval::Null;
                }
                let name = unsafe { std::ffi::CStr::from_ptr(req.ifr_name.as_ptr()) };
                set_ref(args, 1, Zval::Str(ZStr::from_slice(name.to_bytes())));
                if has_port {
                    set_ref(args, 2, Zval::Long(sll.sll_ifindex as i64));
                }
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

/// `php_get_address_from_array`: resolve one `group`/`source` key against the
/// socket's family, returning the address bytes and their length.
fn mcast_get_addr(
    vm: &mut Vm,
    st: &mut SockState,
    ht: &ZArray,
    key: &str,
) -> Result<(libc::sockaddr_storage, libc::socklen_t), ()> {
    let Some(val) = ht.query_str(key.as_bytes(), Zval::deref) else {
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
}

/// Linux `_php_mcast_join_leave` / `_php_mcast_source_op`: RFC 3678 passes a
/// `group_req`/`group_source_req` (the BSD path aliases IP_ADD/DROP instead).
// the fields are written for the kernel to read, never read back here
#[cfg(target_os = "linux")]
#[allow(dead_code)]
#[repr(C)]
struct GroupReq {
    gr_interface: libc::c_uint,
    gr_group: libc::sockaddr_storage,
}

#[cfg(target_os = "linux")]
#[allow(dead_code)]
#[repr(C)]
struct GroupSourceReq {
    gsr_interface: libc::c_uint,
    gsr_group: libc::sockaddr_storage,
    gsr_source: libc::sockaddr_storage,
}

#[cfg(target_os = "linux")]
fn mcast_rfc3678(
    vm: &mut Vm,
    st: &mut SockState,
    level: libc::c_int,
    optname: libc::c_int,
    v: &Zval,
) -> Result<(), ()> {
    let source_op = matches!(
        optname,
        libc::MCAST_BLOCK_SOURCE
            | libc::MCAST_UNBLOCK_SOURCE
            | libc::MCAST_JOIN_SOURCE_GROUP
            | libc::MCAST_LEAVE_SOURCE_GROUP
    );
    let ht = match v {
        Zval::Arr(a) => (**a).clone(),
        Zval::Obj(o) => props_of(o),
        other => {
            let opt = match optname {
                libc::MCAST_JOIN_GROUP => "MCAST_JOIN_GROUP",
                libc::MCAST_LEAVE_GROUP => "MCAST_LEAVE_GROUP",
                libc::MCAST_BLOCK_SOURCE => "MCAST_BLOCK_SOURCE",
                libc::MCAST_UNBLOCK_SOURCE => "MCAST_UNBLOCK_SOURCE",
                libc::MCAST_JOIN_SOURCE_GROUP => "MCAST_JOIN_SOURCE_GROUP",
                _ => "MCAST_LEAVE_SOURCE_GROUP",
            };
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
    let (group, _glen) = mcast_get_addr(vm, st, &ht, "group")?;
    let if_index = |vm: &mut Vm, ht: &ZArray| -> Result<libc::c_uint, ()> {
        match ht.query_str(b"interface", Zval::deref) {
            Some(iv) => get_if_index(vm, &iv).ok_or(()),
            None => Ok(0),
        }
    };
    let ret = if source_op {
        let (source, _slen) = mcast_get_addr(vm, st, &ht, "source")?;
        // php reads group, source, then interface
        let if_index = if_index(vm, &ht)?;
        let req = GroupSourceReq {
            gsr_interface: if_index,
            gsr_group: group,
            gsr_source: source,
        };
        unsafe {
            libc::setsockopt(
                st.fd,
                level,
                optname,
                &req as *const _ as *const libc::c_void,
                std::mem::size_of::<GroupSourceReq>() as libc::socklen_t,
            )
        }
    } else {
        let if_index = if_index(vm, &ht)?;
        let req = GroupReq {
            gr_interface: if_index,
            gr_group: group,
        };
        unsafe {
            libc::setsockopt(
                st.fd,
                level,
                optname,
                &req as *const _ as *const libc::c_void,
                std::mem::size_of::<GroupReq>() as libc::socklen_t,
            )
        }
    };
    if ret != 0 {
        let e = errno();
        socket_error(vm, st, "Unable to set socket option", e);
        return Err(());
    }
    Ok(())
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
            // php names MCAST_LEAVE_GROUP even for a join
            vm.arg_type_error(
                4,
                &format!(
                    "must be of type array when argument #3 ($option) is \
                     MCAST_LEAVE_GROUP, {} given",
                    other.value_name()
                ),
            );
            return Err(());
        }
    };
    let (group, _glen) = mcast_get_addr(vm, st, &ht, "group")?;
    // php_get_if_index_from_array: absent means interface 0
    let if_index = match ht.query_str(b"interface", Zval::deref) {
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
            #[cfg(target_os = "linux")]
            let op = if join {
                libc::IPV6_ADD_MEMBERSHIP
            } else {
                libc::IPV6_DROP_MEMBERSHIP
            };
            #[cfg(not(target_os = "linux"))]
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

fn socket_get_option(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = sock_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let level = to_i64(&arg(args, 1)) as libc::c_int;
    let optname = to_i64(&arg(args, 2)) as libc::c_int;
    with_sock(&o, |st| {
        let arr = |st: &mut SockState, keys: [&str; 2], vals: [i64; 2]| {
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
        #[cfg(target_os = "linux")]
        {
            if level == libc::IPPROTO_TCP && optname == libc::TCP_CONGESTION {
                let mut name = [0 as libc::c_char; 16];
                let mut len = name.len() as libc::socklen_t;
                if unsafe {
                    libc::getsockopt(
                        st.fd,
                        level,
                        optname,
                        name.as_mut_ptr() as *mut libc::c_void,
                        &mut len,
                    )
                } != 0
                {
                    let e = errno();
                    socket_error(vm, st, "Unable to retrieve socket option", e);
                    return Zval::Bool(false);
                }
                let n = name.iter().position(|&c| c == 0).unwrap_or(name.len());
                let bytes: Vec<u8> = name[..n].iter().map(|&c| c.to_ne_bytes()[0]).collect();
                let mut a = ZArray::new();
                a.set(Key::from("name"), Zval::Str(ZStr::from_slice(&bytes)));
                return Zval::arr(a);
            }
            if level == libc::SOL_SOCKET && optname == SO_MEMINFO_OPT {
                let mut minfo = [0 as libc::c_uint; 9];
                let mut len = std::mem::size_of_val(&minfo) as libc::socklen_t;
                if unsafe {
                    libc::getsockopt(
                        st.fd,
                        level,
                        optname,
                        minfo.as_mut_ptr() as *mut libc::c_void,
                        &mut len,
                    )
                } != 0
                {
                    let e = errno();
                    socket_error(vm, st, "Unable to retrieve socket option", e);
                    return Zval::Bool(false);
                }
                if len as usize != std::mem::size_of_val(&minfo) {
                    vm.warn("Unable to retrieve all socket meminfo data");
                    return Zval::Bool(false);
                }
                let keys = [
                    "rmem_alloc",
                    "rcvbuf",
                    "wmem_alloc",
                    "sndbuf",
                    "fwd_alloc",
                    "wmem_queued",
                    "optmem",
                    "backlog",
                    "drops",
                ];
                let mut a = ZArray::new();
                for (k, v) in keys.iter().zip(minfo.iter()) {
                    a.set(Key::from(*k), Zval::Long(*v as i64));
                }
                return Zval::arr(a);
            }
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

fn socket_set_option(vm: &mut Vm, args: &mut CallArgs) -> Zval {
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
        #[cfg(target_os = "linux")]
        if (level == libc::IPPROTO_IP || level == libc::IPPROTO_IPV6)
            && matches!(
                optname,
                libc::MCAST_JOIN_GROUP
                    | libc::MCAST_LEAVE_GROUP
                    | libc::MCAST_BLOCK_SOURCE
                    | libc::MCAST_UNBLOCK_SOURCE
                    | libc::MCAST_JOIN_SOURCE_GROUP
                    | libc::MCAST_LEAVE_SOURCE_GROUP
            )
        {
            return match mcast_rfc3678(vm, st, level, optname, &val) {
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
            let Some(addr) = a.query_str(b"addr", Zval::deref) else {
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
            if let Some(ifidx) = a.query_str(b"ifindex", Zval::deref) {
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
        #[cfg(target_os = "linux")]
        {
            if level == libc::IPPROTO_TCP && optname == libc::TCP_CONGESTION {
                let Zval::Str(s) = &val else {
                    vm.arg_type_error(
                        4,
                        &format!(
                            "must be of type string when argument #3 ($option) is \
                             TCP_CONGESTION, {} given",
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
            if level == libc::SOL_SOCKET && optname == SO_ATTACH_REUSEPORT_CBPF_OPT {
                let cbpf_val = vm.to_long_cast(&val);
                if cbpf_val == 0 {
                    let ov: libc::c_int = 1;
                    return match unsafe {
                        libc::setsockopt(
                            st.fd,
                            level,
                            SO_DETACH_BPF_OPT,
                            &ov as *const _ as *const libc::c_void,
                            std::mem::size_of::<libc::c_int>() as libc::socklen_t,
                        )
                    } {
                        0 => Zval::Bool(true),
                        _ => failed(vm, st, errno()),
                    };
                }
                let k = cbpf_val as u32;
                if k != libc::SKF_AD_CPU as u32 && k != libc::SKF_AD_QUEUE as u32 {
                    vm.warn("Unsupported CBPF filter");
                    return Zval::Bool(false);
                }
                let mut cbpf: [libc::sock_filter; 2] = unsafe { std::mem::zeroed() };
                cbpf[0].code = SKF_AD_W_ABS_CODE;
                cbpf[0].k = (SKF_AD_OFF + k as libc::c_int) as libc::c_uint;
                cbpf[1].code = SKF_RET_A_CODE;
                let prog = libc::sock_fprog {
                    len: 2,
                    filter: cbpf.as_mut_ptr(),
                };
                return match set(
                    st,
                    &prog as *const _ as *const libc::c_void,
                    std::mem::size_of::<libc::sock_fprog>() as libc::socklen_t,
                ) {
                    Ok(()) => Zval::Bool(true),
                    Err(e) => failed(vm, st, e),
                };
            }
        }
        if optname == SO_BINDTODEVICE_OPT {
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
        // UDP segmentation offload size, 0 disables it. php passes a
        // zend_long, so optlen is sizeof(long) even though the kernel reads an
        // int (sockets.c:2342).
        #[cfg(target_os = "linux")]
        if optname == UDP_SEGMENT_OPT {
            let ov = vm.to_long_cast(&val);
            if !(0..=65535).contains(&ov) {
                vm.arg_value_error(4, "must be between 0 and 65535");
                return Zval::Null;
            }
            return match set(
                st,
                &ov as *const _ as *const libc::c_void,
                std::mem::size_of::<libc::c_long>() as libc::socklen_t,
            ) {
                Ok(()) => Zval::Bool(true),
                Err(e) => failed(vm, st, e),
            };
        }
        if level == libc::SOL_SOCKET && optname == libc::SO_LINGER {
            // zend_get_properties_for(..., ZEND_PROP_PURPOSE_ARRAY_CAST):
            // ArrayObject/ArrayIterator expose their backing store here.
            let ht = match &val {
                Zval::Arr(a) => (**a).clone(),
                Zval::Obj(o) => {
                    let o = o.clone();
                    vm.object_to_array_no_init(&o)
                }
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
                ht.query_str(b"l_onoff", Zval::deref),
                ht.query_str(b"l_linger", Zval::deref),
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
            // ZEND_PROP_PURPOSE_ARRAY_CAST (same as SO_LINGER).
            let ht = match &val {
                Zval::Arr(a) => (**a).clone(),
                Zval::Obj(o) => {
                    let o = o.clone();
                    vm.object_to_array_no_init(&o)
                }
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
                ht.query_str(b"sec", Zval::deref),
                ht.query_str(b"usec", Zval::deref),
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

fn socket_create_pair(vm: &mut Vm, args: &mut CallArgs) -> Zval {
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
            &format!(
                "must be one of SOCK_STREAM, SOCK_DGRAM, SOCK_SEQPACKET, SOCK_RAW, \
                 or SOCK_RDM{SOCK_TYPE_SUFFIX}"
            ),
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

fn socket_last_error(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    if has_arg(args, 0) && !matches!(arg(args, 0), Zval::Null) {
        let Some(o) = sock_arg(vm, args, 0) else {
            return Zval::Null;
        };
        return with_sock(&o, |st| Zval::Long(st.error as i64)).unwrap_or(Zval::Null);
    }
    Zval::Long(*last_error(vm) as i64)
}

fn socket_clear_error(vm: &mut Vm, args: &mut CallArgs) -> Zval {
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

fn socket_strerror(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let code = to_i64(&arg(args, 0));
    if code < i32::MIN as i64 || code > i32::MAX as i64 {
        vm.arg_value_error(1, "must be between -2147483648 and 2147483647");
        return Zval::Null;
    }
    Zval::Str(ZStr::from(strerror(code as i32).as_str()))
}

fn socket_atmark(vm: &mut Vm, args: &mut CallArgs) -> Zval {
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
fn socket_import_stream(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let v = arg(args, 0);
    let Zval::Resource(r) = &v else {
        vm.arg_type_error(
            1,
            &format!("must be of type resource, {} given", v.value_name()),
        );
        return Zval::Null;
    };
    #[allow(unused_mut)]
    let Some(mut stream) = r.borrow_stream() else {
        let fname = vm.current_function_name();
        vm.throw_error(
            "TypeError",
            format!("{fname}(): supplied resource is not a valid stream resource"),
        );
        return Zval::Bool(false);
    };
    #[cfg(all(unix, feature = "ext-ev"))]
    if stream.is_ev_descriptor() {
        // A socket descriptor cast synchronizes the stdio stream even
        // though the plain wrapper only supports file descriptor casts.
        stream.synchronize_stdio_cast(vm);
        if !stream.read_filters.is_empty() || !stream.write_filters.is_empty() {
            drop(stream);
            vm.warn("socket_import_stream(): Cannot cast a filtered stream on this system");
            return Zval::Bool(false);
        }
    }
    let StreamData::Net(socket) = &stream.data else {
        let label = stream.stream_type;
        drop(stream);
        let fname = vm.current_function_name();
        vm.warn(format!(
            "{fname}(): Cannot represent a stream of type {label} as a Socket Descriptor"
        ));
        return Zval::Bool(false);
    };
    let fd = socket.raw_fd();
    drop(stream);
    let domain = unsafe {
        let mut sa: libc::sockaddr_storage = std::mem::zeroed();
        let mut len = std::mem::size_of::<libc::sockaddr_storage>() as libc::socklen_t;
        if libc::getsockname(fd, &mut sa as *mut _ as *mut libc::sockaddr, &mut len) == 0 {
            (*sa_as_sockaddr(&sa)).sa_family as i32
        } else {
            libc::PF_UNSPEC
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
fn socket_export_stream(vm: &mut Vm, args: &mut CallArgs) -> Zval {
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
    // The exported stream inherits Socket's cached mode, while its borrowed
    // stdio views observe the descriptor's mode before Tokio adopts it.
    #[cfg(all(unix, feature = "ext-ev"))]
    let fd_blocking = unsafe { libc::fcntl(fd, libc::F_GETFL) } & libc::O_NONBLOCK == 0;
    let Some(sock) = crate::net::adopt_fd(fd) else {
        vm.warn(format!(
            "{}(): Failed to create stream",
            vm.current_function_name()
        ));
        return Zval::Bool(false);
    };
    let mut s = crate::net::NetSocket::new(sock);
    s.blocked = blocking;
    #[cfg(all(unix, feature = "ext-ev"))]
    if fd_blocking != blocking {
        s.ev_fd_blocked = Some(fd_blocking);
    }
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
            readbuflen: 0,
            dechunk: None,
            readpos: 0,
            writepos: 0,
            pending_read: None,
            buffered: false,
            context: None,
            persistent: false,
            read_filters: Vec::new(),
            write_filters: Vec::new(),
            chunk_size: crate::resource::CHUNK_SIZE,
            temporary_path: None,
        }),
    );
    with_sock(&o, |st| {
        #[cfg(all(unix, feature = "ext-ev"))]
        if let Some(link) = &st.ev_stream
            && let Zval::Resource(resource) = &stream
        {
            *link.borrow_mut() = Rc::downgrade(resource);
        }
        st.zstream = Some(stream.clone());
    });
    stream
}

fn socket_select(vm: &mut Vm, args: &mut CallArgs) -> Zval {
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
                match &*k {
                    Key::Str(s) => {
                        kept.set(Key::from_zstr(s), el.clone());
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

fn socket_addrinfo_lookup(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let host = vm.zval_to_bytes_silent(&arg(args, 0));
    let service = if has_arg(args, 1) && !matches!(arg(args, 1), Zval::Null) {
        Some(vm.zval_to_bytes_silent(&arg(args, 1)))
    } else {
        None
    };
    let mut hints: libc::addrinfo = unsafe { std::mem::zeroed() };
    if let Zval::Arr(h) = arg(args, 2) {
        if !h.is_empty() && h.is_packed() {
            vm.arg_value_error(
                3,
                "must only contain array keys \"ai_flags\", \"ai_socktype\", \"ai_protocol\", \
                 or \"ai_family\"",
            );
            return Zval::Null;
        }
        for (k, v) in h.iter() {
            let Key::Str(k) = &*k else {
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

fn addr_open(vm: &mut Vm, args: &CallArgs, connect: bool) -> Zval {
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

fn socket_addrinfo_bind(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    addr_open(vm, args, false)
}

fn socket_addrinfo_connect(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    addr_open(vm, args, true)
}

fn socket_addrinfo_explain(vm: &mut Vm, args: &mut CallArgs) -> Zval {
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

// ---------------------------------------------------------------------------
// sendmsg/recvmsg (ext/sockets/sendrecvmsg.c, conversions.c)
// ---------------------------------------------------------------------------

/// The ancillary registry (sendrecvmsg.c:init_ancillary_registry): what this
/// platform registers, and how big one message of each is.
#[derive(Clone, Copy)]
enum AncData {
    /// `struct in6_pktinfo`
    In6Pktinfo,
    /// a bare native int (IPV6_HOPLIMIT, IPV6_TCLASS)
    Int,
    /// SCM_RIGHTS: `var` is the size of one fd
    FdArray,
    /// `struct ucred` (SCM_CREDENTIALS)
    #[cfg(target_os = "linux")]
    Ucred,
}

#[derive(Clone, Copy)]
struct AncEntry {
    size: usize,
    var: usize,
    data: AncData,
}

fn anc_entry(level: libc::c_int, ty: libc::c_int) -> Option<AncEntry> {
    let e = match (level, ty) {
        (libc::IPPROTO_IPV6, libc::IPV6_PKTINFO) => AncEntry {
            size: std::mem::size_of::<libc::in6_pktinfo>(),
            var: 0,
            data: AncData::In6Pktinfo,
        },
        (libc::IPPROTO_IPV6, libc::IPV6_HOPLIMIT) => AncEntry {
            size: 4,
            var: 0,
            data: AncData::Int,
        },
        (libc::IPPROTO_IPV6, libc::IPV6_TCLASS) => AncEntry {
            size: 4,
            var: 0,
            data: AncData::Int,
        },
        (libc::SOL_SOCKET, libc::SCM_RIGHTS) => AncEntry {
            size: 0,
            var: std::mem::size_of::<libc::c_int>(),
            data: AncData::FdArray,
        },
        #[cfg(target_os = "linux")]
        (libc::SOL_SOCKET, libc::SCM_CREDENTIALS) => AncEntry {
            size: std::mem::size_of::<libc::ucred>(),
            var: 0,
            data: AncData::Ucred,
        },
        _ => return None,
    };
    Some(e)
}

fn cmsg_align(len: usize) -> usize {
    // Darwin's CMSG macros align to 32 bits. Linux uses sizeof(size_t).
    let align = if cfg!(target_os = "linux") {
        std::mem::size_of::<libc::size_t>()
    } else {
        4
    };
    (len + align - 1) & !(align - 1)
}

/// `CMSG_SPACE` as a size_t (the C macro does not truncate to `c_uint`).
fn cmsg_space(len: usize) -> usize {
    cmsg_len(0) + cmsg_align(len)
}

/// `CMSG_LEN`.
fn cmsg_len(len: usize) -> usize {
    cmsg_align(std::mem::size_of::<libc::cmsghdr>()) + len
}

/// `socket_cmsg_space`: `CMSG_SPACE`, 0 for an unknown level/type.
fn socket_cmsg_space(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let mut lv = [0i64; 3];
    for (i, l) in lv.iter_mut().enumerate() {
        if i == 2 && !has_arg(args, 2) {
            continue;
        }
        let v = vm.to_long_cast(&arg(args, i));
        if v < i32::MIN as i64 || v > i32::MAX as i64 {
            vm.arg_value_error(i + 1, "must be between -2147483648 and 2147483647");
            return Zval::Null;
        }
        *l = v;
    }
    let (level, ty, num) = (lv[0] as libc::c_int, lv[1] as libc::c_int, lv[2]);
    if num < 0 {
        vm.arg_value_error(3, "must be greater than or equal to 0");
        return Zval::Null;
    }
    let Some(e) = anc_entry(level, ty) else {
        vm.value_error(format!(
            "Pair level {level} and/or type {ty} is not supported"
        ));
        return Zval::Null;
    };
    let mut size = e.size as u64;
    if e.var > 0 {
        let rem = i64::MAX as u64 - e.size as u64;
        let n_max = rem / e.var as u64;
        let total = e.size as u64 + num as u64 * e.var as u64;
        if num as u64 > n_max
            || cmsg_space(total as usize) as u64 > i64::MAX as u64
            || (cmsg_space(total as usize) as u64) < total
        {
            vm.arg_value_error(3, "is too large");
            return Zval::Null;
        }
        size = total;
    }
    Zval::Long(cmsg_space(size as usize) as i64)
}

/// One conversion failure (`struct err_s`): the key path and the message.
struct Conv {
    keys: Vec<String>,
    /// the failing path and error text, None while no error has been raised
    err: Option<(String, String)>,
}

impl Conv {
    fn new() -> Conv {
        Conv {
            keys: vec!["msghdr".to_string()],
            err: None,
        }
    }
    fn fail(&mut self, msg: impl Into<String>) {
        if self.err.is_none() {
            // the C formats err->msg with the path it has at failure time
            self.err = Some((self.path(), msg.into()));
        }
    }
    fn path(&self) -> String {
        self.keys.join(" > ")
    }
    /// `err_msg_dispose`: the warning the C prints for a failed conversion.
    fn dispose(&self, vm: &mut Vm) {
        if let Some((path, m)) = &self.err {
            conv_warn(vm, path, m);
        }
    }
}

/// Push `key` onto the path while `f` runs (`from_array_iterate` / the
/// aggregation walkers).
fn in_key<T>(c: &mut Conv, key: &str, f: impl FnOnce(&mut Conv) -> T) -> T {
    c.keys.push(key.to_string());
    let r = f(c);
    c.keys.pop();
    r
}

/// `from_zval_integer_common` (conversions.c:308).
fn conv_int(c: &mut Conv, vm: &mut Vm, v: &Zval) -> Option<i64> {
    let v = v.deref();
    match v {
        Zval::Long(l) => Some(l),
        Zval::Double(d) => Some(vm.dval_to_lval(d)),
        Zval::Str(s) => conv_numeric_str(c, vm, &s),
        Zval::Obj(o) => {
            let s = vm.object_to_string(&o)?;
            conv_numeric_str(c, vm, &s)
        }
        _ => {
            c.fail("expected an integer, either of a PHP integer type or of a convertible type");
            None
        }
    }
}

fn conv_numeric_str(c: &mut Conv, vm: &mut Vm, s: &[u8]) -> Option<i64> {
    match crate::vm::ops::is_numeric_str(s, false) {
        None => {
            c.fail(format!(
                "expected an integer, but got a non numeric string (possibly from a \
                 converted object): '{}'",
                String::from_utf8_lossy(s)
            ));
            None
        }
        Some(info) => Some(match info.num {
            crate::vm::ops::Num::Long(l) => l,
            crate::vm::ops::Num::Double(d) => vm.dval_to_lval(d),
        }),
    }
}

fn conv_int_field(c: &mut Conv, vm: &mut Vm, v: &Zval) -> Option<libc::c_int> {
    let l = conv_int(c, vm, v)?;
    if l > i32::MAX as i64 || l < i32::MIN as i64 {
        c.fail("given PHP integer is out of bounds for a native int");
        return None;
    }
    Some(l as libc::c_int)
}

fn conv_uint32(c: &mut Conv, vm: &mut Vm, v: &Zval) -> Option<u32> {
    let l = conv_int(c, vm, v)?;
    if !(0..=0xFFFF_FFFF).contains(&l) {
        c.fail("given PHP integer is out of bounds for an unsigned 32-bit integer");
        return None;
    }
    Some(l as u32)
}

fn conv_net_uint16(c: &mut Conv, vm: &mut Vm, v: &Zval) -> Option<u16> {
    let l = conv_int(c, vm, v)?;
    if !(0..=0xFFFF).contains(&l) {
        c.fail("given PHP integer is out of bounds for an unsigned 16-bit integer");
        return None;
    }
    Some((l as u16).to_be())
}

fn conv_sa_family(c: &mut Conv, vm: &mut Vm, v: &Zval) -> Option<libc::sa_family_t> {
    let l = conv_int(c, vm, v)?;
    if !(0..=libc::sa_family_t::MAX as i64).contains(&l) {
        c.fail("given PHP integer is out of bounds for a sa_family_t value");
        return None;
    }
    Some(l as libc::sa_family_t)
}

/// `from_zval_write_ifindex` (conversions.c:1240).
fn conv_ifindex(c: &mut Conv, vm: &mut Vm, v: &Zval) -> Option<u32> {
    let v = v.deref();
    if let Zval::Long(l) = v {
        if l < 0 || l > u32::MAX as i64 {
            c.fail(format!(
                "the interface index cannot be negative or larger than 4294967295; given {l}"
            ));
            return None;
        }
        return Some(l as u32);
    }
    let s = vm.to_zstr(&v)?;
    let Ok(cs) = std::ffi::CString::new(s.as_bytes()) else {
        return Some(0);
    };
    let i = unsafe { libc::if_nametoindex(cs.as_ptr()) };
    if i == 0 {
        c.fail(format!(
            "no interface with name \"{}\" could be found",
            s.to_string_lossy()
        ));
        return None;
    }
    Some(i)
}

/// `from_zval_write_aggregation`: visit the descriptor keys present in `arr`.
fn agg_walk(
    c: &mut Conv,
    arr: &ZArray,
    keys: &[(&'static str, bool)],
    mut f: impl FnMut(&mut Conv, &'static str, &Zval),
) {
    for &(key, required) in keys {
        if c.err.is_some() {
            return;
        }
        match arr.get_str(key.as_bytes()) {
            Some(v) => {
                let v = v.clone();
                in_key(c, key, |c| f(c, key, &v));
            }
            None if required => {
                c.fail(format!("The key '{key}' is required"));
                return;
            }
            None => {}
        }
    }
}

/// `from_zval_write_sin_addr`: resolve the string, record a lookup failure on
/// the socket (`php_set_inet_addr`).
fn conv_sin_addr(c: &mut Conv, vm: &mut Vm, sock: &ZObj, v: &Zval) -> Option<[u8; 4]> {
    let s = vm.to_zstr(&v.deref())?;
    if s.as_bytes().contains(&0) {
        c.fail("must not contain any null bytes".to_string());
        return None;
    }
    let r = with_sock(sock, |st| set_inet_addr(vm, st, s.as_bytes()))?;
    if r.is_none() {
        c.fail(format!(
            "could not resolve address '{}' to get an AF_INET address",
            s.to_string_lossy()
        ));
    }
    r
}

fn conv_sin6_addr(c: &mut Conv, vm: &mut Vm, sock: &ZObj, v: &Zval) -> Option<[u8; 16]> {
    let s = vm.to_zstr(&v.deref())?;
    if s.as_bytes().contains(&0) {
        c.fail("must not contain any null bytes".to_string());
        return None;
    }
    let r = with_sock(sock, |st| set_inet6_addr(vm, st, s.as_bytes()))?;
    if r.is_none() {
        c.fail(format!(
            "could not resolve address '{}' to get an AF_INET6 address",
            s.to_string_lossy()
        ));
    }
    r.map(|(a, _)| a)
}

/// `from_zval_write_sun_path`.
fn conv_sun_path(c: &mut Conv, vm: &mut Vm, v: &Zval) -> Option<Vec<u8>> {
    let s = vm.to_zstr(&v.deref())?;
    let b = s.as_bytes();
    if b.is_empty() {
        c.fail("the path is must not be empty");
        return None;
    }
    if b.len() >= sun_path_limit() {
        c.fail(format!(
            "the path is too long, the maximum permitted length is {}",
            sun_path_limit() - 1
        ));
        return None;
    }
    Some(b.to_vec())
}

/// A `sockaddr` built by `from_zval_write_sockaddr_aux`: the bytes plus the
/// length to pass to the kernel.
fn conv_sockaddr(
    c: &mut Conv,
    vm: &mut Vm,
    sock: &ZObj,
    domain: i32,
    container: &Zval,
    fill: bool,
) -> Option<(Vec<u8>, libc::socklen_t)> {
    let Zval::Arr(a) = &container.deref() else {
        c.fail("expected an array here");
        return None;
    };
    let family = match a.query_str(b"family", Zval::deref) {
        Some(v) if !v.is_null() => in_key(c, "family", |c| conv_int_field(c, vm, &v))?,
        _ => domain,
    };
    match family {
        libc::AF_INET => {
            if domain != libc::AF_INET && domain != libc::AF_INET6 {
                c.fail(format!(
                    "the specified family (number {family}) is not supported on this socket"
                ));
                return None;
            }
            let mut sin: libc::sockaddr_in = unsafe { std::mem::zeroed() };
            if fill {
                let mut e = None;
                agg_walk(
                    c,
                    a,
                    &[("family", false), ("addr", false), ("port", false)],
                    |c, key, v| match key {
                        "addr" => match conv_sin_addr(c, vm, sock, v) {
                            Some(b) => sin.sin_addr.s_addr = u32::from_ne_bytes(b),
                            None => e = Some(()),
                        },
                        "port" => match conv_net_uint16(c, vm, v) {
                            Some(p) => sin.sin_port = p,
                            None => e = Some(()),
                        },
                        _ => {
                            let _ = conv_sa_family(c, vm, v);
                        }
                    },
                );
                if e.is_some() || c.err.is_some() {
                    return None;
                }
                sin.sin_family = libc::AF_INET as libc::sa_family_t;
            }
            let bytes = unsafe {
                std::slice::from_raw_parts(
                    &sin as *const _ as *const u8,
                    std::mem::size_of_val(&sin),
                )
            };
            Some((
                bytes.to_vec(),
                std::mem::size_of::<libc::sockaddr_in>() as libc::socklen_t,
            ))
        }
        libc::AF_INET6 => {
            if domain != libc::AF_INET6 {
                c.fail("the specified family (AF_INET6) is not supported on this socket");
                return None;
            }
            let mut sin6: libc::sockaddr_in6 = unsafe { std::mem::zeroed() };
            if fill {
                let mut e = None;
                agg_walk(
                    c,
                    a,
                    &[
                        ("family", false),
                        ("addr", false),
                        ("port", false),
                        ("flowinfo", false),
                        ("scope_id", false),
                    ],
                    |c, key, v| match key {
                        "addr" => match conv_sin6_addr(c, vm, sock, v) {
                            Some(b) => sin6.sin6_addr.s6_addr = b,
                            None => e = Some(()),
                        },
                        "port" => match conv_net_uint16(c, vm, v) {
                            Some(p) => sin6.sin6_port = p,
                            None => e = Some(()),
                        },
                        "flowinfo" => match conv_uint32(c, vm, v) {
                            Some(x) => sin6.sin6_flowinfo = x,
                            None => e = Some(()),
                        },
                        "scope_id" => match conv_uint32(c, vm, v) {
                            Some(x) => sin6.sin6_scope_id = x,
                            None => e = Some(()),
                        },
                        _ => {
                            let _ = conv_sa_family(c, vm, v);
                        }
                    },
                );
                if e.is_some() || c.err.is_some() {
                    return None;
                }
                sin6.sin6_family = libc::AF_INET6 as libc::sa_family_t;
            }
            let bytes = unsafe {
                std::slice::from_raw_parts(
                    &sin6 as *const _ as *const u8,
                    std::mem::size_of_val(&sin6),
                )
            };
            Some((
                bytes.to_vec(),
                std::mem::size_of::<libc::sockaddr_in6>() as libc::socklen_t,
            ))
        }
        libc::AF_UNIX => {
            if domain != libc::AF_UNIX {
                c.fail("the specified family (AF_UNIX) is not supported on this socket");
                return None;
            }
            let mut sun: libc::sockaddr_un = unsafe { std::mem::zeroed() };
            let base = std::mem::offset_of!(libc::sockaddr_un, sun_path);
            let len = if fill {
                let mut e = None;
                let mut path = Vec::new();
                agg_walk(
                    c,
                    a,
                    &[("family", false), ("path", false)],
                    |c, key, v| match key {
                        "path" => match conv_sun_path(c, vm, v) {
                            Some(p) => path = p,
                            None => e = Some(()),
                        },
                        _ => {
                            let _ = conv_sa_family(c, vm, v);
                        }
                    },
                );
                if e.is_some() || c.err.is_some() {
                    return None;
                }
                sun.sun_family = libc::AF_UNIX as libc::sa_family_t;
                // BSD kernels read sun_len
                #[cfg(target_os = "macos")]
                {
                    sun.sun_len = (base + path.len()) as u8;
                }
                for (i, &b) in path.iter().enumerate() {
                    sun.sun_path[i] = b as libc::c_char;
                }
                // abstract paths keep their leading NUL and its length
                base + if path[0] == 0 {
                    1 + path[1..].len()
                } else {
                    path.len()
                }
            } else {
                std::mem::size_of::<libc::sockaddr_un>()
            };
            let bytes = unsafe {
                std::slice::from_raw_parts(
                    &sun as *const _ as *const u8,
                    std::mem::size_of_val(&sun),
                )
            };
            Some((bytes.to_vec(), len as libc::socklen_t))
        }
        _ => {
            c.fail("the only families currently supported are AF_INET, AF_INET6 and AF_UNIX");
            None
        }
    }
}

/// `from_zval_write_control`: append one cmsghdr to `buf` at `off`.
fn conv_control(
    c: &mut Conv,
    vm: &mut Vm,
    sock: &ZObj,
    elem: &Zval,
    buf: &mut Vec<u8>,
    off: &mut usize,
) -> Option<()> {
    let Zval::Arr(a) = &elem.deref() else {
        c.fail("expected an array here");
        return None;
    };
    let mut level = 0;
    let mut ty = 0;
    let mut e = None;
    agg_walk(c, a, &[("level", false), ("type", false)], |c, key, v| {
        let r = conv_int_field(c, vm, v);
        match (key, r) {
            ("level", Some(l)) => level = l,
            ("type", Some(t)) => ty = t,
            _ => e = Some(()),
        }
    });
    if e.is_some() || c.err.is_some() {
        return None;
    }
    let entry = match anc_entry(level, ty) {
        Some(e) => e,
        None => {
            c.fail(format!(
                "cmsghdr with level {level} and type {ty} not supported"
            ));
            return None;
        }
    };
    let data = a.query_str(b"data", Zval::deref);
    // the per-type payload, written at CMSG_DATA
    let payload: Vec<u8> = match entry.data {
        AncData::In6Pktinfo => {
            let Some(data) = data else {
                c.fail("cmsghdr should have a 'data' element here");
                return None;
            };
            let Zval::Arr(da) = &data else {
                // the aggregation below reports it with the "data" path
                return in_key(c, "data", |c| {
                    c.fail("expected an array here");
                    None
                });
            };
            let mut pi: libc::in6_pktinfo = unsafe { std::mem::zeroed() };
            let mut e = None;
            // descriptor_data names the field "data" before the reader runs
            c.keys.push("data".to_string());
            agg_walk(
                c,
                da,
                &[("addr", true), ("ifindex", false)],
                |c, key, v| match key {
                    "addr" => match conv_sin6_addr(c, vm, sock, v) {
                        Some(b) => pi.ipi6_addr.s6_addr = b,
                        None => e = Some(()),
                    },
                    _ => match conv_ifindex(c, vm, v) {
                        Some(i) => pi.ipi6_ifindex = i,
                        None => e = Some(()),
                    },
                },
            );
            c.keys.pop();
            if e.is_some() || c.err.is_some() {
                return None;
            }
            unsafe {
                std::slice::from_raw_parts(&pi as *const _ as *const u8, std::mem::size_of_val(&pi))
            }
            .to_vec()
        }
        AncData::Int => {
            let Some(data) = data else {
                c.fail("cmsghdr should have a 'data' element here");
                return None;
            };
            let v = in_key(c, "data", |c| conv_int_field(c, vm, &data))?;
            v.to_ne_bytes().to_vec()
        }
        AncData::FdArray => {
            let Some(data) = data else {
                c.fail("cmsghdr should have a 'data' element here");
                return None;
            };
            let Zval::Arr(da) = &data else {
                c.fail("expected an array here");
                return None;
            };
            if da.is_empty() {
                c.fail("expected at least one element in this array");
                return None;
            }
            let mut out = Vec::new();
            let mut e = None;
            for (i, v) in da.values().enumerate() {
                if e.is_some() || c.err.is_some() {
                    break;
                }
                c.keys.push("data".to_string());
                c.keys.push(format!("element #{}", i + 1));
                let v = v.deref();
                match fd_of(c, vm, &v) {
                    Some(fd) => out.extend_from_slice(&fd.to_ne_bytes()),
                    None => e = Some(()),
                }
                c.keys.pop();
                c.keys.pop();
            }
            if e.is_some() || c.err.is_some() {
                return None;
            }
            out
        }
        #[cfg(target_os = "linux")]
        AncData::Ucred => {
            let Some(data) = data else {
                c.fail("cmsghdr should have a 'data' element here");
                return None;
            };
            let Zval::Arr(da) = &data else {
                return in_key(c, "data", |c| {
                    c.fail("expected an array here");
                    None
                });
            };
            let mut u: libc::ucred = unsafe { std::mem::zeroed() };
            let mut e = None;
            c.keys.push("data".to_string());
            agg_walk(
                c,
                da,
                &[("pid", true), ("uid", true), ("gid", true)],
                |c, key, v| match conv_int_field(c, vm, v) {
                    Some(n) => match key {
                        "pid" => u.pid = n as libc::pid_t,
                        "uid" => u.uid = n as libc::uid_t,
                        _ => u.gid = n as libc::gid_t,
                    },
                    None => e = Some(()),
                },
            );
            c.keys.pop();
            if e.is_some() || c.err.is_some() {
                return None;
            }
            unsafe {
                std::slice::from_raw_parts(&u as *const _ as *const u8, std::mem::size_of_val(&u))
            }
            .to_vec()
        }
    };
    // note: the "data" key must be visible to errors raised above
    let req = cmsg_space(payload.len());
    if buf.len() < *off + req {
        buf.resize(*off + req, 0);
    }
    let hdr = libc::cmsghdr {
        cmsg_len: cmsg_len(payload.len()) as _,
        cmsg_level: level,
        cmsg_type: ty,
    };
    let data_off = cmsg_len(0);
    let raw = unsafe {
        std::slice::from_raw_parts(&hdr as *const _ as *const u8, std::mem::size_of_val(&hdr))
    };
    buf[*off..*off + raw.len()].copy_from_slice(raw);
    buf[*off + data_off..*off + data_off + payload.len()].copy_from_slice(&payload);
    *off += req;
    Some(())
}

/// `from_zval_write_fd_array_aux`: a Socket's fd or a stream's fd.
fn fd_of(c: &mut Conv, vm: &mut Vm, v: &Zval) -> Option<libc::c_int> {
    if let Zval::Obj(o) = v
        && is_socket(o)
    {
        return match with_sock(o, |st| st.fd) {
            Some(fd) if fd >= 0 => Some(fd),
            _ => {
                c.fail("socket is already closed");
                None
            }
        };
    }
    if let Zval::Resource(r) = v {
        if let ResourceKind::Stream(s) = &*r.kind.borrow()
            && let Some(fd) = stream_raw_fd(s)
        {
            return Some(fd);
        }
        c.fail("resource is not a stream");
        return None;
    }
    let _ = vm;
    c.fail("expected a Socket object or a stream resource");
    None
}

/// The OS fd behind a stream, for SCM_RIGHTS.
fn stream_raw_fd(s: &crate::resource::Stream) -> Option<libc::c_int> {
    use std::os::unix::io::AsRawFd;
    match &s.data {
        StreamData::File(f) => Some(f.as_raw_fd()),
        StreamData::Duplex(f) => Some(f.as_raw_fd()),
        StreamData::Stdin => Some(0),
        StreamData::Stdout => Some(1),
        StreamData::Stderr => Some(2),
        StreamData::Net(n) => Some(n.raw_fd()),
        StreamData::Popen { file, .. } => Some(file.as_raw_fd()),
        _ => None,
    }
}

/// `from_zval_write_msghdr_send`: build the `msghdr` the C would.
fn build_send(c: &mut Conv, vm: &mut Vm, sock: &ZObj, domain: i32, msg: &ZArray) -> Option<Msg> {
    let mut out = Msg::default();
    let mut e = None;
    agg_walk(
        c,
        msg,
        &[("name", false), ("iov", false), ("control", false)],
        |c, key, v| {
            if e.is_some() {
                return;
            }
            match key {
                "name" => match conv_sockaddr(c, vm, sock, domain, v, true) {
                    Some((b, l)) => {
                        out.name = Some(b);
                        out.namelen = l;
                    }
                    None => e = Some(()),
                },
                "iov" => match &v.deref() {
                    Zval::Arr(a) => {
                        for v in a.values() {
                            let Some(s) = vm.to_zstr(&v.deref()) else {
                                e = Some(());
                                return;
                            };
                            out.iov.push(s.as_bytes().to_vec());
                        }
                    }
                    _ => {
                        c.fail("expected an array here");
                        e = Some(());
                    }
                },
                _ => match &v.deref() {
                    Zval::Arr(a) => {
                        let mut buf = Vec::new();
                        let mut off = 0usize;
                        for (i, el) in a.values().enumerate() {
                            if e.is_some() || c.err.is_some() {
                                break;
                            }
                            // from_zval_write_control_array numbers from 0
                            c.keys.push(format!("element #{i}"));
                            let el = el.clone();
                            if conv_control(c, vm, sock, &el, &mut buf, &mut off).is_none() {
                                e = Some(());
                            }
                            c.keys.pop();
                        }
                        out.control = Some((buf, off));
                    }
                    _ => {
                        c.fail("expected an array here");
                        e = Some(());
                    }
                },
            }
        },
    );
    if e.is_some() || c.err.is_some() {
        return None;
    }
    Some(out)
}

/// The native parts of a `struct msghdr` (both directions).
#[derive(Default)]
struct Msg {
    name: Option<Vec<u8>>,
    namelen: libc::socklen_t,
    iov: Vec<Vec<u8>>,
    /// the control buffer and the used length
    control: Option<(Vec<u8>, usize)>,
}

fn socket_sendmsg(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = sock_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let flags = match conv_flags(vm, args, 2) {
        Some(f) => f,
        None => return Zval::Null,
    };
    let Zval::Arr(msg) = arg(args, 1).deref() else {
        vm.arg_type_error(2, "must be of type array");
        return Zval::Null;
    };
    let domain = with_sock(&o, |st| st.domain).unwrap_or(0);
    let mut c = Conv::new();
    let Some(m) = build_send(&mut c, vm, &o, domain, &msg) else {
        c.dispose(vm);
        return Zval::Bool(false);
    };
    let fd = with_sock(&o, |st| st.fd).unwrap_or(-1);
    // keep the buffers alive for the duration of the call
    let mut iov: Vec<libc::iovec> = m
        .iov
        .iter()
        .map(|b| libc::iovec {
            iov_base: b.as_ptr() as *mut libc::c_void,
            iov_len: b.len(),
        })
        .collect();
    let mut name = m.name.unwrap_or_default();
    let (mut ctrl, ctrllen) = m.control.unwrap_or_default();
    let hdr = libc::msghdr {
        msg_name: if name.is_empty() {
            std::ptr::null_mut()
        } else {
            name.as_mut_ptr() as *mut libc::c_void
        },
        msg_namelen: m.namelen,
        msg_iov: iov.as_mut_ptr(),
        msg_iovlen: iov.len() as _,
        msg_control: if ctrl.is_empty() {
            std::ptr::null_mut()
        } else {
            ctrl.as_mut_ptr() as *mut libc::c_void
        },
        msg_controllen: ctrllen as _,
        msg_flags: 0,
    };
    let r = unsafe { libc::sendmsg(fd, &hdr, flags) };
    if r != -1 {
        return Zval::Long(r as i64);
    }
    let e = errno();
    with_sock(&o, |st| socket_error(vm, st, "Error in sendmsg", e));
    Zval::Bool(false)
}

fn conv_flags(vm: &mut Vm, args: &CallArgs, i: usize) -> Option<libc::c_int> {
    if !has_arg(args, i) {
        return Some(0);
    }
    let v = vm.to_long_cast(&arg(args, i));
    if v < i32::MIN as i64 || v > i32::MAX as i64 {
        vm.arg_value_error(i + 1, "must be between -2147483648 and 2147483647");
        return None;
    }
    Some(v as libc::c_int)
}

fn socket_recvmsg(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = sock_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let flags = match conv_flags(vm, args, 2) {
        Some(f) => f,
        None => return Zval::Null,
    };
    let Zval::Arr(msg) = arg(args, 1).deref() else {
        vm.arg_type_error(2, "must be of type array");
        return Zval::Null;
    };
    let domain = with_sock(&o, |st| st.domain).unwrap_or(0);
    let mut c = Conv::new();
    // from_zval_write_msghdr_recv: name, buffer_size, then the required
    // controllen; the iov defaults to one DEFAULT_BUFF_SIZE buffer
    let mut name = None;
    let mut namelen = 0;
    let mut buffer_size = 0usize;
    let mut controllen = 0usize;
    let mut e = None;
    agg_walk(
        &mut c,
        &msg,
        &[
            ("name", false),
            ("buffer_size", false),
            ("controllen", true),
        ],
        |c, key, v| {
            if e.is_some() {
                return;
            }
            match key {
                // recvmsg clears fill_sockaddr: only the family is read
                "name" => match conv_sockaddr(c, vm, &o, domain, v, false) {
                    Some((b, l)) => {
                        name = Some(b);
                        namelen = l;
                    }
                    None => e = Some(()),
                },
                "buffer_size" => match conv_int(c, vm, v) {
                    Some(l) if !(0..=104857600).contains(&l) => {
                        c.fail(format!(
                            "the buffer size must be between 1 and 104857600; given {l}"
                        ));
                        e = Some(());
                    }
                    Some(l) => buffer_size = l as usize,
                    None => e = Some(()),
                },
                _ => match conv_uint32(c, vm, v) {
                    Some(0) => {
                        c.fail("controllen cannot be 0");
                        e = Some(());
                    }
                    Some(l) => controllen = l as usize,
                    None => e = Some(()),
                },
            }
        },
    );
    if e.is_some() || c.err.is_some() {
        c.dispose(vm);
        return Zval::Bool(false);
    }
    if buffer_size == 0 {
        buffer_size = 8192; // DEFAULT_BUFF_SIZE
    }
    let mut buf = vec![0u8; buffer_size];
    let mut iov = [libc::iovec {
        iov_base: buf.as_mut_ptr() as *mut libc::c_void,
        iov_len: buffer_size,
    }];
    let mut name = name.unwrap_or_default();
    let mut ctrl = vec![0u8; controllen];
    let mut hdr = libc::msghdr {
        msg_name: if name.is_empty() {
            std::ptr::null_mut()
        } else {
            name.as_mut_ptr() as *mut libc::c_void
        },
        msg_namelen: namelen,
        msg_iov: iov.as_mut_ptr(),
        msg_iovlen: 1,
        msg_control: ctrl.as_mut_ptr() as *mut libc::c_void,
        msg_controllen: controllen as _,
        msg_flags: 0,
    };
    let fd = with_sock(&o, |st| st.fd).unwrap_or(-1);
    let r = unsafe { libc::recvmsg(fd, &mut hdr, flags) };
    if r == -1 {
        let e = errno();
        let fname = vm.current_function_name();
        vm.ext.sockets_last_error = e;
        vm.warn(format!(
            "{fname}(): Error in recvmsg [{e}]: {}",
            strerror(e)
        ));
        return Zval::Bool(false);
    }
    let n = r as usize;
    let mut out = ZArray::new();
    out.set(Key::from("name"), read_name(vm, &hdr));
    out.set(Key::from("control"), read_control(vm, &hdr));
    let mut iovs = ZArray::new();
    let mut left = n;
    for (i, _) in buf.iter().enumerate().take(1) {
        let _ = i;
        if left == 0 {
            break;
        }
        let take = buffer_size.min(left);
        iovs.push(Zval::Str(ZStr::new(buf[..take].to_vec())));
        left -= take;
    }
    out.set(Key::from("iov"), Zval::arr(iovs));
    out.set(Key::from("flags"), Zval::Long(hdr.msg_flags as i64));
    if let Some(Zval::Ref(r)) = args.get(1).as_deref() {
        r.set(Zval::arr(out));
    }
    Zval::Long(n as i64)
}

/// Read a `sockaddr` header out of a raw buffer.
fn sa_as_sockaddr_bytes(p: *const u8) -> *const libc::sockaddr {
    p as *const libc::sockaddr
}

/// `to_zval_read_name`.
fn read_name(vm: &mut Vm, hdr: &libc::msghdr) -> Zval {
    let _ = vm;
    if hdr.msg_name.is_null() || hdr.msg_namelen == 0 {
        return Zval::Null;
    }
    let base = hdr.msg_name as *const u8;
    // a BSD sockaddr starts with sa_len, so read the family through the struct
    let fam = unsafe { (*sa_as_sockaddr_bytes(base)).sa_family } as i32;
    match fam {
        libc::AF_INET => {
            let sin = unsafe { &*(base as *const libc::sockaddr_in) };
            let mut a = ZArray::new();
            a.set(Key::from("family"), Zval::Long(fam as i64));
            a.set(
                Key::from("addr"),
                Zval::Str(ZStr::from(
                    ntop(libc::AF_INET, &sin.sin_addr.s_addr.to_ne_bytes()).as_str(),
                )),
            );
            a.set(
                Key::from("port"),
                Zval::Long(u16::from_be(sin.sin_port) as i64),
            );
            Zval::arr(a)
        }
        libc::AF_INET6 => {
            let sin6 = unsafe { &*(base as *const libc::sockaddr_in6) };
            let mut a = ZArray::new();
            a.set(Key::from("family"), Zval::Long(fam as i64));
            a.set(
                Key::from("addr"),
                Zval::Str(ZStr::from(
                    ntop(libc::AF_INET6, &sin6.sin6_addr.s6_addr).as_str(),
                )),
            );
            a.set(
                Key::from("port"),
                Zval::Long(u16::from_be(sin6.sin6_port) as i64),
            );
            a.set(Key::from("flowinfo"), Zval::Long(sin6.sin6_flowinfo as i64));
            a.set(Key::from("scope_id"), Zval::Long(sin6.sin6_scope_id as i64));
            Zval::arr(a)
        }
        libc::AF_UNIX => {
            let sun = unsafe { &*(base as *const libc::sockaddr_un) };
            let mut a = ZArray::new();
            a.set(Key::from("family"), Zval::Long(fam as i64));
            a.set(Key::from("path"), Zval::Str(ZStr::new(un_path(sun))));
            Zval::arr(a)
        }
        _ => Zval::Null,
    }
}

/// `to_zval_read_control_array`.
#[allow(
    clippy::unnecessary_cast,
    reason = "The native control length fields have different widths on Darwin and Linux"
)]
fn read_control(vm: &mut Vm, hdr: &libc::msghdr) -> Zval {
    let mut out = ZArray::new();
    if hdr.msg_control.is_null() || hdr.msg_controllen == 0 {
        return Zval::arr(out);
    }
    let base = hdr.msg_control as *const u8;
    let end = hdr.msg_controllen as usize;
    let mut off = 0usize;
    loop {
        if off + std::mem::size_of::<libc::cmsghdr>() > end {
            break;
        }
        let cm = unsafe { &*(base.add(off) as *const libc::cmsghdr) };
        let clen = cm.cmsg_len as usize;
        if clen < std::mem::size_of::<libc::cmsghdr>() {
            break;
        }
        let mut e = ZArray::new();
        e.set(Key::from("level"), Zval::Long(cm.cmsg_level as i64));
        e.set(Key::from("type"), Zval::Long(cm.cmsg_type as i64));
        let data = unsafe { base.add(off + cmsg_len(0)) };
        let data_len = clen - cmsg_len(0);
        e.set(
            Key::from("data"),
            match anc_entry(cm.cmsg_level, cm.cmsg_type) {
                Some(AncEntry {
                    data: AncData::In6Pktinfo,
                    ..
                }) if data_len >= std::mem::size_of::<libc::in6_pktinfo>() => {
                    let pi = unsafe { &*(data as *const libc::in6_pktinfo) };
                    let mut a = ZArray::new();
                    a.set(
                        Key::from("addr"),
                        Zval::Str(ZStr::from(
                            ntop(libc::AF_INET6, &pi.ipi6_addr.s6_addr).as_str(),
                        )),
                    );
                    a.set(Key::from("ifindex"), Zval::Long(pi.ipi6_ifindex as i64));
                    Zval::arr(a)
                }
                Some(AncEntry {
                    data: AncData::Int, ..
                }) if data_len >= 4 => {
                    let v = unsafe { *(data as *const libc::c_int) };
                    Zval::Long(v as i64)
                }
                Some(AncEntry {
                    data: AncData::FdArray,
                    ..
                }) => Zval::arr(read_fds(vm, data, data_len)),
                #[cfg(target_os = "linux")]
                Some(AncEntry {
                    data: AncData::Ucred,
                    ..
                }) if data_len >= std::mem::size_of::<libc::ucred>() => {
                    let u = unsafe { &*(data as *const libc::ucred) };
                    let mut a = ZArray::new();
                    a.set(Key::from("pid"), Zval::Long(u.pid as i64));
                    a.set(Key::from("uid"), Zval::Long(u.uid as i64));
                    a.set(Key::from("gid"), Zval::Long(u.gid as i64));
                    Zval::arr(a)
                }
                _ => Zval::Null,
            },
        );
        out.push(Zval::arr(e));
        let step = cmsg_space(data_len);
        if step == 0 {
            break;
        }
        off += step;
    }
    Zval::arr(out)
}

/// `to_zval_read_fd_array`: sockets become `Socket`s, everything else a
/// stream resource.
fn read_fds(vm: &mut Vm, data: *const u8, len: usize) -> ZArray {
    let mut out = ZArray::new();
    let n = len / std::mem::size_of::<libc::c_int>();
    for i in 0..n {
        let fd = unsafe { *(data as *const libc::c_int).add(i) };
        let mut st: libc::stat = unsafe { std::mem::zeroed() };
        if unsafe { libc::fstat(fd, &mut st) } == -1 {
            break;
        }
        if st.st_mode & libc::S_IFMT == libc::S_IFSOCK {
            let mut domain = libc::PF_UNSPEC;
            unsafe {
                let mut sa: libc::sockaddr_storage = std::mem::zeroed();
                let mut salen = std::mem::size_of::<libc::sockaddr_storage>() as libc::socklen_t;
                if libc::getsockname(fd, &mut sa as *mut _ as *mut libc::sockaddr, &mut salen) == 0
                {
                    domain = (*sa_as_sockaddr(&sa)).sa_family as i32;
                }
            }
            let blocking = unsafe { libc::fcntl(fd, libc::F_GETFL) } & libc::O_NONBLOCK == 0;
            let s = new_socket(vm, fd, domain);
            if let Zval::Obj(o) = &s {
                with_sock(o, |st| st.blocking = blocking);
            }
            out.push(s);
        } else {
            use std::os::unix::io::FromRawFd;
            let f = unsafe { std::fs::File::from_raw_fd(fd) };
            let r = make_resource(
                vm,
                ResourceKind::Stream(crate::resource::Stream {
                    data: StreamData::File(f),
                    path: ZStr::new(Vec::new()),
                    mode: ZStr::from("rw"),
                    readable: true,
                    writable: true,
                    eof: false,
                    position: 0,
                    stream_type: "STDIO",
                    wrapper_type: None,
                    wrapper_data: None,
                    rbuf: Vec::new(),
                    readbuflen: 0,
                    dechunk: None,
                    readpos: 0,
                    writepos: 0,
                    pending_read: None,
                    buffered: false,
                    context: None,
                    persistent: false,
                    read_filters: Vec::new(),
                    write_filters: Vec::new(),
                    chunk_size: crate::resource::CHUNK_SIZE,
                    temporary_path: None,
                }),
            );
            out.push(r);
        }
    }
    out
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
fn set_ref(args: &CallArgs, i: usize, v: Zval) {
    if let Some(Zval::Ref(r)) = args.get(i).as_deref() {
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

pub static FUNCS: &[crate::builtins::signatures::Function] = &[
    php_function!("sockets", socket_select(
        php_param!(&read: (null|array)),
        php_param!(&write: (null|array)),
        php_param!(&except: (null|array)),
        php_param!(seconds: (null|int)),
        php_param!(microseconds: int = php_default!(0))
    ) -> (false|int)),
    php_function!("sockets", socket_create_listen(
        php_param!(port: int),
        php_param!(backlog: int = php_constant_default!(SOMAXCONN))
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Socket"))] }]),
    php_function!("sockets", socket_accept(
        php_param!(socket: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Socket"))] }])
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Socket"))] }]),
    php_function!("sockets", socket_set_nonblock(
        php_param!(socket: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Socket"))] }])
    ) -> bool),
    php_function!("sockets", socket_set_block(
        php_param!(socket: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Socket"))] }])
    ) -> bool),
    php_function!("sockets", socket_listen(
        php_param!(socket: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Socket"))] }]),
        php_param!(backlog: int = php_default!(0))
    ) -> bool),
    php_function!("sockets", socket_close(
        php_param!(socket: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Socket"))] }])
    ) -> void),
    php_function!("sockets", socket_write(
        php_param!(socket: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Socket"))] }]),
        php_param!(data: string),
        php_param!(length: (null|int) = php_default!(null))
    ) -> (false|int)),
    php_function!("sockets", socket_read(
        php_param!(socket: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Socket"))] }]),
        php_param!(length: int),
        php_param!(mode: int = php_constant_default!(PHP_BINARY_READ))
    ) -> (false|string)),
    php_function!("sockets", socket_getsockname(
        php_param!(socket: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Socket"))] }]),
        php_param!(&address: none),
        php_param!(&port: none = php_default!(null))
    ) -> bool),
    php_function!("sockets", socket_getpeername(
        php_param!(socket: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Socket"))] }]),
        php_param!(&address: none),
        php_param!(&port: none = php_default!(null))
    ) -> bool),
    php_function!("sockets", socket_create(
        php_param!(domain: int),
        php_param!("type": int),
        php_param!(protocol: int)
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Socket"))] }]),
    php_function!("sockets", socket_connect(
        php_param!(socket: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Socket"))] }]),
        php_param!(address: string),
        php_param!(port: (null|int) = php_default!(null))
    ) -> bool),
    php_function!("sockets", socket_strerror(php_param!(error_code: int)) -> string),
    php_function!("sockets", socket_bind(
        php_param!(socket: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Socket"))] }]),
        php_param!(address: string),
        php_param!(port: int = php_default!(0))
    ) -> bool),
    php_function!("sockets", socket_recv(
        php_param!(socket: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Socket"))] }]),
        php_param!(&data: none),
        php_param!(length: int),
        php_param!(flags: int)
    ) -> (false|int)),
    php_function!("sockets", socket_send(
        php_param!(socket: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Socket"))] }]),
        php_param!(data: string),
        php_param!(length: int),
        php_param!(flags: int)
    ) -> (false|int)),
    php_function!("sockets", socket_recvfrom(
        php_param!(socket: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Socket"))] }]),
        php_param!(&data: none),
        php_param!(length: int),
        php_param!(flags: int),
        php_param!(&address: none),
        php_param!(&port: none = php_default!(null))
    ) -> (false|int)),
    php_function!("sockets", socket_sendto(
        php_param!(socket: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Socket"))] }]),
        php_param!(data: string),
        php_param!(length: int),
        php_param!(flags: int),
        php_param!(address: string),
        php_param!(port: (null|int) = php_default!(null))
    ) -> (false|int)),
    php_function!("sockets", socket_get_option(
        php_param!(socket: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Socket"))] }]),
        php_param!(level: int),
        php_param!(option: int)
    ) -> (false|int|array)),
    php_function!("sockets", "socket_getopt" => socket_get_option(
        php_param!(socket: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Socket"))] }]),
        php_param!(level: int),
        php_param!(option: int)
    ) -> (false|int|array)),
    php_function!("sockets", socket_set_option(
        php_param!(socket: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Socket"))] }]),
        php_param!(level: int),
        php_param!(option: int),
        php_param!(value: none)
    ) -> bool),
    php_function!("sockets", "socket_setopt" => socket_set_option(
        php_param!(socket: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Socket"))] }]),
        php_param!(level: int),
        php_param!(option: int),
        php_param!(value: none)
    ) -> bool),
    php_function!("sockets", socket_create_pair(
        php_param!(domain: int),
        php_param!("type": int),
        php_param!(protocol: int),
        php_param!(&pair: none)
    ) -> bool),
    php_function!("sockets", socket_shutdown(
        php_param!(socket: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Socket"))] }]),
        php_param!(mode: int = php_default!(2))
    ) -> bool),
    php_function!("sockets", socket_atmark(
        php_param!(socket: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Socket"))] }])
    ) -> bool),
    php_function!("sockets", socket_last_error(
        php_param!(socket: [crate::types::TypeDecl { mask: 1, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Socket"))] }] = php_default!(null))
    ) -> int),
    php_function!("sockets", socket_clear_error(
        php_param!(socket: [crate::types::TypeDecl { mask: 1, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Socket"))] }] = php_default!(null))
    ) -> void),
    php_function!("sockets", socket_import_stream(
        php_param!(stream: none)
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Socket"))] }]),
    php_function!("sockets", socket_export_stream(
        php_param!(socket: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Socket"))] }])
    ) -> none),
    php_function!("sockets", socket_sendmsg(
        php_param!(socket: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Socket"))] }]),
        php_param!(message: array),
        php_param!(flags: int = php_default!(0))
    ) -> (false|int)),
    php_function!("sockets", socket_recvmsg(
        php_param!(socket: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Socket"))] }]),
        php_param!(&message: array),
        php_param!(flags: int = php_default!(0))
    ) -> (false|int)),
    php_function!("sockets", socket_cmsg_space(
        php_param!(level: int),
        php_param!("type": int),
        php_param!(num: int = php_default!(0))
    ) -> (null|int)),
    php_function!("sockets", socket_addrinfo_lookup(
        php_param!(host: string),
        php_param!(service: (null|string) = php_default!(null)),
        php_param!(hints: array = ("[]", crate::constexpr::CExpr::Lit(crate::builtins::signatures::empty_array_default())))
    ) -> (false|array)),
    php_function!("sockets", socket_addrinfo_connect(
        php_param!(address: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"AddressInfo"))] }])
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Socket"))] }]),
    php_function!("sockets", socket_addrinfo_bind(
        php_param!(address: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"AddressInfo"))] }])
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Socket"))] }]),
    php_function!("sockets", socket_addrinfo_explain(
        php_param!(address: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"AddressInfo"))] }])
    ) -> array),
];

// Owns native handles/scalars only; no collectable PHP references.
crate::native_leaf!(
    AddrState,
    AddrState {
        family: _,
        socktype: _,
        protocol: _,
        flags: _,
        canonname: _,
        addr: _
    }
);

impl crate::object::NativeData for SockState {
    fn trace(&self, visit: &mut dyn FnMut(&crate::zval::Zval)) {
        if let Some(v) = &self.zstream {
            visit(v);
        }
    }
}
