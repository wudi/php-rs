//! Socket transports: `stream_socket_*` and `fsockopen`.
//!
//! These are php-src's *transports* (main/streams/transports.c), not fopen
//! wrappers: `fopen("tcp://...")` stays an unknown-wrapper warning because PHP
//! 8.5 registers no `tcp` wrapper either.  Everything here builds a
//! `StreamData::Net` stream, so the ordinary fread/fwrite/fgets/fclose paths
//! work unchanged.

use super::{arg, has_arg};
use crate::args::Arguments as CallArgs;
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

/// The `STREAM_CRYPTO_METHOD_*` bits (php_stream_transport.h): the protocol
/// bits start at 1<<1, and bit 0 marks a client.
const CRYPTO_TLS10: i64 = 1 << 3;
const CRYPTO_TLS11: i64 = 1 << 4;
const CRYPTO_TLS12: i64 = 1 << 5;
const CRYPTO_TLS13: i64 = 1 << 6;
#[cfg(feature = "ext-openssl")]
const CRYPTO_IS_CLIENT: i64 = 1;

/// Whether the transport is one of xp_ssl.c's: those set
/// `enable_on_connect`, so the handshake runs as part of CONNECT/ACCEPT.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Tls {
    Plain,
    /// The transport is TLS; the bit is the protocol pin the transport name
    /// carries (`tlsv1.2://`), applied on top of the context's crypto_method.
    On(Option<i64>),
}

fn split_tls<'a>(vm: &Vm, addr: &'a [u8]) -> Result<(Family, Tls, &'a [u8]), String> {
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
            // OpenSSL 3 dropped SSLv3, so the reference never registers the
            // sslv3 transport (HAVE_SSL3 is off). An unknown name is the error.
            b"ssl" | b"tls" | b"tlsv1.0" | b"tlsv1.1" | b"tlsv1.2" | b"tlsv1.3" => Family::Tcp,
            _ => {
                let name = String::from_utf8_lossy(&addr[..n.min(31)]).into_owned();
                return Err(format!(
                    "Unable to find the socket transport \"{name}\" - did you forget to enable it when you configured PHP?"
                ));
            }
        };
        // xp_ssl's transports: a named version pins min == max, ssl/tls leave
        // the method to the context (STREAM_CRYPTO_METHOD_ANY by default).
        let tls = match &addr[..n] {
            b"ssl" | b"tls" => Tls::On(None),
            b"tlsv1.0" => Tls::On(Some(CRYPTO_TLS10)),
            b"tlsv1.1" => Tls::On(Some(CRYPTO_TLS11)),
            b"tlsv1.2" => Tls::On(Some(CRYPTO_TLS12)),
            b"tlsv1.3" => Tls::On(Some(CRYPTO_TLS13)),
            _ => Tls::Plain,
        };
        if tls != Tls::Plain && !vm.extension_registry().builtin_enabled(b"openssl") {
            let name = String::from_utf8_lossy(&addr[..n.min(31)]);
            return Err(format!(
                "Unable to find the socket transport \"{name}\" - did you forget to enable it when you configured PHP?"
            ));
        }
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
    make_stream_captured(vm, sock, orig, label, context, persistent, None, None)
}

/// `make_stream` plus the peer certificates captured at handshake time.
#[allow(clippy::too_many_arguments)]
fn make_stream_captured(
    vm: &mut Vm,
    sock: Sock,
    orig: &[u8],
    label: &'static str,
    context: Option<Zval>,
    persistent: bool,
    peer_cert: Option<Vec<u8>>,
    peer_chain: Option<Vec<Vec<u8>>>,
) -> Zval {
    let mut net = NetSocket::new(sock);
    net.peer_cert = peer_cert;
    net.peer_chain = peer_chain;
    net.tls_stream = net.sock.is_tls();
    make_resource(
        vm,
        ResourceKind::Stream(Stream {
            data: StreamData::Net(net),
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
            readbuflen: 0,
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
        Zval::Resource(r) if !r.is_closed() => {
            // transports.c:81: a cached socket is checked for liveness; a dead
            // one is pclosed (its handles become closed resources) and replaced
            if net_alive(r) {
                return Some(v);
            }
            *r.kind.borrow_mut() = ResourceKind::Closed;
            vm.ext.net_persistent.remove(key);
            None
        }
        _ => {
            vm.ext.net_persistent.remove(key);
            None
        }
    }
}

/// `PHP_STREAM_OPTION_CHECK_LIVENESS` on a stream resource.
fn net_alive(r: &crate::resource::Resource) -> bool {
    let Ok(kind) = r.kind.try_borrow() else {
        return true;
    };
    match &*kind {
        ResourceKind::Stream(s) => match &s.data {
            StreamData::Net(n) => net::check_liveness(&n.sock),
            _ => true,
        },
        _ => true,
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

fn timeout_or_default(vm: &Vm, args: &CallArgs, i: usize) -> f64 {
    match args.get(i).as_deref().map(Zval::deref) {
        Some(Zval::Null) | None => vm
            .ini
            .get(b"default_socket_timeout".as_slice())
            .map_or(net::DEFAULT_SOCKET_TIMEOUT as f64, |v| {
                super::errfuncs::parse_quantity(v.as_bytes()).0 as f64
            }),
        Some(v) => crate::vm::ops::to_double(&v),
    }
}

/// `PHP_TIMEOUT_ULL_MAX / 1000000`: the largest accepted timeout in seconds.
const TIMEOUT_MAX: f64 = u64::MAX as f64 / 1000000.0;

/// Assign a by-ref argument, ignoring a non-reference (ZEND_TRY_ASSIGN_REF).
fn set_ref(args: &CallArgs, i: usize, v: Zval) {
    if let Some(Zval::Ref(r)) = args.get(i).as_deref() {
        r.set(v);
    }
}

fn err_or_unknown(msg: &str) -> &str {
    if msg.is_empty() { "Unknown error" } else { msg }
}

/// The `ssl` options a stream's context carries (xp_ssl.c reads them from
/// `PHP_STREAM_CONTEXT(stream)`).
#[cfg(feature = "ext-openssl")]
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
    o.cafile = s("cafile");
    o.capath = s("capath");
    o.alpn_protocols = s("alpn_protocols");
    let opt = |n: &str| crate::builtins::context::get_option(vm, c, "ssl", n);
    o.security_level = opt("security_level").map(|v| crate::vm::ops::to_long(&v));
    o.crypto_method = opt("crypto_method").map(|v| crate::vm::ops::to_long(&v));
    o.capture_peer_cert = opt("capture_peer_cert").is_some_and(|v| crate::vm::ops::truthy(&v));
    o.capture_peer_cert_chain =
        opt("capture_peer_cert_chain").is_some_and(|v| crate::vm::ops::truthy(&v));
    o.peer_fingerprint = opt("peer_fingerprint");
    o
}

/// `ssl://` handshakes as part of CONNECT (xp_ssl.c `enable_on_connect`); the
/// warnings match `php_openssl_enable_crypto`'s caller (xp_ssl.c:1640).
fn tls_connect(
    vm: &mut Vm,
    sock: Sock,
    tls: Tls,
    host: &[u8],
    ctx: &Option<Zval>,
    timeout: Option<std::time::Duration>,
    shown: &str,
    fname: &str,
) -> Result<(Sock, Option<Vec<u8>>, Option<Vec<Vec<u8>>>), ()> {
    #[cfg(not(feature = "ext-openssl"))]
    {
        let _ = (vm, host, ctx, timeout, shown, fname);
        return if matches!(tls, Tls::Plain) {
            Ok((sock, None, None))
        } else {
            Err(())
        };
    }
    #[cfg(feature = "ext-openssl")]
    {
        let Tls::On(version) = tls else {
            return Ok((sock, None, None));
        };
        let Sock::Tcp(stream) = sock else {
            return Ok((sock, None, None));
        };
        let o = tls_options(vm, ctx, false);
        let mut o = o;
        if let Some(v) = version {
            o.crypto_method = Some(v);
            if v == CRYPTO_TLS10 || v == CRYPTO_TLS11 || v == CRYPTO_TLS12 || v == CRYPTO_TLS13 {
                // pin min == max: a named transport accepts that version only
                o.crypto_method = Some(v);
            }
        }
        let name = o.peer_name.clone().unwrap_or_else(|| {
            String::from_utf8_lossy(host)
                .trim_end_matches('.')
                .to_string()
        });
        let fail = |vm: &mut Vm| {
            vm.warn(format!("{fname}(): Failed to enable crypto"));
            vm.warn(format!(
                "{fname}(): Unable to connect to {shown} (Unknown error)"
            ));
        };
        let mut s = match net::tls_handshake(stream, name.as_bytes(), &o, timeout) {
            Ok(s) => s,
            Err((_, _, msg)) => {
                vm.warn(format!("{fname}(): {msg}"));
                fail(vm);
                return Err(());
            }
        };
        // xp_ssl.c's capture_peer_certs runs inside enable_crypto, before the
        // verification policy, so a failed verification still exposes the cert.
        let cert = o.capture_peer_cert.then(|| s.peer_cert_pem()).flatten();
        let chain = o
            .capture_peer_cert_chain
            .then(|| s.peer_chain_pem())
            .flatten();
        if let Some(pem) = &cert
            && let Some(c) = crate::builtins::openssl::cert_object_in(vm, pem)
            && let Some(ctx) = ctx
        {
            crate::builtins::context::set_option_in(vm, ctx, b"ssl", b"peer_certificate", &c);
        }
        if !connect_verification_policy(vm, &o, &mut s, &name) {
            fail(vm);
            return Err(());
        }
        Ok((Sock::Tls(Box::new(s)), cert, chain))
    }
}

/// The client-side half of `php_openssl_apply_peer_verification_policy`
/// (xp_ssl.c:569): the chain was already checked by OpenSSL (unless
/// verify_peer is off), then the fingerprint and the host name.
#[cfg(feature = "ext-openssl")]
fn connect_verification_policy(
    vm: &mut Vm,
    o: &net::TlsOptions,
    s: &mut net::TlsStream,
    peer_name: &str,
) -> bool {
    let fname = "stream_socket_client";
    // must_verify_fingerprint (xp_ssl.c:622): a name or [name => hash] map,
    // where a bare entry means sha1.
    if let Some(fp) = &o.peer_fingerprint {
        let items: Vec<(String, Zval)> = match fp.deref() {
            Zval::Str(_) => vec![("sha1".to_string(), fp.clone())],
            Zval::Arr(a) => a
                .iter()
                .map(|(k, v)| {
                    let name = match &*k {
                        crate::array::Key::Str(s) => {
                            String::from_utf8_lossy(s.as_bytes()).into_owned()
                        }
                        crate::array::Key::Int(_) => "sha1".to_string(),
                    };
                    (name, v.clone())
                })
                .collect(),
            _ => {
                vm.warn(format!(
                    "{fname}(): Expected peer fingerprint must be a string or an array"
                ));
                return false;
            }
        };
        let cert = match s.ssl().peer_certificate() {
            Some(c) => c,
            None => {
                vm.warn(format!("{fname}(): Could not get peer certificate"));
                return false;
            }
        };
        let matched = items.iter().any(|(name, v)| {
            let Zval::Str(want) = v.deref() else {
                return false;
            };
            let want = want.to_vec();
            let Some(md) = openssl::hash::MessageDigest::from_name(name) else {
                return false;
            };
            let Ok(digest) = cert.digest(md) else {
                return false;
            };
            digest
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
                .as_bytes()
                .eq_ignore_ascii_case(&want)
        });
        if !matched {
            vm.warn(format!("{fname}(): peer_fingerprint match failure"));
            return false;
        }
    }
    if o.verify_peer_name {
        match san_check(s.ssl(), peer_name) {
            SanResult::Match => {}
            SanResult::ServiceIdMismatch => {
                vm.warn(format!(
                    "{fname}(): Peer certificate subjectAltName did not match expected name `{peer_name}'"
                ));
                return false;
            }
            SanResult::NoSan => match common_name(s.ssl()) {
                Some(cn) if wildcard_match(peer_name, &cn) => {}
                Some(cn) => {
                    vm.warn(format!(
                        "{fname}(): Peer certificate CN=`{cn}' did not match expected CN=`{peer_name}'"
                    ));
                    return false;
                }
                None => {
                    vm.warn(format!("{fname}(): Unable to locate peer certificate CN"));
                    return false;
                }
            },
        }
    }
    true
}

#[cfg(feature = "ext-openssl")]
enum SanResult {
    Match,
    ServiceIdMismatch,
    NoSan,
}

/// `php_openssl_matches_san_list` (xp_ssl.c:446): DNS names and IPv4
/// addresses are compared; a URI or otherName entry marks a service identity,
/// which makes the CN fallback invalid.
#[cfg(feature = "ext-openssl")]
fn san_check(ssl: &openssl::ssl::SslRef, name: &str) -> SanResult {
    let Some(cert) = ssl.peer_certificate() else {
        return SanResult::NoSan;
    };
    let names = match cert.subject_alt_names() {
        Some(n) => n,
        None => {
            return SanResult::NoSan;
        }
    };
    let mut has_service_id = false;
    let mut dns: Vec<String> = Vec::new();
    for n in names.iter() {
        if let Some(d) = n.dnsname() {
            has_service_id = true;
            dns.push(d.to_string());
        } else if let Some(ip) = n.ipaddress() {
            if ip.len() == 4 {
                let s = format!("{}.{}.{}.{}", ip[0], ip[1], ip[2], ip[3]);
                if s.eq_ignore_ascii_case(name) {
                    return SanResult::Match;
                }
            }
        } else {
            // GEN_URI / GEN_OTHERNAME (SRV-ID): a service identity
            has_service_id = true;
        }
    }
    for d in &dns {
        let d = d.strip_suffix('.').unwrap_or(d);
        if wildcard_match(name, d) {
            return SanResult::Match;
        }
    }
    if has_service_id {
        SanResult::ServiceIdMismatch
    } else {
        SanResult::NoSan
    }
}

#[cfg(feature = "ext-openssl")]
fn common_name(ssl: &openssl::ssl::SslRef) -> Option<String> {
    let cert = ssl.peer_certificate()?;
    let mut out = String::new();
    for entry in cert.subject_name().entries() {
        if entry.object().nid() == openssl::nid::Nid::COMMONNAME {
            out = String::from_utf8(entry.data().as_slice().to_vec()).ok()?;
        }
    }
    (!out.is_empty()).then_some(out)
}

/// `php_openssl_matches_wildcard_name` (xp_ssl.c:406).
#[cfg(feature = "ext-openssl")]
fn wildcard_match(subject: &str, pattern: &str) -> bool {
    let (subject, pattern) = (subject.to_ascii_lowercase(), pattern.to_ascii_lowercase());
    if !subject.contains('*') && !pattern.contains('*') {
        return subject == pattern;
    }
    let subject = subject.strip_suffix('.').unwrap_or(&subject);
    let (subject, pattern) = (subject.to_string(), pattern);
    if pattern.starts_with('*') {
        let prefix_len = pattern.find('.').map(|i| i + 1).unwrap_or(pattern.len());
        if prefix_len == 0 || pattern.len() - 1 < prefix_len {
            return false;
        }
        let suffix = &pattern[1..];
        if subject.len() < suffix.len() {
            return false;
        }
        return subject.ends_with(suffix)
            && !subject[prefix_len..subject.len() - suffix.len()].contains('.');
    }
    false
}

/// `ssl://`'s server handshake (xp_ssl.c's ACCEPT): the warnings are
/// "Failed to enable crypto" and then ACCEPT's "Cannot enable crypto".
fn tls_accept(
    vm: &mut Vm,
    sock: Sock,
    tls: &Tls,
    ctx: &Option<Zval>,
    timeout: Option<std::time::Duration>,
) -> Result<(Sock, Option<Vec<u8>>, Option<Vec<Vec<u8>>>), ()> {
    #[cfg(not(feature = "ext-openssl"))]
    {
        let _ = (vm, ctx, timeout);
        return if matches!(tls, Tls::Plain) {
            Ok((sock, None, None))
        } else {
            Err(())
        };
    }
    #[cfg(feature = "ext-openssl")]
    {
        let Tls::On(tls_version) = tls else {
            return Ok((sock, None, None));
        };
        let Sock::Tcp(stream) = sock else {
            return Ok((sock, None, None));
        };
        let o = tls_options(vm, ctx, true);
        let mut o = o;
        // php_openssl_set_local_cert checks the context paths before any TLS work
        for (name, value) in [
            ("local_cert", o.local_cert.clone()),
            ("local_pk", o.local_pk.clone()),
        ] {
            let Some(path) = value else { continue };
            if path.contains('\0') {
                // the C prints the path up to its first NUL
                let cut = path.find('\0').unwrap_or(path.len());
                let shown = &path[..cut];
                vm.warn(format!(
                "stream_socket_accept(): Path for {name} in ssl stream context option must not contain any null bytes"
            ));
                let what = if name == "local_pk" {
                    "private key"
                } else {
                    "certificate"
                };
                vm.warn(format!(
                    "stream_socket_accept(): Unable to get real path of {what} file `{shown}'"
                ));
                vm.warn("stream_socket_accept(): Failed to enable crypto");
                vm.warn("stream_socket_accept(): Accept failed: Cannot enable crypto");
                return Err(());
            }
        }
        if let Some(v) = tls_version {
            o.crypto_method = Some(*v);
        }
        match net::tls_accept(stream, &o, timeout) {
            Ok(s) => {
                let cert = o.capture_peer_cert.then(|| s.peer_cert_pem()).flatten();
                let chain = o
                    .capture_peer_cert_chain
                    .then(|| s.peer_chain_pem())
                    .flatten();
                Ok((Sock::Tls(Box::new(s)), cert, chain))
            }
            Err((_, _, msg)) => {
                vm.warn(format!("stream_socket_accept(): {msg}"));
                vm.warn("stream_socket_accept(): Failed to enable crypto");
                vm.warn("stream_socket_accept(): Accept failed: Cannot enable crypto");
                Err(())
            }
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

fn stream_socket_client(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let addr = vm.zval_to_bytes_silent(&arg(args, 0));
    if vm.sandbox.is_some() {
        let host = crate::sandbox::extract_url_host(&addr);
        if !crate::sandbox::check_net(vm, &host) {
            return Zval::Bool(false);
        }
    }
    let timeout = timeout_or_default(vm, args, 3);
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
    let (fam, tls, rest) = match split_tls(vm, &addr) {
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
    let pid = (flags & XPORT_PERSISTENT != 0)
        .then(|| format!("stream_socket_client__{}", persistent_key(&addr)));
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
            Ok((sock, cert, chain)) => {
                let r = make_stream_captured(
                    vm,
                    sock,
                    &addr,
                    fam.label(),
                    ctx,
                    pid.is_some(),
                    cert,
                    chain,
                );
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
            // transports.c allocates the stream before connecting, so a failed
            // connect still spends its resource id: php_stream_xport_create's
            // failure path closes the stream, and zend_list never reuses an
            // index (zend_list.c:36).
            crate::resource::burn_resource_id(vm);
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

fn stream_socket_server(vm: &mut Vm, args: &mut CallArgs) -> Zval {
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
    let fail = |vm: &mut Vm, args: &mut CallArgs, code: i32, msg: &str| -> Zval {
        vm.warn(format!(
            "stream_socket_server(): Unable to connect to {shown} ({})",
            err_or_unknown(msg)
        ));
        set_ref(args, 1, Zval::Long(code as i64));
        set_ref(args, 2, Zval::Str(ZStr::from(msg)));
        Zval::Bool(false)
    };
    let (fam, tls, rest) = match split_tls(vm, &addr) {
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
            if let Tls::On(version) = tls {
                mark_tls(&r);
                if let Zval::Resource(res) = &r
                    && let ResourceKind::Stream(st) = &mut *res.kind.borrow_mut()
                    && let StreamData::Net(n) = &mut st.data
                {
                    n.tls_version = version;
                }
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
fn stream_socket_accept(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let v = arg(args, 0);
    let timeout = timeout_or_default(vm, args, 1);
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
    let tls = if n.tls {
        Tls::On(n.tls_version)
    } else {
        Tls::Plain
    };
    match net::accept(&n.sock, timeout_arg(timeout)) {
        Ok((client, peer)) => {
            drop(s);
            let label = client.label();
            let peer = peer.map(|a| net::sockaddr_text(&a));
            let (client, cert, chain) =
                match tls_accept(vm, client, &tls, &ctx, timeout_arg(timeout)) {
                    Ok(c) => c,
                    Err(()) => return Zval::Bool(false),
                };
            // xp_socket.c:867 applies tcp_nodelay to the accepted socket too
            if nodelay(&ctx) {
                net::set_nodelay(&client);
            }
            let r = make_stream_captured(vm, client, b"", label, ctx, false, cert, chain);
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
fn stream_socket_get_name(vm: &mut Vm, args: &mut CallArgs) -> Zval {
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
fn stream_socket_sendto(vm: &mut Vm, args: &mut CallArgs) -> Zval {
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
fn stream_socket_recvfrom(vm: &mut Vm, args: &mut CallArgs) -> Zval {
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
fn stream_socket_shutdown(vm: &mut Vm, args: &mut CallArgs) -> Zval {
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
fn stream_socket_pair(vm: &mut Vm, args: &mut CallArgs) -> Zval {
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

/// `php_stream_escape_persistent_key` (streams.c:141): NUL and backslash are
/// escaped, so hosts that differ only after a NUL get distinct persistent keys.
fn persistent_key(b: &[u8]) -> String {
    let mut out = Vec::with_capacity(b.len() * 2);
    for &c in b {
        match c {
            0 => out.extend_from_slice(b"\\0"),
            b'\\' => out.extend_from_slice(b"\\\\"),
            _ => out.push(c),
        }
    }
    String::from_utf8_lossy(&out).into_owned()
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
fn fsockopen_impl(vm: &mut Vm, args: &mut CallArgs, persistent: bool) -> Zval {
    let host = vm.zval_to_bytes_silent(&arg(args, 0));
    if vm.sandbox.is_some() {
        let extracted = crate::sandbox::extract_url_host(&host);
        if !crate::sandbox::check_net(vm, &extracted) {
            return Zval::Bool(false);
        }
    }
    let port = if has_arg(args, 1) {
        crate::vm::ops::to_long(&arg(args, 1))
    } else {
        -1
    };
    let timeout = timeout_or_default(vm, args, 4);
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
    let pid = persistent.then(|| format!("pfsockopen__{}:{port}", persistent_key(&host)));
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
    let (fam, tls, rest) = match split_tls(vm, &name) {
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
                Ok((sock, cert, chain)) => {
                    set_ref(args, 2, Zval::Long(0));
                    set_ref(args, 3, Zval::Str(ZStr::from("")));
                    let r = make_stream_captured(
                        vm,
                        sock,
                        &name,
                        fam.label(),
                        ctx,
                        pid.is_some(),
                        cert,
                        chain,
                    );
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
            // fsock.c's php_stream_xport_create allocates the stream first, so
            // a failed connect spends its resource id (zend_list.c:36)
            crate::resource::burn_resource_id(vm);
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

fn fsockopen(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    fsockopen_impl(vm, args, false)
}

fn pfsockopen(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    fsockopen_impl(vm, args, true)
}

/// `stream_set_blocking` (streamsfuncs.c): only the socket ops implement
/// PHP_STREAM_OPTION_BLOCKING, so any other stream answers false.
fn stream_set_blocking(vm: &mut Vm, args: &mut CallArgs) -> Zval {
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
    #[cfg(feature = "ext-pgsql")]
    if let StreamData::PgsqlLink(l) = &mut s.data {
        // php_pgsql_fd_set_option: libpq's non-blocking flag
        return Zval::Bool(l.set_blocking(block));
    }
    if let StreamData::Net(n) = &mut s.data {
        n.blocked = block;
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
fn stream_set_timeout(vm: &mut Vm, args: &mut CallArgs) -> Zval {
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
fn stream_get_transports(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let mut a = crate::array::ZArray::new();
    for t in [
        "tcp", "udp", "unix", "udg", "ssl", "tls", "tlsv1.0", "tlsv1.1", "tlsv1.2", "tlsv1.3",
    ] {
        if matches!(t, "tcp" | "udp" | "unix" | "udg")
            || vm.extension_registry().builtin_enabled(b"openssl")
        {
            a.push(Zval::Str(ZStr::from(t)));
        }
    }
    Zval::arr(a)
}

/// `stream_socket_enable_crypto` (ext/standard/streamsfuncs.c:1497): run the
/// TLS handshake on an already-connected `tcp://` stream (the transport was
/// created without `enable_on_connect`).
fn stream_socket_enable_crypto(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let v = args.first().map(|a| a.deref()).unwrap_or(Zval::Null);
    let enable = crate::vm::ops::truthy(&arg(args, 1));
    let kind_arg = args.get(2).map(|v| v.deref());
    // A by-value parameter keeps its reference: use it so a stream closed by
    // the caller's error handler is seen as closed here too.
    let Some(s) = stream_of(vm, &v) else {
        return Zval::Bool(false);
    };
    if !vm.extension_registry().builtin_enabled(b"openssl") {
        drop(s);
        vm.warn("stream_socket_enable_crypto(): SSL is not supported on this stream");
        return Zval::Bool(false);
    }
    #[cfg(not(feature = "ext-openssl"))]
    {
        let _ = (enable, kind_arg, s);
        return Zval::Bool(false);
    }
    #[cfg(feature = "ext-openssl")]
    {
        let mut s = s;
        let StreamData::Net(_) = &s.data else {
            vm.warn("stream_socket_enable_crypto(): SSL is not supported on this stream");
            return Zval::Bool(false);
        };
        let ctx = s.context.clone();
        if !enable {
            // php_openssl_enable_crypto: SSL_shutdown sends close_notify, so the
            // peer's next read sees end-of-file; on a stream that never handshook
            // xp_ssl.c answers 0
            let StreamData::Net(n) = &mut s.data else {
                return Zval::Bool(false);
            };
            return match &mut n.sock {
                Sock::Tls(t) => Zval::Bool(t.shutdown_to_peer()),
                _ => Zval::Long(0),
            };
        }
        let kind = match &kind_arg {
            Some(Zval::Long(l)) => Some(*l),
            _ => ctx.as_ref().and_then(|c| {
                crate::builtins::context::get_option(vm, c, "ssl", "crypto_method")
                    .map(|v| crate::vm::ops::to_long(&v))
            }),
        };
        let Some(kind) = kind else {
            vm.arg_value_error(3, "must be specified when enabling encryption");
            return Zval::Bool(false);
        };
        let client = kind & CRYPTO_IS_CLIENT != 0;
        let mut o = tls_options(vm, &ctx, !client);
        o.crypto_method = Some(kind & !CRYPTO_IS_CLIENT);
        // xp_ssl.c reads the options from the stream context, so an accepted
        // connection inherits nothing on its own: the caller's context (created
        // before the accept in the tests) is the default one.
        if !client && o.local_cert.is_none() {
            let d = crate::builtins::context::default_context(vm);
            let d = if matches!(d, Zval::Resource(ref r) if r.is_closed()) {
                None
            } else {
                Some(d)
            };
            if let Some(d) = d {
                let mut from_default = tls_options(vm, &Some(d), true);
                from_default.crypto_method = o.crypto_method;
                o = from_default;
            }
        }
        if o.peer_name.is_none()
            && let StreamData::Net(n) = &s.data
            && let Some(peer) = net::peer_name(&n.sock)
            && let Ok((host, _)) = net::parse_host_port(&peer, false)
        {
            o.peer_name = Some(String::from_utf8_lossy(&host).into_owned());
        }
        // A blocked stream keeps blocking through the handshake, bounded by the
        // stream's own timeout; a non-blocking one must not wait at all.
        let (blocked, stream_timeout) = {
            let StreamData::Net(n) = &s.data else {
                return Zval::Bool(false);
            };
            (n.blocked, n.timeout)
        };
        let timeout = if blocked {
            stream_timeout.or(Some(std::time::Duration::from_secs(
                net::DEFAULT_SOCKET_TIMEOUT as u64,
            )))
        } else {
            // A non-blocking stream only starts the handshake once there is data
            // to read.  shortcut: the handshake then runs to completion, where
            // xp_ssl.c resumes it across calls; upgrade by keeping the session.
            let fd = match &s.data {
                StreamData::Net(n) => n.raw_fd(),
                _ => return Zval::Bool(false),
            };
            // A non-blocking stream only starts the handshake once the peer's
            // hello is readable; otherwise the call reports "not yet" (0).
            // shortcut: the handshake then runs to completion, where xp_ssl.c
            // resumes it across calls; upgrade by keeping the session.
            if !net::poll_ready(fd, false, Some(std::time::Duration::ZERO)).unwrap_or(false) {
                return Zval::Long(0);
            }
            Some(std::time::Duration::from_secs(5))
        };
        // move the socket out of the stream, run the handshake, put it back
        let old = std::mem::replace(&mut s.data, StreamData::None);
        drop(s);
        let StreamData::Net(mut old_ns) = old else {
            return Zval::Bool(false);
        };
        let sock = std::mem::replace(&mut old_ns.sock, Sock::None);
        // Dup the descriptor first: a handshake that cannot finish hands a plain
        // socket back so the caller can retry or select on it, and the failed
        // handshake owns (and closes) the original descriptor.
        let backup = {
            use std::os::unix::io::{AsRawFd, FromRawFd};
            let fd = match &sock {
                Sock::Tcp(s) => s.as_raw_fd(),
                _ => return Zval::Bool(false),
            };
            let dup = unsafe { libc::dup(fd) };
            if dup < 0 {
                None
            } else {
                Some(unsafe { std::net::TcpStream::from_raw_fd(dup) })
            }
        };
        // A warning can run a user error handler that closes the stream; putting
        // the socket back must then stay quiet (and leave the closed stream alone).
        // A warning can run a user error handler that closes the stream; putting
        // the socket back must then leave it alone.  This is checked when restore
        // runs, i.e. after any warning the handshake path emitted.
        let is_closed = || matches!(&v, Zval::Resource(r) if r.is_closed());
        let restore = |vm: &mut Vm, backup: Option<std::net::TcpStream>| {
            if is_closed() {
                return;
            }
            if let Some(std_stream) = backup
                && let Some(mut ms) = stream_of(vm, &v)
            {
                let _guard = net::runtime().enter();
                if let Ok(tcp) = tokio::net::TcpStream::from_std(std_stream) {
                    ms.data = StreamData::Net(NetSocket::new(Sock::Tcp(tcp)));
                }
            }
        };
        let result = match sock {
            Sock::Tcp(stream) if client => {
                let name = o.peer_name.clone().unwrap_or_default();
                let prev_blocked = blocked;
                let outcome = match net::tls_handshake(stream, name.as_bytes(), &o, timeout) {
                    Ok(tls) => Ok(tls),
                    Err((code, _, msg)) => {
                        if code == libc::ETIMEDOUT {
                            vm.warn("stream_socket_enable_crypto(): SSL: Handshake timed out");
                            restore(vm, backup);
                            return Zval::Bool(false);
                        }
                        if !prev_blocked {
                            // a non-blocking stream reports "not yet" as 0
                            restore(vm, backup);
                            return Zval::Long(0);
                        }
                        vm.warn(format!("stream_socket_enable_crypto(): {msg}"));
                        Err(())
                    }
                };
                match outcome {
                    Ok(mut tls) => {
                        let cert = o.capture_peer_cert.then(|| tls.peer_cert_pem()).flatten();
                        let chain = o
                            .capture_peer_cert_chain
                            .then(|| tls.peer_chain_pem())
                            .flatten();
                        if let Some(pem) = &cert
                            && let Some(c) = crate::builtins::openssl::cert_object_in(vm, pem)
                            && let Some(ctx) = &ctx
                        {
                            crate::builtins::context::set_option_in(
                                vm,
                                ctx,
                                b"ssl",
                                b"peer_certificate",
                                &c,
                            );
                        }
                        if !connect_verification_policy(vm, &o, &mut tls, &name) {
                            None
                        } else {
                            Some((Sock::Tls(Box::new(tls)), cert, chain))
                        }
                    }
                    Err(()) => None,
                }
            }
            Sock::Tcp(stream) => match net::tls_accept(stream, &o, timeout) {
                Ok(tls) => {
                    let cert = o.capture_peer_cert.then(|| tls.peer_cert_pem()).flatten();
                    let chain = o
                        .capture_peer_cert_chain
                        .then(|| tls.peer_chain_pem())
                        .flatten();
                    Some((Sock::Tls(Box::new(tls)), cert, chain))
                }
                Err(_) => None,
            },
            other => {
                // not a TCP socket: restore and refuse
                let Some(mut ms) = stream_of(vm, &v) else {
                    return Zval::Bool(false);
                };
                ms.data = StreamData::Net(NetSocket::new(other));
                vm.warn("stream_socket_enable_crypto(): SSL is not supported on this stream");
                return Zval::Bool(false);
            }
        };
        match result {
            Some((sock, cert, chain)) => {
                let Some(mut ms) = stream_of(vm, &v) else {
                    return Zval::Bool(false);
                };
                let mut net_sock = NetSocket::new(sock);
                net_sock.peer_cert = cert;
                net_sock.peer_chain = chain;
                net_sock.tls_stream = true;
                ms.data = StreamData::Net(net_sock);
                Zval::Bool(true)
            }
            None => {
                restore(vm, backup);
                Zval::Bool(false)
            }
        }
    }
}

pub static FUNCS: &[(&str, BuiltinFn)] = &[
    ("stream_set_blocking", stream_set_blocking),
    ("socket_set_blocking", stream_set_blocking),
    ("stream_set_timeout", stream_set_timeout),
    ("stream_get_transports", stream_get_transports),
    ("stream_socket_enable_crypto", stream_socket_enable_crypto),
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
];
