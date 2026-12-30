//! Darwin routes record lookups through mDNSResponder. Use its system
//! interface so scoped resolvers, VPNs and .local follow the host's policy.
//! Search ordering and the DNS packet consumed by PHP are built in Rust.

use super::super::{HOST_NOT_FOUND, NO_DATA, NO_RECOVERY, T_CNAME, T_PTR, TRY_AGAIN};
use super::{Answer, IN, MAX_PACKET, question, wire_name};
use std::ffi::{CStr, CString, c_char, c_void};
use std::ptr;
use std::time::{Duration, Instant};

const MORE_COMING: u32 = 1;
const RETURN_INTERMEDIATES: u32 = 0x1000;
const MAX_SEARCH: usize = 6;

// Prefixes of dns_config_t and dns_resolver_t in the system dnsinfo.h.
// They are packed to four-byte alignment even on 64-bit systems.
#[repr(C, packed(4))]
struct Config {
    count: i32,
    resolvers: *const *const Resolver,
}

#[repr(C, packed(4))]
struct Resolver {
    domain: *const c_char,
    nameserver_count: i32,
    nameservers: *const c_void,
    port: u16,
    search_count: i32,
    search: *const *const c_char,
}

type Service = *mut c_void;
type Reply = unsafe extern "C" fn(
    Service,
    u32,
    u32,
    i32,
    *const c_char,
    u16,
    u16,
    u16,
    *const c_void,
    u32,
    *mut c_void,
);

// All of these are supplied by libSystem. The query callback runs
// synchronously inside DNSServiceProcessResult on the calling thread.
unsafe extern "C" {
    fn dns_configuration_copy() -> *mut Config;
    fn dns_configuration_free(config: *mut Config);
    fn DNSServiceQueryRecord(
        service: *mut Service,
        flags: u32,
        interface: u32,
        name: *const c_char,
        ty: u16,
        class: u16,
        reply: Reply,
        context: *mut c_void,
    ) -> i32;
    fn DNSServiceRefSockFD(service: Service) -> i32;
    fn DNSServiceProcessResult(service: Service) -> i32;
    fn DNSServiceRefDeallocate(service: Service);
}

fn search_list() -> Vec<Vec<u8>> {
    let mut suffixes = Vec::new();
    // SAFETY: the system owns the pointer arrays and strings until free.
    // Copy the strings before releasing the configuration snapshot.
    unsafe {
        let config = dns_configuration_copy();
        if config.is_null() {
            return suffixes;
        }
        let resolvers = (*config).resolvers;
        if (*config).count > 0 && !resolvers.is_null() {
            let primary = resolvers.read_unaligned();
            if !primary.is_null() {
                let search = (*primary).search;
                if !search.is_null() {
                    for i in 0..((*primary).search_count.max(0) as usize).min(MAX_SEARCH) {
                        let suffix = search.add(i).read_unaligned();
                        if !suffix.is_null() {
                            suffixes.push(CStr::from_ptr(suffix).to_bytes().to_vec());
                        }
                    }
                }
                let domain = (*primary).domain;
                if suffixes.is_empty() && !domain.is_null() {
                    let mut suffix = CStr::from_ptr(domain).to_bytes();
                    while let Some(short) = suffix.strip_suffix(b".") {
                        suffix = short;
                    }
                    while !suffix.is_empty() {
                        suffixes.push(suffix.to_vec());
                        let Some(dot) = suffix.iter().position(|b| *b == b'.') else {
                            break;
                        };
                        suffix = &suffix[dot + 1..];
                        if !suffix.contains(&b'.') {
                            break;
                        }
                    }
                }
            }
        }
        dns_configuration_free(config);
    }
    suffixes
}

struct Request(Service);

impl Drop for Request {
    fn drop(&mut self) {
        // SAFETY: only a successful query constructs a Request.
        unsafe { DNSServiceRefDeallocate(self.0) };
    }
}

struct Response {
    packet: Vec<u8>,
    last_type: u16,
    more: bool,
    error: i32,
}

impl Response {
    fn record(&mut self, name: &[u8], ty: u16, class: u16, ttl: u32, data: &[u8]) {
        let Some(owner) = wire_name(name) else { return };
        if self.packet.len() + owner.len() + 10 + data.len() > MAX_PACKET {
            return;
        }
        self.packet.extend_from_slice(&owner);
        self.packet.extend_from_slice(&ty.to_be_bytes());
        self.packet.extend_from_slice(&class.to_be_bytes());
        self.packet.extend_from_slice(&ttl.to_be_bytes());
        self.packet
            .extend_from_slice(&(data.len() as u16).to_be_bytes());
        self.packet.extend_from_slice(data);
        let count = u16::from_be_bytes([self.packet[6], self.packet[7]]);
        self.packet[6..8].copy_from_slice(&(count + 1).to_be_bytes());
        self.last_type = ty;
    }
}

unsafe extern "C" fn reply(
    _service: Service,
    flags: u32,
    _interface: u32,
    error: i32,
    fullname: *const c_char,
    ty: u16,
    class: u16,
    len: u16,
    data: *const c_void,
    ttl: u32,
    context: *mut c_void,
) {
    // SAFETY: lookup keeps the Response alive for the lifetime of Request.
    let response = unsafe { &mut *context.cast::<Response>() };
    response.more = flags & MORE_COMING != 0;
    response.error = error;
    if error != 0 || fullname.is_null() || (len != 0 && data.is_null()) {
        return;
    }
    // SAFETY: on success DNS-SD supplies a terminated owner name and len
    // readable bytes of uncompressed RDATA for the duration of the callback.
    let name = unsafe { CStr::from_ptr(fullname) }.to_bytes();
    let bytes = if len == 0 {
        &[]
    } else {
        unsafe { std::slice::from_raw_parts(data.cast(), len as usize) }
    };
    response.record(name, ty, class, ttl, bytes);
}

fn status(code: i32) -> i32 {
    match code {
        -65537 => NO_RECOVERY,
        -65538 => HOST_NOT_FOUND,
        -65554 => NO_DATA,
        -65568 => TRY_AGAIN,
        _ => -1,
    }
}

fn timeout() -> Duration {
    let _guard = crate::builtins::errfuncs::env_lock();
    let number = |key| std::env::var(key).ok()?.parse::<u32>().ok();
    let seconds = number("RES_RETRY_TIMEOUT")
        .unwrap_or(0)
        .saturating_mul(number("RES_RETRY").unwrap_or(2));
    Duration::from_secs(if seconds == 0 { 30 } else { seconds.into() })
}

fn lookup(name: &[u8], ty: u16) -> Result<Answer, i32> {
    // DNS-SD accepts some escaped names that cannot be represented by
    // the stricter wire encoder. Its replies contain uncompressed RDATA,
    // so the synthetic packet can omit the question in that case.
    let mut packet = match question(name, ty) {
        Some(packet) => packet,
        None if name.contains(&b'\\') => vec![0; super::HFIXEDSZ],
        None => return Err(0),
    };
    packet[2] |= 0x80;
    let name = CString::new(name).map_err(|_| NO_RECOVERY)?;
    let mut response = Response {
        packet,
        last_type: 0,
        more: false,
        error: 0,
    };
    let mut service = ptr::null_mut();
    // SAFETY: the name and context outlive the request. No dispatch queue
    // is installed, so the callback cannot race with inspection below.
    let result = unsafe {
        DNSServiceQueryRecord(
            &mut service,
            RETURN_INTERMEDIATES,
            0,
            name.as_ptr(),
            ty,
            IN,
            reply,
            ptr::from_mut(&mut response).cast(),
        )
    };
    if result != 0 {
        return Err(0);
    }
    let request = Request(service);
    // SAFETY: the request owns the live DNS-SD connection.
    let fd = unsafe { DNSServiceRefSockFD(request.0) };
    if fd < 0 {
        return Err(NO_RECOVERY);
    }
    let deadline = Instant::now() + timeout();
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero()
            || !crate::net::poll_ready(fd, false, Some(remaining)).map_err(|_| NO_RECOVERY)?
        {
            if response.last_type == 0 {
                return Err(TRY_AGAIN);
            }
            break;
        }
        // SAFETY: the descriptor is ready and the callback has exclusive
        // access to response while the system processes this batch.
        let rc = unsafe { DNSServiceProcessResult(request.0) };
        if rc != 0 || response.error != 0 {
            if response.last_type == 0 {
                return Err(status(if rc == 0 { response.error } else { rc }));
            }
            break;
        }
        if !response.more
            && response.last_type != 0
            && (response.last_type != T_CNAME as u16 || ty == T_CNAME as u16)
        {
            break;
        }
    }
    Ok(Answer {
        buf: response.packet,
    })
}

pub(super) fn search(name: &[u8], ty: u16) -> Result<Answer, i32> {
    if name.ends_with(b".") {
        return lookup(name, ty);
    }
    let mut error = HOST_NOT_FOUND;
    if name.contains(&b'.') || ty == T_PTR as u16 {
        match lookup(&[name, b"."].concat(), ty) {
            Err(err) if ty != T_PTR as u16 => error = err,
            other => return other,
        }
    }
    let suffixes = search_list();
    if suffixes.is_empty() {
        return lookup(name, ty);
    }
    for suffix in suffixes {
        let mut candidate = [name, b".", &suffix].concat();
        if !candidate.ends_with(b".") {
            candidate.push(b'.');
        }
        match lookup(&candidate, ty) {
            Ok(answer) => return Ok(answer),
            Err(err) => error = err,
        }
    }
    Err(error)
}
