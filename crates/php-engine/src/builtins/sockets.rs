//! Socket transports: `stream_socket_*` and `fsockopen`.
//!
//! These are php-src's *transports* (main/streams/transports.c), not fopen
//! wrappers: `fopen("tcp://...")` stays an unknown-wrapper warning because PHP
//! 8.5 registers no `tcp` wrapper either.  Everything here builds a
//! `StreamData::Net` stream, so the ordinary fread/fwrite/fgets/fclose paths
//! work unchanged.

use super::{arg, has_arg};
use crate::builtins::streams::os_error_text;
use crate::func::BuiltinFn;
use crate::net::{self, Family, NetSocket, Sock};
use crate::resource::{ResourceKind, Stream, StreamData, make_resource, stream_of};
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

/// `STREAM_XPORT_BIND` / `STREAM_XPORT_LISTEN` (main/php_streams.h), which
/// share their values with the public STREAM_SERVER_* constants.
const XPORT_BIND: i64 = 4;
const XPORT_LISTEN: i64 = 8;
/// `STREAM_XPORT_CLIENT` / `STREAM_XPORT_CONNECT`
const XPORT_CONNECT: i64 = 4;
/// `STREAM_CLIENT_PERSISTENT`
const XPORT_PERSISTENT: i64 = 1;
/// `STREAM_CLIENT_ASYNC_CONNECT`
const XPORT_CONNECT_ASYNC: i64 = 2;
/// `PHP_FILE_NO_DEFAULT_CONTEXT` (ext/standard/file.h)
const NO_DEFAULT_CONTEXT: i64 = 16;

/// Whether the transport is one of xp_ssl.c's: those set
/// `enable_on_connect`, so the handshake runs as part of CONNECT/ACCEPT.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Tls {
    Plain,
    On,
}

fn split_tls(addr: &[u8]) -> Result<(Family, Tls, &[u8]), String> {
    let n = addr
        .iter()
        .position(|c| !(c.is_ascii_alphanumeric() || matches!(c, b'+' | b'-' | b'.')))
        .unwrap_or(addr.len());
    if n > 1 && addr.get(n) == Some(&b':') && addr[n + 1..].starts_with(b"//") {
        let fam = match &addr[..n] {
            b"tcp" => Family::Tcp,
            b"udp" => Family::Udp,
            b"unix" => Family::Unix,
            b"udg" => Family::UnixDgram,
            b"ssl" | b"tls" | b"tlsv1.0" | b"tlsv1.1" | b"tlsv1.2" | b"tlsv1.3" => Family::Tcp,
            _ => {
                let name = String::from_utf8_lossy(&addr[..n.min(31)]).into_owned();
                return Err(format!(
                    "Unable to find the socket transport \"{name}\" - did you forget to enable it when you configured PHP?"
                ));
            }
        };
        let tls = if matches!(
            &addr[..n],
            b"ssl" | b"tls" | b"tlsv1.0" | b"tlsv1.1" | b"tlsv1.2" | b"tlsv1.3"
        ) {
            Tls::On
        } else {
            Tls::Plain
        };
        return Ok((fam, tls, &addr[n + 3..]));
    }
    // no scheme: transports.c defaults to tcp
    Ok((Family::Tcp, Tls::Plain, addr))
}

/// Wrap a socket as a PHP stream.  `orig` is the address as passed
/// (`stream->orig_path`, reported as `uri`), and `label` its ops label.
fn make_stream(
    vm: &mut Vm,
    sock: Sock,
    orig: &[u8],
    label: &'static str,
    context: Option<Zval>,
    persistent: bool,
) -> Zval {
    make_resource(
        vm,
        ResourceKind::Stream(Stream {
            data: StreamData::Net(NetSocket::new(sock)),
            path: ZStr::new(orig.to_vec()),
            // xp_socket.c:php_stream_generic_socket_factory allocates "r+"
            mode: ZStr::from("r+"),
            readable: true,
            writable: true,
            eof: false,
            position: 0,
            stream_type: label,
            wrapper_type: None,
            wrapper_data: None,
            rbuf: Vec::new(),
            dechunk: None,
            readpos: 0,
            writepos: 0,
            pending_read: None,
            buffered: false,
            context,
            persistent,
            read_filters: Vec::new(),
            write_filters: Vec::new(),
            chunk_size: crate::resource::CHUNK_SIZE,
        }),
    )
}

/// `EG(persistent_list)`: one open stream per `pfsockopen` /
/// `STREAM_CLIENT_PERSISTENT` id.  Every handle to the same id is the same
/// resource, so closing one closes them all (streams.c:378).
fn persistent_stream(vm: &mut Vm, id: &str) -> Option<Zval> {
    let key = vm.ext.net_persistent.iter().position(|(k, _)| k == id)?;
    let v = vm.ext.net_persistent[key].1.clone();
    // a handle whose zval is gone has already been closed
    match &v {
        Zval::Resource(r) if !r.is_closed() => Some(v),
        _ => {
            vm.ext.net_persistent.remove(key);
            None
        }
    }
}

fn store_persistent(vm: &mut Vm, id: &str, v: &Zval) {
    vm.ext.net_persistent.retain(|(k, _)| k != id);
    vm.ext.net_persistent.push((id.to_string(), v.clone()));
}

/// A `?float $timeout`: `None` for "never time out" (a negative value, the C's
/// `tv_sec == -1`).
fn timeout_arg(secs: f64) -> Option<std::time::Duration> {
    // a negative or oversized value leaves the C's tv_pointer NULL
    (0.0..TIMEOUT_MAX)
        .contains(&secs)
        .then(|| std::time::Duration::from_secs_f64(secs))
}

fn timeout_or_default(args: &[Zval], i: usize) -> f64 {
    match args.get(i) {
        Some(Zval::Null) | None => net::DEFAULT_SOCKET_TIMEOUT as f64,
        Some(v) => crate::vm::ops::to_double(&v.deref()),
    }
}

/// `PHP_TIMEOUT_ULL_MAX / 1000000`: the largest accepted timeout in seconds.
const TIMEOUT_MAX: f64 = u64::MAX as f64 / 1000000.0;

/// Assign a by-ref argument, ignoring a non-reference (ZEND_TRY_ASSIGN_REF).
fn set_ref(args: &[Zval], i: usize, v: Zval) {
    if let Some(Zval::Ref(r)) = args.get(i) {
        r.set(v);
    }
}

fn err_or_unknown(msg: &str) -> &str {
    if msg.is_empty() { "Unknown error" } else { msg }
}

/// The `ssl` options a stream's context carries (xp_ssl.c reads them from
/// `PHP_STREAM_CONTEXT(stream)`).
pub(crate) fn tls_options(vm: &Vm, ctx: &Option<Zval>, server: bool) -> net::TlsOptions {
    let mut o = if server {
        net::TlsOptions::server_default()
    } else {
        net::TlsOptions::client_default()
    };
    let Some(c) = ctx else { return o };
    o.verify_peer = crate::builtins::context::get_bool(vm, c, "ssl", "verify_peer", o.verify_peer);
    o.verify_peer_name =
        crate::builtins::context::get_bool(vm, c, "ssl", "verify_peer_name", o.verify_peer_name);
    o.sni_enabled = crate::builtins::context::get_bool(vm, c, "ssl", "SNI_enabled", true);
    let s = |n: &str| {
        crate::builtins::context::get_option(vm, c, "ssl", n)
            .map(|v| String::from_utf8_lossy(&vm.zval_to_bytes_silent(&v)).into_owned())
    };
    o.local_cert = s("local_cert");
    o.local_pk = s("local_pk");
    o.passphrase = s("passphrase");
    o.peer_name = s("peer_name").or_else(|| s("SNI_server_name"));
    o
}

/// `ssl://` handshakes as part of CONNECT (xp_ssl.c `enable_on_connect`); the
/// warnings match `php_openssl_enable_crypto`'s caller.
fn tls_connect(
    vm: &mut Vm,
    sock: Sock,
    tls: Tls,
    host: &[u8],
    ctx: &Option<Zval>,
    timeout: Option<std::time::Duration>,
    shown: &str,
    fname: &str,
) -> Result<Sock, ()> {
    if tls != Tls::On {
        return Ok(sock);
    }
    let Sock::Tcp(stream) = sock else {
        return Ok(sock);
    };
    let o = tls_options(vm, ctx, false);
    let cfg = match net::client_config(&o) {
        Ok(c) => c,
        Err(e) => {
            vm.warn(format!("{fname}(): {e}"));
            vm.warn(format!("{fname}(): Failed to enable crypto"));
            vm.warn(format!(
                "{fname}(): Unable to connect to {shown} (Unknown error)"
            ));
            return Err(());
        }
    };
    let name = o.peer_name.clone().unwrap_or_else(|| {
        String::from_utf8_lossy(host)
            .trim_end_matches('.')
            .to_string()
    });
    match net::tls_handshake(stream, name.as_bytes(), cfg, timeout) {
        Ok(s) => Ok(Sock::Tls(Box::new(s))),
        Err((_, _, msg)) => {
            vm.warn(format!("{fname}(): {msg}"));
            vm.warn(format!("{fname}(): Failed to enable crypto"));
            vm.warn(format!(
                "{fname}(): Unable to connect to {shown} (Unknown error)"
            ));
            Err(())
        }
    }
}

/// `ssl://`'s server handshake (xp_ssl.c's ACCEPT): the warnings are
/// "Failed to enable crypto" and then ACCEPT's "Cannot enable crypto".
fn tls_accept(
    vm: &mut Vm,
    sock: Sock,
    tls: bool,
    ctx: &Option<Zval>,
    timeout: Option<std::time::Duration>,
) -> Result<Sock, ()> {
    if !tls {
        return Ok(sock);
    }
    let Sock::Tcp(stream) = sock else {
        return Ok(sock);
    };
    let o = tls_options(vm, ctx, true);
    let cfg = match net::server_config(&o) {
        Ok(c) => c,
        Err(_) => {
            // no local_cert: OpenSSL's server has no shared cipher to offer
            vm.warn(
                "stream_socket_accept(): SSL_R_NO_SHARED_CIPHER: no suitable shared cipher could be used.  \
                 This could be because the server is missing an SSL certificate (local_cert context option)",
            );
            vm.warn("stream_socket_accept(): Failed to enable crypto");
            vm.warn("stream_socket_accept(): Accept failed: Cannot enable crypto");
            return Err(());
        }
    };
    match net::tls_accept(stream, cfg, timeout) {
        Ok(s) => Ok(Sock::Tls(Box::new(s))),
        Err((_, _, msg)) => {
            vm.warn(format!("stream_socket_accept(): {msg}"));
            vm.warn("stream_socket_accept(): Failed to enable crypto");
            vm.warn("stream_socket_accept(): Accept failed: Cannot enable crypto");
            Err(())
        }
    }
}

/// Flag a stream as an `ssl://` transport, so ACCEPT runs the handshake.
fn mark_tls(v: &Zval) {
    if let Zval::Resource(r) = v
        && let ResourceKind::Stream(s) = &mut *r.kind.borrow_mut()
        && let StreamData::Net(n) = &mut s.data
    {
        n.tls = true;
    }
}

/// `stream_socket_client` (streamsfuncs.c).
/// `socket.tcp_nodelay` from the stream context (xp_socket.c:813): only the
/// tcp transport honours it.
fn nodelay(ctx: &Option<Zval>) -> bool {
    ctx.as_ref().is_some_and(|c| {
        crate::builtins::context::get_option_deref(c, "socket", "tcp_nodelay")
            .is_some_and(|v| crate::vm::ops::truthy(&v))
    })
}

fn stream_socket_client(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let addr = vm.zval_to_bytes_silent(&arg(args, 0));
    let timeout = timeout_or_default(args, 3);
    if !timeout.is_finite() {
        vm.arg_value_error(4, "must be a finite value");
        return Zval::Bool(false);
    }
    let flags = if has_arg(args, 4) {
        crate::vm::ops::to_long(&arg(args, 4))
    } else {
        XPORT_CONNECT
    };
    set_ref(args, 1, Zval::Long(0));
    set_ref(args, 2, Zval::Str(ZStr::from("")));
    // php_stream_context_from_zval($context, flags & FILE_NO_DEFAULT_CONTEXT)
    let ctx = crate::builtins::context::resolve(vm, args, 5, flags & NO_DEFAULT_CONTEXT != 0);
    let ctx = if matches!(ctx, Zval::Null) {
        None
    } else {
        Some(ctx)
    };
    let shown = quoted_name(&addr);
    let (fam, tls, rest) = match split_tls(&addr) {
        Ok(x) => x,
        Err(e) => {
            vm.warn(format!(
                "stream_socket_client(): Unable to connect to {shown} ({e})"
            ));
            set_ref(args, 2, Zval::Str(ZStr::from(e.as_str())));
            return Zval::Bool(false);
        }
    };
    // a persistent id that is still alive is handed back as-is (transports.c
    // caches it before the protocol is even parsed)
    let pid = (flags & XPORT_PERSISTENT != 0).then(|| format!("stream_socket_client__{shown}"));
    if let Some(id) = &pid
        && let Some(v) = persistent_stream(vm, id)
    {
        set_ref(args, 1, Zval::Long(0));
        set_ref(args, 2, Zval::Str(ZStr::from("")));
        return v;
    }
    // without CONNECT the transport is created but never connected, so the
    // stream's socket stays -1 (xp_socket.c's `sock->socket == -1`)
    if flags & (XPORT_CONNECT | XPORT_CONNECT_ASYNC) == 0 {
        return make_stream(vm, Sock::None, &addr, fam.label(), ctx, false);
    }
    // unix paths are the whole remainder (xp_socket.c's AF_UNIX branch)
    let (host, port) = if matches!(fam, Family::Unix | Family::UnixDgram) {
        (unix_name(vm, rest), 0)
    } else {
        match net::parse_host_port(rest, true) {
            Ok(hp) => hp,
            Err(e) => {
                vm.warn(format!(
                    "stream_socket_client(): Unable to connect to {shown} ({e})"
                ));
                set_ref(args, 2, Zval::Str(ZStr::from(e.as_str())));
                return Zval::Bool(false);
            }
        }
    };
    let connected = if flags & XPORT_CONNECT_ASYNC != 0 && fam == Family::Tcp {
        net::tcp_connect_async(&host, port).map(Sock::Tcp)
    } else {
        net::connect_opt(fam, &host, port, timeout_arg(timeout), nodelay(&ctx))
    };
    match connected {
        Ok(s) => match tls_connect(
            vm,
            s,
            tls,
            &host,
            &ctx,
            timeout_arg(timeout),
            &shown,
            "stream_socket_client",
        ) {
            Ok(sock) => {
                let r = make_stream(vm, sock, &addr, fam.label(), ctx, pid.is_some());
                if let Some(id) = &pid {
                    store_persistent(vm, id, &r);
                }
                r
            }
            Err(()) => {
                set_ref(args, 2, Zval::Str(ZStr::from("")));
                Zval::Bool(false)
            }
        },
        Err((code, msg)) => {
            // network.c prints a resolution failure as its own warning first
            if msg.starts_with("php_network_getaddresses:") {
                vm.warn(format!("stream_socket_client(): {msg}"));
            }
            vm.warn(format!(
                "stream_socket_client(): Unable to connect to {shown} ({})",
                err_or_unknown(&msg)
            ));
            set_ref(args, 1, Zval::Long(code as i64));
            set_ref(args, 2, Zval::Str(ZStr::from(msg.as_str())));
            Zval::Bool(false)
        }
    }
}

/// `stream_socket_server` (streamsfuncs.c).  transports.c calls BIND and then
/// LISTEN; each failure text becomes the `(Unknown error)`-style suffix.
/// `parse_unix_address` (xp_socket.c:588): a path-based unix name is cut to
/// sun_path minus its NUL (103 on macOS) with an E_NOTICE; an abstract name
/// (leading NUL) may use the whole array.
fn unix_name(vm: &mut Vm, name: &[u8]) -> Vec<u8> {
    let sun = std::mem::size_of::<libc::sockaddr_un>()
        - std::mem::offset_of!(libc::sockaddr_un, sun_path);
    let max = if name.first() == Some(&0) {
        sun
    } else {
        sun - 1
    };
    if name.len() > max {
        let f = vm.current_function_name();
        vm.notice(format!(
            "{f}(): socket path exceeded the maximum allowed length of {max} bytes and was truncated"
        ));
        return name[..max].to_vec();
    }
    name.to_vec()
}

fn stream_socket_server(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let addr = vm.zval_to_bytes_silent(&arg(args, 0));
    let flags = if has_arg(args, 3) {
        crate::vm::ops::to_long(&arg(args, 3))
    } else {
        XPORT_BIND | XPORT_LISTEN
    };
    set_ref(args, 1, Zval::Long(0));
    set_ref(args, 2, Zval::Str(ZStr::from("")));
    let ctx = crate::builtins::context::resolve(vm, args, 4, flags & NO_DEFAULT_CONTEXT != 0);
    let ctx = if matches!(ctx, Zval::Null) {
        None
    } else {
        Some(ctx)
    };
    let shown = shown_name(&addr);
    let fail = |vm: &mut Vm, args: &mut [Zval], code: i32, msg: &str| -> Zval {
        vm.warn(format!(
            "stream_socket_server(): Unable to connect to {shown} ({})",
            err_or_unknown(msg)
        ));
        set_ref(args, 1, Zval::Long(code as i64));
        set_ref(args, 2, Zval::Str(ZStr::from(msg)));
        Zval::Bool(false)
    };
    let (fam, tls, rest) = match split_tls(&addr) {
        Ok(x) => x,
        Err(e) => return fail(vm, args, 0, &e),
    };
    // without BIND no socket is created at all; the stream would still be
    // returned by the C (bind is the only op), so mirror that with Sock::None
    if flags & XPORT_BIND == 0 {
        return make_stream(vm, Sock::None, &addr, fam.label(), ctx, false);
    }
    let (host, port) = if matches!(fam, Family::Unix | Family::UnixDgram) {
        (unix_name(vm, rest), 0)
    } else {
        match net::parse_host_port(rest, true) {
            Ok(hp) => hp,
            Err(e) => return fail(vm, args, 0, &e),
        }
    };
    let backlog = (flags & XPORT_LISTEN != 0).then_some(32);
    match net::bind_socket(fam, &host, port, backlog) {
        Ok(s) => {
            let r = make_stream(vm, s, &addr, fam.label(), ctx, false);
            if tls == Tls::On {
                mark_tls(&r);
            }
            r
        }
        // php_stream_xport_bind has no error_code out-param, so $errno keeps
        // the 0 stream_socket_server initialised it to
        Err((_, msg)) => fail(vm, args, 0, &msg),
    }
}

/// `stream_socket_accept`.  The peer name comes from the listener's own ops
/// (`xp_socket.c`'s ACCEPT copies the netstream data, then fills the client's).
fn stream_socket_accept(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let v = arg(args, 0);
    let timeout = timeout_or_default(args, 1);
    if !timeout.is_finite() {
        vm.arg_value_error(2, "must be a finite value");
        return Zval::Bool(false);
    }
    let s = match stream_of(vm, &v) {
        Some(s) => s,
        None => return Zval::Bool(false),
    };
    let StreamData::Net(n) = &s.data else {
        drop(s);
        vm.warn("stream_socket_accept(): Accept failed: Unknown error");
        return Zval::Bool(false);
    };
    // xp_socket.c ACCEPT copies the listener's ctx to the client
    let ctx = s.context.clone();
    let tls = n.tls;
    match net::accept(&n.sock, timeout_arg(timeout)) {
        Ok((client, peer)) => {
            drop(s);
            let label = client.label();
            let peer = peer.map(|a| net::sockaddr_text(&a));
            let client = match tls_accept(vm, client, tls, &ctx, timeout_arg(timeout)) {
                Ok(c) => c,
                Err(()) => return Zval::Bool(false),
            };
            // xp_socket.c:867 applies tcp_nodelay to the accepted socket too
            if nodelay(&ctx) {
                net::set_nodelay(&client);
            }
            let r = make_stream(vm, client, b"", label, ctx, false);
            if let Some(p) = peer {
                set_ref(args, 2, Zval::Str(ZStr::new(p)));
            }
            r
        }
        Err((_, msg)) => {
            drop(s);
            vm.warn(format!(
                "stream_socket_accept(): Accept failed: {}",
                err_or_unknown(&msg)
            ));
            Zval::Bool(false)
        }
    }
}

/// `stream_socket_get_name`: the text address, or false.
fn stream_socket_get_name(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let v = arg(args, 0);
    let peer = crate::vm::ops::truthy(&arg(args, 1));
    let Some(s) = stream_of(vm, &v) else {
        return Zval::Bool(false);
    };
    let StreamData::Net(n) = &s.data else {
        return Zval::Bool(false);
    };
    let name = if peer {
        net::peer_name(&n.sock)
    } else {
        net::local_name(&n.sock)
    };
    match name {
        Some(n) if !n.is_empty() => Zval::Str(ZStr::new(n)),
        _ => Zval::Bool(false),
    }
}

/// `stream_socket_sendto`.
fn stream_socket_sendto(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let v = arg(args, 0);
    let data = vm.zval_to_bytes_silent(&arg(args, 1));
    let addr = if has_arg(args, 3) {
        vm.zval_to_bytes_silent(&arg(args, 3))
    } else {
        Vec::new()
    };
    // an address needs the `host:port` shape (network.c's parser)
    if !addr.is_empty() && net::parse_host_port(&addr, false).is_err() {
        vm.warn(format!(
            "stream_socket_sendto(): Failed to parse `{}' into a valid network address",
            String::from_utf8_lossy(&addr)
        ));
        return Zval::Bool(false);
    }
    let Some(mut s) = stream_of(vm, &v) else {
        return Zval::Bool(false);
    };
    let StreamData::Net(n) = &mut s.data else {
        return Zval::Bool(false);
    };
    let r = if addr.is_empty() {
        n.write(&data)
    } else {
        n.send_to(&data, &addr)
    };
    match r {
        Ok(k) => Zval::Long(k as i64),
        Err(code) => {
            // xp_socket.c's SEND op warns with the strerror text and a
            // trailing newline, then returns -1
            let text = if code == 0 {
                "Destination address required".to_string()
            } else {
                os_error_text(code)
            };
            vm.warn(format!("stream_socket_sendto(): {text}\n"));
            Zval::Long(-1)
        }
    }
}

/// `stream_socket_recvfrom`.
fn stream_socket_recvfrom(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let v = arg(args, 0);
    let n = crate::vm::ops::to_long(&arg(args, 1));
    if n <= 0 {
        vm.arg_value_error(2, "must be greater than 0");
        return Zval::Bool(false);
    }
    set_ref(args, 3, Zval::Null);
    let flags = if has_arg(args, 2) {
        crate::vm::ops::to_long(&arg(args, 2))
    } else {
        0
    };
    let Some(mut s) = stream_of(vm, &v) else {
        return Zval::Bool(false);
    };
    let StreamData::Net(ns) = &mut s.data else {
        return Zval::Bool(false);
    };
    match ns.recv_from(n as usize, flags) {
        Ok((buf, addr)) => {
            if let Some(a) = addr {
                set_ref(args, 3, Zval::Str(ZStr::new(a)));
            }
            Zval::Str(ZStr::new(buf))
        }
        Err(_) => Zval::Bool(false),
    }
}

/// `stream_socket_shutdown`.
fn stream_socket_shutdown(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let v = arg(args, 0);
    // the parameter parser validates $stream before the body checks $mode
    let Some(mut s) = stream_of(vm, &v) else {
        return Zval::Bool(false);
    };
    let how = crate::vm::ops::to_long(&arg(args, 1));
    if !matches!(how, 0..=2) {
        drop(s);
        vm.arg_value_error(
            2,
            "must be one of STREAM_SHUT_RD, STREAM_SHUT_WR, or STREAM_SHUT_RDWR",
        );
        return Zval::Bool(false);
    }
    let StreamData::Net(n) = &mut s.data else {
        return Zval::Bool(false);
    };
    Zval::Bool(n.shutdown(how))
}

/// `stream_socket_pair`: a socketpair(2) turned into two streams.
fn stream_socket_pair(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let domain = crate::vm::ops::to_long(&arg(args, 0)) as libc::c_int;
    let kind = crate::vm::ops::to_long(&arg(args, 1)) as libc::c_int;
    let proto = crate::vm::ops::to_long(&arg(args, 2)) as libc::c_int;
    let mut fds = [0 as libc::c_int; 2];
    if unsafe { libc::socketpair(domain, kind, proto, fds.as_mut_ptr()) } != 0 {
        let code = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
        vm.warn(format!(
            "stream_socket_pair(): Failed to create sockets: [{code}]: {}",
            os_error_text(code)
        ));
        return Zval::Bool(false);
    }
    let mut out = crate::array::ZArray::new();
    for fd in fds {
        let s = match net::adopt_fd(fd) {
            Some(s) => s,
            None => {
                vm.warn("stream_socket_pair(): Failed to open stream from socketpair");
                return Zval::Bool(false);
            }
        };
        // `generic_socket` ops, no orig_path: meta data has no uri
        let r = make_stream(vm, s, b"", "generic_socket", None, false);
        out.push(r);
    }
    Zval::arr(out)
}

/// The address as a warning prints it: `%s` over a C string stops at a NUL.
fn shown_name(b: &[u8]) -> String {
    let end = b.iter().position(|&c| c == 0).unwrap_or(b.len());
    String::from_utf8_lossy(&b[..end]).into_owned()
}

/// `php_addslashes(host)` (streamsfuncs.c:166): the whole address, NULs
/// escaped as `\0`.
fn quoted_name(b: &[u8]) -> String {
    let mut out = Vec::with_capacity(b.len());
    for &c in b {
        match c {
            0 => out.extend_from_slice(b"\\0"),
            b'\'' | b'"' | b'\\' => {
                out.push(b'\\');
                out.push(c);
            }
            _ => out.push(c),
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// `fsockopen` / `pfsockopen` (ext/standard/fsock.c).
fn fsockopen_impl(vm: &mut Vm, args: &mut [Zval], persistent: bool) -> Zval {
    let host = vm.zval_to_bytes_silent(&arg(args, 0));
    let port = if has_arg(args, 1) {
        crate::vm::ops::to_long(&arg(args, 1))
    } else {
        -1
    };
    let timeout = timeout_or_default(args, 4);
    let fname = if persistent {
        "pfsockopen"
    } else {
        "fsockopen"
    };
    // fsock.c rejects an out-of-range timeout before it builds the address
    if timeout != -1.0 && !(0.0..=TIMEOUT_MAX).contains(&timeout) {
        vm.arg_value_error(
            5,
            &format!("must be -1 or between 0 and {}", TIMEOUT_MAX as u64),
        );
        return Zval::Bool(false);
    }
    let name = if port > 0 {
        let mut n = host.clone();
        n.extend_from_slice(format!(":{port}").as_bytes());
        n
    } else {
        host.clone()
    };
    let shown = shown_name(&host);
    // a live persistent id is handed back before the address is even parsed
    let pid = persistent.then(|| format!("pfsockopen__{shown}:{port}"));
    if let Some(id) = &pid
        && let Some(v) = persistent_stream(vm, id)
    {
        set_ref(args, 2, Zval::Long(0));
        set_ref(args, 3, Zval::Str(ZStr::from("")));
        return v;
    }
    // fsockopen passes context=NULL (fsock.c:111): the stream only sees a
    // context when the script set a default one (no resource is allocated)
    let ctx = vm
        .default_context
        .clone()
        .filter(|c| !matches!(c, Zval::Null));
    let (fam, tls, rest) = match split_tls(&name) {
        Ok(x) => x,
        Err(e) => {
            vm.warn(format!(
                "{fname}(): Unable to connect to {shown}:{port} ({e})"
            ));
            set_ref(args, 2, Zval::Long(0));
            set_ref(args, 3, Zval::Str(ZStr::from(e.as_str())));
            return Zval::Bool(false);
        }
    };
    let (h, p) = if matches!(fam, Family::Unix | Family::UnixDgram) {
        (unix_name(vm, rest), 0)
    } else {
        match net::parse_host_port(rest, true) {
            Ok(hp) => hp,
            Err(e) => {
                vm.warn(format!(
                    "{fname}(): Unable to connect to {shown}:{port} ({e})"
                ));
                set_ref(args, 2, Zval::Long(0));
                set_ref(args, 3, Zval::Str(ZStr::from(e.as_str())));
                return Zval::Bool(false);
            }
        }
    };
    match net::connect(fam, &h, p, timeout_arg(timeout)) {
        Ok(s) => {
            let dest = format!("{shown}:{port}");
            match tls_connect(vm, s, tls, &h, &ctx, timeout_arg(timeout), &dest, fname) {
                Ok(sock) => {
                    set_ref(args, 2, Zval::Long(0));
                    set_ref(args, 3, Zval::Str(ZStr::from("")));
                    let r = make_stream(vm, sock, &name, fam.label(), ctx, pid.is_some());
                    if let Some(id) = &pid {
                        store_persistent(vm, id, &r);
                    }
                    r
                }
                Err(()) => {
                    set_ref(args, 2, Zval::Long(0));
                    set_ref(args, 3, Zval::Str(ZStr::from("")));
                    Zval::Bool(false)
                }
            }
        }
        Err((code, msg)) => {
            if msg.starts_with("php_network_getaddresses:") {
                vm.warn(format!("{fname}(): {msg}"));
            }
            vm.warn(format!(
                "{fname}(): Unable to connect to {shown}:{port} ({})",
                err_or_unknown(&msg)
            ));
            set_ref(args, 2, Zval::Long(code as i64));
            set_ref(args, 3, Zval::Str(ZStr::from(msg.as_str())));
            Zval::Bool(false)
        }
    }
}

fn fsockopen(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    fsockopen_impl(vm, args, false)
}

fn pfsockopen(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    fsockopen_impl(vm, args, true)
}

/// `stream_set_blocking` (streamsfuncs.c): only the socket ops implement
/// PHP_STREAM_OPTION_BLOCKING, so any other stream answers false.
fn stream_set_blocking(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let v = arg(args, 0);
    let block = crate::vm::ops::truthy(&arg(args, 1));
    let Some(mut s) = stream_of(vm, &v) else {
        return Zval::Bool(false);
    };
    // a user-space stream forwards it to stream_set_option(BLOCKING, ...)
    // (userspace.c:900)
    if let StreamData::User(us) = &mut s.data {
        let ok = us.set_option(vm, 1, block as i64, None);
        return Zval::Bool(ok);
    }
    if let StreamData::Net(n) = &mut s.data {
        n.blocked = block;
    } else if let StreamData::PgsqlLink(l) = &mut s.data {
        // php_pgsql_fd_set_option: libpq's non-blocking flag
        return Zval::Bool(l.set_blocking(block));
    } else if let Some(fd) = s.as_raw_fd() {
        // plain_wrapper.c:730 flips O_NONBLOCK on the descriptor
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
        if flags >= 0 {
            let flags = if block {
                flags & !libc::O_NONBLOCK
            } else {
                flags | libc::O_NONBLOCK
            };
            unsafe { libc::fcntl(fd, libc::F_SETFL, flags) };
        }
    }
    // plain_wrapper.c implements BLOCKING too (a no-op for a regular file),
    // while memory/temp answer NOTIMPL and stream_set_blocking returns false
    Zval::Bool(!matches!(s.data, StreamData::Memory { .. }))
}

/// `stream_set_timeout`: `PHP_STREAM_OPTION_READ_TIMEOUT`, sockets only.
fn stream_set_timeout(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let v = arg(args, 0);
    let secs = crate::vm::ops::to_long(&arg(args, 1));
    let usecs = if has_arg(args, 2) {
        crate::vm::ops::to_long(&arg(args, 2))
    } else {
        0
    };
    let Some(mut s) = stream_of(vm, &v) else {
        return Zval::Bool(false);
    };
    if let StreamData::User(us) = &mut s.data {
        // userspace.c:1001: READ_TIMEOUT passes tv_sec and tv_usec
        return Zval::Bool(us.set_option(vm, 4, secs + usecs / 1_000_000, Some(usecs % 1_000_000)));
    }
    let StreamData::Net(n) = &mut s.data else {
        return Zval::Bool(false);
    };
    n.timeout = Some(net::dur(secs, usecs));
    n.timed_out = false;
    Zval::Bool(true)
}

/// `stream_get_transports`.
fn stream_get_transports(_vm: &mut Vm, _args: &mut [Zval]) -> Zval {
    let mut a = crate::array::ZArray::new();
    for t in [
        "tcp", "udp", "unix", "udg", "ssl", "tls", "tlsv1.0", "tlsv1.1", "tlsv1.2", "tlsv1.3",
    ] {
        a.push(Zval::Str(ZStr::from(t)));
    }
    Zval::arr(a)
}

pub static FUNCS: &[(&str, BuiltinFn)] = &[
    ("stream_set_blocking", stream_set_blocking),
    ("socket_set_blocking", stream_set_blocking),
    ("stream_set_timeout", stream_set_timeout),
    ("stream_get_transports", stream_get_transports),
    ("stream_socket_client", stream_socket_client),
    ("stream_socket_server", stream_socket_server),
    ("stream_socket_accept", stream_socket_accept),
    ("stream_socket_get_name", stream_socket_get_name),
    ("stream_socket_sendto", stream_socket_sendto),
    ("stream_socket_recvfrom", stream_socket_recvfrom),
    ("stream_socket_shutdown", stream_socket_shutdown),
    ("stream_socket_pair", stream_socket_pair),
    ("fsockopen", fsockopen),
    ("pfsockopen", pfsockopen),
    ("stream_socket_enable_crypto", stream_socket_enable_crypto),
];

/// `stream_socket_enable_crypto` (ext/openssl/xp_ssl.c): turn an already
/// connected stream into (or back out of) a TLS one.
fn stream_socket_enable_crypto(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let v = arg(args, 0);
    let Some(mut s) = stream_of(vm, &v) else {
        return Zval::Bool(false);
    };
    let enable = crate::vm::ops::truthy(&arg(args, 1));
    let ctx = s.context.clone();
    let StreamData::Net(n) = &mut s.data else {
        vm.warn("stream_socket_enable_crypto(): SSL is not supported on this stream");
        return Zval::Bool(false);
    };
    if !enable {
        // disabling needs the TLS state torn down; nothing here keeps one
        return Zval::Bool(true);
    }
    let Sock::Tcp(stream) = std::mem::replace(&mut n.sock, Sock::None) else {
        vm.warn("stream_socket_enable_crypto(): SSL is not supported on this stream");
        return Zval::Bool(false);
    };
    let server = tls_options(vm, &ctx, true);
    let cfg = match net::server_config(&server) {
        Ok(c) => c,
        Err(e) => {
            vm.warn(format!("stream_socket_enable_crypto(): {e}"));
            vm.warn("stream_socket_enable_crypto(): Failed to enable crypto");
            return Zval::Bool(false);
        }
    };
    match net::tls_accept(stream, cfg, n.timeout) {
        Ok(t) => {
            n.sock = Sock::Tls(Box::new(t));
            n.tls = true;
            Zval::Bool(true)
        }
        Err((_, _, msg)) => {
            // the stream is unusable after a failed handshake
            vm.warn(format!("stream_socket_enable_crypto(): {msg}"));
            vm.warn("stream_socket_enable_crypto(): Failed to enable crypto");
            Zval::Bool(false)
        }
    }
}
