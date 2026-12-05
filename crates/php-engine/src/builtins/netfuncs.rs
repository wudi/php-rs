//! The "other network request functions": DNS/host lookups (ext/standard/dns.c),
//! the inet/ip conversions (ext/standard/basic_functions.c), setcookie
//! (ext/standard/head.c) and the user stream-wrapper registry
//! (main/streams/userspace.c).
//!
//! DNS uses the system resolver: `dns_search` on macOS and `res_search` on
//! Linux. Both paths share the wire-format parser.

use crate::args::Arguments as CallArgs;
use crate::array::ArrayHandle;
use std::ffi::{CStr, CString};

use super::{arg, has_arg};
use crate::array::{Key, ZArray};
use crate::resource::{stream_of, stream_of_arg};
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

unsafe extern "C" {
    fn inet_pton(af: libc::c_int, src: *const libc::c_char, dst: *mut libc::c_void) -> libc::c_int;
    fn inet_ntop(
        af: libc::c_int,
        src: *const libc::c_void,
        dst: *mut libc::c_char,
        size: libc::socklen_t,
    ) -> *const libc::c_char;
    fn gethostbyname(name: *const libc::c_char) -> *mut libc::hostent;
    fn getnameinfo(
        sa: *const libc::sockaddr,
        salen: libc::socklen_t,
        host: *mut libc::c_char,
        hostlen: libc::socklen_t,
        serv: *mut libc::c_char,
        servlen: libc::socklen_t,
        flags: libc::c_int,
    ) -> libc::c_int;
    fn getservbyname(name: *const libc::c_char, proto: *const libc::c_char) -> *mut libc::servent;
    fn getservbyport(port: libc::c_int, proto: *const libc::c_char) -> *mut libc::servent;
    fn getprotobyname(name: *const libc::c_char) -> *mut libc::protoent;
    fn getprotobynumber(proto: libc::c_int) -> *mut libc::protoent;
    /// macOS's `h_errno` global (netdb.h:101)
    #[cfg(target_os = "macos")]
    static h_errno: libc::c_int;

    // The DNS client API dns.c uses when HAVE_DNS_SEARCH is set (macOS):
    // dns_open/dns_search/dns_free from libresolv.
    #[cfg(target_os = "macos")]
    fn dns_open(name: *const libc::c_char) -> *const libc::c_void;
    #[cfg(target_os = "macos")]
    fn dns_free(handle: *const libc::c_void);
    #[cfg(target_os = "macos")]
    fn dns_search(
        handle: *const libc::c_void,
        name: *const libc::c_char,
        class: u32,
        ty: u32,
        buf: *mut libc::c_char,
        len: u32,
        from: *mut libc::sockaddr,
        fromlen: *mut u32,
    ) -> i32;
    #[cfg(target_os = "linux")]
    fn __h_errno_location() -> *mut libc::c_int;
    #[cfg(target_os = "linux")]
    fn res_search(
        name: *const libc::c_char,
        class: libc::c_int,
        ty: libc::c_int,
        buf: *mut u8,
        len: libc::c_int,
    ) -> libc::c_int;
    #[cfg_attr(target_os = "macos", link_name = "res_9_dn_expand")]
    fn dn_expand(
        msg: *const u8,
        eom: *const u8,
        comp_dn: *const u8,
        exp_dn: *mut libc::c_char,
        length: libc::c_int,
    ) -> libc::c_int;
}

pub(super) fn resolver_error() -> libc::c_int {
    #[cfg(target_os = "macos")]
    unsafe {
        h_errno
    }
    #[cfg(target_os = "linux")]
    unsafe {
        *__h_errno_location()
    }
}

// h_errno values (netdb.h)
const HOST_NOT_FOUND: libc::c_int = 1;
const TRY_AGAIN: libc::c_int = 2;
const NO_RECOVERY: libc::c_int = 3;
const NO_DATA: libc::c_int = 4;

const MAXFQDNLEN: usize = 255;
const MAXHOSTNAMELEN: usize = 1024;
/// `ns_c_in`
const C_IN: libc::c_int = 1;
const T_A: libc::c_int = 1;
const T_NS: libc::c_int = 2;
const T_CNAME: libc::c_int = 5;
const T_SOA: libc::c_int = 6;
const T_PTR: libc::c_int = 12;
const T_HINFO: libc::c_int = 13;
const T_MX: libc::c_int = 15;
const T_TXT: libc::c_int = 16;
const T_AAAA: libc::c_int = 28;
const T_SRV: libc::c_int = 33;
const T_NAPTR: libc::c_int = 35;
const T_A6: libc::c_int = 38;
const T_ANY: libc::c_int = 255;
const T_CAA: libc::c_int = 257;
const HFIXEDSZ: usize = 12;
const QFIXEDSZ: usize = 4;

/// `PHP_DNS_*` (ext/standard/php_dns.h)
const DNS_A: i64 = 0x0000_0001;
const DNS_NS: i64 = 0x0000_0002;
const DNS_CNAME: i64 = 0x0000_0010;
const DNS_SOA: i64 = 0x0000_0020;
const DNS_PTR: i64 = 0x0000_0800;
const DNS_HINFO: i64 = 0x0000_1000;
const DNS_CAA: i64 = 0x0000_2000;
const DNS_MX: i64 = 0x0000_4000;
const DNS_TXT: i64 = 0x0000_8000;
const DNS_A6: i64 = 0x0100_0000;
const DNS_SRV: i64 = 0x0200_0000;
const DNS_NAPTR: i64 = 0x0400_0000;
const DNS_AAAA: i64 = 0x0800_0000;
const DNS_ANY: i64 = 0x1000_0000;
const DNS_ALL: i64 = DNS_A
    | DNS_NS
    | DNS_CNAME
    | DNS_SOA
    | DNS_PTR
    | DNS_HINFO
    | DNS_CAA
    | DNS_MX
    | DNS_TXT
    | DNS_A6
    | DNS_SRV
    | DNS_NAPTR
    | DNS_AAAA;
const DNS_NUM_TYPES: i64 = 13;
/// `type_param & mask` and the matching query type, indexed by loop step.
const DNS_TYPE_MASK: [i64; 13] = [
    DNS_A, DNS_NS, DNS_CNAME, DNS_SOA, DNS_PTR, DNS_HINFO, DNS_MX, DNS_TXT, DNS_AAAA, DNS_SRV,
    DNS_NAPTR, DNS_A6, DNS_CAA,
];
const DNS_TYPE_CODE: [libc::c_int; 13] = [
    T_A, T_NS, T_CNAME, T_SOA, T_PTR, T_HINFO, T_MX, T_TXT, T_AAAA, T_SRV, T_NAPTR, T_A6, T_CAA,
];

/// `Z_PARAM_PATH`: null bytes are rejected before the function runs.
fn path_arg(vm: &mut Vm, args: &CallArgs, i: usize) -> Option<Vec<u8>> {
    let v = arg(args, i);
    let b = match &v {
        Zval::Str(s) => s.to_vec(),
        other => vm.to_zstr(other)?.as_bytes().to_vec(),
    };
    if b.contains(&0) {
        vm.arg_value_error(i + 1, "must not contain any null bytes");
        return None;
    }
    Some(b)
}

fn cstr(b: &[u8]) -> CString {
    CString::new(b).unwrap_or_default()
}

fn ntop(family: libc::c_int, addr: &[u8]) -> Option<String> {
    let mut buf = [0u8; 46];
    let r = unsafe {
        inet_ntop(
            family,
            addr.as_ptr().cast(),
            buf.as_mut_ptr().cast(),
            buf.len() as libc::socklen_t,
        )
    };
    if r.is_null() {
        return None;
    }
    Some(
        unsafe { CStr::from_ptr(buf.as_ptr().cast()) }
            .to_string_lossy()
            .into_owned(),
    )
}

fn pton(family: libc::c_int, s: &[u8]) -> Option<Vec<u8>> {
    let mut buf = [0u8; 16];
    let n = unsafe { inet_pton(family, cstr(s).as_ptr(), buf.as_mut_ptr().cast()) };
    (n == 1).then(|| buf[..if family == libc::AF_INET { 4 } else { 16 }].to_vec())
}

// ---------------------------------------------------------------------------
// syslog (ext/standard/syslog.c, main/php_syslog.c)
// ---------------------------------------------------------------------------

fn openlog(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(ident) = path_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let option = crate::vm::ops::to_long(&arg(args, 1)) as libc::c_int;
    let facility = crate::vm::ops::to_long(&arg(args, 2)) as libc::c_int;
    php_openlog(vm, &ident, option, facility);
    Zval::Bool(true)
}

/// `php_openlog`: libc keeps the ident pointer, so the C string lives on the
/// VM (`BG(syslog_device)`).
fn php_openlog(vm: &mut Vm, ident: &[u8], option: libc::c_int, facility: libc::c_int) {
    vm.ext.syslog_device = Some(cstr(ident));
    let ptr = vm
        .ext
        .syslog_device
        .as_ref()
        .map_or(std::ptr::null(), |c| c.as_ptr());
    unsafe { libc::openlog(ptr, option, facility) };
    vm.ext.have_called_openlog = true;
}

fn closelog(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    unsafe { libc::closelog() };
    vm.ext.have_called_openlog = false;
    vm.ext.syslog_device = None;
    Zval::Bool(true)
}

fn syslog_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let priority = crate::vm::ops::to_long(&arg(args, 0)) as libc::c_int;
    let message = vm.zval_to_bytes_silent(&arg(args, 1));
    // the reference's default ident is its binary name; ours differs, so open
    // it explicitly the way glibc would for `php`
    if !vm.ext.have_called_openlog {
        php_openlog(vm, b"php", 0, libc::LOG_USER);
    }
    // php_syslog_str with the default syslog.filter=no-ctrl
    if ini_get_str(vm, "syslog.filter") == "raw" {
        // the C format string is "%s": the message ends at its first NUL
        let end = message
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(message.len());
        let m = cstr(&message[..end]);
        unsafe { libc::syslog(priority, c"%s".as_ptr(), m.as_ptr()) };
        return Zval::Bool(true);
    }
    let ascii = ini_get_str(vm, "syslog.filter") == "ascii";
    let mut sbuf: Vec<u8> = Vec::new();
    let flush = |sbuf: &[u8]| {
        let m = cstr(sbuf);
        unsafe {
            libc::syslog(
                priority,
                c"%.*s".as_ptr(),
                sbuf.len() as libc::c_int,
                m.as_ptr(),
            )
        };
    };
    for &c in &message {
        if (0x20..=0x7e).contains(&c) || (c >= 0x80 && !ascii) {
            sbuf.push(c);
        } else if c == b'\n' {
            flush(&sbuf);
            sbuf.clear();
        } else if c < 0x20 && ini_get_str(vm, "syslog.filter") == "all" {
            sbuf.push(c);
        } else {
            const XDIGITS: &[u8; 16] = b"0123456789abcdef";
            sbuf.extend_from_slice(b"\\x");
            sbuf.push(XDIGITS[(c >> 4) as usize]);
            sbuf.push(XDIGITS[(c & 0xf) as usize]);
        }
    }
    flush(&sbuf);
    Zval::Bool(true)
}

/// `php_mail_log_to_syslog`: LOG_NOTICE through the same filter as syslog().
pub(crate) fn syslog_log_notice(vm: &mut Vm, msg: &str) {
    let mut a = CallArgs::from([Zval::Long(libc::LOG_NOTICE as i64), Zval::from(msg)]);
    let _ = syslog_fn(vm, &mut a);
}

/// An ini entry's string value, falling back to the registered default.
fn ini_get_str(vm: &Vm, name: &str) -> String {
    match vm.ini.get(name.as_bytes()) {
        Some(v) => String::from_utf8_lossy(v.as_bytes()).into_owned(),
        None => super::errfuncs::ini_default(name.as_bytes())
            .unwrap_or("")
            .to_string(),
    }
}

// ---------------------------------------------------------------------------
// net_get_interfaces (ext/standard/net.c)
// ---------------------------------------------------------------------------

/// `php_inet_ntop`: AF_INET/AF_INET6 via inet_ntop, else getnameinfo without
/// the scope-id suffix.
unsafe fn sockaddr_ntop(sa: *const libc::sockaddr) -> Option<String> {
    unsafe {
        if sa.is_null() {
            return None;
        }
        let family = (*sa).sa_family as libc::c_int;
        let addr: &[u8] = match family {
            libc::AF_INET => {
                let sin = sa.cast::<libc::sockaddr_in>();
                std::slice::from_raw_parts(std::ptr::addr_of!((*sin).sin_addr).cast(), 4)
            }
            libc::AF_INET6 => {
                let sin6 = sa.cast::<libc::sockaddr_in6>();
                &(*sin6).sin6_addr.s6_addr
            }
            _ => &[],
        };
        if !addr.is_empty()
            && let Some(s) = ntop(family, addr)
        {
            return Some(s);
        }
        if !matches!(family, libc::AF_INET | libc::AF_INET6) {
            return None;
        }
        let len = if family == libc::AF_INET6 {
            std::mem::size_of::<libc::sockaddr_in6>()
        } else {
            std::mem::size_of::<libc::sockaddr_in>()
        } as libc::socklen_t;
        let mut buf = [0 as libc::c_char; 1025]; // NI_MAXHOST
        if libc::getnameinfo(
            sa,
            len,
            buf.as_mut_ptr(),
            buf.len() as libc::socklen_t,
            std::ptr::null_mut(),
            0,
            libc::NI_NUMERICHOST,
        ) != 0
        {
            return None;
        }
        let mut s = CStr::from_ptr(buf.as_ptr()).to_string_lossy().into_owned();
        if let Some(i) = s.find('%') {
            s.truncate(i);
        }
        Some(s)
    }
}

/// `iface_append_unicast`.
unsafe fn iface_append_unicast(
    unicast: &mut ZArray,
    flags: i64,
    addr: *const libc::sockaddr,
    netmask: *const libc::sockaddr,
    broadcast: *const libc::sockaddr,
    ptp: *const libc::sockaddr,
) {
    unsafe {
        let mut u = ZArray::new();
        u.set(Key::from("flags"), Zval::Long(flags));
        if !addr.is_null() {
            u.set(Key::from("family"), Zval::Long((*addr).sa_family as i64));
            if let Some(h) = sockaddr_ntop(addr) {
                u.set(Key::from("address"), Zval::Str(ZStr::from(h.as_str())));
            }
        }
        for (k, sa) in [("netmask", netmask), ("broadcast", broadcast), ("ptp", ptp)] {
            if let Some(h) = sockaddr_ntop(sa) {
                u.set(Key::from(k), Zval::Str(ZStr::from(h.as_str())));
            }
        }
        unicast.push(Zval::arr(u));
    }
}

fn net_get_interfaces(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let mut addrs: *mut libc::ifaddrs = std::ptr::null_mut();
    if unsafe { libc::getifaddrs(&mut addrs) } != 0 {
        let e = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
        vm.warn(format!(
            "getifaddrs() failed {e}: {}",
            crate::builtins::streams::os_error_text(e)
        ));
        return Zval::Bool(false);
    }
    let mut out = ZArray::new();
    let mut p = addrs;
    while !p.is_null() {
        unsafe {
            let name = CStr::from_ptr((*p).ifa_name).to_string_lossy().into_owned();
            let flags = (*p).ifa_flags as i64;
            // the interface entry and its "unicast" list are created on demand
            if out.get_str(name.as_bytes()).is_none() {
                out.set(Key::from(name.as_str()), Zval::arr(ZArray::new()));
            }
            out.update_str(name.as_bytes(), |slot| {
                let Zval::Arr(iface) = slot else {
                    unreachable!()
                };
                let iface = ArrayHandle::make_mut(iface);
                if iface.get_str(b"unicast").is_none() {
                    iface.set(Key::from("unicast"), Zval::arr(ZArray::new()));
                }
                iface.update_str(b"unicast", |slot| {
                    let Zval::Arr(unicast) = slot else {
                        unreachable!()
                    };
                    let unicast = ArrayHandle::make_mut(unicast);
                    #[cfg(target_os = "linux")]
                    let peer = (*p).ifa_ifu;
                    #[cfg(not(target_os = "linux"))]
                    let peer = (*p).ifa_dstaddr;
                    let broad = if flags & libc::IFF_BROADCAST as i64 != 0 {
                        peer
                    } else {
                        std::ptr::null_mut()
                    };
                    let ptp = if flags & libc::IFF_POINTOPOINT as i64 != 0 {
                        peer
                    } else {
                        std::ptr::null_mut()
                    };
                    iface_append_unicast(
                        unicast,
                        flags,
                        (*p).ifa_addr,
                        (*p).ifa_netmask,
                        broad,
                        ptp,
                    );
                });
                if iface.get_str(b"up").is_none() {
                    iface.set(
                        Key::from("up"),
                        Zval::Bool(flags & libc::IFF_UP as i64 != 0),
                    );
                }
            });
            p = (*p).ifa_next;
        }
    }
    unsafe { libc::freeifaddrs(addrs) };
    Zval::arr(out)
}

// ---------------------------------------------------------------------------
// gethostby* / gethostname (dns.c)
// ---------------------------------------------------------------------------

fn gethostname(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let mut buf = [0 as libc::c_char; 256];
    if unsafe { libc::gethostname(buf.as_mut_ptr(), buf.len()) } != 0 {
        let e = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
        let msg = unsafe { CStr::from_ptr(libc::strerror(e)) }.to_string_lossy();
        vm.warn(format!("gethostname(): Unable to fetch host [{e}]: {msg}"));
        return Zval::Bool(false);
    }
    let name = unsafe { CStr::from_ptr(buf.as_ptr()) };
    Zval::Str(ZStr::from_slice(name.to_bytes()))
}

fn gethostbyaddr(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(ip) = path_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let mut out = [0 as libc::c_char; 1025];
    let mut resolve = |sa: *const libc::sockaddr, len: usize| -> Option<Vec<u8>> {
        let r = unsafe {
            getnameinfo(
                sa,
                len as libc::socklen_t,
                out.as_mut_ptr(),
                out.len() as libc::socklen_t,
                std::ptr::null_mut(),
                0,
                libc::NI_NAMEREQD,
            )
        };
        (r == 0).then(|| unsafe { CStr::from_ptr(out.as_ptr()) }.to_bytes().to_vec())
    };
    if let Some(a) = pton(libc::AF_INET6, &ip) {
        let mut sa6: libc::sockaddr_in6 = unsafe { std::mem::zeroed() };
        #[cfg(target_os = "macos")]
        {
            sa6.sin6_len = std::mem::size_of::<libc::sockaddr_in6>() as u8;
        }
        sa6.sin6_family = libc::AF_INET6 as libc::sa_family_t;
        sa6.sin6_addr.s6_addr.copy_from_slice(&a);
        let r = resolve(
            &sa6 as *const _ as *const libc::sockaddr,
            std::mem::size_of_val(&sa6),
        );
        return Zval::Str(ZStr::from_slice(&r.unwrap_or(ip)));
    }
    if let Some(a) = pton(libc::AF_INET, &ip) {
        let mut sa4: libc::sockaddr_in = unsafe { std::mem::zeroed() };
        #[cfg(target_os = "macos")]
        {
            sa4.sin_len = std::mem::size_of::<libc::sockaddr_in>() as u8;
        }
        sa4.sin_family = libc::AF_INET as libc::sa_family_t;
        sa4.sin_addr.s_addr = u32::from_ne_bytes([a[0], a[1], a[2], a[3]]);
        let r = resolve(
            &sa4 as *const _ as *const libc::sockaddr,
            std::mem::size_of_val(&sa4),
        );
        return Zval::Str(ZStr::from_slice(&r.unwrap_or(ip)));
    }
    vm.warn("gethostbyaddr(): Address is not a valid IPv4 or IPv6 address");
    Zval::Bool(false)
}

/// `php_gethostbyname`: the first IPv4 address, or the name unchanged.
fn host_byname(name: &[u8]) -> Option<Vec<u8>> {
    let he = unsafe { gethostbyname(cstr(name).as_ptr()) };
    if he.is_null() {
        return None;
    }
    // Darwin's resolver can place the pointer array at an unaligned address.
    let p = unsafe { (*he).h_addr_list.read_unaligned() };
    if p.is_null() {
        return None;
    }
    let a = unsafe { *p.cast::<[u8; 4]>() };
    ntop(libc::AF_INET, &a).map(|s| s.into_bytes())
}

fn gethostbyname_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(name) = path_arg(vm, args, 0) else {
        return Zval::Null;
    };
    if name.len() > MAXFQDNLEN {
        // name too long, protect from CVE-2015-0235
        vm.warn(format!(
            "gethostbyname(): Host name cannot be longer than {MAXFQDNLEN} characters"
        ));
        return Zval::Str(ZStr::from_slice(&name));
    }
    match host_byname(&name) {
        Some(ip) => Zval::Str(ZStr::from_slice(&ip)),
        None => Zval::Str(ZStr::from_slice(&name)),
    }
}

fn gethostbynamel(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(name) = path_arg(vm, args, 0) else {
        return Zval::Null;
    };
    if name.len() > MAXFQDNLEN {
        vm.warn(format!(
            "gethostbynamel(): Host name cannot be longer than {MAXFQDNLEN} characters"
        ));
        return Zval::Bool(false);
    }
    let he = unsafe { gethostbyname(cstr(&name).as_ptr()) };
    if he.is_null() {
        return Zval::Bool(false);
    }
    let mut a = ZArray::new();
    for i in 0.. {
        let p = unsafe { (*he).h_addr_list.add(i).read_unaligned() };
        if p.is_null() {
            break;
        }
        let b = unsafe { *p.cast::<[u8; 4]>() };
        if let Some(ip) = ntop(libc::AF_INET, &b) {
            a.push(Zval::Str(ZStr::from(ip.as_str())));
        } else {
            vm.warn(format!(
                "gethostbynamel(): Host name to ip failed {}",
                String::from_utf8_lossy(&name)
            ));
        }
    }
    Zval::arr(a)
}

// ---------------------------------------------------------------------------
// getservby* / getprotoby* (basic_functions.c)
// ---------------------------------------------------------------------------

fn getservbyname_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(name) = path_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let Some(proto) = path_arg(vm, args, 1) else {
        return Zval::Null;
    };
    let serv = unsafe { getservbyname(cstr(&name).as_ptr(), cstr(&proto).as_ptr()) };
    if serv.is_null() {
        return Zval::Bool(false);
    }
    Zval::Long(u16::from_be(unsafe { (*serv).s_port } as u16) as i64) // ntohs
}

fn getservbyport_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let port = crate::vm::ops::to_long(&arg(args, 0));
    let Some(proto) = path_arg(vm, args, 1) else {
        return Zval::Null;
    };
    let serv =
        unsafe { getservbyport((port as u16).to_be() as libc::c_int, cstr(&proto).as_ptr()) };
    if serv.is_null() {
        return Zval::Bool(false);
    }
    Zval::Str(ZStr::from_slice(
        unsafe { CStr::from_ptr((*serv).s_name) }.to_bytes(),
    ))
}

fn getprotobyname_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(name) = path_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let ent = unsafe { getprotobyname(cstr(&name).as_ptr()) };
    if ent.is_null() {
        return Zval::Bool(false);
    }
    Zval::Long(unsafe { (*ent).p_proto } as i64)
}

fn getprotobynumber_fn(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let proto = crate::vm::ops::to_long(&arg(args, 0)) as libc::c_int;
    let ent = unsafe { getprotobynumber(proto) };
    if ent.is_null() {
        return Zval::Bool(false);
    }
    Zval::Str(ZStr::from_slice(
        unsafe { CStr::from_ptr((*ent).p_name) }.to_bytes(),
    ))
}

// ---------------------------------------------------------------------------
// inet_ntop / inet_pton / ip2long / long2ip (basic_functions.c)
// ---------------------------------------------------------------------------

fn inet_ntop_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let v = arg(args, 0);
    let Some(address) = (match &v {
        Zval::Str(s) => Some(s.to_vec()),
        other => vm.to_zstr(other).map(|s| s.as_bytes().to_vec()),
    }) else {
        return Zval::Null;
    };
    let af = if address.len() == 16 {
        libc::AF_INET6
    } else if address.len() != 4 {
        return Zval::Bool(false);
    } else {
        libc::AF_INET
    };
    match ntop(af, &address) {
        Some(s) => Zval::Str(ZStr::from(s.as_str())),
        None => Zval::Bool(false),
    }
}

fn inet_pton_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(address) = path_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let af = if address.contains(&b':') {
        libc::AF_INET6
    } else if !address.contains(&b'.') {
        return Zval::Bool(false);
    } else {
        libc::AF_INET
    };
    match pton(af, &address) {
        Some(b) => Zval::Str(ZStr::from_slice(&b)),
        None => Zval::Bool(false),
    }
}

fn ip2long(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(addr) = path_arg(vm, args, 0) else {
        return Zval::Null;
    };
    if addr.is_empty() {
        return Zval::Bool(false);
    }
    match pton(libc::AF_INET, &addr) {
        Some(b) => Zval::Long(u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as i64),
        None => Zval::Bool(false),
    }
}

fn long2ip(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let ip = crate::vm::ops::to_long(&arg(args, 0)) as u32;
    Zval::Str(ZStr::from(format!(
        "{}.{}.{}.{}",
        ip >> 24,
        (ip >> 16) & 0xff,
        (ip >> 8) & 0xff,
        ip & 0xff
    )))
}

// ---------------------------------------------------------------------------
// DNS queries (dns.c)
// ---------------------------------------------------------------------------

struct Answer {
    buf: Vec<u8>,
    len: usize,
}

impl Answer {
    fn hdr(&self, off: usize) -> u16 {
        u16::from_be_bytes([self.buf[off], self.buf[off + 1]])
    }
    fn u32(&self, off: usize) -> u32 {
        u32::from_be_bytes([
            self.buf[off],
            self.buf[off + 1],
            self.buf[off + 2],
            self.buf[off + 3],
        ])
    }
    /// `dn_skipname(cp, end)`: the length of the name at `cp` (the macOS SDK
    /// does not export it to the linker, so walk the labels here).
    fn skip_name(&self, cp: usize, end: usize) -> Option<usize> {
        let mut p = cp;
        loop {
            if p >= end {
                return None;
            }
            let n = self.buf[p] as usize;
            match n {
                0 => return Some(p + 1 - cp),
                // a compression pointer is two bytes and ends the name
                _ if n & 0xc0 == 0xc0 => {
                    return (p + 2 <= end).then_some(p + 2 - cp);
                }
                _ if n & 0xc0 != 0 => return None,
                _ => p += n + 1,
            }
        }
    }
    /// `dn_expand(answer, end, cp, name, sizeof(name) - 2)`
    fn expand(&self, cp: usize, end: usize) -> Option<(Vec<u8>, usize)> {
        let mut name = [0 as libc::c_char; MAXHOSTNAMELEN];
        let n = unsafe {
            dn_expand(
                self.buf.as_ptr(),
                self.buf[end..].as_ptr(),
                self.buf[cp..].as_ptr(),
                name.as_mut_ptr(),
                (name.len() - 2) as libc::c_int,
            )
        };
        if n < 0 {
            return None;
        }
        Some((
            unsafe { CStr::from_ptr(name.as_ptr()) }.to_bytes().to_vec(),
            n as usize,
        ))
    }
}

/// `php_dns_search`; `None` leaves h_errno for the caller.
#[cfg(target_os = "macos")]
fn query(name: &[u8], ty: libc::c_int) -> Option<Answer> {
    let handle = unsafe { dns_open(std::ptr::null()) };
    if handle.is_null() {
        return None;
    }
    let mut buf = vec![0u8; 65536];
    let mut from: libc::sockaddr_storage = unsafe { std::mem::zeroed() };
    let mut fromsize = std::mem::size_of_val(&from) as u32;
    let n = unsafe {
        dns_search(
            handle,
            cstr(name).as_ptr(),
            C_IN as u32,
            ty as u32,
            buf.as_mut_ptr().cast(),
            buf.len() as u32,
            &mut from as *mut _ as *mut libc::sockaddr,
            &mut fromsize,
        )
    };
    unsafe { dns_free(handle) };
    (n >= 0).then_some(Answer {
        buf,
        len: n as usize,
    })
}

#[cfg(target_os = "linux")]
fn query(name: &[u8], ty: libc::c_int) -> Option<Answer> {
    let mut buf = vec![0u8; 65536];
    let n = unsafe {
        res_search(
            cstr(name).as_ptr(),
            C_IN,
            ty,
            buf.as_mut_ptr(),
            buf.len() as libc::c_int,
        )
    };
    (n >= 0 && n as usize <= buf.len()).then_some(Answer {
        buf,
        len: n as usize,
    })
}

fn set_str(r: &mut ZArray, k: &str, v: &[u8]) {
    r.set(Key::from(k), Zval::Str(ZStr::from_slice(v)));
}

/// `php_parserr` (dns.c:449). `None` aborts the section like a NULL return;
/// `Some((next, None))` is a record that was skipped (undef in C).
fn parserr(
    a: &Answer,
    mut cp: usize,
    end: usize,
    type_to_fetch: libc::c_int,
    store: bool,
    raw: bool,
) -> Option<(usize, Option<ZArray>)> {
    let (name, n) = a.expand(cp, end)?;
    cp += n;
    if cp + 10 > end {
        return None;
    }
    let ty = a.hdr(cp) as libc::c_int;
    cp += 4;
    let ttl = a.u32(cp);
    cp += 4;
    let dlen = a.hdr(cp) as usize;
    cp += 2;
    if cp + dlen > end {
        return None;
    }
    if dlen == 0 {
        // No data in the response - nothing to do
        return None;
    }
    if type_to_fetch != T_ANY && ty != type_to_fetch {
        return Some((cp + dlen, None));
    }
    if !store {
        return Some((cp + dlen, None));
    }

    let mut r = ZArray::new();
    set_str(&mut r, "host", &name);
    set_str(&mut r, "class", b"IN");
    r.set(Key::from("ttl"), Zval::Long(ttl as i64));

    if raw {
        r.set(Key::from("type"), Zval::Long(ty as i64));
        r.set(
            Key::from("data"),
            Zval::Str(ZStr::from_slice(&a.buf[cp..cp + dlen])),
        );
        return Some((cp + dlen, Some(r)));
    }

    match ty {
        t if t == T_A => {
            if cp + 4 > end {
                return None;
            }
            set_str(&mut r, "type", b"A");
            set_str(
                &mut r,
                "ip",
                format!(
                    "{}.{}.{}.{}",
                    a.buf[cp],
                    a.buf[cp + 1],
                    a.buf[cp + 2],
                    a.buf[cp + 3]
                )
                .as_bytes(),
            );
            cp += dlen;
        }
        t if t == T_MX || t == T_CNAME || t == T_NS || t == T_PTR => {
            // the C falls through MX -> CNAME -> NS -> PTR
            if ty == T_MX {
                if cp + 2 > end {
                    return None;
                }
                set_str(&mut r, "type", b"MX");
                r.set(Key::from("pri"), Zval::Long(a.hdr(cp) as i64));
                cp += 2;
            } else if ty == T_CNAME {
                set_str(&mut r, "type", b"CNAME");
            } else if ty == T_NS {
                set_str(&mut r, "type", b"NS");
            } else {
                set_str(&mut r, "type", b"PTR");
            }
            let (target, n) = a.expand(cp, end)?;
            cp += n;
            set_str(&mut r, "target", &target);
        }
        t if t == T_HINFO => {
            set_str(&mut r, "type", b"HINFO");
            let n = *a.buf.get(cp)? as usize;
            cp += 1;
            if cp + n > end {
                return None;
            }
            set_str(&mut r, "cpu", &a.buf[cp..cp + n]);
            cp += n;
            let n = *a.buf.get(cp)? as usize;
            cp += 1;
            if cp + n > end {
                return None;
            }
            set_str(&mut r, "os", &a.buf[cp..cp + n]);
            cp += n;
        }
        t if t == T_CAA => {
            set_str(&mut r, "type", b"CAA");
            let flags = *a.buf.get(cp)? as i64;
            r.set(Key::from("flags"), Zval::Long(flags));
            cp += 1;
            let n = *a.buf.get(cp)? as usize;
            cp += 1;
            if cp + n > end {
                return None;
            }
            set_str(&mut r, "tag", &a.buf[cp..cp + n]);
            cp += n;
            if dlen < n + 2 {
                return None;
            }
            let n = dlen - n - 2;
            if cp + n > end {
                return None;
            }
            set_str(&mut r, "value", &a.buf[cp..cp + n]);
            cp += n;
        }
        t if t == T_TXT => {
            set_str(&mut r, "type", b"TXT");
            let mut txt = Vec::new();
            let mut entries = ZArray::new();
            let mut l1 = 0usize;
            while l1 < dlen {
                let mut n = a.buf[cp + l1] as usize;
                if l1 + n >= dlen {
                    // Invalid chunk length, truncate
                    n = dlen - (l1 + 1);
                }
                if n > 0 {
                    let chunk = &a.buf[cp + l1 + 1..cp + l1 + 1 + n];
                    txt.extend_from_slice(chunk);
                    entries.push(Zval::Str(ZStr::from_slice(chunk)));
                }
                l1 += n + 1;
            }
            cp += dlen;
            r.set(Key::from("txt"), Zval::Str(ZStr::from_slice(&txt)));
            r.set(Key::from("entries"), Zval::arr(entries));
        }
        t if t == T_SOA => {
            set_str(&mut r, "type", b"SOA");
            let (mname, n) = a.expand(cp, end)?;
            cp += n;
            set_str(&mut r, "mname", &mname);
            let (rname, n) = a.expand(cp, end)?;
            cp += n;
            set_str(&mut r, "rname", &rname);
            if cp + 20 > end {
                return None;
            }
            for k in ["serial", "refresh", "retry", "expire", "minimum-ttl"] {
                r.set(Key::from(k), Zval::Long(a.u32(cp) as i64));
                cp += 4;
            }
        }
        t if t == T_AAAA => {
            if cp + 16 > end {
                return None;
            }
            set_str(&mut r, "type", b"AAAA");
            set_str(&mut r, "ipv6", format_ipv6(&a.buf[cp..cp + 16]).as_bytes());
        }
        t if t == T_SRV => {
            if cp + 6 > end {
                return None;
            }
            set_str(&mut r, "type", b"SRV");
            r.set(Key::from("pri"), Zval::Long(a.hdr(cp) as i64));
            r.set(Key::from("weight"), Zval::Long(a.hdr(cp + 2) as i64));
            r.set(Key::from("port"), Zval::Long(a.hdr(cp + 4) as i64));
            cp += 6;
            let (target, n) = a.expand(cp, end)?;
            cp += n;
            set_str(&mut r, "target", &target);
        }
        t if t == T_NAPTR => {
            if cp + 4 > end {
                return None;
            }
            set_str(&mut r, "type", b"NAPTR");
            r.set(Key::from("order"), Zval::Long(a.hdr(cp) as i64));
            r.set(Key::from("pref"), Zval::Long(a.hdr(cp + 2) as i64));
            cp += 4;
            for k in ["flags", "services", "regex"] {
                let n = *a.buf.get(cp)? as usize;
                cp += 1;
                if cp + n > end {
                    return None;
                }
                set_str(&mut r, k, &a.buf[cp..cp + n]);
                cp += n;
            }
            let (repl, n) = a.expand(cp, end)?;
            cp += n;
            set_str(&mut r, "replacement", &repl);
        }
        t if t == T_A6 => {
            // A6 is deprecated and no test exercises it; keep the type field
            // so the record shape matches, and skip the payload.
            set_str(&mut r, "type", b"A6");
            cp += dlen;
        }
        _ => return Some((cp + dlen, None)),
    }
    Some((cp, Some(r)))
}

/// The `%x`-per-short IPv6 formatting of dns.c:628, including its `::` break.
fn format_ipv6(b: &[u8]) -> String {
    let mut out = String::new();
    let mut have_break = false;
    let mut in_break = false;
    for i in 0..8 {
        let s = u16::from_be_bytes([b[i * 2], b[i * 2 + 1]]);
        if s != 0 {
            if !out.is_empty() {
                in_break = false;
                out.push(':');
            }
            out.push_str(&format!("{s:x}"));
        } else if !have_break {
            have_break = true;
            in_break = true;
            out.push(':');
        } else if !in_break {
            out.push_str(":0");
        }
    }
    if have_break && in_break {
        out.push(':');
    }
    out
}

fn dns_get_record(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(hostname) = path_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let type_param = if has_arg(args, 1) {
        crate::vm::ops::to_long(&arg(args, 1))
    } else {
        DNS_ANY
    };
    let raw = has_arg(args, 4) && crate::vm::ops::truthy(&arg(args, 4));
    // zend_try_array_init on the two by-ref out params, before validation
    for i in [2, 3] {
        if let Some(Zval::Ref(r)) = args.get(i).as_deref() {
            r.set(Zval::arr(ZArray::new()));
        }
    }
    let has_authns = args.get(2).is_some_and(|v| !v.is_undef());
    let has_addtl = args.get(3).is_some_and(|v| !v.is_undef());

    if !raw {
        if (type_param & !DNS_ALL) != 0 && type_param != DNS_ANY {
            vm.arg_value_error(2, "must be a DNS_* constant");
            return Zval::Null;
        }
    } else if !(1..=0xFFFF).contains(&type_param) {
        vm.arg_value_error(
            2,
            "must be between 1 and 65535 when argument #5 ($raw) is true",
        );
        return Zval::Null;
    }

    let mut ret = ZArray::new();
    let mut authns = ZArray::new();
    let mut addtl = ZArray::new();
    let limit = if has_addtl {
        DNS_NUM_TYPES + 2
    } else {
        DNS_NUM_TYPES
    };
    let mut step: i64 = if raw {
        -1
    } else if type_param == DNS_ANY {
        DNS_NUM_TYPES + 1
    } else {
        0
    };
    let mut first_query = true;
    let mut store_results = true;

    while step < limit || first_query {
        first_query = false;
        let type_to_fetch: libc::c_int = match step {
            -1 => {
                // raw: query only the requested type, then the extra sections
                step = DNS_NUM_TYPES - 1;
                type_param as libc::c_int
            }
            s if s == DNS_NUM_TYPES => {
                store_results = false;
                step += 1;
                continue;
            }
            s if s == DNS_NUM_TYPES + 1 => T_ANY,
            s => {
                let i = s as usize;
                if type_param & DNS_TYPE_MASK[i] != 0 {
                    DNS_TYPE_CODE[i]
                } else {
                    0
                }
            }
        };
        step += 1;
        if type_to_fetch == 0 {
            continue;
        }

        let Some(a) = query(&hostname, type_to_fetch) else {
            match resolver_error() {
                NO_DATA | HOST_NOT_FOUND => continue,
                NO_RECOVERY => vm.warn("dns_get_record(): An unexpected server failure occurred."),
                TRY_AGAIN => vm.warn("dns_get_record(): A temporary server error occurred."),
                _ => vm.warn("dns_get_record(): DNS Query failed"),
            }
            return Zval::Bool(false);
        };

        let end = a.len;
        let mut cp = HFIXEDSZ;
        let qd = a.hdr(4);
        let mut an = a.hdr(6);
        let mut ns = a.hdr(8);
        let mut ar = a.hdr(10);

        for _ in 0..qd {
            match a.skip_name(cp, end) {
                Some(n) => cp += n + QFIXEDSZ,
                None => {
                    vm.warn("dns_get_record(): Unable to parse DNS data received");
                    return Zval::Bool(false);
                }
            }
        }

        while an > 0 && cp < end {
            an -= 1;
            match parserr(&a, cp, end, type_to_fetch, store_results, raw) {
                Some((next, rec)) => {
                    cp = next;
                    if let Some(r) = rec {
                        ret.push(Zval::arr(r));
                    }
                }
                None => break,
            }
        }
        if has_authns || has_addtl {
            while ns > 0 && cp < end {
                ns -= 1;
                match parserr(&a, cp, end, T_ANY, has_authns, raw) {
                    Some((next, rec)) => {
                        cp = next;
                        if let Some(r) = rec {
                            authns.push(Zval::arr(r));
                        }
                    }
                    None => break,
                }
            }
        }
        if has_addtl {
            while ar > 0 && cp < end {
                ar -= 1;
                match parserr(&a, cp, end, T_ANY, true, raw) {
                    Some((next, rec)) => {
                        cp = next;
                        if let Some(r) = rec {
                            addtl.push(Zval::arr(r));
                        }
                    }
                    None => break,
                }
            }
        }
    }

    if let Some(Zval::Ref(r)) = args.get(2).as_deref() {
        r.set(Zval::arr(authns));
    }
    if let Some(Zval::Ref(r)) = args.get(3).as_deref() {
        r.set(Zval::arr(addtl));
    }
    Zval::arr(ret)
}

fn dns_check_record(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(hostname) = path_arg(vm, args, 0) else {
        return Zval::Null;
    };
    if hostname.is_empty() {
        vm.arg_value_error(1, "must not be empty");
        return Zval::Null;
    }
    let mut ty = T_MX;
    if has_arg(args, 1) {
        let v = arg(args, 1);
        let Some(r) = vm.to_zstr(&v) else {
            return Zval::Null;
        };
        ty = match r.as_bytes().to_ascii_uppercase().as_slice() {
            b"A" => T_A,
            b"NS" => T_NS,
            b"MX" => T_MX,
            b"PTR" => T_PTR,
            b"ANY" => T_ANY,
            b"SOA" => T_SOA,
            b"CAA" => T_CAA,
            b"TXT" => T_TXT,
            b"CNAME" => T_CNAME,
            b"AAAA" => T_AAAA,
            b"SRV" => T_SRV,
            b"NAPTR" => T_NAPTR,
            b"A6" => T_A6,
            _ => {
                vm.arg_value_error(2, "must be a valid DNS record type");
                return Zval::Null;
            }
        };
    }
    match query(&hostname, ty) {
        Some(a) => Zval::Bool(a.hdr(6) != 0),
        None => Zval::Bool(false),
    }
}

fn dns_get_mx(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(hostname) = path_arg(vm, args, 0) else {
        return Zval::Null;
    };
    // zend_try_array_init on both out params
    for i in [1, 2] {
        if let Some(Zval::Ref(r)) = args.get(i).as_deref() {
            r.set(Zval::arr(ZArray::new()));
        }
    }
    let has_weights = args.get(2).is_some_and(|v| !v.is_undef());
    let Some(a) = query(&hostname, T_MX) else {
        return Zval::Bool(false);
    };
    let end = a.len;
    let mut cp = HFIXEDSZ;
    for _ in 0..a.hdr(4) {
        let Some(n) = a.skip_name(cp, end) else {
            return Zval::Bool(false);
        };
        cp += n + QFIXEDSZ;
    }
    let mut count = a.hdr(6) as i32;
    let mut hosts: Vec<Vec<u8>> = Vec::new();
    let mut weights: Vec<i64> = Vec::new();
    while count > 0 && cp < end {
        count -= 1;
        let Some(n) = a.skip_name(cp, end) else {
            return Zval::Bool(false);
        };
        cp += n;
        if cp + 10 > end {
            break;
        }
        let ty = a.hdr(cp);
        cp += 2 + 2 + 4;
        let dlen = a.hdr(cp) as usize;
        cp += 2;
        if ty as libc::c_int != T_MX {
            cp += dlen;
            continue;
        }
        if cp + 2 > end {
            break;
        }
        let weight = a.hdr(cp);
        cp += 2;
        let Some((target, n)) = a.expand(cp, end) else {
            return Zval::Bool(false);
        };
        cp += n;
        hosts.push(target);
        weights.push(weight as i64);
    }
    if let Some(Zval::Ref(r)) = args.get(1).as_deref() {
        let mut arr = ZArray::new();
        for h in &hosts {
            arr.push(Zval::Str(ZStr::from_slice(h)));
        }
        r.set(Zval::arr(arr));
    }
    if has_weights && let Some(Zval::Ref(r)) = args.get(2).as_deref() {
        let mut arr = ZArray::new();
        for w in &weights {
            arr.push(Zval::Long(*w));
        }
        r.set(Zval::arr(arr));
    }
    Zval::Bool(!hosts.is_empty())
}

// ---------------------------------------------------------------------------
// setcookie / setrawcookie (head.c)
// ---------------------------------------------------------------------------

const ILLEGAL_COOKIE_CHARACTER: &str =
    "\",\", \";\", \" \", \"\\t\", \"\\r\", \"\\n\", \"\\013\", or \"\\014\"";

fn has_illegal(v: &[u8], equals: bool) -> bool {
    v.iter()
        .any(|&c| matches!(c, b',' | b';' | b' ' | b'\t' | b'\r' | b'\n' | 0x0b | 0x0c))
        || (equals && v.contains(&b'='))
}

fn setcookie_impl(vm: &mut Vm, args: &mut CallArgs, is_raw: bool) -> Zval {
    let fname = vm.current_function_name();
    let to_str = |vm: &mut Vm, v: &Zval| vm.to_zstr(v).map(|s| s.as_bytes().to_vec());
    let mut expires: i64 = 0;
    let mut path = Vec::new();
    let mut domain = Vec::new();
    let mut secure = false;
    let mut httponly = false;
    let mut samesite: Option<Vec<u8>> = None;
    let mut partitioned = false;

    // ZEND_NUM_ARGS: args is default-filled to nparams, so arity must come
    // from the frame (php_network.c setcookie)
    let nargs = vm.frames.last().map(|f| f.num_args as usize).unwrap_or(0);
    if nargs > 2 {
        let v = arg(args, 2);
        if let Zval::Arr(a) = &v {
            if nargs > 3 {
                vm.throw_error(
                    "ArgumentCountError",
                    format!(
                        "{fname}(): Expects exactly 3 arguments when argument #3 \
                         ($expires_or_options) is an array"
                    ),
                );
                return Zval::Null;
            }
            for (k, v) in a.iter() {
                let Key::Str(k) = &*k else {
                    vm.value_error(format!("{fname}(): option array cannot have numeric keys"));
                    return Zval::Null;
                };
                let v = v.deref();
                match k.as_bytes().to_ascii_lowercase().as_slice() {
                    b"expires" => expires = crate::vm::ops::to_long(&v),
                    b"path" => path = to_str(vm, &v).unwrap_or_default(),
                    b"domain" => domain = to_str(vm, &v).unwrap_or_default(),
                    b"secure" => secure = crate::vm::ops::truthy(&v),
                    b"httponly" => httponly = crate::vm::ops::truthy(&v),
                    b"samesite" => samesite = to_str(vm, &v),
                    b"partitioned" => partitioned = crate::vm::ops::truthy(&v),
                    _ => {
                        vm.value_error(format!(
                            "{fname}(): option \"{}\" is invalid",
                            k.to_string_lossy()
                        ));
                        return Zval::Null;
                    }
                }
            }
        } else {
            expires = crate::vm::ops::to_long(&v);
        }
    }
    if has_arg(args, 3) {
        let v = arg(args, 3);
        path = to_str(vm, &v).unwrap_or_default();
    }
    if has_arg(args, 4) {
        let v = arg(args, 4);
        domain = to_str(vm, &v).unwrap_or_default();
    }
    if has_arg(args, 5) {
        secure = crate::vm::ops::truthy(&arg(args, 5));
    }
    if has_arg(args, 6) {
        httponly = crate::vm::ops::truthy(&arg(args, 6));
    }

    let name = match arg(args, 0) {
        Zval::Str(s) => s,
        _ => ZStr::empty(),
    };
    let value = match arg(args, 1) {
        Zval::Str(s) => s,
        _ => ZStr::empty(),
    };
    if name.is_empty() {
        vm.arg_error("ValueError", 1, "must not be empty");
        return Zval::Null;
    }
    if has_illegal(name.as_bytes(), true) {
        vm.arg_value_error(
            1,
            &format!("cannot contain \"=\", {ILLEGAL_COOKIE_CHARACTER}"),
        );
        return Zval::Null;
    }
    // setrawcookie() (url_encode == false) is the one that validates the value
    if is_raw && has_illegal(value.as_bytes(), false) {
        vm.arg_value_error(2, &format!("cannot contain {ILLEGAL_COOKIE_CHARACTER}"));
        return Zval::Null;
    }
    if has_illegal(&path, false) {
        vm.value_error(format!(
            "{fname}(): \"path\" option cannot contain {ILLEGAL_COOKIE_CHARACTER}"
        ));
        return Zval::Null;
    }
    if has_illegal(&domain, false) {
        vm.value_error(format!(
            "{fname}(): \"domain\" option cannot contain {ILLEGAL_COOKIE_CHARACTER}"
        ));
        return Zval::Null;
    }
    if expires >= 253402300800 {
        vm.value_error(format!(
            "{fname}(): \"expires\" option cannot have a year greater than 9999"
        ));
        return Zval::Null;
    }
    if partitioned && !secure {
        vm.value_error(format!(
            "{fname}(): \"partitioned\" option cannot be used without \"secure\" option"
        ));
        return Zval::Null;
    }

    let mut buf = b"Set-Cookie: ".to_vec();
    buf.extend_from_slice(name.as_bytes());
    if value.is_empty() {
        // MSIE does not delete a cookie set to a null value, so expire it
        buf.extend_from_slice(b"=deleted; expires=Thu, 01 Jan 1970 00:00:01 GMT; Max-Age=0");
    } else {
        buf.push(b'=');
        if is_raw {
            buf.extend_from_slice(value.as_bytes());
        } else {
            buf.extend_from_slice(&crate::builtins::string::url_encode(value.as_bytes(), true));
        }
        if expires > 0 {
            buf.extend_from_slice(b"; expires=");
            buf.extend_from_slice(&http_date(expires));
            buf.extend_from_slice(b"; Max-Age=");
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0);
            buf.extend_from_slice(&(expires - now).max(0).to_string().into_bytes());
        }
    }
    if !path.is_empty() {
        buf.extend_from_slice(b"; path=");
        buf.extend_from_slice(&path);
    }
    if !domain.is_empty() {
        buf.extend_from_slice(b"; domain=");
        buf.extend_from_slice(&domain);
    }
    if secure {
        buf.extend_from_slice(b"; secure");
    }
    if httponly {
        buf.extend_from_slice(b"; HttpOnly");
    }
    if let Some(s) = &samesite
        && !s.is_empty()
    {
        buf.extend_from_slice(b"; SameSite=");
        buf.extend_from_slice(s);
    }
    if partitioned {
        buf.extend_from_slice(b"; Partitioned");
    }
    // sapi_header_op(SAPI_HEADER_ADD): cookies stack, unlike header()'s
    // default replace — otherwise only the last setcookie() survives.
    let saved = std::mem::replace(&mut vm.sapi_header_replace, false);
    let ok = vm.header_op(&buf);
    vm.sapi_header_replace = saved;
    if ok {
        Zval::Bool(true)
    } else {
        Zval::Bool(false)
    }
}

/// `php_format_date("D, d M Y H:i:s \\G\\M\\T", ..., ts, 0)`
fn http_date(ts: i64) -> Vec<u8> {
    crate::builtins::datetime::format_gmt(b"D, d M Y H:i:s \\G\\M\\T", ts)
}

fn setcookie(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    setcookie_impl(vm, args, false)
}

fn setrawcookie(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    setcookie_impl(vm, args, true)
}

// ---------------------------------------------------------------------------
// user stream wrappers (main/streams/userspace.c) + stream_copy_to_stream
// ---------------------------------------------------------------------------

fn stream_wrapper_register(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let protocol = match arg(args, 0) {
        Zval::Str(s) => s,
        _ => ZStr::empty(),
    };
    let class = match arg(args, 1) {
        Zval::Str(s) => s,
        _ => ZStr::empty(),
    };
    // userspace.c:474: the third argument's PHP_STREAM_IS_URL bit
    let is_url = if has_arg(args, 2) {
        crate::vm::ops::to_long(&arg(args, 2)) & 1 != 0
    } else {
        false
    };
    if vm.find_class(class.as_bytes()).is_none() {
        vm.arg_error(
            "TypeError",
            2,
            &format!(
                "must be a valid class name, {} given",
                class.to_string_lossy()
            ),
        );
        return Zval::Null;
    }
    if !protocol
        .as_bytes()
        .iter()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'+' | b'-' | b'.'))
    {
        vm.warn(format!(
            "stream_wrapper_register(): Invalid protocol scheme specified. Unable to register wrapper class {} to {}://",
            class.to_string_lossy(),
            protocol.to_string_lossy()
        ));
        return Zval::Bool(false);
    }
    if vm
        .ext
        .wrappers
        .iter()
        .any(|w| w.as_bytes() == protocol.as_bytes())
    {
        vm.warn(format!(
            "stream_wrapper_register(): Protocol {}:// is already defined.",
            protocol.to_string_lossy()
        ));
        return Zval::Bool(false);
    }
    // userspace.c:476 registers a resource for the wrapper that lives until
    // the protocol is unregistered, so its id stays spent
    crate::resource::burn_resource_id(vm);
    vm.ext.wrappers.push(protocol.clone());
    vm.ext.user_wrappers.push((protocol, class, is_url));
    Zval::Bool(true)
}

fn stream_wrapper_unregister(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let protocol = match arg(args, 0) {
        Zval::Str(s) => s,
        _ => ZStr::empty(),
    };
    let p = protocol.as_bytes();
    let Some(i) = vm.ext.wrappers.iter().position(|w| w.as_bytes() == p) else {
        vm.warn(format!(
            "stream_wrapper_unregister(): Unable to unregister protocol {}://",
            protocol.to_string_lossy()
        ));
        return Zval::Bool(false);
    };
    vm.ext.wrappers.remove(i);
    vm.ext.user_wrappers.retain(|(w, _, _)| w.as_bytes() != p);
    Zval::Bool(true)
}

fn stream_wrapper_restore(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let protocol = match arg(args, 0) {
        Zval::Str(s) => s,
        _ => ZStr::empty(),
    };
    let p = protocol.as_bytes();
    let Some(&builtin) = crate::builtins::streams::BUILTIN_WRAPPERS
        .iter()
        .find(|w| w.as_bytes() == p && crate::builtins::streams::wrapper_available(vm, w))
    else {
        vm.warn(format!(
            "stream_wrapper_restore(): {}:// never existed, nothing to restore",
            protocol.to_string_lossy()
        ));
        return Zval::Bool(false);
    };
    // still the original wrapper (not a user override): nothing to do
    if vm.ext.wrappers.iter().any(|w| w.as_bytes() == p)
        && !vm
            .ext
            .user_wrappers
            .iter()
            .any(|(w, _, _)| w.as_bytes() == p)
    {
        vm.notice(format!(
            "stream_wrapper_restore(): {}:// was never changed, nothing to restore",
            protocol.to_string_lossy()
        ));
        return Zval::Bool(true);
    }
    // drop the override (if any), then put the original back in hash order:
    // a re-added wrapper goes to the end of the volatile hash
    if let Some(i) = vm.ext.wrappers.iter().position(|w| w.as_bytes() == p) {
        vm.ext.wrappers.remove(i);
    }
    vm.ext.wrappers.push(ZStr::from(builtin));
    Zval::Bool(true)
}

fn stream_copy_to_stream(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let from = arg(args, 0);
    let to = arg(args, 1);
    let maxlen = if has_arg(args, 2) && !arg(args, 2).is_null() {
        crate::vm::ops::to_long(&arg(args, 2))
    } else {
        -1
    };
    let pos = if has_arg(args, 3) {
        crate::vm::ops::to_long(&arg(args, 3))
    } else {
        0
    };
    let Some(ev_source) = stream_of(vm, &from).map(|s| s.is_ev_descriptor()) else {
        return Zval::Bool(false);
    };
    let Some(ev_destination) = stream_of_arg(vm, &to, 2).map(|s| s.is_ev_descriptor()) else {
        return Zval::Bool(false);
    };
    if pos > 0 {
        let Some(mut source) = stream_of(vm, &from) else {
            return Zval::Bool(false);
        };
        let result = source.seek_with_status(pos, 0, vm);
        drop(source);
        if result != Some(true) {
            if result.is_none() {
                vm.warn("stream_copy_to_stream(): Stream does not support seeking");
            }
            vm.warn(format!(
                "stream_copy_to_stream(): Failed to seek to position {pos} in the stream"
            ));
            return Zval::Bool(false);
        }
    }
    let mut copied = 0i64;
    #[cfg(all(target_os = "linux", feature = "ext-ev"))]
    if let (Zval::Resource(source), Zval::Resource(destination)) = (&from, &to) {
        match super::streams::copy_ev_file_range(
            vm,
            source,
            super::streams::FileCopyTarget::Resource(destination),
            maxlen,
        ) {
            super::streams::FileCopy::Complete(total) => return Zval::Long(total),
            super::streams::FileCopy::Buffered(total) => copied = total,
            super::streams::FileCopy::Failed => return Zval::Bool(false),
        }
    }
    // streams.c:1801: an mmap-able source takes the mapped-copy path, whose
    // destination write is one fallible zend_string_frealloc for the whole
    // file. The 4 MB limit trips there, not in 8 KB chunks.
    let mmap = maxlen < 0
        && stream_of(vm, &from).is_some_and(|s| {
            s.read_filters.is_empty() && matches!(s.data, crate::resource::StreamData::File(_))
        });
    if mmap {
        let size = stream_of(vm, &from)
            .and_then(|s| super::fs::stream_stat(&s))
            .map(|st| (st.size - pos.max(0)).max(0) as usize)
            .unwrap_or(0);
        if crate::mem::demand_raw(size.saturating_add(32)) {
            return Zval::Bool(false);
        }
    }
    loop {
        let want = if maxlen < 0 {
            8192
        } else {
            let left = maxlen - copied;
            if left <= 0 {
                break;
            }
            left.min(8192) as usize
        };
        // borrow the two streams separately: from and to may be the same stream
        let Some(chunk) = stream_of(vm, &from).and_then(|mut s| s.read_some(want, vm)) else {
            // streams.c:1822: a read error (a borked filter) is FAILURE
            return Zval::Bool(false);
        };
        if chunk.is_empty() {
            break;
        }
        let Some(mut dst) = stream_of_arg(vm, &to, 2) else {
            return Zval::Bool(false);
        };
        let mut off = 0;
        while off < chunk.len() {
            match dst.write(&chunk[off..], vm) {
                Some(k) if k > 0 => off += k,
                _ => return Zval::Bool(false),
            }
        }
        copied += chunk.len() as i64;
        drop(dst);
        if chunk.len() < want && !(ev_source || ev_destination) {
            break;
        }
    }
    Zval::Long(copied)
}

pub static FUNCS: &[crate::builtins::signatures::Function] = &[
    php_function!("standard", gethostname() -> (false|string)),
    php_function!("standard", gethostbyaddr(php_param!(ip: string)) -> (false|string)),
    php_function!("standard", "gethostbyname" => gethostbyname_fn(php_param!(hostname: string)) -> string),
    php_function!("standard", gethostbynamel(php_param!(hostname: string)) -> (false|array)),
    php_function!("standard", "getservbyname" => getservbyname_fn(
        php_param!(service: string),
        php_param!(protocol: string)
    ) -> (false|int)),
    php_function!("standard", "getservbyport" => getservbyport_fn(
        php_param!(port: int),
        php_param!(protocol: string)
    ) -> (false|string)),
    php_function!("standard", "getprotobyname" => getprotobyname_fn(php_param!(protocol: string)) -> (false|int)),
    php_function!("standard", "getprotobynumber" => getprotobynumber_fn(php_param!(protocol: int)) -> (false|string)),
    php_function!("standard", "inet_ntop" => inet_ntop_fn(php_param!(ip: string)) -> (false|string)),
    php_function!("standard", "inet_pton" => inet_pton_fn(php_param!(ip: string)) -> (false|string)),
    php_function!("standard", ip2long(php_param!(ip: string)) -> (false|int)),
    php_function!("standard", long2ip(php_param!(ip: int)) -> string),
    php_function!("standard", dns_check_record(
        php_param!(hostname: string),
        php_param!("type": string = ("'MX'", crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"MX")))))
    ) -> bool),
    php_function!("standard", "checkdnsrr" => dns_check_record(
        php_param!(hostname: string),
        php_param!("type": string = ("'MX'", crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"MX")))))
    ) -> bool),
    php_function!("standard", dns_get_record(
        php_param!(hostname: string),
        php_param!("type": int = php_constant_default!(DNS_ANY)),
        php_param!(&authoritative_name_servers: none = php_default!(null)),
        php_param!(&additional_records: none = php_default!(null)),
        php_param!(raw: bool = php_default!(false))
    ) -> (false|array)),
    php_function!("standard", dns_get_mx(
        php_param!(hostname: string),
        php_param!(&hosts: none),
        php_param!(&weights: none = php_default!(null))
    ) -> bool),
    php_function!("standard", "getmxrr" => dns_get_mx(
        php_param!(hostname: string),
        php_param!(&hosts: none),
        php_param!(&weights: none = php_default!(null))
    ) -> bool),
    php_function!("standard", setcookie(
        php_param!(name: string),
        php_param!(value: string = ("''", crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b""))))),
        php_param!(expires_or_options: (int|array) = php_default!(0)),
        php_param!(path: string = ("''", crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b""))))),
        php_param!(domain: string = ("''", crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b""))))),
        php_param!(secure: bool = php_default!(false)),
        php_param!(httponly: bool = php_default!(false))
    ) -> bool),
    php_function!("standard", setrawcookie(
        php_param!(name: string),
        php_param!(value: string = ("''", crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b""))))),
        php_param!(expires_or_options: (int|array) = php_default!(0)),
        php_param!(path: string = ("''", crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b""))))),
        php_param!(domain: string = ("''", crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b""))))),
        php_param!(secure: bool = php_default!(false)),
        php_param!(httponly: bool = php_default!(false))
    ) -> bool),
    php_function!("standard", stream_wrapper_register(
        php_param!(protocol: string),
        php_param!(class: string),
        php_param!(flags: int = php_default!(0))
    ) -> bool),
    php_function!("standard", "stream_register_wrapper" => stream_wrapper_register(
        php_param!(protocol: string),
        php_param!(class: string),
        php_param!(flags: int = php_default!(0))
    ) -> bool),
    php_function!("standard", stream_wrapper_unregister(php_param!(protocol: string)) -> bool),
    php_function!("standard", stream_wrapper_restore(php_param!(protocol: string)) -> bool),
    php_function!("standard", stream_copy_to_stream(
        php_param!(from: none),
        php_param!(to: none),
        php_param!(length: (null|int) = php_default!(null)),
        php_param!(offset: int = php_default!(0))
    ) -> (false|int)),
    php_function!("standard", openlog(
        php_param!(prefix: string),
        php_param!(flags: int),
        php_param!(facility: int)
    ) -> true),
    php_function!("standard", closelog() -> true),
    php_function!("standard", "syslog" => syslog_fn(php_param!(priority: int), php_param!(message: string)) -> true),
    php_function!("standard", net_get_interfaces() -> (false|array)),
];

#[cfg(test)]
mod tests {
    use super::*;

    /// `setcookie()` uses SAPI_HEADER_ADD, so consecutive cookies all reach
    /// the response; `header()` uses REPLACE and keeps only the last line.
    #[test]
    fn setcookie_stacks_headers() {
        let mut vm = Vm::new();
        vm.sapi_header_keep = true;
        for name in ["a", "b", "c"] {
            let mut args = CallArgs::from(vec![Zval::from(name), Zval::from("v")]);
            setcookie(&mut vm, &mut args);
        }
        let cookies: Vec<_> = vm
            .headers
            .iter()
            .filter(|h| h.starts_with(b"Set-Cookie: "))
            .collect();
        assert_eq!(cookies.len(), 3);
        assert!(cookies[0].starts_with(b"Set-Cookie: a="));
        assert!(cookies[2].starts_with(b"Set-Cookie: c="));

        // header()'s default REPLACE still collapses same-named lines.
        vm.headers.clear();
        vm.header_op(b"Set-Cookie: x=1");
        vm.header_op(b"Set-Cookie: y=2");
        assert_eq!(vm.headers.len(), 1);
    }
}
