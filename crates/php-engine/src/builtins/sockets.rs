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
pub(super) enum Tls {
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
pub(super) fn make_stream(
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
    let z = make_resource(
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
            temporary_path: None,
        }),
    );
    if let Zval::Resource(r) = &z
        && let ResourceKind::Stream(s) = &mut *r.kind.borrow_mut()
        && let StreamData::Net(n) = &mut s.data
    {
        n.owner_id = r.id;
    }
    z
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

/// Assign a by-ref argument, ignoring a non-reference (TRY_ASSIGN_REF).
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
pub(crate) fn tls_options(vm: &mut Vm, ctx: &Option<Zval>, server: bool) -> net::TlsOptions {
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
    o.dh_param = s("dh_param");
    o.ciphers = s("ciphers");
    o.security_level = crate::builtins::context::get_option(vm, c, "ssl", "security_level")
        .map(|v| crate::vm::ops::to_long(&v));
    if let Some(level) = o.security_level
        && !(0..=5).contains(&level)
    {
        let fname = o.fname;
        vm.warn(format!("{fname}(): Security level must be between 0 and 5"));
    }
    let opt = |n: &str| crate::builtins::context::get_option(vm, c, "ssl", n);
    o.crypto_method = opt("crypto_method").map(|v| crate::vm::ops::to_long(&v));
    o.min_proto_version = opt("min_proto_version")
        .map(|v| crate::vm::ops::to_long(&v))
        .unwrap_or(0);
    o.max_proto_version = opt("max_proto_version")
        .map(|v| crate::vm::ops::to_long(&v))
        .unwrap_or(0);
    o.allow_self_signed = opt("allow_self_signed").is_some_and(|v| crate::vm::ops::truthy(&v));
    o.verify_depth = opt("verify_depth").map(|v| crate::vm::ops::to_long(&v));
    o.disable_compression =
        crate::builtins::context::get_bool(vm, c, "ssl", "disable_compression", true);
    o.no_ticket = opt("no_ticket").is_some_and(|v| crate::vm::ops::truthy(&v));
    // xp_ssl.c php_openssl_init_server_reneg_limit: only a server consults
    // these. Absent options keep OPENSSL_DEFAULT_RENEG_LIMIT/WINDOW.
    if server {
        if let Some(v) = opt("reneg_limit") {
            o.reneg_limit = crate::vm::ops::to_long(&v);
        }
        if let Some(v) = opt("reneg_window") {
            o.reneg_window = crate::vm::ops::to_long(&v);
        }
    }
    o.capture_peer_cert = opt("capture_peer_cert").is_some_and(|v| crate::vm::ops::truthy(&v));
    o.capture_peer_cert_chain =
        opt("capture_peer_cert_chain").is_some_and(|v| crate::vm::ops::truthy(&v));
    o
}

#[cfg(feature = "ext-openssl")]
fn tls_peer_fingerprint(vm: &Vm, ctx: &Option<Zval>) -> Option<Zval> {
    super::context::get_option(vm, ctx.as_ref()?, "ssl", "peer_fingerprint")
}

/// `php_openssl_capture_peer_certs`: the captured peer certificate (and
/// chain) is written to the stream's context as cert objects.
#[cfg(feature = "ext-openssl")]
fn capture_into_context(
    vm: &mut Vm,
    ctx: &Option<Zval>,
    cert: &Option<Vec<u8>>,
    chain: &Option<Vec<Vec<u8>>>,
) {
    let Some(ctx) = ctx else { return };
    if let Some(pem) = cert
        && let Some(c) = crate::builtins::openssl::cert_object_in(vm, pem)
    {
        crate::builtins::context::set_option_in(vm, ctx, b"ssl", b"peer_certificate", &c);
    }
    if let Some(pems) = chain {
        let mut arr = crate::array::ZArray::new();
        for pem in pems {
            if let Some(c) = crate::builtins::openssl::cert_object_in(vm, pem) {
                arr.push(c);
            }
        }
        crate::builtins::context::set_option_in(
            vm,
            ctx,
            b"ssl",
            b"peer_certificate_chain",
            &Zval::arr(arr),
        );
    }
}

/// `php_openssl_check_path_ex` for an ssl stream context path (arg_num 0):
/// NUL byte, unexpandable path and open_basedir each warn with the option
/// name; the resolved path comes back on success.
#[cfg(feature = "ext-openssl")]
fn check_ssl_ctx_path(vm: &mut Vm, path: &str, option_title: &str, fname: &str) -> Option<String> {
    let cut = path.find('\0').unwrap_or(path.len());
    if cut != path.len() {
        vm.warn(format!(
            "{fname}(): Path for {option_title} option must not contain any null bytes"
        ));
        return None;
    }
    match crate::builtins::fs::expand_filepath(vm, path.as_bytes(), None) {
        Some(real) if real.len() < libc::PATH_MAX as usize => {
            if crate::builtins::fs::check_open_basedir_ex(vm, &real, true) {
                return None;
            }
            Some(String::from_utf8_lossy(&real).into_owned())
        }
        _ => {
            vm.warn(format!(
                "{fname}(): Path for {option_title} option must be a valid file path"
            ));
            None
        }
    }
}

/// `php_openssl_set_local_cert`'s path checks for local_cert/local_pk: each
/// failure warns and then reports the unresolved path (`Unable to get real
/// path of ... file`), which fails the crypto setup.
#[cfg(feature = "ext-openssl")]
fn resolve_cert_paths(vm: &mut Vm, mut o: net::TlsOptions, fname: &str) -> Option<net::TlsOptions> {
    for (name, value, what) in [
        ("local_cert", o.local_cert.clone(), "certificate"),
        ("local_pk", o.local_pk.clone(), "private key"),
    ] {
        let Some(path) = value else { continue };
        let title = format!("{name} in ssl stream context");
        match check_ssl_ctx_path(vm, &path, &title, fname) {
            Some(resolved) => {
                if name == "local_cert" {
                    o.local_cert = Some(resolved);
                } else {
                    o.local_pk = Some(resolved);
                }
            }
            None => {
                let cut = path.find('\0').unwrap_or(path.len());
                vm.warn(format!(
                    "{fname}(): Unable to get real path of {what} file `{}'",
                    &path[..cut]
                ));
                return None;
            }
        }
    }
    Some(o)
}

/// Collect the PEM blocks of a cafile the way
/// `php_openssl_load_stream_cafile` scans them; the count is the certs that
/// actually parsed.
#[cfg(feature = "ext-openssl")]
fn parse_pem_certs(data: &[u8]) -> (Vec<Vec<u8>>, usize) {
    const BEGIN: &[u8] = b"-----BEGIN CERTIFICATE-----";
    const END: &[u8] = b"-----END CERTIFICATE-----";
    let find = |hay: &[u8], needle: &[u8]| hay.windows(needle.len()).position(|w| w == needle);
    let mut out = Vec::new();
    let mut rest = data;
    while let Some(start) = find(rest, BEGIN) {
        let from = &rest[start..];
        let Some(end) = find(from, END) else {
            break;
        };
        let block = from[..end + END.len()].to_vec();
        rest = &from[end + END.len()..];
        out.push(block);
    }
    let valid = out
        .iter()
        .filter(|b| openssl::x509::X509::from_pem(b).is_ok())
        .count();
    (out, valid)
}

/// The stream-wrapper fallback of `php_openssl_load_stream_cafile`.
#[cfg(feature = "ext-openssl")]
enum CaStream {
    Certs(Vec<Vec<u8>>),
    OpenFailed,
    Remote,
    Empty,
}

/// Open the cafile through the stream layer (silent, like flags = 0), reject
/// URL wrappers after a successful open, and collect the PEM blocks.
#[cfg(feature = "ext-openssl")]
fn ca_stream_load(vm: &mut Vm, path: &str) -> CaStream {
    let o = super::streams::open_wrapper_ex(
        vm,
        path.as_bytes(),
        b"rb",
        true,
        false,
        "stream_socket_client",
        &None,
        false,
        false,
    );
    let Some(o) = o else {
        return CaStream::OpenFailed;
    };
    // `stream->wrapper->is_url`: data/http/https/ftp/ftps are remote, the
    // local wrappers (file/phar/plain) may load
    let remote = super::streams::path_scheme(path.as_bytes()).is_some_and(|scheme| {
        let lower = scheme.to_ascii_lowercase();
        matches!(
            lower.as_slice(),
            b"data" | b"http" | b"https" | b"ftp" | b"ftps"
        ) || super::streams::user_wrapper_entry(vm, scheme).is_some_and(|(_, _, url)| url)
    });
    if remote {
        return CaStream::Remote;
    }
    let mut s = o.into_stream(vm, path.as_bytes(), true, false, "stream_socket_client");
    let Some(bytes) = super::streams::read_stream_bytes(vm, &mut s, None) else {
        return CaStream::OpenFailed;
    };
    let (certs, valid) = parse_pem_certs(&bytes);
    if valid == 0 {
        return CaStream::Empty;
    }
    CaStream::Certs(certs)
}

/// `php_openssl_enable_peer_verification`: resolve cafile/capath (with the
/// openssl.cafile / openssl.capath INI fallbacks) into the options' CA
/// material.  Returning false fails the crypto setup.
#[cfg(feature = "ext-openssl")]
pub(crate) fn resolve_cafile(vm: &mut Vm, o: &mut net::TlsOptions) -> bool {
    if o.cafile.is_none() {
        o.cafile = ini_nonempty(vm, b"openssl.cafile");
    }
    if o.capath.is_none() {
        o.capath = ini_nonempty(vm, b"openssl.capath");
    }
    let Some(cafile) = o.cafile.clone() else {
        // no CA settings: a client falls back to the default verify paths
        // inside the TLS setup; a server verifies against an empty store
        return true;
    };
    let plain = !cafile.contains("://");
    // a server also reads its acceptable-CA list from the cafile, and only
    // from a plain file (SSL_load_client_CA_file)
    if !o.is_client {
        let names_ok = plain
            && std::fs::read(&cafile)
                .map(|b| parse_pem_certs(&b).1 > 0)
                .unwrap_or(false);
        if !names_ok {
            vm.warn("SSL: failed loading CA names from cafile");
            return false;
        }
    }
    if plain && let Some(bytes) = std::fs::read(&cafile).ok() {
        let (certs, valid) = parse_pem_certs(&bytes);
        if valid > 0 {
            o.ca_certs = certs;
            o.ca_path = Some(cafile);
            return true;
        }
    }
    // SSL_CTX_load_verify_locations failed: the stream-wrapper fallback
    match ca_stream_load(vm, &cafile) {
        CaStream::Certs(certs) => {
            o.ca_certs = certs;
            true
        }
        CaStream::OpenFailed => {
            vm.warn(format!("failed loading cafile stream: `{cafile}'"));
            false
        }
        CaStream::Remote => {
            vm.warn("remote cafile streams are disabled for security purposes");
            false
        }
        CaStream::Empty => {
            vm.warn(format!("no valid certs found cafile stream: `{cafile}'"));
            false
        }
    }
}

#[cfg(feature = "ext-openssl")]
fn ini_nonempty(vm: &Vm, name: &[u8]) -> Option<String> {
    let v = vm
        .ini
        .get(name)
        .map(|v| v.to_vec())
        .or_else(|| super::errfuncs::ini_default(name).map(|d| d.as_bytes().to_vec()))?;
    if v.is_empty() {
        return None;
    }
    Some(String::from_utf8_lossy(&v).into_owned())
}

/// `php_openssl_enable_server_sni`: validate the `SNI_server_certs` option
/// into (host, cert, key) triples.  Every warning is the reference's; a
/// validation failure fails the crypto setup.
#[cfg(feature = "ext-openssl")]
fn resolve_sni_certs(vm: &mut Vm, ctx: &Option<Zval>, o: &mut net::TlsOptions) -> bool {
    let Some(c) = ctx else { return true };
    let Some(val) = super::context::get_option(vm, c, "ssl", "SNI_server_certs") else {
        return true;
    };
    let fname = "stream_socket_accept";
    let val = val.deref();
    let Zval::Arr(a) = &val else {
        vm.warn(format!(
            "{fname}(): SNI_server_certs requires an array mapping host names to cert paths"
        ));
        return false;
    };
    if a.is_empty() {
        vm.warn(format!(
            "{fname}(): SNI_server_certs host cert array must not be empty"
        ));
        return false;
    }
    for (k, v) in a.iter() {
        let crate::array::Key::Str(host) = &*k else {
            vm.warn(format!(
                "{fname}(): SNI_server_certs array requires string host name keys"
            ));
            return false;
        };
        let host = String::from_utf8_lossy(host.as_bytes()).into_owned();
        let v = v.deref();
        match &v {
            Zval::Arr(pair) => {
                let Some(local_cert) = pair.get_str(b"local_cert") else {
                    vm.warn(format!("{fname}(): local_cert not present in the array"));
                    return false;
                };
                let cert_str = vm.zval_to_bytes_silent(&local_cert);
                let title = "SNI_server_certs local_cert in ssl stream context";
                let Some(cert_path) =
                    check_ssl_ctx_path(vm, &String::from_utf8_lossy(&cert_str), title, fname)
                else {
                    vm.warn(format!(
                        "{fname}(): Failed setting local cert chain file `{}'; could not open file",
                        String::from_utf8_lossy(&cert_str)
                    ));
                    return false;
                };
                let Some(local_pk) = pair.get_str(b"local_pk") else {
                    vm.warn(format!("{fname}(): local_pk not present in the array"));
                    return false;
                };
                let pk_str = vm.zval_to_bytes_silent(&local_pk);
                let title = "SNI_server_certs local_pk in ssl stream context";
                let Some(pk_path) =
                    check_ssl_ctx_path(vm, &String::from_utf8_lossy(&pk_str), title, fname)
                else {
                    vm.warn(format!(
                        "{fname}(): Failed setting local private key file `{}';  could not open file",
                        String::from_utf8_lossy(&pk_str)
                    ));
                    return false;
                };
                o.sni_server_certs.push((host, cert_path, pk_path));
            }
            Zval::Str(s) => {
                let path = String::from_utf8_lossy(s.as_bytes()).into_owned();
                let title = "SNI_server_certs in ssl stream context";
                let Some(resolved) = check_ssl_ctx_path(vm, &path, title, fname) else {
                    vm.warn(format!(
                        "{fname}(): Failed setting local cert chain file `{path}'; file not found"
                    ));
                    return false;
                };
                o.sni_server_certs.push((host, resolved.clone(), resolved));
            }
            _ => {
                vm.warn(format!(
                    "{fname}(): SNI_server_certs options values must be of type array|string"
                ));
                return false;
            }
        }
    }
    true
}

type ConnectedSocket = (Sock, Option<Vec<u8>>, Option<Vec<Vec<u8>>>);

/// `ssl://` handshakes as part of CONNECT (xp_ssl.c `enable_on_connect`); the
/// warnings match `php_openssl_enable_crypto`'s caller (xp_ssl.c:1640).
#[allow(
    clippy::too_many_arguments,
    reason = "Keep the socket, endpoint and TLS verification parameters explicit"
)]
pub(super) fn tls_connect(
    vm: &mut Vm,
    sock: Sock,
    tls: Tls,
    host: &[u8],
    ctx: &Option<Zval>,
    timeout: Option<std::time::Duration>,
    shown: &str,
    fname: &str,
) -> Result<ConnectedSocket, ()> {
    #[cfg(not(feature = "ext-openssl"))]
    {
        let _ = (vm, host, ctx, timeout, shown, fname);
        if matches!(tls, Tls::Plain) {
            Ok((sock, None, None))
        } else {
            Err(())
        }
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
        let fingerprint = tls_peer_fingerprint(vm, ctx);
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
        // setup_crypto's verification and local_cert steps run before the
        // handshake; their failures land in the same connect failure
        if !resolve_cafile(vm, &mut o) {
            fail(vm);
            return Err(());
        }
        let Some(resolved) = resolve_cert_paths(vm, o, fname) else {
            fail(vm);
            return Err(());
        };
        let o = resolved;
        let mut s = match net::tls_handshake(stream, name.as_bytes(), &o, timeout) {
            Ok(s) => s,
            Err((_, _, msg)) => {
                if !msg.is_empty() {
                    vm.warn(format!("{fname}(): {msg}"));
                }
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
        capture_into_context(vm, ctx, &cert, &chain);
        if !connect_verification_policy(vm, &o, &mut s, &name, fingerprint.as_ref()) {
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
    fingerprint: Option<&Zval>,
) -> bool {
    let fname = "stream_socket_client";
    // php_openssl_x509_fingerprint_match (xp_ssl.c:369): a bare string picks
    // its digest by length (md5/sha1); an array is [algo => hash] and every
    // entry must match.
    if let Some(fp) = fingerprint {
        let items: Vec<(String, Zval)> = match fp.deref() {
            Zval::Str(s) => {
                let method = match s.as_bytes().len() {
                    32 => "md5",
                    40 => "sha1",
                    _ => "",
                };
                vec![(method.to_string(), fp.clone())]
            }
            Zval::Arr(a) => {
                let mut items = Vec::new();
                let mut valid = a.iter().count() > 0;
                for (k, v) in a.iter() {
                    let dv = v.deref();
                    match (&*k, &dv) {
                        (crate::array::Key::Str(name), Zval::Str(_)) => items.push((
                            String::from_utf8_lossy(name.as_bytes()).into_owned(),
                            v.clone(),
                        )),
                        _ => {
                            valid = false;
                            break;
                        }
                    }
                }
                if !valid {
                    // xp_ssl.c: the matcher warns about the shape, then the
                    // caller (php_openssl_apply_peer_verification_policy)
                    // reports the failed match on top.
                    vm.warn(format!(
                        "{fname}(): Invalid peer_fingerprint array; [algo => fingerprint] form required"
                    ));
                    vm.warn(format!("{fname}(): peer_fingerprint match failure"));
                    return false;
                }
                items
            }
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
        let matched = !items.is_empty()
            && items.iter().all(|(name, v)| {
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
    // HAVE_IPV6_SAN: the subject is expanded once when it is an IPv6 address
    let subject_v6 = expand_ipv6(name);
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
            } else if ip.len() == 16
                && let Some(subject) = &subject_v6
            {
                let mut s = String::with_capacity(39);
                for (i, b) in ip.iter().enumerate() {
                    if i > 0 && i % 2 == 0 {
                        s.push(':');
                    }
                    s.push_str(&format!("{b:02x}"));
                }
                if s.eq_ignore_ascii_case(subject) {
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

/// `EXPAND_IPV6_ADDRESS` of the subject when it is one (xp_ssl.c's
/// HAVE_IPV6_SAN path): the full 8x4-hex lowercase form, else None.
#[cfg(feature = "ext-openssl")]
fn expand_ipv6(name: &str) -> Option<String> {
    let addr: std::net::Ipv6Addr = name.parse().ok()?;
    let b = addr.octets();
    let mut s = String::with_capacity(39);
    for (i, byte) in b.iter().enumerate() {
        if i > 0 && i % 2 == 0 {
            s.push(':');
        }
        s.push_str(&format!("{byte:02x}"));
    }
    Some(s)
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
    if let Some(suffix) = pattern.strip_prefix('*') {
        let prefix_len = pattern.find('.').map(|i| i + 1).unwrap_or(pattern.len());
        if prefix_len == 0 || pattern.len() - 1 < prefix_len {
            return false;
        }
        if subject.len() < suffix.len() {
            return false;
        }
        return subject.ends_with(suffix)
            && !subject[prefix_len..subject.len() - suffix.len()].contains('.');
    }
    false
}

/// The context's `reneg_limit_callback`, consumed by the next server handshake.
#[cfg(feature = "ext-openssl")]
fn prepare_reneg_callback(vm: &Vm, ctx: &Option<Zval>) {
    let callback = ctx
        .as_ref()
        .and_then(|c| crate::builtins::context::get_option(vm, c, "ssl", "reneg_limit_callback"));
    crate::builtins::openssl_reneg::prepare(callback);
}

/// `ssl://`'s server handshake (xp_ssl.c's ACCEPT): the warnings are
/// "Failed to enable crypto" and then ACCEPT's "Cannot enable crypto".
fn tls_accept(
    vm: &mut Vm,
    sock: Sock,
    tls: &Tls,
    ctx: &Option<Zval>,
    timeout: Option<std::time::Duration>,
) -> Result<ConnectedSocket, ()> {
    #[cfg(not(feature = "ext-openssl"))]
    {
        let _ = (vm, ctx, timeout);
        if matches!(tls, Tls::Plain) {
            Ok((sock, None, None))
        } else {
            Err(())
        }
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
        if let Some(v) = tls_version {
            o.crypto_method = Some(*v);
        }
        // setup_crypto's verify, local_cert and SNI steps run before the
        // handshake; their failures land in the same accept failure
        let tail = |vm: &mut Vm| {
            vm.warn("stream_socket_accept(): Failed to enable crypto");
            vm.warn("stream_socket_accept(): Accept failed: Cannot enable crypto");
        };
        if !resolve_cafile(vm, &mut o) {
            tail(vm);
            return Err(());
        }
        let Some(resolved) = resolve_cert_paths(vm, o, "stream_socket_accept") else {
            tail(vm);
            return Err(());
        };
        let mut o = resolved;
        if !resolve_sni_certs(vm, ctx, &mut o) {
            tail(vm);
            return Err(());
        }
        prepare_reneg_callback(vm, ctx);
        match net::tls_accept(stream, &o, timeout) {
            Ok(s) => {
                let cert = o.capture_peer_cert.then(|| s.peer_cert_pem()).flatten();
                let chain = o
                    .capture_peer_cert_chain
                    .then(|| s.peer_chain_pem())
                    .flatten();
                // xp_ssl.c's capture_peer_certs writes the context options on
                // the accepted stream's (shared) context
                capture_into_context(vm, ctx, &cert, &chain);
                Ok((Sock::Tls(Box::new(s)), cert, chain))
            }
            Err((_, _, msg)) => {
                if !msg.is_empty() {
                    vm.warn(format!("stream_socket_accept(): {msg}"));
                }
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
                // sslsock->connect_timeout: the handshake deadline for a later
                // stream_socket_enable_crypto on this stream
                if let Zval::Resource(res) = &r
                    && let ResourceKind::Stream(s) = &mut *res.kind.borrow_mut()
                    && let StreamData::Net(n) = &mut s.data
                {
                    n.connect_timeout = timeout_arg(timeout);
                }
                if let Some(id) = &pid {
                    store_persistent(vm, id, &r);
                }
                r
            }
            Err(()) => {
                // the stream was allocated before the crypto ran: its resource
                // id is spent even though the caller gets false
                crate::resource::burn_resource_id(vm);
                set_ref(args, 2, Zval::Str(ZStr::from("")));
                Zval::Bool(false)
            }
        },
        Err((code, msg)) => {
            // transports.c allocates the stream before connecting, so a failed
            // connect still spends its resource id: php_stream_xport_create's
            // failure path closes the stream, and list never reuses an
            // index (list.c:36).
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
/// The renegotiation limit can trip inside `SSL_accept` (the client's
/// renegotiation arrives before the handshake call returns). PHP runs the
/// callback from that info callback, so do it once the accepted stream
/// resource exists, then shut the socket down unless the callback returns true.
#[cfg(feature = "native-openssl")]
fn settle_reneg(vm: &mut Vm, resource: &Zval) {
    let Zval::Resource(res) = resource else {
        return;
    };
    let looked = {
        let Ok(kind) = res.kind.try_borrow() else {
            return;
        };
        let crate::resource::ResourceKind::Stream(stream) = &*kind else {
            return;
        };
        let crate::resource::StreamData::Net(sock) = &stream.data else {
            return;
        };
        let crate::net::Sock::Tls(session) = &sock.sock else {
            return;
        };
        Some((
            crate::builtins::openssl_reneg::key(session.ssl()),
            sock.owner_id,
        ))
    };
    let Some((key, owner)) = looked else {
        return;
    };
    if !crate::builtins::openssl_reneg::after_read(vm, owner, key) {
        return;
    }
    let Ok(mut kind) = res.kind.try_borrow_mut() else {
        return;
    };
    let crate::resource::ResourceKind::Stream(stream) = &mut *kind else {
        return;
    };
    let crate::resource::StreamData::Net(sock) = &mut stream.data else {
        return;
    };
    sock.shutdown(2);
    sock.eof = true;
    stream.eof = true;
}

fn stream_socket_accept(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let v = arg(args, 0);
    let Some(s) = stream_of(vm, &v) else {
        return Zval::Bool(false);
    };
    let timeout = timeout_or_default(vm, args, 1);
    if !timeout.is_finite() {
        vm.arg_value_error(2, "must be a finite value");
        return Zval::Bool(false);
    }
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
                    Err(()) => {
                        // the accepted stream was allocated before the crypto
                        // ran, so its resource id is spent
                        crate::resource::burn_resource_id(vm);
                        return Zval::Bool(false);
                    }
                };
            // xp_socket.c:867 applies tcp_nodelay to the accepted socket too
            if nodelay(&ctx) {
                net::set_nodelay(&client);
            }
            let r = make_stream_captured(vm, client, b"", label, ctx, false, cert, chain);
            #[cfg(feature = "native-openssl")]
            settle_reneg(vm, &r);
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
    const STREAM_OOB: i64 = 1;

    let v = arg(args, 0);
    let Some(mut s) = stream_of(vm, &v) else {
        return Zval::Bool(false);
    };
    let data = vm.zval_to_bytes_silent(&arg(args, 1));
    let flags = crate::vm::ops::to_long(&arg(args, 2));
    let address = if has_arg(args, 3) {
        vm.zval_to_bytes_silent(&arg(args, 3))
    } else {
        Vec::new()
    };
    let target = if address.is_empty() {
        None
    } else {
        drop(s);
        let Some(target) = stream_send_target(vm, &address) else {
            return Zval::Bool(false);
        };
        let Some(stream) = stream_of(vm, &v) else {
            return Zval::Bool(false);
        };
        s = stream;
        Some(target)
    };
    let oob = flags & STREAM_OOB != 0;
    if (oob || target.is_some()) && !s.write_filters.is_empty() {
        drop(s);
        vm.warn(
            "stream_socket_sendto(): Cannot write OOB data, or data to a targeted address on a filtered stream",
        );
        return Zval::Long(-1);
    }
    if s.is_select_only() {
        drop(s);
        refuse_xport(vm);
        return Zval::Long(-1);
    }
    let StreamData::Net(n) = &s.data else {
        // A valid stream whose ops do not implement XPORT_API returns -1.
        return Zval::Long(-1);
    };
    let r = n.send_to(&data, oob, target);
    drop(s);
    match r {
        Ok(k) => Zval::Long(k as i64),
        Err(error) => {
            // xp_socket.c's SEND op warns with the strerror text and a
            // trailing newline, then returns -1
            let text = os_error_text(error.raw_os_error().unwrap_or(libc::EIO));
            vm.warn(format!("stream_socket_sendto(): {text}\n"));
            Zval::Long(-1)
        }
    }
}

fn stream_send_target(vm: &mut Vm, address: &[u8]) -> Option<std::net::SocketAddr> {
    if let Ok((host, port)) = net::parse_send_host_port(address) {
        if let Some(target) = net::resolve_typed(&host, port, libc::SOCK_DGRAM)
            .into_iter()
            .next()
        {
            return Some(target);
        }
        let error = net::resolve_error(&host);
        vm.warn(format!("stream_socket_sendto(): {error}"));
        vm.warn(format!(
            "stream_socket_sendto(): Failed to resolve `{}': {error}",
            String::from_utf8_lossy(&host)
        ));
    }
    vm.warn(format!(
        "stream_socket_sendto(): Failed to parse `{}' into a valid network address",
        String::from_utf8_lossy(address)
    ));
    None
}

/// Report a transport operation refused by a select-only stream.
fn refuse_xport(vm: &mut Vm) {
    let fname = vm.current_function_name();
    vm.docref_warning(
        &fname,
        b"This socket operation is not allowed on the AMQP connection stream",
    );
}

/// `stream_socket_recvfrom`.
fn stream_socket_recvfrom(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let v = arg(args, 0);
    let Some(mut s) = stream_of(vm, &v) else {
        return Zval::Bool(false);
    };
    let remote = args.get(3);
    if let Some(Zval::Ref(address)) = remote.as_deref() {
        // Resetting the output may destroy its old value and run user code.
        drop(s);
        vm.assign_to_typed_ref(address, Zval::Null);
        vm.run_dtors_keep_exception();
        if vm.bailout || vm.is_exiting() || vm.abandoning {
            return Zval::Bool(false);
        }
        let Some(stream) = stream_of(vm, &v) else {
            return Zval::Bool(false);
        };
        s = stream;
    }
    let n = crate::vm::ops::to_long(&arg(args, 1));
    if n <= 0 {
        if vm.exception.is_none() {
            vm.arg_value_error(2, "must be greater than 0");
        }
        return Zval::Bool(false);
    }
    let flags = if has_arg(args, 2) {
        crate::vm::ops::to_long(&arg(args, 2))
    } else {
        0
    };
    if s.is_select_only() {
        drop(s);
        refuse_xport(vm);
        return Zval::Bool(false);
    }
    let StreamData::Net(ns) = &s.data else {
        return Zval::Bool(false);
    };
    let received = ns.recv_from(n as usize, flags, remote.is_some());
    drop(s);
    match received {
        Ok((buf, addr)) => {
            if let (Some(a), Some(Zval::Ref(address))) = (addr, remote.as_deref()) {
                vm.assign_to_typed_ref(address, Zval::Str(ZStr::new(a)));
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
    if s.is_select_only() {
        drop(s);
        refuse_xport(vm);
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
                    if let Zval::Resource(res) = &r
                        && let ResourceKind::Stream(s) = &mut *res.kind.borrow_mut()
                        && let StreamData::Net(n) = &mut s.data
                    {
                        n.connect_timeout = timeout_arg(timeout);
                    }
                    if let Some(id) = &pid {
                        store_persistent(vm, id, &r);
                    }
                    r
                }
                Err(()) => {
                    // the stream was allocated before the crypto ran
                    crate::resource::burn_resource_id(vm);
                    set_ref(args, 2, Zval::Long(0));
                    set_ref(args, 3, Zval::Str(ZStr::from("")));
                    Zval::Bool(false)
                }
            }
        }
        Err((code, msg)) => {
            // fsock.c's php_stream_xport_create allocates the stream first, so
            // a failed connect spends its resource id (list.c:36)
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
    if s.is_select_only() {
        drop(s);
        vm.docref_warning(
            "stream_set_blocking",
            b"Changing the blocking mode of the AMQP connection stream is not allowed",
        );
        return Zval::Bool(false);
    }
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
    #[cfg(all(unix, feature = "ext-ev"))]
    if let StreamData::EvFd { fd, .. } = &s.data {
        return Zval::Bool(fd.set_blocking(block));
    }
    if let StreamData::Net(n) = &mut s.data {
        n.set_stream_blocking(block);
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
    Zval::arr(
        transport_names(vm)
            .map(|name| Zval::Str(ZStr::from(name)))
            .collect(),
    )
}

pub(super) fn transport_names(vm: &Vm) -> impl Iterator<Item = &'static str> {
    let tls: &[&str] = if vm.extension_registry().builtin_enabled(b"openssl") {
        &["ssl", "tls", "tlsv1.0", "tlsv1.1", "tlsv1.2", "tlsv1.3"]
    } else {
        &[]
    };
    ["tcp", "udp", "unix", "udg"]
        .into_iter()
        .chain(tls.iter().copied())
}

/// `stream_socket_enable_crypto` (ext/standard/streamsfuncs.c:1497): run the
/// TLS handshake on an already-connected `tcp://` stream (the transport was
/// created without `enable_on_connect`).
fn stream_socket_enable_crypto(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let v = args.first().map(|a| a.deref()).unwrap_or(Zval::Null);
    let enable = crate::vm::ops::truthy(&arg(args, 1));
    // A by-value parameter keeps its reference: use it so a stream closed by
    // the caller's error handler is seen as closed here too.
    let Some(s) = stream_of(vm, &v) else {
        return Zval::Bool(false);
    };
    if s.is_select_only() {
        drop(s);
        refuse_xport(vm);
        return Zval::Bool(false);
    }
    if let Some(session) = args.deref_value(3)
        && !session.is_null()
    {
        let Zval::Resource(session) = &session else {
            vm.arg_type_error(
                4,
                &format!(
                    "must be of type resource or null, {} given",
                    session.value_name()
                ),
            );
            return Zval::Bool(false);
        };
        let same = matches!(&v, Zval::Resource(stream) if std::rc::Rc::ptr_eq(stream, session));
        if !same && session.borrow_stream().is_none() {
            vm.arg_type_error(4, "must be an open stream resource");
            return Zval::Bool(false);
        }
    }
    let ctx = s.context.clone();
    let kind = if enable {
        let kind = match args.deref_value(2) {
            Some(Zval::Long(kind)) => Some(kind),
            _ => ctx.as_ref().and_then(|c| {
                crate::builtins::context::get_option(vm, c, "ssl", "crypto_method")
                    .map(|v| crate::vm::ops::to_long(&v))
            }),
        };
        let Some(kind) = kind else {
            vm.arg_value_error(3, "must be specified when enabling encryption");
            return Zval::Bool(false);
        };
        Some(kind)
    } else {
        None
    };

    if !matches!(s.data, StreamData::Net(_)) || !vm.extension_registry().builtin_enabled(b"openssl")
    {
        drop(s);
        vm.docref_message_with_ref(
            crate::vm::E::WARNING,
            "stream_socket_enable_crypto",
            Some("streams.crypto"),
            b"This stream does not support SSL/crypto",
        );
        // Unsupported setup fails. During disable, the same transport status
        // passes through streamsfuncs.c's switch and yields true.
        return Zval::Bool(!enable);
    }
    #[cfg(not(feature = "ext-openssl"))]
    {
        let _ = (kind, s);
        Zval::Bool(false)
    }
    #[cfg(feature = "ext-openssl")]
    {
        let mut s = s;
        let Some(kind) = kind else {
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
        };
        let client = kind & CRYPTO_IS_CLIENT != 0;
        let mut o = tls_options(vm, &ctx, !client);
        o.crypto_method = Some(kind & !CRYPTO_IS_CLIENT);
        // xp_ssl.c reads the options from the stream's own context; a server
        // stream that has none at all inherits the default context's.
        if !client && ctx.is_none() {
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
        // A blocked stream keeps blocking through the handshake, bounded by
        // the connect timeout (client) or the read timeout (server); a
        // non-blocking one drives the handshake one step per call.
        let (blocked, stream_timeout, connect_timeout, has_pending) = {
            let StreamData::Net(n) = &s.data else {
                return Zval::Bool(false);
            };
            (
                n.blocked,
                n.timeout,
                n.connect_timeout,
                n.pending_tls.is_some(),
            )
        };
        if blocked && has_pending {
            // setup_crypto's "SSL/TLS already set-up for this stream"
            vm.warn("stream_socket_enable_crypto(): SSL/TLS already set-up for this stream");
            return Zval::Bool(false);
        }
        // setup_crypto's verify and local_cert steps (and a server's SNI
        // steps) run once, before the socket moves; a pending session resumes
        // without them
        if !has_pending {
            if !resolve_cafile(vm, &mut o) {
                return Zval::Bool(false);
            }
            let Some(resolved) = resolve_cert_paths(vm, o, "stream_socket_enable_crypto") else {
                return Zval::Bool(false);
            };
            o = resolved;
            if !client && !resolve_sni_certs(vm, &ctx, &mut o) {
                return Zval::Bool(false);
            }
        }
        let timeout = if client {
            connect_timeout.or(stream_timeout)
        } else {
            stream_timeout
        }
        .or(Some(std::time::Duration::from_secs(
            net::DEFAULT_SOCKET_TIMEOUT as u64,
        )));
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
                _ if old_ns.pending_tls.is_some() => old_ns.pending_tls.as_ref().unwrap().raw_fd(),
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
        if !blocked {
            // one handshake step; "in progress" is 0 with the session kept
            let pending = if let Some(p) = old_ns.pending_tls.take() {
                Ok(p)
            } else {
                match sock {
                    Sock::Tcp(stream) => {
                        let name = o.peer_name.clone().unwrap_or_default();
                        if client {
                            net::PendingTls::client(stream, name.as_bytes(), &o)
                        } else {
                            prepare_reneg_callback(vm, &ctx);
                            net::PendingTls::server(stream, &o)
                        }
                    }
                    other => {
                        let Some(mut ms) = stream_of(vm, &v) else {
                            return Zval::Bool(false);
                        };
                        old_ns.sock = other;
                        ms.data = StreamData::Net(old_ns);
                        vm.warn(
                            "stream_socket_enable_crypto(): SSL is not supported on this stream",
                        );
                        return Zval::Bool(false);
                    }
                }
            };
            let step = match pending {
                Ok(p) => p.step(),
                Err(msg) => {
                    if !msg.is_empty() {
                        vm.warn(format!("stream_socket_enable_crypto(): {msg}"));
                    }
                    restore(vm, backup);
                    return Zval::Bool(false);
                }
            };
            match step {
                net::HandshakeStep::Want(p, _write) => {
                    let Some(mut ms) = stream_of(vm, &v) else {
                        return Zval::Bool(false);
                    };
                    old_ns.pending_tls = Some(p);
                    ms.data = StreamData::Net(old_ns);
                    return Zval::Long(0);
                }
                net::HandshakeStep::Failed(msg) => {
                    if !msg.is_empty() {
                        vm.warn(format!("stream_socket_enable_crypto(): {msg}"));
                    }
                    restore(vm, backup);
                    return Zval::Bool(false);
                }
                net::HandshakeStep::Done(tls) => {
                    let mut tls = tls;
                    if client {
                        let fingerprint = tls_peer_fingerprint(vm, &ctx);
                        let name = o.peer_name.clone().unwrap_or_default();
                        let cert = o.capture_peer_cert.then(|| tls.peer_cert_pem()).flatten();
                        let chain = o
                            .capture_peer_cert_chain
                            .then(|| tls.peer_chain_pem())
                            .flatten();
                        capture_into_context(vm, &ctx, &cert, &chain);
                        if !connect_verification_policy(
                            vm,
                            &o,
                            &mut tls,
                            &name,
                            fingerprint.as_ref(),
                        ) {
                            restore(vm, backup);
                            return Zval::Bool(false);
                        }
                        old_ns.peer_cert = cert;
                        old_ns.peer_chain = chain;
                    } else {
                        old_ns.peer_cert =
                            o.capture_peer_cert.then(|| tls.peer_cert_pem()).flatten();
                        old_ns.peer_chain = o
                            .capture_peer_cert_chain
                            .then(|| tls.peer_chain_pem())
                            .flatten();
                        capture_into_context(vm, &ctx, &old_ns.peer_cert, &old_ns.peer_chain);
                    }
                    let Some(mut ms) = stream_of(vm, &v) else {
                        return Zval::Bool(false);
                    };
                    old_ns.sock = Sock::Tls(Box::new(tls));
                    old_ns.tls_stream = true;
                    ms.data = StreamData::Net(old_ns);
                    drop(ms);
                    #[cfg(feature = "native-openssl")]
                    if !client {
                        settle_reneg(vm, &v);
                    }
                    return Zval::Bool(true);
                }
            }
        }
        let result = match sock {
            Sock::Tcp(stream) if client => {
                let fingerprint = tls_peer_fingerprint(vm, &ctx);
                let name = o.peer_name.clone().unwrap_or_default();
                let outcome = match net::tls_handshake(stream, name.as_bytes(), &o, timeout) {
                    Ok(tls) => Ok(tls),
                    Err((code, _, msg)) => {
                        if code == libc::ETIMEDOUT {
                            vm.warn("stream_socket_enable_crypto(): SSL: Handshake timed out");
                            restore(vm, backup);
                            return Zval::Bool(false);
                        }
                        if !msg.is_empty() {
                            vm.warn(format!("stream_socket_enable_crypto(): {msg}"));
                        }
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
                        capture_into_context(vm, &ctx, &cert, &chain);
                        if !connect_verification_policy(
                            vm,
                            &o,
                            &mut tls,
                            &name,
                            fingerprint.as_ref(),
                        ) {
                            None
                        } else {
                            Some((Sock::Tls(Box::new(tls)), cert, chain))
                        }
                    }
                    Err(()) => None,
                }
            }
            Sock::Tcp(stream) => {
                prepare_reneg_callback(vm, &ctx);
                match net::tls_accept(stream, &o, timeout) {
                    Ok(tls) => {
                        let cert = o.capture_peer_cert.then(|| tls.peer_cert_pem()).flatten();
                        let chain = o
                            .capture_peer_cert_chain
                            .then(|| tls.peer_chain_pem())
                            .flatten();
                        capture_into_context(vm, &ctx, &cert, &chain);
                        Some((Sock::Tls(Box::new(tls)), cert, chain))
                    }
                    Err((code, _, msg)) => {
                        if code == libc::ETIMEDOUT {
                            vm.warn("stream_socket_enable_crypto(): SSL: Handshake timed out");
                            restore(vm, backup);
                            return Zval::Bool(false);
                        }
                        if !msg.is_empty() {
                            vm.warn(format!("stream_socket_enable_crypto(): {msg}"));
                        }
                        None
                    }
                }
            }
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
                old_ns.sock = sock;
                old_ns.peer_cert = cert;
                old_ns.peer_chain = chain;
                old_ns.tls_stream = true;
                ms.data = StreamData::Net(old_ns);
                drop(ms);
                #[cfg(feature = "native-openssl")]
                if !client {
                    settle_reneg(vm, &v);
                }
                Zval::Bool(true)
            }
            None => {
                restore(vm, backup);
                Zval::Bool(false)
            }
        }
    }
}

pub static FUNCS: &[crate::builtins::signatures::Function] = &[
    php_function!("standard", stream_set_blocking(php_param!(stream: none), php_param!(enable: bool)) -> bool),
    php_function!("standard", "socket_set_blocking" => stream_set_blocking(
        php_param!(stream: none),
        php_param!(enable: bool)
    ) -> bool),
    php_function!("standard", "socket_set_timeout" => stream_set_timeout(
        php_param!(stream: none),
        php_param!(seconds: int),
        php_param!(microseconds: int = php_default!(0))
    ) -> bool; flags: 2048, attrs: vec![crate::func::AttrDecl { name: crate::zval::ZStr::from_slice(b"Deprecated"), args: vec![(Some(crate::zval::ZStr::from_slice(b"since")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"8.5")))), (Some(crate::zval::ZStr::from_slice(b"message")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"use stream_set_timeout() instead"))))], line: 1, strict_types: false, validation_error: None }], line_start: 2, line_end: 2),
    php_function!("standard", stream_set_timeout(
        php_param!(stream: none),
        php_param!(seconds: int),
        php_param!(microseconds: int = php_default!(0))
    ) -> bool),
    php_function!("standard", stream_get_transports() -> array),
    php_function!("standard", stream_socket_enable_crypto(
        php_param!(stream: none),
        php_param!(enable: bool),
        php_param!(crypto_method: (null|int) = php_default!(null)),
        php_param!(session_stream: none = php_default!(null))
    ) -> (bool|int)),
    php_function!("standard", stream_socket_client(
        php_param!(address: string),
        php_param!(&error_code: none = php_default!(null)),
        php_param!(&error_message: none = php_default!(null)),
        php_param!(timeout: (null|float) = php_default!(null)),
        php_param!(flags: int = php_constant_default!(STREAM_CLIENT_CONNECT)),
        php_param!(context: none = php_default!(null))
    ) -> none),
    php_function!("standard", stream_socket_server(
        php_param!(address: string),
        php_param!(&error_code: none = php_default!(null)),
        php_param!(&error_message: none = php_default!(null)),
        php_param!(flags: int = ("STREAM_SERVER_BIND | STREAM_SERVER_LISTEN", crate::constexpr::CExpr::Binary(php_ast::BinOp::BitOr, Box::new(crate::constexpr::CExpr::Const { name: crate::zval::ZStr::from_slice(b"STREAM_SERVER_BIND"), fallback: None, line: 1 }), Box::new(crate::constexpr::CExpr::Const { name: crate::zval::ZStr::from_slice(b"STREAM_SERVER_LISTEN"), fallback: None, line: 1 }), 1))),
        php_param!(context: none = php_default!(null))
    ) -> none),
    php_function!("standard", stream_socket_accept(
        php_param!(socket: none),
        php_param!(timeout: (null|float) = php_default!(null)),
        php_param!(&peer_name: none = php_default!(null))
    ) -> none),
    php_function!("standard", stream_socket_get_name(
        php_param!(socket: none),
        php_param!(remote: bool)
    ) -> (false|string)),
    php_function!("standard", stream_socket_sendto(
        php_param!(socket: none),
        php_param!(data: string),
        php_param!(flags: int = php_default!(0)),
        php_param!(address: string = ("''", crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"")))))
    ) -> (false|int)),
    php_function!("standard", stream_socket_recvfrom(
        php_param!(socket: none),
        php_param!(length: int),
        php_param!(flags: int = php_default!(0)),
        php_param!(&address: none = php_default!(null))
    ) -> (false|string)),
    php_function!("standard", stream_socket_shutdown(php_param!(stream: none), php_param!(mode: int)) -> bool),
    php_function!("standard", stream_socket_pair(
        php_param!(domain: int),
        php_param!("type": int),
        php_param!(protocol: int)
    ) -> (false|array)),
    php_function!("standard", fsockopen(
        php_param!(hostname: string),
        php_param!(port: int = ("-1", crate::constexpr::CExpr::Lit(crate::zval::Zval::Long(-1)))),
        php_param!(&error_code: none = php_default!(null)),
        php_param!(&error_message: none = php_default!(null)),
        php_param!(timeout: (null|float) = php_default!(null))
    ) -> none),
    php_function!("standard", pfsockopen(
        php_param!(hostname: string),
        php_param!(port: int = ("-1", crate::constexpr::CExpr::Lit(crate::zval::Zval::Long(-1)))),
        php_param!(&error_code: none = php_default!(null)),
        php_param!(&error_message: none = php_default!(null)),
        php_param!(timeout: (null|float) = php_default!(null))
    ) -> none),
];
