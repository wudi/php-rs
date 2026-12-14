//! ext/standard/http_fopen_wrapper.c: the `http://` and `https://` wrapper.

use crate::args::Arguments as CallArgs;
use crate::array::ArrayHandle;
use std::rc::Rc;

#[cfg(not(target_os = "wasi"))]
use super::context::{get_option, notify, notify_progress_increment, notify_progress_init};
#[cfg(not(target_os = "wasi"))]
use super::streams::Opened;
#[cfg(not(target_os = "wasi"))]
use super::uri::HttpParser;
use super::{arg, has_arg};
use crate::array::{Key, ZArray};
use crate::builtins::string::url_encode;
#[cfg(not(target_os = "wasi"))]
use crate::byte_buffer::ByteBuffer;
#[cfg(not(target_os = "wasi"))]
use crate::net;
use crate::object::ZObj;
#[cfg(not(target_os = "wasi"))]
use crate::resource::StreamData;
use crate::vm::Vm;
use crate::vm::objects::check_protected;
use crate::zval::{ZStr, Zval};

#[cfg(not(target_os = "wasi"))]
const REDIRECT_MAX: i64 = 20;
#[cfg(not(target_os = "wasi"))]
const MAX_LOCATION: usize = 8182;
/// `sizeof(tmp_line) - 1` is the get_line maxlen (127); php_stream_get_line
/// then keeps at most `maxlen - 1` bytes, so a status line is 126 bytes.
#[cfg(not(target_os = "wasi"))]
const STATUS_MAX: usize = 126;
/// `(double) PHP_TIMEOUT_ULL_MAX / 1000000.0`
#[cfg(not(target_os = "wasi"))]
const TIMEOUT_MAX: f64 = u64::MAX as f64 / 1000000.0;

#[cfg(not(target_os = "wasi"))]
const HEADER_INIT: u32 = 1;
#[cfg(not(target_os = "wasi"))]
const REDIRECTED: u32 = 2;
#[cfg(not(target_os = "wasi"))]
const KEEP_METHOD: u32 = 4;
#[cfg(not(target_os = "wasi"))]
const STRIP_AUTH: u32 = 8;

#[cfg(not(target_os = "wasi"))]
const H_USER_AGENT: u32 = 1;
#[cfg(not(target_os = "wasi"))]
const H_HOST: u32 = 2;
#[cfg(not(target_os = "wasi"))]
const H_AUTH: u32 = 4;
#[cfg(not(target_os = "wasi"))]
const H_FROM: u32 = 8;
#[cfg(not(target_os = "wasi"))]
const H_CONTENT_LENGTH: u32 = 16;
#[cfg(not(target_os = "wasi"))]
const H_TYPE: u32 = 32;
#[cfg(not(target_os = "wasi"))]
const H_CONNECTION: u32 = 64;

/// The `dechunk` read filter's state machine (ext/standard/filters.c:1699).
#[derive(Clone, Copy, PartialEq)]
enum DState {
    SizeStart,
    Size,
    SizeExt,
    SizeCr,
    SizeLf,
    Body,
    BodyCr,
    BodyLf,
    Trailer,
    Error,
}

#[derive(Clone)]
pub struct Dechunk {
    state: DState,
    size: usize,
}

impl Dechunk {
    pub fn for_filter() -> Dechunk {
        Self::new()
    }

    fn new() -> Dechunk {
        Dechunk {
            state: DState::SizeStart,
            size: 0,
        }
    }

    /// Decode one buffer, carrying the state machine across calls.
    pub fn feed(&mut self, input: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        let end = input.len();
        let mut p = 0;
        while p < end {
            match self.state {
                DState::SizeStart | DState::Size => {
                    if self.state == DState::SizeStart {
                        self.size = 0;
                    }
                    while p < end {
                        let c = input[p];
                        let digit = match c {
                            b'0'..=b'9' => Some(c - b'0'),
                            b'A'..=b'F' => Some(c - b'A' + 10),
                            b'a'..=b'f' => Some(c - b'a' + 10),
                            _ => None,
                        };
                        let Some(d) = digit else {
                            self.state = if self.state == DState::SizeStart {
                                DState::Error
                            } else {
                                DState::SizeExt
                            };
                            break;
                        };
                        if self.size > usize::MAX / 16 {
                            self.state = DState::Error;
                            break;
                        }
                        self.size = self.size * 16 + d as usize;
                        self.state = DState::Size;
                        p += 1;
                    }
                    if self.state == DState::Error {
                        continue;
                    }
                    if p == end {
                        return out;
                    }
                    self.state = DState::SizeExt;
                }
                DState::SizeExt => {
                    while p < end && input[p] != b'\r' && input[p] != b'\n' {
                        p += 1;
                    }
                    if p == end {
                        return out;
                    }
                    self.state = DState::SizeCr;
                }
                DState::SizeCr => {
                    if input[p] == b'\r' {
                        p += 1;
                        if p == end {
                            self.state = DState::SizeLf;
                            return out;
                        }
                    }
                    self.state = DState::SizeLf;
                }
                DState::SizeLf => {
                    if input[p] == b'\n' {
                        p += 1;
                        if self.size == 0 {
                            self.state = DState::Trailer;
                            continue;
                        }
                        if p == end {
                            self.state = DState::Body;
                            return out;
                        }
                    } else {
                        self.state = DState::Error;
                        continue;
                    }
                    self.state = DState::Body;
                }
                DState::Body => {
                    let avail = end - p;
                    if avail >= self.size {
                        out.extend_from_slice(&input[p..p + self.size]);
                        p += self.size;
                        if p == end {
                            self.state = DState::BodyCr;
                            return out;
                        }
                    } else {
                        out.extend_from_slice(&input[p..]);
                        self.size -= avail;
                        return out;
                    }
                    self.state = DState::BodyCr;
                }
                DState::BodyCr => {
                    if input[p] == b'\r' {
                        p += 1;
                        if p == end {
                            self.state = DState::BodyLf;
                            return out;
                        }
                    }
                    self.state = DState::BodyLf;
                }
                DState::BodyLf => {
                    if input[p] == b'\n' {
                        p += 1;
                        self.state = DState::SizeStart;
                        continue;
                    }
                    self.state = DState::Error;
                }
                DState::Trailer => p = end,
                DState::Error => {
                    out.extend_from_slice(&input[p..]);
                    return out;
                }
            }
        }
        out
    }
}

/// A connected http response before it is wrapped in a `Stream`.
#[cfg(not(target_os = "wasi"))]
struct HttpStream {
    sock: net::NetSocket,
    /// the response body that arrived together with the headers
    rbuf: Vec<u8>,
    dechunk: Option<Dechunk>,
    reused: bool,
}

#[derive(PartialEq, Eq)]
#[cfg(not(target_os = "wasi"))]
pub(super) struct SoapOrigin {
    scheme: Vec<u8>,
    host: Vec<u8>,
    port: u16,
    nodelay: bool,
    #[cfg(feature = "ext-openssl")]
    tls: Option<Box<net::TlsOptions>>,
}

#[cfg(not(target_os = "wasi"))]
pub(crate) struct SoapConnection {
    origin: SoapOrigin,
    socket: net::NetSocket,
}

/// SOAP owns its traces and response cookies. It uses the HTTP transport
/// without publishing the wrapper's response headers as PHP globals.
#[derive(Default)]
#[cfg(not(target_os = "wasi"))]
pub(crate) struct SoapExchange<'a> {
    pub trace: bool,
    pub keep_alive: bool,
    pub want_response: bool,
    pub sent: bool,
    pub received_headers: bool,
    pub status: i32,
    pub write_failed: bool,
    pub redirect_error: Option<&'static str>,
    pub request_headers: Vec<u8>,
    /// `get_http_headers` builds a smart_str; charge growth like zend_string.
    pub response_headers: ByteBuffer,
    /// Payload capacity already charged for `response_headers` (huge frealloc).
    pub response_headers_charged: usize,
    pub response_url: Vec<u8>,
    pub redirect_headers: Option<&'a SoapRedirectHeaders<'a>>,
    #[cfg(feature = "ext-soap")]
    pub authenticate: Option<&'a SoapChallenge<'a>>,
    pub connection: Option<SoapConnection>,
    pub reused_connection: bool,
    pub(super) framing: Option<SoapBody>,
    pub(super) response_origin: Option<SoapOrigin>,
    pub(super) remaining_redirects: i64,
}

#[cfg(not(target_os = "wasi"))]
type SoapRedirectHeaders<'a> = dyn Fn(&[u8], &[u8], &[u8]) -> Vec<u8> + 'a;
#[cfg(feature = "ext-soap")]
type SoapChallenge<'a> = dyn Fn(&[u8], &[u8]) -> bool + 'a;

#[cfg(not(target_os = "wasi"))]
pub(super) enum SoapBody {
    Length(u64),
    Chunked,
    UntilClose,
}

#[cfg(feature = "ext-soap")]
#[cfg(not(target_os = "wasi"))]
pub(crate) fn soap_request(
    vm: &mut Vm,
    path: &[u8],
    context: Zval,
    exchange: &mut SoapExchange<'_>,
) -> Option<ZStr> {
    let mode = b"rb";
    let function = vm.current_function_name();
    let ctx = Some(context);
    exchange.reused_connection = exchange.connection.is_some();
    let result = wrap(
        vm,
        path,
        mode,
        &ctx,
        &function,
        REDIRECT_MAX,
        HEADER_INIT,
        &mut ZArray::new(),
        &mut Vec::new(),
        &mut false,
        Some(exchange),
    )?;
    let body = read_soap_response(
        vm,
        &exchange.response_url.clone(),
        &ctx,
        &function,
        result,
        exchange,
    )?;
    if exchange.want_response
        && exchange.status == 401
        && exchange
            .authenticate
            .is_some_and(|challenge| challenge(&exchange.response_url, &exchange.response_headers))
    {
        let retry_url = exchange.response_url.clone();
        let result = wrap(
            vm,
            &retry_url,
            mode,
            &ctx,
            &function,
            exchange.remaining_redirects.max(1),
            REDIRECTED | KEEP_METHOD,
            &mut ZArray::new(),
            &mut Vec::new(),
            &mut false,
            Some(exchange),
        )?;
        return read_soap_response(
            vm,
            &exchange.response_url.clone(),
            &ctx,
            &function,
            result,
            exchange,
        );
    }
    Some(body)
}

#[cfg(not(target_os = "wasi"))]
fn read_soap_response(
    vm: &mut Vm,
    path: &[u8],
    ctx: &Option<Zval>,
    function: &str,
    result: HttpStream,
    exchange: &mut SoapExchange<'_>,
) -> Option<ZStr> {
    let mut opened = Opened::new(
        StreamData::Net(result.sock),
        Some("http"),
        "tcp_socket/ssl",
        b"rb",
    );
    opened.rbuf = result.rbuf;
    opened.dechunk = result.dechunk;
    opened.context = ctx.clone();
    let mut stream = opened.into_stream(vm, path, true, false, function);
    if !result.reused {
        super::streams::burn_stream_id(vm, &stream);
    }
    if !exchange.want_response {
        return Some(ZStr::empty());
    }
    let body = match exchange.framing.take()? {
        SoapBody::Length(length) => read_soap_length(vm, &mut stream, length)?,
        SoapBody::Chunked => read_soap_chunks(vm, &mut stream)?,
        SoapBody::UntilClose => read_soap_until_close(vm, &mut stream)?,
    };
    if let Some(origin) = exchange.response_origin.take()
        && stream.unread_bytes() == 0
        && let StreamData::Net(socket) = stream.data
    {
        exchange.connection = Some(SoapConnection { origin, socket });
    }
    Some(ZStr::from_buffer(body))
}

/// `get_http_body` Content-Length branch: `zend_string_falloc(len, fallible)`.
#[cfg(not(target_os = "wasi"))]
fn read_soap_length(
    vm: &mut Vm,
    stream: &mut crate::resource::Stream,
    length: u64,
) -> Option<ByteBuffer> {
    if length == 0 {
        return Some(ByteBuffer::new());
    }
    if length >= isize::MAX as u64 {
        return None;
    }
    let len = length as usize;
    // Preflight the zend_string request before reading; a 2 GiB Content-Length
    // must trip memory_limit even when the peer sends an empty body.
    if crate::mem::demand_string_bytes(len) {
        return None;
    }
    let body = super::fs::read_body(vm, stream, 0, Some(length)).ok()?;
    if body.len() as u64 != length {
        return None;
    }
    Some(body)
}

#[cfg(not(target_os = "wasi"))]
fn read_soap_chunks(vm: &mut Vm, stream: &mut crate::resource::Stream) -> Option<ByteBuffer> {
    let mut body = ByteBuffer::new();
    loop {
        stream.chunk_size = crate::resource::CHUNK_SIZE;
        let line = stream.get_line(crate::resource::CHUNK_SIZE, vm)?;
        if !line.ends_with(b"\n") {
            return None;
        }
        let end = line.iter().take_while(|b| b.is_ascii_hexdigit()).count();
        let length = u32::from_str_radix(std::str::from_utf8(&line[..end]).ok()?, 16).ok()?;
        if length == 0 {
            while let Some(trailer) = stream.get_line(crate::resource::CHUNK_SIZE, vm) {
                match trailer.as_slice() {
                    b"\r\n" | b"\n" => return Some(body),
                    [] => break,
                    _ => {}
                }
            }
            return None;
        }
        // php_http.c: zend_string_safe_falloc / falloc of the chunk size first.
        if crate::mem::demand_string_bytes(length as usize) {
            return None;
        }
        let chunk = super::fs::read_body(vm, stream, 0, Some(u64::from(length))).ok()?;
        if chunk.len() != length as usize
            || !matches!(stream.get_line(3, vm)?.as_slice(), b"\r\n" | b"\n")
        {
            return None;
        }
        body.extend_from_slice(&chunk);
        if crate::mem::overflow_pending() {
            return None;
        }
    }
}

/// `ZEND_MM_ALIGNED_SIZE(_ZSTR_STRUCT_SIZE(0))` overhead on a growing string.
#[cfg(not(target_os = "wasi"))]
const SOAP_ZSTR_OVERHEAD: usize = 25;

#[cfg(not(target_os = "wasi"))]
fn soap_align_page(n: usize) -> usize {
    let page = crate::mem::real_page();
    n.saturating_add(page - 1) & !(page - 1)
}

/// Page-aligned frealloc delta for a SOAP smart_str / zend_string buffer.
#[cfg(not(target_os = "wasi"))]
fn soap_string_grow_delta(charged: usize, new_cap: usize) -> usize {
    if new_cap <= charged {
        return 0;
    }
    let old_req = charged.saturating_add(SOAP_ZSTR_OVERHEAD);
    let new_req = new_cap.saturating_add(SOAP_ZSTR_OVERHEAD);
    // Charge as huge from the first page so growth near memory_limit reports
    // a page delta (16384 on Apple Silicon), not a fresh CHUNK (2097152).
    let old_mapped = if charged == 0 {
        0
    } else {
        soap_align_page(old_req)
    };
    soap_align_page(new_req).saturating_sub(old_mapped)
}

/// Preflight only (`zend_mm_check_limit`); does not charge.
#[cfg(not(target_os = "wasi"))]
fn soap_string_grow_ok(charged: usize, new_cap: usize) -> bool {
    if crate::mem::overflow_pending() {
        return false;
    }
    let delta = soap_string_grow_delta(charged, new_cap);
    delta == 0 || !crate::mem::demand_add(delta)
}

/// `zend_string_safe_frealloc` / smart_str growth for SOAP HTTP buffers.
///
/// Physical `Vec` realloc can lose Zend's in-place large-run identity and open
/// a fresh 2 MiB chunk (wrong `tried to allocate`). Charge page-aligned huge
/// deltas explicitly and keep the Rust buffer paused.
#[cfg(not(target_os = "wasi"))]
fn soap_string_charge_to(charged: &mut usize, new_cap: usize) -> bool {
    if new_cap <= *charged {
        return true;
    }
    if crate::mem::overflow_pending() {
        return false;
    }
    let delta = soap_string_grow_delta(*charged, new_cap);
    if delta > 0 && crate::mem::note_huge_bytes(delta) {
        return false;
    }
    *charged = new_cap;
    !crate::mem::overflow_pending()
}

#[cfg(not(target_os = "wasi"))]
fn soap_string_release(charged: usize) {
    if charged == 0 {
        return;
    }
    let mapped = soap_align_page(charged.saturating_add(SOAP_ZSTR_OVERHEAD));
    crate::mem::release_huge_bytes(mapped);
}

/// Grow a paused SOAP string buffer; charges like fallible zend_string frealloc.
#[cfg(not(target_os = "wasi"))]
fn soap_buf_reserve(bytes: &mut Vec<u8>, charged: &mut usize, need: usize) -> bool {
    if need >= isize::MAX as usize {
        return false;
    }
    if need > *charged && !soap_string_charge_to(charged, need) {
        return false;
    }
    let _pause = crate::mem::pause();
    if bytes.capacity() < need {
        bytes.reserve_exact(need - bytes.capacity());
    }
    true
}

/// `get_http_body` Connection: close branch — grow by 4096 with fallible frealloc.
#[cfg(not(target_os = "wasi"))]
fn read_soap_until_close(vm: &mut Vm, stream: &mut crate::resource::Stream) -> Option<ByteBuffer> {
    let mut bytes = Vec::new();
    let mut charged = 0usize;
    loop {
        let grow_to = bytes.len().saturating_add(4096);
        if !soap_buf_reserve(&mut bytes, &mut charged, grow_to) {
            soap_string_release(charged);
            return None;
        }
        // Zend writes into the falloc'd string; exclude the temporary OS read.
        stream.chunk_size = 4096;
        let chunk = {
            let _pause = crate::mem::pause();
            stream.read_some(4096, vm)
        };
        match chunk {
            Some(chunk) if chunk.is_empty() => break,
            Some(chunk) => {
                let _pause = crate::mem::pause();
                bytes.extend_from_slice(&chunk);
            }
            None => break,
        }
        if stream.eof(vm) {
            break;
        }
    }
    // Keep the frealloc charge for the live body string (legacy ByteBuffer
    // does not release it; request shutdown clears the model).
    let _ = charged;
    Some(ByteBuffer::from(bytes))
}

/// `php_stream_url_wrap_http` (http_fopen_wrapper.c:1279).
#[cfg(not(target_os = "wasi"))]
pub(crate) fn open_http(
    vm: &mut Vm,
    path: &[u8],
    mode: &[u8],
    ctx: &Option<Zval>,
    fname: &str,
) -> Result<Opened, Vec<String>> {
    // zval_ptr_dtor(&BG(last_http_headers)); ZVAL_UNDEF(...)
    vm.ext.last_http_headers = None;
    let mut headers = ZArray::new();
    let mut errors = Vec::new();
    let mut sent = false;
    let r = wrap(
        vm,
        path,
        mode,
        ctx,
        fname,
        REDIRECT_MAX,
        HEADER_INIT,
        &mut headers,
        &mut errors,
        &mut sent,
        None,
    );
    // `if (!Z_ISUNDEF_P(headers))`: the array exists once the request was sent
    if sent {
        let arr = Zval::arr(headers);
        vm.ext.last_http_headers = Some(arr.clone());
        set_local_var(vm, b"http_response_header", arr.clone());
        if let Some(h) = r {
            let mut o = Opened::new(
                StreamData::Net(h.sock),
                Some("http"),
                "tcp_socket/ssl",
                mode,
            );
            o.wrapper_data = Some(Rc::new(vec![(ZStr::from("wrapper_data"), arr)]));
            o.rbuf = h.rbuf;
            o.dechunk = h.dechunk;
            o.context = ctx.clone();
            return Ok(o);
        }
    }
    match r {
        Some(_) => unreachable!(),
        None => Err(errors),
    }
}

/// `zend_set_local_var_str(name, ..., value, 0)`: write the variable only if
/// the nearest user frame already has a slot for it.
#[cfg(not(target_os = "wasi"))]
fn set_local_var(vm: &mut Vm, name: &[u8], v: Zval) {
    let Some(fi) = vm.user_frame_idx() else {
        return;
    };
    let exists = {
        let f = &vm.frames[fi];
        f.oa.as_ref().is_some_and(|oa| oa.var_index(name).is_some())
            || f.sym().is_some_and(|s| s.get_str(name).is_some())
    };
    if exists {
        drop(vm.var_replace(fi, name, v));
    }
}

#[cfg(feature = "ext-openssl")]
type ProxyAddress = (Vec<u8>, u16, Option<Vec<u8>>);

#[allow(clippy::too_many_arguments)]
#[cfg(not(target_os = "wasi"))]
fn connect(
    vm: &mut Vm,
    host: &[u8],
    port: u16,
    timeout: Option<std::time::Duration>,
    nodelay: bool,
    use_ssl: bool,
    fname: &str,
    errors: &mut Vec<String>,
    soap: bool,
    #[cfg(feature = "ext-openssl")] tls: Option<&net::TlsOptions>,
    // `(proxy host, proxy port, Proxy-Authorization line)` when the context
    // routes the request through an HTTP proxy (http_fopen_wrapper.c:507).
    #[cfg(feature = "ext-openssl")] proxy: Option<&ProxyAddress>,
) -> Option<net::NetSocket> {
    // HTTPS through a proxy connects to the proxy plainly; the TLS handshake
    // happens only after the CONNECT tunnel is up.
    #[cfg(feature = "ext-openssl")]
    let (conn_host, conn_port): (&[u8], u16) = match (use_ssl, proxy) {
        (true, Some((h, p, _))) => (h.as_slice(), *p),
        _ => (host, port),
    };
    #[cfg(not(feature = "ext-openssl"))]
    let (conn_host, conn_port): (&[u8], u16) = (host, port);
    let sock = match net::connect_opt(net::Family::Tcp, conn_host, conn_port, timeout, nodelay) {
        Ok(s) => s,
        Err((_, msg)) => {
            // php_stream_xport_create allocates the socket stream before the
            // connect, so the failed attempt still spends a resource id
            crate::resource::burn_resource_id(vm);
            // streams.c prints a resolution failure as its own warning first
            if !soap && msg.starts_with("php_network_getaddresses:") {
                vm.warn(format!("{fname}(): {msg}"));
            }
            errors.push(msg);
            return None;
        }
    };
    let sock = if use_ssl {
        #[cfg(not(feature = "ext-openssl"))]
        {
            return None;
        }
        #[cfg(feature = "ext-openssl")]
        {
            let net::Sock::Tcp(s) = sock else {
                unreachable!()
            };
            // http_fopen_wrapper.c:571: send the CONNECT request and drain the
            // proxy's response before the handshake. A short write is fatal;
            // the response status itself is not checked.
            let s = if let Some((_, _, auth)) = proxy {
                let mut tunnel = net::NetSocket::new(net::Sock::Tcp(s));
                tunnel.timeout = timeout;
                let established = proxy_connect(&mut tunnel, host, port, auth.as_deref());
                let net::Sock::Tcp(s) = tunnel.sock else {
                    unreachable!()
                };
                if !established {
                    errors.push("Cannot connect to HTTPS server through proxy".into());
                    return None;
                }
                s
            } else {
                s
            };
            let mut o = tls.expect("HTTPS initializes TLS options").clone();
            // setup_crypto's verification step (cafile/capath) runs before the
            // handshake; its failure is the connect failure
            if !super::sockets::resolve_cafile(vm, &mut o) {
                if !soap {
                    proxy_crypto_failed(fname, vm, proxy.is_some(), errors);
                }
                return None;
            }
            let name = o.peer_name.clone().unwrap_or_else(|| {
                String::from_utf8_lossy(host)
                    .trim_end_matches('.')
                    .to_string()
            });
            match net::tls_handshake(s, name.as_bytes(), &o, timeout) {
                Ok(t) => net::Sock::Tls(Box::new(t)),
                Err((_, _, msg)) => {
                    if !soap {
                        if !msg.is_empty() {
                            vm.warn(format!("{fname}(): {msg}"));
                        }
                        proxy_crypto_failed(fname, vm, proxy.is_some(), errors);
                    }
                    return None;
                }
            }
        }
    } else {
        sock
    };
    Some(net::NetSocket::new(sock))
}

/// `php_stream_url_wrap_http_ex`.
#[allow(clippy::too_many_arguments)]
#[cfg(not(target_os = "wasi"))]
fn wrap(
    vm: &mut Vm,
    path: &[u8],
    mode: &[u8],
    ctx: &Option<Zval>,
    fname: &str,
    redirect_max: i64,
    flags: u32,
    headers: &mut ZArray,
    errors: &mut Vec<String>,
    sent: &mut bool,
    mut soap: Option<&mut SoapExchange<'_>>,
) -> Option<HttpStream> {
    if let Some(exchange) = soap.as_deref_mut() {
        exchange.sent = false;
        exchange.received_headers = false;
    }
    if redirect_max < 1 {
        errors.push("Redirection limit reached, aborting".into());
        return None;
    }
    let header_init = flags & HEADER_INIT != 0;
    let redirected = flags & REDIRECTED != 0;
    let keep_method = flags & KEEP_METHOD != 0;

    // http_fopen_wrapper.c:439: php_stream_context_get_uri_parser resolves the
    // option to a registered parser; an unknown class (or a non-string value)
    // throws a ValueError before the URL is parsed
    let parser = match ctx
        .as_ref()
        .and_then(|c| get_option(vm, c, "http", "uri_parser_class"))
    {
        None | Some(Zval::Null) => HttpParser::ParseUrl,
        Some(Zval::Str(s)) => match s.as_bytes() {
            b"parse_url" => HttpParser::ParseUrl,
            b"Uri\\Rfc3986\\Uri" => HttpParser::Rfc3986,
            b"Uri\\WhatWg\\Url" => HttpParser::WhatWg,
            _ => HttpParser::Invalid,
        },
        Some(_) => HttpParser::Invalid,
    };
    if matches!(parser, HttpParser::Invalid) {
        vm.value_error(format!(
            "{fname}(): Provided stream context has invalid value for the \"uri_parser_class\" option"
        ));
        return None;
    }
    // the chosen parser must accept the URL; one that rejects it logs nothing
    if !super::uri::http_parser_accepts(vm, path, parser) {
        errors.push("operation failed".into());
        return None;
    }
    let u = super::string::url_parse(path)?;
    let scheme = u.scheme.as_deref().unwrap_or_default();
    let use_ssl = scheme.len() > 4 && scheme[4].eq_ignore_ascii_case(&b's');
    if mode.iter().any(|c| b"awx+".contains(c)) {
        errors.push("HTTP wrapper does not support writeable connections".into());
        return None;
    }
    let request_fulluri = opt(vm, ctx, "request_fulluri").is_some_and(|v| truthy(&v));
    if request_fulluri && path.iter().any(|&c| c == b'\n' || c == b'\r') {
        errors.push("HTTP wrapper full URI path does not allow CR or LF characters".into());
        return None;
    }
    let host = u.host.as_deref().unwrap_or_default();
    if soap.is_some() && !crate::sandbox::check_net(vm, host) {
        return None;
    }
    let port = match u.port {
        Some(p) if p != 0 => p,
        _ => {
            if use_ssl {
                443
            } else {
                80
            }
        }
    };

    let timeout = match opt(vm, ctx, "timeout") {
        Some(v) => {
            let d = crate::vm::ops::to_double(&v);
            if d > TIMEOUT_MAX {
                errors.push(format!("timeout must be lower than {}", TIMEOUT_MAX as u64));
                return None;
            }
            // A negative tv_sec makes php_pollfd_for's timeout -1, i.e. wait
            // forever (php_network.h:171), so no timeout at all.
            if d < 0.0 {
                None
            } else {
                Some(net::dur(
                    d as i64,
                    ((d - (d as i64) as f64) * 1_000_000.0) as i64,
                ))
            }
        }
        None => {
            let secs = ini_str(vm, "default_socket_timeout")
                .parse::<f64>()
                .unwrap_or(60.0);
            Some(net::dur(secs as i64, 0))
        }
    };

    // http_fopen_wrapper.c:507: a non-empty "proxy" option sends the request
    // through that transport. HTTPS tunnels with an HTTP CONNECT first
    // (http_fopen_wrapper.c:571) and pins the TLS peer name to the target host,
    // so certificate checks and SNI use the origin rather than the proxy.
    let proxy = match opt(vm, ctx, "proxy") {
        Some(Zval::Str(s)) if !s.is_empty() => {
            parse_proxy(s.as_bytes()).map(|(h, p)| (h, p, proxy_authorization(vm, ctx)))
        }
        _ => None,
    };
    #[cfg(feature = "ext-openssl")]
    let reset_peer_name = if use_ssl && proxy.is_some() {
        match ctx.as_ref() {
            Some(c) if get_option(vm, c, "ssl", "peer_name").is_none() => {
                super::context::set_option_in(
                    vm,
                    c,
                    b"ssl",
                    b"peer_name",
                    &Zval::Str(ZStr::new(host.to_vec())),
                );
                true
            }
            _ => false,
        }
    } else {
        false
    };

    // php_stream_xport_create(STREAM_XPORT_CLIENT | STREAM_XPORT_CONNECT)
    let nodelay = ctx.as_ref().is_some_and(|c| {
        crate::builtins::context::get_option_deref(c, "socket", "tcp_nodelay")
            .is_some_and(|v| truthy(&v))
    });
    #[cfg(feature = "ext-openssl")]
    let tls = use_ssl.then(|| super::sockets::tls_options(vm, ctx, false));
    let can_reuse = proxy.is_none()
        && soap.as_ref().is_some_and(|exchange| exchange.keep_alive)
        && (!use_ssl
            || !ctx.as_ref().is_some_and(|context| {
                get_option(vm, context, "ssl", "peer_fingerprint").is_some()
            }));
    let origin = can_reuse.then(|| SoapOrigin {
        scheme: scheme.to_vec(),
        host: host.to_vec(),
        port,
        nodelay,
        #[cfg(feature = "ext-openssl")]
        tls: tls.clone().map(Box::new),
    });
    let cached = soap
        .as_deref_mut()
        .and_then(|exchange| exchange.connection.take())
        .filter(|cached| origin.as_ref() == Some(&cached.origin))
        .and_then(|mut cached| {
            cached
                .socket
                .is_idle_http_connection()
                .then_some(cached.socket)
        });
    let reused = cached.is_some();
    if let Some(exchange) = soap.as_deref_mut() {
        exchange.reused_connection &= reused;
    }
    let connected = if let Some(socket) = cached {
        Some(socket)
    } else {
        connect(
            vm,
            host,
            port,
            timeout,
            nodelay,
            use_ssl,
            fname,
            errors,
            soap.is_some(),
            #[cfg(feature = "ext-openssl")]
            tls.as_ref(),
            #[cfg(feature = "ext-openssl")]
            proxy.as_ref(),
        )
    };
    // The peer name was set only for the handshake; php-src removes it again
    // before the request returns (http_fopen_wrapper.c:649).
    #[cfg(feature = "ext-openssl")]
    if reset_peer_name && let Some(c) = ctx.as_ref() {
        super::context::unset_option_in(c, b"ssl", b"peer_name");
    }
    let mut sock = connected?;
    sock.timeout = timeout;

    // http_fopen_wrapper.c:649: the request is about to be sent
    notify(vm, ctx, 2, 0, None, 0, 0, 0);

    let redirect_max = if header_init {
        match opt(vm, ctx, "max_redirects") {
            Some(value) if soap.is_none() => crate::vm::ops::to_long(&value),
            Some(Zval::Long(limit)) => limit,
            Some(Zval::Str(value)) => match crate::vm::ops::is_numeric_str(&value, true) {
                Some(crate::vm::ops::NumInfo {
                    num: crate::vm::ops::Num::Long(limit),
                    ..
                }) => limit,
                _ => redirect_max,
            },
            _ => redirect_max,
        }
    } else {
        redirect_max
    };

    // ---- request -----------------------------------------------------------
    let mut req: Vec<u8> = Vec::new();
    let mut custom_method = false;
    if let Some(Zval::Str(m)) = opt(vm, ctx, "method") {
        let m = m.as_bytes();
        if !m.is_empty() && (!redirected || keep_method || m == b"GET" || m == b"HEAD") {
            custom_method = true;
            req.extend_from_slice(m);
            req.push(b' ');
        }
    }
    if !custom_method {
        req.extend_from_slice(b"GET ");
    }
    if request_fulluri {
        req.extend_from_slice(path);
    } else {
        match &u.path {
            Some(p) if !p.is_empty() => req.extend_from_slice(p),
            _ => req.push(b'/'),
        }
        if let Some(q) = &u.query {
            req.push(b'?');
            req.extend_from_slice(q);
        }
    }
    match opt(vm, ctx, "protocol_version") {
        Some(v) => req.extend_from_slice(
            format!(" HTTP/{:.1}\r\n", crate::vm::ops::to_double(&v)).as_bytes(),
        ),
        None => req.extend_from_slice(b" HTTP/1.1\r\n"),
    }

    let mut have = 0u32;
    let mut user_headers: Option<Vec<u8>> = None;
    let redirected_headers = soap
        .as_ref()
        .filter(|exchange| redirected && exchange.want_response)
        .and_then(|exchange| {
            let refresh = exchange.redirect_headers?;
            Some(Zval::from(refresh(
                &exchange.response_url,
                &exchange.response_headers,
                path,
            )))
        });
    if let Some(hv) = redirected_headers.or_else(|| opt(vm, ctx, "header")) {
        let raw = match &hv {
            Zval::Arr(a) => {
                let mut s = Vec::new();
                for (_, v) in a.iter() {
                    if let Zval::Str(x) = &*v {
                        s.extend_from_slice(x.as_bytes());
                        s.extend_from_slice(b"\r\n");
                    }
                }
                Some(s)
            }
            Zval::Str(s) if !s.is_empty() => Some(s.as_bytes().to_vec()),
            _ => None,
        };
        if let Some(mut raw) = raw {
            if soap.is_some() {
                if raw.ends_with(b"\r\n") {
                    raw.truncate(raw.len() - 2);
                }
            } else {
                php_trim(&mut raw);
            }
            if !raw.is_empty() {
                let mut lc = raw.to_ascii_lowercase();
                if !header_init && !keep_method {
                    strip_header(&mut raw, &mut lc, b"content-length");
                    strip_header(&mut raw, &mut lc, b"content-type");
                }
                if flags & STRIP_AUTH != 0 {
                    strip_header(&mut raw, &mut lc, b"authorization");
                    strip_header(&mut raw, &mut lc, b"cookie");
                    strip_header(&mut raw, &mut lc, b"proxy-authorization");
                }
                if !raw.is_empty() {
                    for (bit, name) in [
                        (H_USER_AGENT, "user-agent:"),
                        (H_HOST, "host:"),
                        (H_FROM, "from:"),
                        (H_AUTH, "authorization:"),
                        (H_CONTENT_LENGTH, "content-length:"),
                        (H_TYPE, "content-type:"),
                        (H_CONNECTION, "connection:"),
                    ] {
                        if check_has_header(&lc, name.as_bytes()) {
                            have |= bit;
                        }
                    }
                    user_headers = Some(raw);
                }
            }
        }
    }

    // Authorization from the URL's userinfo
    if soap.is_none()
        && have & H_AUTH == 0
        && let Some(user) = &u.user
    {
        // PHP decodes into fresh storage: URI components may be interned or
        // shared. php_url_decode_ex also converts '+' into a space.
        let mut scratch = super::string::url_decode(user, true);
        scratch.push(b':');
        if let Some(p) = &u.pass {
            scratch.extend_from_slice(&super::string::url_decode(p, true));
        }
        req.extend_from_slice(b"Authorization: Basic ");
        req.extend_from_slice(&b64(&scratch));
        req.extend_from_slice(b"\r\n");
    }
    if soap.is_none() && have & H_FROM == 0 {
        let from = ini_str(vm, "from");
        if !from.is_empty() {
            req.extend_from_slice(b"From: ");
            req.extend_from_slice(from.as_bytes());
            req.extend_from_slice(b"\r\n");
        }
    }
    if have & H_HOST == 0 {
        req.extend_from_slice(b"Host: ");
        req.extend_from_slice(host);
        if (use_ssl && port != 443) || (!use_ssl && port != 80) {
            req.extend_from_slice(format!(":{port}").as_bytes());
        }
        req.extend_from_slice(b"\r\n");
    }
    if have & H_CONNECTION == 0 {
        if soap.as_ref().is_some_and(|exchange| exchange.keep_alive) {
            req.extend_from_slice(b"Connection: Keep-Alive\r\n");
        } else {
            req.extend_from_slice(b"Connection: close\r\n");
        }
    }
    let ua = match opt(vm, ctx, "user_agent") {
        Some(Zval::Str(s)) => Some(s.as_bytes().to_vec()),
        _ => {
            let ua = ini_str(vm, "user_agent");
            if ua.is_empty() {
                None
            } else {
                Some(ua.into_bytes())
            }
        }
    };
    if have & H_USER_AGENT == 0
        && let Some(ua) = ua.filter(|u| !u.is_empty())
    {
        req.extend_from_slice(b"User-Agent: ");
        req.extend_from_slice(&ua);
        req.extend_from_slice(b"\r\n");
    }
    let content = match opt(vm, ctx, "content") {
        Some(Zval::Str(s)) if !s.is_empty() => Some(s.as_bytes().to_vec()),
        _ => None,
    };
    if let Some(uh) = &user_headers {
        // bug #44603: Content-Length has to precede the user's Content-Type
        if (header_init || keep_method)
            && have & H_CONTENT_LENGTH == 0
            && let Some(c) = &content
        {
            req.extend_from_slice(format!("Content-Length: {}\r\n", c.len()).as_bytes());
            have |= H_CONTENT_LENGTH;
        }
        req.extend_from_slice(uh);
        req.extend_from_slice(b"\r\n");
    }
    let client_close = soap.is_some()
        && have & H_CONNECTION != 0
        && req
            .split(|&c| c == b'\n')
            .any(|line| starts_ci(line, b"Connection:") && header_has_token(&line[11..], b"close"));
    if (header_init || keep_method)
        && let Some(c) = &content
    {
        if have & H_CONTENT_LENGTH == 0 {
            req.extend_from_slice(format!("Content-Length: {}\r\n", c.len()).as_bytes());
        }
        if have & H_TYPE == 0 {
            req.extend_from_slice(b"Content-Type: application/x-www-form-urlencoded\r\n");
            vm.notice(format!(
                "{fname}(): Content-type not specified assuming application/x-www-form-urlencoded"
            ));
        }
        req.extend_from_slice(b"\r\n");
        if let Some(exchange) = soap.as_deref_mut().filter(|exchange| exchange.trace) {
            exchange.request_headers.clone_from(&req);
        }
        req.extend_from_slice(c);
    } else {
        req.extend_from_slice(b"\r\n");
        if let Some(exchange) = soap.as_deref_mut().filter(|exchange| exchange.trace) {
            exchange.request_headers.clone_from(&req);
        }
    }

    if let Some(exchange) = soap.as_deref_mut() {
        let mut remaining = req.as_slice();
        while !remaining.is_empty() {
            match sock.write(remaining) {
                Ok(written) if written > 0 => remaining = &remaining[written..],
                _ => {
                    exchange.write_failed = true;
                    if !reused {
                        crate::resource::burn_resource_id(vm);
                    }
                    return None;
                }
            }
        }
    } else {
        let _ = sock.write(&req);
    }
    *sent = true;
    if let Some(exchange) = soap.as_deref_mut() {
        exchange.sent = true;
        if !exchange.trace && !exchange.want_response {
            return Some(HttpStream {
                sock,
                rbuf: Vec::new(),
                dechunk: None,
                reused,
            });
        }
    }

    // ---- response ----------------------------------------------------------
    let mut rd = Rd {
        sock,
        buf: Vec::new(),
        pos: 0,
        eof: false,
    };
    let mut raw_status = match rd.line(Some(STATUS_MAX)) {
        Some(l) => l,
        None => {
            // A read that timed out or failed makes C's php_stream_get_line
            // return NULL with no bytes and no fatal error, so this is the
            // plain "HTTP request failed!" -- never the socket's errno text.
            // The close still spends the stream's resource id.
            if !reused {
                crate::resource::burn_resource_id(vm);
            }
            errors.push("HTTP request failed!".into());
            return None;
        }
    };
    let mut code = atoi9(&raw_status);
    let ignore_errors = opt(vm, ctx, "ignore_errors").is_some_and(|v| truthy(&v));
    let mut reqok = ignore_errors;
    if (100..200).contains(&code) && code != 101 {
        // skip ahead to the "real" status (RFC 7231)
        let mut line = raw_status.clone();
        while !rd.eof {
            let Some(l) = rd.line(Some(STATUS_MAX)) else {
                break;
            };
            line = l;
            // sizeof("HTTP/1") - 1 == 6
            if line.len() >= 6 && line[..6].eq_ignore_ascii_case(b"HTTP/1") {
                break;
            }
        }
        code = if line.len() > 9 { atoi9(&line) } else { 0 };
        // the skipped-to line replaces the informational one everywhere
        raw_status = line;
    }
    if raw_status.last() != Some(&b'\n') {
        // read and discard the rest of the status line
        let _ = rd.line(None);
    }
    if (200..400).contains(&code) {
        reqok = true;
    }
    // the array entry loses one trailing \n and an optional \r; the raw line
    // (CRLF included) is what the failure message prints
    headers.push(Zval::Str(ZStr::new(trim_status(&raw_status))));
    if let Some(exchange) = soap.as_deref_mut() {
        exchange.received_headers = true;
        exchange.status = code;
        exchange.remaining_redirects = redirect_max;
        exchange.response_url = path.to_vec();
        soap_string_release(exchange.response_headers_charged);
        exchange.response_headers_charged = 0;
        exchange.response_headers = ByteBuffer::new();
        let need = raw_status.len();
        if !soap_string_charge_to(&mut exchange.response_headers_charged, need) {
            return None;
        }
        {
            let _pause = crate::mem::pause();
            exchange.response_headers = ByteBuffer::from(raw_status.clone());
        }
        if crate::mem::overflow_pending() {
            return None;
        }
    }

    let mut st = HState {
        follow_location: true,
        location: None,
        dechunk: None,
        file_size: 0,
        has_content_length: false,
        ambiguous_length: false,
        has_transfer_encoding: false,
        connection_close: false,
        connection_keep_alive: false,
    };
    let mut pending: Option<Vec<u8>> = None;
    let mut headers_complete = false;
    while !rd.eof {
        // Soap smart_str growth: page-delta check before the next line alloc
        // can open a new chunk (oom_soapclient_response_headers).
        if let Some(exchange) = soap.as_ref() {
            let need = exchange.response_headers.len().saturating_add(4096);
            if !soap_string_grow_ok(exchange.response_headers_charged, need) {
                return None;
            }
        }
        let Some(mut line) = ({
            let _pause = soap.is_some().then(crate::mem::pause);
            rd.line(None)
        }) else {
            break;
        };
        let last_line = if line.first() == Some(&b'\r') {
            if line.get(1) != Some(&b'\n') {
                errors.push("HTTP invalid header name (cannot start with CR character)!".into());
                return None;
            }
            true
        } else {
            line.first() == Some(&b'\n')
        };
        if !last_line && let Some(exchange) = soap.as_deref_mut() {
            // php_http.c get_http_headers: smart_str_appends + ZEND_HAS_OOM.
            let need = exchange.response_headers.len() + line.len();
            if !soap_string_charge_to(&mut exchange.response_headers_charged, need) {
                return None;
            }
            {
                let _pause = crate::mem::pause();
                let mut bytes = std::mem::take(&mut exchange.response_headers).to_vec();
                bytes.extend_from_slice(&line);
                exchange.response_headers = ByteBuffer::from(bytes);
            }
            if crate::mem::overflow_pending() {
                return None;
            }
        }
        // the trim is in place before the line is parsed *and* stored
        let mut had_space = false;
        let mut trimmed_empty = false;
        if !last_line {
            if pending.is_none() && (line.first() == Some(&b' ') || line.first() == Some(&b'\t')) {
                errors.push("HTTP invalid response format (folding header at the start)!".into());
                return None;
            }
            had_space = trim_trailing(&mut line);
            // a line of only whitespace counts as an empty folding header and
            // does not start a new pending line (http_fopen_wrapper.c:256)
            trimmed_empty = had_space && line.is_empty();
        }
        if let Some(p) = pending.take() {
            if trimmed_empty {
                // keep the current line pending and fold nothing
                pending = Some(p);
                continue;
            }
            match parse_header(
                &p,
                Some((&line, had_space)),
                &mut st,
                ctx,
                vm,
                code,
                headers,
            ) {
                Parsed::Fold(p) => {
                    pending = Some(p);
                    continue;
                }
                Parsed::Done => {}
                Parsed::Error(e) => {
                    errors.push(e);
                    return None;
                }
            }
        }
        if last_line {
            headers_complete = true;
            break;
        }
        pending = Some(line);
    }
    if let Some(p) = pending {
        // The stream was closed early, so C still parses the last line "to keep
        // BC" but ignores the result (http_fopen_wrapper.c:1089): an invalid
        // trailing header does not fail the open. Valid headers it carries are
        // still stored.
        let _ = parse_header(&p, None, &mut st, ctx, vm, code, headers);
    }

    if let Some(exchange) = soap.as_deref_mut() {
        let http11 = starts_ci(&raw_status, b"HTTP/1.1 ");
        let http10 = starts_ci(&raw_status, b"HTTP/1.0 ");
        let server_close = st.connection_close || (!http11 && !st.connection_keep_alive);
        let no_body = matches!(code, 204 | 304);
        let chunked = st.dechunk.take().is_some();
        let sized = st.has_content_length && !st.has_transfer_encoding;
        exchange.framing = if no_body {
            Some(SoapBody::Length(0))
        } else if chunked {
            Some(SoapBody::Chunked)
        } else if sized {
            Some(SoapBody::Length(st.file_size as u64))
        } else if server_close {
            Some(SoapBody::UntilClose)
        } else {
            None
        };
        if headers_complete
            && (http11 || http10)
            && !client_close
            && !server_close
            && code >= 200
            && !st.ambiguous_length
            && !(st.has_transfer_encoding && st.has_content_length)
            && (no_body || chunked || sized)
        {
            exchange.response_origin = origin;
        }
    }

    let soap_redirect =
        soap.as_ref().is_some_and(|exchange| exchange.want_response) && (300..400).contains(&code);
    let redirect = if soap.is_some() {
        st.location
            .as_deref()
            .filter(|_| soap_redirect)
            .and_then(|location| {
                soap_redirect_path(&u, port, location).map(|path| (location, path))
            })
    } else if st.follow_location && !(ignore_errors && redirect_max <= 1) {
        st.location
            .as_deref()
            .map(|location| (location, redirect_path(&u, use_ssl, port, location)))
    } else {
        None
    };

    if let Some((loc, new_path)) = redirect {
        if let Some(exchange) = soap.as_deref_mut() {
            let response = HttpStream {
                rbuf: rd.buf[rd.pos..].to_vec(),
                sock: rd.sock,
                dechunk: None,
                reused,
            };
            read_soap_response(vm, path, ctx, fname, response, exchange)?;
            let next_limit = redirect_max.saturating_sub(1);
            if next_limit < 1 {
                exchange.redirect_error = Some("Redirection limit reached, aborting");
                return None;
            }
        } else if !reused {
            // The standard HTTP wrapper opens a new stream for every hop.
            crate::resource::burn_resource_id(vm);
        }
        notify(vm, ctx, 6, 0, Some(loc), 0, 0, 0);
        let Some(new_u) = super::string::url_parse(&new_path) else {
            errors.push(format!(
                "Invalid redirect URL! {}",
                String::from_utf8_lossy(&new_path)
            ));
            return None;
        };
        if let Some(exchange) = soap.as_deref_mut() {
            if new_u.host.is_none() {
                exchange.redirect_error = Some("Unable to parse URL");
                return None;
            }
            if !matches!(new_u.scheme.as_deref(), Some(b"http" | b"https")) {
                exchange.redirect_error =
                    Some("Unknown protocol. Only http and https are allowed.");
                return None;
            }
        }
        let default_port = if use_ssl { 443 } else { 80 };
        let same_origin = u.scheme.is_some()
            && new_u.scheme.is_some()
            && eq_ci(u.scheme.as_ref().unwrap(), new_u.scheme.as_ref().unwrap())
            && u.host.is_some()
            && new_u.host.is_some()
            && eq_ci(u.host.as_ref().unwrap(), new_u.host.as_ref().unwrap())
            && u.port.filter(|&p| p != 0).unwrap_or(default_port)
                == new_u.port.filter(|&p| p != 0).unwrap_or(default_port);
        let mut new_flags = REDIRECTED | (flags & STRIP_AUTH);
        if !same_origin {
            new_flags |= STRIP_AUTH;
        }
        if soap.is_some() || code == 307 || code == 308 {
            new_flags |= KEEP_METHOD;
        }
        let s = wrap(
            vm,
            &new_path,
            mode,
            ctx,
            fname,
            redirect_max.saturating_sub(1),
            new_flags,
            headers,
            errors,
            sent,
            soap,
        );
        // C falls through to `out:` with the nested stream, so this
        // response's file size re-initialises the progress counters
        if let Some(s) = s {
            notify_progress_init(vm, ctx, 0, st.file_size);
            if !s.rbuf.is_empty() {
                notify_progress_increment(vm, ctx, s.rbuf.len() as i64, 0);
            }
            return Some(s);
        }
        return None;
    }
    if soap.is_none() && !reqok && st.follow_location && !(ignore_errors && redirect_max <= 1) {
        crate::resource::burn_resource_id(vm);
        errors.push(format!(
            "HTTP request failed! {}",
            String::from_utf8_lossy(&raw_status)
        ));
        return None;
    }

    // The wrapper applies its dechunk filter to buffered response bytes.
    let mut rbuf = rd.buf[rd.pos..].to_vec();
    if let Some(f) = &mut st.dechunk {
        rbuf = f.feed(&rbuf);
    }
    notify_progress_init(vm, ctx, 0, st.file_size);
    if !rbuf.is_empty() {
        notify_progress_increment(vm, ctx, rbuf.len() as i64, 0);
    }
    Some(HttpStream {
        sock: rd.sock,
        rbuf,
        dechunk: st.dechunk,
        reused,
    })
}

/// State carried across the header lines of one response.
#[cfg(not(target_os = "wasi"))]
struct HState {
    follow_location: bool,
    location: Option<Vec<u8>>,
    dechunk: Option<Dechunk>,
    /// `header_info.file_size`: the last valid Content-Length
    file_size: i64,
    has_content_length: bool,
    ambiguous_length: bool,
    has_transfer_encoding: bool,
    connection_close: bool,
    connection_keep_alive: bool,
}

#[cfg(not(target_os = "wasi"))]
enum Parsed {
    Done,
    Fold(Vec<u8>),
    Error(String),
}

/// `php_stream_http_response_headers_parse` (http_fopen_wrapper.c:240).
#[allow(clippy::too_many_arguments)]
#[cfg(not(target_os = "wasi"))]
fn parse_header(
    pending: &[u8],
    next: Option<(&[u8], bool)>,
    st: &mut HState,
    ctx: &Option<Zval>,
    vm: &mut Vm,
    code: i32,
    headers: &mut ZArray,
) -> Parsed {
    if let Some((n, had_space)) = next
        && n.first().is_some_and(|&c| c != b'\n' && c != b'\r')
    {
        if n.is_empty() {
            // only trailing whitespace: an empty folding header keeps the
            // current line pending (the trim leaves length 0)
            if had_space {
                return Parsed::Fold(pending.to_vec());
            }
        } else if n[0] == b' ' || n[0] == b'\t' {
            let s = n.iter().position(|&c| c != b' ' && c != b'\t').unwrap();
            let mut folded = pending.to_vec();
            folded.push(b' ');
            folded.extend_from_slice(&n[s..]);
            return Parsed::Fold(folded);
        }
    }
    let Some(colon) = pending.iter().position(|&b| b == b':') else {
        return Parsed::Error("HTTP invalid response format (no colon in header line)!".into());
    };
    // `last_header_line + 1`: a space in the first position is not checked
    if pending[1..colon].iter().any(|&b| b == b' ' || b == b'\t') {
        return Parsed::Error("HTTP invalid response format (space in header name)!".into());
    }
    let mut value = &pending[colon + 1..];
    while value.first().is_some_and(|&c| c == b' ' || c == b'\t') {
        value = &value[1..];
    }

    let mut store = true;
    if starts_ci(pending, b"Location:") {
        st.follow_location = match opt(vm, ctx, "follow_location") {
            Some(v) => truthy(&v),
            None => (300..304).contains(&code) || code == 307 || code == 308,
        };
        if value.len() > MAX_LOCATION {
            return Parsed::Error(format!(
                "HTTP Location header size is over the limit of {MAX_LOCATION} bytes"
            ));
        }
        st.location = Some(value.to_vec());
    } else if starts_ci(pending, b"Content-Type:") {
        notify(vm, ctx, 4, 0, Some(value), 0, 0, 0);
    } else if starts_ci(pending, b"Content-Length:") {
        // only digits, no sign, and nothing left over after them
        if !value.is_empty() && value.iter().all(u8::is_ascii_digit) {
            st.ambiguous_length |= st.has_content_length;
            let n = std::str::from_utf8(value)
                .ok()
                .and_then(|s| s.parse::<u64>().ok())
                .map_or(i64::MAX, |v| v.min(i64::MAX as u64) as i64);
            st.file_size = n;
            st.has_content_length = true;
            notify(vm, ctx, 5, 0, Some(pending), 0, 0, n);
        } else {
            st.ambiguous_length = true;
        }
    } else if starts_ci(pending, b"Transfer-Encoding:") {
        st.ambiguous_length |= st.has_transfer_encoding;
        st.has_transfer_encoding = true;
        let decode = opt(vm, ctx, "auto_decode").is_none_or(|v| truthy(&v));
        if decode && starts_ci(value, b"Chunked") {
            st.ambiguous_length |= !value.eq_ignore_ascii_case(b"chunked");
            st.dechunk = Some(Dechunk::new());
            store = false;
        }
    } else if starts_ci(pending, b"Connection:") {
        st.connection_close |= header_has_token(value, b"close");
        st.connection_keep_alive |= header_has_token(value, b"keep-alive");
    }
    if store {
        headers.push(Zval::Str(ZStr::new(pending.to_vec())));
    }
    Parsed::Done
}

#[cfg(not(target_os = "wasi"))]
fn header_has_token(value: &[u8], token: &[u8]) -> bool {
    value
        .split(|&b| b == b',')
        .any(|part| part.trim_ascii().eq_ignore_ascii_case(token))
}

/// Resolve a SOAP Location using php_http.c's relative-path rules.
#[cfg(not(target_os = "wasi"))]
fn soap_redirect_path(u: &super::string::UrlParts<'_>, port: u16, loc: &[u8]) -> Option<Vec<u8>> {
    let target = fluent_uri::UriRef::parse(std::str::from_utf8(loc).ok()?).ok()?;
    if target.scheme().is_some() || target.path().as_str().is_empty() {
        return Some(loc.to_vec());
    }
    let scheme = u.scheme.as_deref()?;
    if target.authority().is_some() {
        return Some([scheme, b":", loc].concat());
    }
    let host = u.host.as_deref()?;
    let mut path = [scheme, b"://", host].concat();
    let default_port = if scheme.eq_ignore_ascii_case(b"https") {
        443
    } else {
        80
    };
    if port != default_port {
        path.extend_from_slice(format!(":{port}").as_bytes());
    }
    if !loc.starts_with(b"/") {
        let previous = u.path.as_deref().unwrap_or_default();
        let dir = previous
            .iter()
            .rposition(|&b| b == b'/')
            .map_or(b"/".as_slice(), |slash| &previous[..=slash]);
        path.extend_from_slice(dir);
    }
    path.extend_from_slice(loc);
    Some(path)
}

/// The redirect target for a `Location` header (http_fopen_wrapper.c:1120).
#[cfg(not(target_os = "wasi"))]
fn redirect_path(u: &super::string::UrlParts<'_>, use_ssl: bool, port: u16, loc: &[u8]) -> Vec<u8> {
    let absolute = loc.len() >= 8
        && [b"http://".as_slice(), b"https://", b"ftp://", b"ftps://"]
            .iter()
            .any(|p| loc[..p.len()].eq_ignore_ascii_case(p));
    if absolute {
        return loc.to_vec();
    }
    let loc_path = if loc.first() == Some(&b'/') {
        loc.to_vec()
    } else if loc.len() > 1 && u.path.is_some() {
        // the directory of the current path, trailing slash forced
        let p = u.path.as_deref().unwrap();
        let dir = match p.iter().rposition(|&b| b == b'/') {
            Some(i) => p[..=i].to_vec(),
            None => b"/".to_vec(),
        };
        if dir == b"/" {
            [dir.as_slice(), loc].concat()
        } else {
            [dir.as_slice(), b"/", loc].concat()
        }
    } else {
        [b"/".as_slice(), loc].concat()
    };
    let mut out = u.scheme.as_deref().unwrap_or(b"http").to_vec();
    out.extend_from_slice(b"://");
    out.extend_from_slice(u.host.as_deref().unwrap_or(b""));
    if (use_ssl && port != 443) || (!use_ssl && port != 80) {
        out.extend_from_slice(format!(":{port}").as_bytes());
    }
    out.extend_from_slice(&loc_path);
    out
}

/// The response reader: `php_stream_get_line` over the socket's 8K buffer.
#[cfg(not(target_os = "wasi"))]
struct Rd {
    sock: net::NetSocket,
    buf: Vec<u8>,
    pos: usize,
    eof: bool,
}

#[cfg(not(target_os = "wasi"))]
impl Rd {
    #[cfg(not(target_os = "wasi"))]
    fn fill(&mut self) -> bool {
        match self.sock.read(crate::resource::CHUNK_SIZE) {
            Ok(b) if b.is_empty() => {
                self.eof = true;
                false
            }
            Ok(b) => {
                self.buf.extend_from_slice(&b);
                true
            }
            Err(_) => {
                self.eof = true;
                false
            }
        }
    }

    /// `_php_stream_get_line`: `max` is the grow-mode NULL buffer vs a fixed
    /// `maxlen`; a trailing partial line is returned at EOF.
    #[cfg(not(target_os = "wasi"))]
    fn line(&mut self, max: Option<usize>) -> Option<Vec<u8>> {
        let mut out = Vec::new();
        loop {
            if self.pos < self.buf.len() {
                let avail = self.buf.len() - self.pos;
                let eol = self.buf[self.pos..].iter().position(|&b| b == b'\n');
                let (mut cpysz, mut done) = match eol {
                    Some(i) => (i + 1, true),
                    None => (avail, false),
                };
                if let Some(max) = max
                    && cpysz >= max - out.len()
                {
                    cpysz = max - out.len();
                    done = true;
                }
                out.extend_from_slice(&self.buf[self.pos..self.pos + cpysz]);
                self.pos += cpysz;
                if done {
                    break;
                }
            } else if self.eof {
                break;
            } else {
                self.fill();
            }
        }
        if out.is_empty() { None } else { Some(out) }
    }
}

/// An ini value, falling back to the registered default (the map is sparse).
#[cfg(not(target_os = "wasi"))]
fn ini_str(vm: &Vm, name: &str) -> String {
    match vm.ini.get(name.as_bytes()) {
        Some(v) => String::from_utf8_lossy(v.as_bytes()).into_owned(),
        None => super::errfuncs::ini_default(name.as_bytes())
            .unwrap_or("")
            .to_string(),
    }
}

#[cfg(not(target_os = "wasi"))]
fn opt(vm: &Vm, ctx: &Option<Zval>, name: &str) -> Option<Zval> {
    ctx.as_ref().and_then(|c| get_option(vm, c, "http", name))
}

/// "tcp://host:port" (or a bare "host:port") as php_stream_xport_create reads
/// the proxy transport. `None` when it has no usable host and port.
#[cfg(not(target_os = "wasi"))]
fn parse_proxy(addr: &[u8]) -> Option<(Vec<u8>, u16)> {
    let rest = addr
        .windows(3)
        .position(|w| w == b"://")
        .map_or(addr, |i| &addr[i + 3..]);
    net::parse_host_port(rest, false).ok()
}

/// `php_stream_handle_proxy_authorization_header`: the first
/// `Proxy-Authorization` line of the `http`/`header` option, without its
/// trailing line break, or `None`.
#[cfg(not(target_os = "wasi"))]
fn proxy_authorization(vm: &Vm, ctx: &Option<Zval>) -> Option<Vec<u8>> {
    let blocks: Vec<Vec<u8>> = match opt(vm, ctx, "header")? {
        Zval::Arr(a) => a
            .iter()
            .filter_map(|(_, v)| match &*v {
                Zval::Str(s) => Some(s.as_bytes().to_vec()),
                _ => None,
            })
            .collect(),
        Zval::Str(s) if !s.is_empty() => vec![s.as_bytes().to_vec()],
        _ => return None,
    };
    blocks.iter().find_map(|b| find_proxy_auth(b))
}

#[cfg(not(target_os = "wasi"))]
fn find_proxy_auth(raw: &[u8]) -> Option<Vec<u8>> {
    let mut s = 0;
    while s < raw.len() {
        while s < raw.len() && (raw[s] == b' ' || raw[s] == b'\t') {
            s += 1;
        }
        let start = s;
        while s < raw.len() && raw[s] != b':' && raw[s] != b'\r' && raw[s] != b'\n' {
            s += 1;
        }
        if s < raw.len() && raw[s] == b':' {
            let token_end = s + 1;
            s = token_end;
            while s < raw.len() && raw[s] != b'\r' && raw[s] != b'\n' {
                s += 1;
            }
            if raw[start..token_end].eq_ignore_ascii_case(b"proxy-authorization:") {
                return Some(raw[start..s].to_vec());
            }
        }
        while s < raw.len() && (raw[s] == b'\r' || raw[s] == b'\n') {
            s += 1;
        }
    }
    None
}

/// http_fopen_wrapper.c:583: `CONNECT host:port HTTP/1.0`, the forwarded
/// proxy authorization, then a blank line. `false` when the write is short —
/// the response status is not examined, matching the C.
#[cfg(feature = "ext-openssl")]
#[cfg(not(target_os = "wasi"))]
fn proxy_connect(ns: &mut net::NetSocket, host: &[u8], port: u16, auth: Option<&[u8]>) -> bool {
    let mut req = Vec::new();
    req.extend_from_slice(b"CONNECT ");
    req.extend_from_slice(host);
    req.extend_from_slice(format!(":{port} HTTP/1.0\r\n").as_bytes());
    if let Some(line) = auth {
        req.extend_from_slice(line);
        req.extend_from_slice(b"\r\n");
    }
    req.extend_from_slice(b"\r\n");
    if ns.write(&req).unwrap_or(0) != req.len() {
        return false;
    }
    // Stop at the first blank line and not one byte later. php_stream_gets
    // returns at the newline, so a larger recv would swallow tunnel bytes the
    // proxy may already have relayed (the TLS handshake) and desynchronize it.
    let mut buf: Vec<u8> = Vec::new();
    while !proxy_headers_done(&buf) && buf.len() < 65536 {
        match ns.read(1) {
            Ok(chunk) if chunk.is_empty() => break,
            Ok(chunk) => buf.extend(chunk),
            Err(_) => break,
        }
    }
    true
}

/// The proxy's response ends at the first blank line (php_stream_gets loop).
#[cfg(feature = "ext-openssl")]
#[cfg(not(target_os = "wasi"))]
fn proxy_headers_done(buf: &[u8]) -> bool {
    buf.windows(4).any(|w| w == b"\r\n\r\n") || buf.windows(2).any(|w| w == b"\n\n")
}

/// A failed handshake on a proxied connection is the wrapper's "Cannot connect
/// to HTTPS server through proxy"; a direct one is "Failed to enable crypto".
#[cfg(feature = "ext-openssl")]
#[cfg(not(target_os = "wasi"))]
fn proxy_crypto_failed(fname: &str, vm: &mut Vm, proxied: bool, errors: &mut Vec<String>) {
    if proxied {
        errors.push("Cannot connect to HTTPS server through proxy".into());
    } else {
        vm.warn(format!("{fname}(): Failed to enable crypto"));
    }
}

#[cfg(not(target_os = "wasi"))]
fn truthy(v: &Zval) -> bool {
    crate::vm::ops::truthy(v)
}

/// `atoi(tmp_line + 9)`
#[cfg(not(target_os = "wasi"))]
fn atoi9(line: &[u8]) -> i32 {
    if line.len() <= 9 {
        return 0;
    }
    let s = &line[9..];
    let mut i = 0;
    while i < s.len() && s[i].is_ascii_whitespace() {
        i += 1;
    }
    let (neg, i2) = match s.get(i) {
        Some(b'-') => (true, i + 1),
        Some(b'+') => (false, i + 1),
        _ => (false, i),
    };
    let n = s[i2..].iter().take_while(|c| c.is_ascii_digit()).count();
    let v: i32 = std::str::from_utf8(&s[i2..i2 + n])
        .ok()
        .and_then(|t| t.parse().ok())
        .unwrap_or(0);
    if neg { -v } else { v }
}

/// The status line as the header array stores it: one trailing `\n` and an
/// optional `\r` removed.
#[cfg(not(target_os = "wasi"))]
fn trim_status(line: &[u8]) -> Vec<u8> {
    let mut l = line;
    if l.last() == Some(&b'\n') {
        l = &l[..l.len() - 1];
        if l.last() == Some(&b'\r') {
            l = &l[..l.len() - 1];
        }
    }
    l.to_vec()
}

/// `php_stream_http_response_header_trim`: drop trailing CR/LF then trailing
/// blanks; true when blanks were removed.
#[cfg(not(target_os = "wasi"))]
fn trim_trailing(line: &mut Vec<u8>) -> bool {
    while line.last().is_some_and(|&c| c == b'\n' || c == b'\r') {
        line.pop();
    }
    let mut space = false;
    while line.last().is_some_and(|&c| c == b' ' || c == b'\t') {
        line.pop();
        space = true;
    }
    space
}

#[cfg(not(target_os = "wasi"))]
fn starts_ci(s: &[u8], prefix: &[u8]) -> bool {
    s.len() >= prefix.len() && s[..prefix.len()].eq_ignore_ascii_case(prefix)
}

#[cfg(not(target_os = "wasi"))]
fn eq_ci(a: &[u8], b: &[u8]) -> bool {
    a.eq_ignore_ascii_case(b)
}

/// `check_has_header` (http_fopen_wrapper.c:152): the name must start a line.
#[cfg(not(target_os = "wasi"))]
fn check_has_header(lc: &[u8], name: &[u8]) -> bool {
    let mut i = 0;
    while let Some(p) = find(&lc[i..], name) {
        let at = i + p;
        if at == 0 || (lc.get(at - 1) == Some(&b'\n') && lc.get(at - 2) == Some(&b'\r')) {
            return true;
        }
        i = at + 1;
    }
    false
}

#[cfg(not(target_os = "wasi"))]
fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.len() > hay.len() {
        return None;
    }
    (0..=hay.len() - needle.len()).find(|&i| &hay[i..i + needle.len()] == needle)
}

#[cfg(not(target_os = "wasi"))]
fn next_header_line(s: &[u8], mut i: usize) -> usize {
    while i < s.len() && s[i] != b'\r' && s[i] != b'\n' {
        i += 1;
    }
    if s.get(i) == Some(&b'\r') {
        i += 1;
    }
    if s.get(i) == Some(&b'\n') {
        i += 1;
    }
    i
}

/// `strip_header` (http_fopen_wrapper.c:108): drop a header and its folded
/// continuations from both the original and the lowercased bag.
#[cfg(not(target_os = "wasi"))]
fn strip_header(bag: &mut Vec<u8>, lc: &mut Vec<u8>, name: &[u8]) {
    let mut lc_line = 0;
    while lc_line < lc.len() {
        if !lc[lc_line..].starts_with(name) {
            lc_line = next_header_line(lc, lc_line);
            continue;
        }
        let mut colon = lc_line + name.len();
        while colon < lc.len() && (lc[colon] == b' ' || lc[colon] == b'\t') {
            colon += 1;
        }
        if lc.get(colon) != Some(&b':') {
            lc_line = next_header_line(lc, lc_line);
            continue;
        }
        let mut next = next_header_line(lc, lc_line);
        while next < lc.len() && (lc[next] == b' ' || lc[next] == b'\t') {
            next = next_header_line(lc, next);
        }
        if next >= lc.len() {
            while lc_line > 0 && (lc[lc_line - 1] == b'\r' || lc[lc_line - 1] == b'\n') {
                lc_line -= 1;
            }
        }
        bag.drain(lc_line..next);
        lc.drain(lc_line..next);
    }
}

/// `php_trim(s, NULL, 0, 3)`
#[cfg(not(target_os = "wasi"))]
fn php_trim(s: &mut Vec<u8>) {
    let ws = |c: u8| matches!(c, b' ' | b'\n' | b'\r' | b'\t' | 0x0b | 0);
    while s.first().is_some_and(|&c| ws(c)) {
        s.remove(0);
    }
    while s.last().is_some_and(|&c| ws(c)) {
        s.pop();
    }
}

#[cfg(not(target_os = "wasi"))]
fn b64(data: &[u8]) -> Vec<u8> {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD
        .encode(data)
        .into_bytes()
}

// ---- http_build_query (ext/standard/http.c) ----

/// `php_url_encode_hash_ex`'s state. `seen` holds the tables currently being
/// encoded (GC_PROTECT_RECURSION): a table that is already there is skipped.
struct QueryEnc<'a> {
    arg_sep: &'a [u8],
    /// PHP_QUERY_RFC3986
    raw: bool,
    seen: Vec<usize>,
    out: Vec<u8>,
}

impl QueryEnc<'_> {
    /// `php_url_encode_scalar`.
    fn scalar(
        &mut self,
        vm: &mut Vm,
        v: &Zval,
        idx: i64,
        key: Option<&[u8]>,
        num_prefix: &[u8],
        key_prefix: Option<&[u8]>,
    ) {
        if !self.out.is_empty() {
            self.out.extend_from_slice(self.arg_sep);
        }
        if let Some(kp) = key_prefix {
            self.out.extend_from_slice(kp);
        }
        match key {
            Some(k) => self.out.extend_from_slice(&url_encode(k, self.raw)),
            None => {
                self.out.extend_from_slice(num_prefix);
                self.out.extend_from_slice(idx.to_string().as_bytes());
            }
        }
        if key_prefix.is_some() {
            self.out.extend_from_slice(b"%5D");
        }
        self.out.push(b'=');
        let mut v = v.clone();
        loop {
            let s = match v {
                Zval::Str(s) => s.as_bytes().to_vec(),
                Zval::Long(l) => l.to_string().into_bytes(),
                Zval::Double(d) => crate::vm::fmt::format_double_prec(d, vm.precision).into_bytes(),
                Zval::Bool(false) => b"0".to_vec(),
                Zval::Bool(true) => b"1".to_vec(),
                // only an enum gets here: arrays and objects recurse
                Zval::Obj(o) => {
                    if o.ce().enum_backing == 0 {
                        vm.value_error(format!(
                            "Unbacked enum {} cannot be converted to a string",
                            o.class_name().c_str()
                        ));
                        return;
                    }
                    v = crate::builtins::enums::case_value(&o);
                    continue;
                }
                _ => return,
            };
            self.out.extend_from_slice(&url_encode(&s, self.raw));
            return;
        }
    }

    /// `php_url_encode_hash_ex`: encode one table. `ty` is the object whose
    /// property table this is (only then is the property key mangled), and
    /// `ident` the object or array the recursion guard tracks.
    fn hash(
        &mut self,
        vm: &mut Vm,
        a: &ZArray,
        num_prefix: &[u8],
        key_prefix: Option<&[u8]>,
        ty: Option<&ZObj>,
        scope: Option<&Rc<crate::class::ClassEntry>>,
    ) {
        let ident = ty.map_or(a as *const ZArray as usize, |o| o.as_ptr() as usize);
        if self.seen.contains(&ident) {
            return;
        }
        if vm.stack_overflowed() {
            vm.plain_error("Maximum call stack size reached.");
            return;
        }
        self.seen.push(ident);
        for (k, v) in a.iter() {
            let (key, idx) = match &*k {
                Key::Str(s) => (Some(s.as_bytes()), 0),
                Key::Int(i) => (None, *i),
            };
            let prop_name = match (key, ty) {
                (Some(k), Some(o)) => {
                    if !visible(o, k, scope) {
                        continue;
                    }
                    match k.first() {
                        Some(&0) => Some(crate::vm::objects::unmangle(k).1),
                        _ => Some(k),
                    }
                }
                (Some(k), None) => Some(k),
                (None, _) => None,
            };
            let v = v.deref();
            let nested = match &v {
                Zval::Arr(_) => true,
                Zval::Obj(o) => !o.ce().is_enum(),
                _ => false,
            };
            if nested {
                // the child's key prefix is this key, the parent's prefix, "]"
                let mut pre = key_prefix.map(|k| k.to_vec()).unwrap_or_default();
                match prop_name {
                    Some(p) => pre.extend_from_slice(&url_encode(p, self.raw)),
                    None => {
                        pre.extend_from_slice(num_prefix);
                        pre.extend_from_slice(idx.to_string().as_bytes());
                    }
                }
                pre.extend_from_slice(if key_prefix.is_some() {
                    b"%5D%5B"
                } else {
                    b"%5B"
                });
                match &v {
                    Zval::Arr(sub) => self.hash(vm, sub, b"", Some(&pre), None, scope),
                    Zval::Obj(o) => {
                        let props = vm.object_std_props(o, false);
                        let o = o.clone();
                        self.hash(vm, &props, b"", Some(&pre), Some(&o), scope);
                    }
                    _ => {}
                }
                if vm.exception.is_some() {
                    break;
                }
            } else if matches!(v, Zval::Null | Zval::Resource(_) | Zval::Undef) {
                continue;
            } else {
                self.scalar(vm, &v, idx, prop_name, num_prefix, key_prefix);
            }
        }
        self.seen.pop();
    }
}

/// `zend_check_property_access` for a mangled property key. A dynamic name
/// (no leading NUL) is always visible.
fn visible(o: &ZObj, key: &[u8], scope: Option<&Rc<crate::class::ClassEntry>>) -> bool {
    use crate::func::acc;
    if key.first() != Some(&0) {
        return true;
    }
    let (Some(class), name) = crate::vm::objects::unmangle(key) else {
        return true;
    };
    let ce = o.ce();
    let Some(info) = ce.props.get(name) else {
        return false;
    };
    if class != b"*" {
        // private: the mangled class must be the declaring one, and the
        // executing scope must be that class (zend_get_property_info -> wrong)
        return info.flags & acc::PRIVATE != 0
            && crate::class::class_by_id(info.ce).name.as_bytes() == class
            && scope.is_some_and(|s| s.id == info.ce);
    }
    // protected: the scope must be in the declaring class's hierarchy
    if info.flags & acc::PRIVATE != 0 {
        return false;
    }
    let decl = crate::class::class_by_id(info.ce);
    check_protected(&decl, scope)
}

fn http_build_query(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let data = arg(a, 0);
    let (table, ty) = match &data {
        Zval::Arr(x) => (x.clone(), None),
        Zval::Obj(o) => {
            if o.ce().is_enum() {
                let m = format!("must not be an enum, {} given", data.value_name());
                vm.arg_type_error(1, &m);
                return Zval::Null;
            }
            (
                ArrayHandle::new(vm.object_std_props(o, false)),
                Some(o.clone()),
            )
        }
        _ => return Zval::Null,
    };
    let prefix = if has_arg(a, 1) {
        vm.zval_to_bytes_silent(&arg(a, 1))
    } else {
        Vec::new()
    };
    let sep = match if has_arg(a, 2) { arg(a, 2) } else { Zval::Null } {
        Zval::Null | Zval::Undef => match vm.ini.get(b"arg_separator.output".as_slice()) {
            Some(v) if !v.is_empty() => v.as_bytes().to_vec(),
            _ => b"&".to_vec(),
        },
        v => vm.zval_to_bytes_silent(&v),
    };
    let raw = crate::vm::ops::to_long(&arg(a, 3)) == 2;
    let scope = vm.frames[vm.caller_frame_idx()].scope.clone();
    let mut q = QueryEnc {
        arg_sep: &sep,
        raw,
        seen: Vec::new(),
        out: Vec::new(),
    };
    q.hash(vm, &table, &prefix, None, ty.as_ref(), scope.as_ref());
    if vm.exception.is_some() {
        return Zval::Null;
    }
    Zval::Str(ZStr::new(q.out))
}

// ---- http_get_last_response_headers / http_clear_last_response_headers ----

fn get_last_response_headers(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    match &vm.ext.last_http_headers {
        Some(v) => v.clone(),
        None => Zval::Null,
    }
}

fn clear_last_response_headers(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    vm.ext.last_http_headers = None;
    Zval::Null
}

/// `get_headers` (ext/standard/url.c:690): the http wrapper's data set.
#[cfg(not(target_os = "wasi"))]
fn get_headers(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let url = vm.zval_to_bytes_silent(&arg(a, 0));
    if url.contains(&0) {
        vm.arg_value_error(1, "must not contain any null bytes");
        return Zval::Bool(false);
    }
    let format = has_arg(a, 1) && truthy(&arg(a, 1));
    // php_stream_context_from_zval(zcontext, 0): a missing argument is the
    // default context, so `stream_context_set_default` applies here too
    let ctx = Some(super::context::resolve(vm, a, 2, false));
    // STREAM_ONLY_GET_HEADERS is not modelled: the http wrapper issues its
    // normal request and the headers are read off the last response
    let Some(o) = super::streams::open_wrapper_as(vm, &url, b"r", true, false, "get_headers", &ctx)
    else {
        return Zval::Bool(false);
    };
    // the stream is only opened so the wrapper runs; its body is not needed
    let s = o.into_stream(vm, &url, true, false, "get_headers");
    let Some(Zval::Arr(hdrs)) = vm.ext.last_http_headers.clone() else {
        return Zval::Bool(false);
    };
    let mut out = ZArray::new();
    for h in hdrs.values() {
        let Zval::Str(line) = h.deref() else { continue };
        if !format {
            out.push(Zval::Str(line));
            continue;
        }
        let Some(p) = line.as_bytes().iter().position(|&c| c == b':') else {
            out.push(Zval::Str(line));
            continue;
        };
        let key = &line.as_bytes()[..p];
        let mut v = &line.as_bytes()[p + 1..];
        while v.first().is_some_and(|c| c.is_ascii_whitespace()) {
            v = &v[1..];
        }
        let k = Key::from_bytes(key);
        let val = Zval::from(String::from_utf8_lossy(v).into_owned());
        match out.query(&k, Zval::clone) {
            None => {
                out.set(k, val);
            }
            Some(existing) => {
                // repeated headers become an array, appended in order
                let list = match existing {
                    Zval::Arr(x) => ArrayHandle::new((*x).clone()),
                    other => ArrayHandle::new(ZArray::from_list(vec![other])),
                };
                let mut l = (*list).clone();
                l.push(val);
                out.set(k, Zval::arr(l));
            }
        }
    }
    let _ = s;
    Zval::arr(out)
}

// ---- request_parse_body (ext/standard/http.c:327) ----

/// The option names `cache_request_parse_body_options` accepts, matched
/// case-insensitively (http.c:288); the value is its INI default.
const REQUEST_PARSE_BODY_OPTIONS: &[&str] = &[
    "max_file_uploads",
    "max_input_vars",
    "max_multipart_body_parts",
    "post_max_size",
    "upload_max_filesize",
];

fn request_parse_body(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let opt = if has_arg(args, 0) {
        arg(args, 0)
    } else {
        Zval::Null
    };
    let mut post_max_override: Option<i64> = None;
    if let Some(a) = opt.as_arr() {
        if !cache_request_parse_body_options(vm, a) {
            return Zval::Null;
        }
        for (k, v) in a.iter() {
            let Key::Str(s) = &*k else { continue };
            if !s.as_bytes().eq_ignore_ascii_case(b"post_max_size") {
                continue;
            }
            let v = v.deref();
            post_max_override = Some(match &v {
                Zval::Long(n) => *n,
                Zval::Str(s) => super::errfuncs::parse_quantity(s.as_bytes()).0,
                _ => 0,
            });
        }
    }
    // `SG(request_info).content_type` comes from the SAPI request. CLI has
    // none; FPM's CONTENT_TYPE is on the server request.
    let Some(req) = vm.server_request.clone() else {
        vm.throw_error(
            "RequestParseBodyException",
            "Request does not provide a content type",
        );
        return Zval::Null;
    };
    let ct = req
        .headers
        .iter()
        .find(|(k, _)| k == b"content-type")
        .map(|(_, v)| v.clone())
        .unwrap_or_default();
    if ct.is_empty() {
        vm.throw_error(
            "RequestParseBodyException",
            "Request does not provide a content type",
        );
        return Zval::Null;
    }
    let kind = ct
        .split(|&b| b == b';')
        .next()
        .map(|m| m.trim_ascii().to_ascii_lowercase())
        .unwrap_or_default();
    if kind != b"application/x-www-form-urlencoded" && kind != b"multipart/form-data" {
        vm.throw_error(
            "RequestParseBodyException",
            format!(
                "Content-Type \"{}\" is not supported",
                String::from_utf8_lossy(&ct)
            ),
        );
        return Zval::Null;
    }
    let content_length = req
        .server
        .iter()
        .find(|(k, _)| k == b"CONTENT_LENGTH")
        .and_then(|(_, v)| std::str::from_utf8(v).ok())
        .and_then(|s| s.trim().parse::<i64>().ok())
        .unwrap_or(req.body.len() as i64);
    let post_max = post_max_override.unwrap_or_else(|| {
        vm.ini
            .get(b"post_max_size".as_slice())
            .map(|v| super::errfuncs::parse_quantity(v).0)
            .unwrap_or(8 * 1024 * 1024)
    });
    if post_max > 0 && content_length > post_max {
        vm.throw_error(
            "RequestParseBodyException",
            format!(
                "POST Content-Length of {content_length} bytes exceeds the limit of {post_max} bytes"
            ),
        );
        return Zval::Null;
    }
    let mut post = ZArray::new();
    let mut files = ZArray::new();
    let body = req.body.clone();
    if kind == b"application/x-www-form-urlencoded" {
        super::string::handle_post_urlencoded(vm, &body, &mut post);
    } else {
        super::string::handle_post_multipart(vm, &ct, &body, &mut post, &mut files);
    }
    Zval::arr(ZArray::from_list(vec![Zval::arr(post), Zval::arr(files)]))
}

/// `cache_request_parse_body_options` (http.c:279): reject the whole table
/// before anything is parsed. Returns false after throwing.
fn cache_request_parse_body_options(vm: &mut Vm, options: &ZArray) -> bool {
    for (k, v) in options.iter() {
        let key = match &*k {
            Key::Str(s) => s.as_bytes().to_vec(),
            Key::Int(_) => {
                vm.value_error("Invalid integer key in $options argument");
                return false;
            }
        };
        if key.is_empty() {
            vm.value_error("Invalid empty string key in $options argument");
            return false;
        }
        let name = key.to_ascii_lowercase();
        let known = REQUEST_PARSE_BODY_OPTIONS
            .iter()
            .any(|n| n.as_bytes() == name.as_slice());
        if !known {
            vm.value_error(format!(
                "Invalid key \"{}\" in $options argument",
                String::from_utf8_lossy(&key)
            ));
            return false;
        }
        // `cache_request_parse_body_option`: a string goes through
        // zend_ini_parse_quantity, an int is taken as is, anything else is a
        // ValueError naming the value's type.
        let v = v.deref();
        match &v {
            Zval::Str(s) => {
                let (_, err) = super::errfuncs::parse_quantity(s.as_bytes());
                if let Some(e) = err {
                    vm.warn(e);
                }
            }
            Zval::Long(_) => {}
            other => {
                vm.value_error(format!(
                    "Invalid {} value in $options argument",
                    other.value_name()
                ));
                return false;
            }
        }
    }
    true
}

pub static FUNCS: &[crate::builtins::signatures::Function] = &[
    php_function!("standard", http_build_query(
        php_param!(data: (array|object)),
        php_param!(numeric_prefix: string = ("''", crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b""))))),
        php_param!(arg_separator: (null|string) = php_default!(null)),
        php_param!(encoding_type: int = php_constant_default!(PHP_QUERY_RFC1738))
    ) -> string),
    php_function!("standard", "http_get_last_response_headers" => get_last_response_headers() -> (null|array)),
    php_function!("standard", "http_clear_last_response_headers" => clear_last_response_headers() -> void),
    #[cfg(not(target_os = "wasi"))]
    php_function!("standard", get_headers(
        php_param!(url: string),
        php_param!(associative: bool = php_default!(false)),
        php_param!(context: none = php_default!(null))
    ) -> (false|array)),
    php_function!("standard", request_parse_body(php_param!(options: (null|array) = php_default!(null))) -> array),
];
