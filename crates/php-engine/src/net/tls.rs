//! OpenSSL TLS backend shared by socket transports and FTP-SSL.

use super::{DEFAULT_SOCKET_TIMEOUT, poll_ready};
use crate::zval::{ZStr, Zval};
use openssl::ssl::{ErrorCode, SslVersion};
use openssl_sys as sys;
use std::io;
use tokio::net::TcpStream;

/// The `ssl` context options that change TLS setup (xp_ssl.c).
#[derive(Default, Clone, PartialEq, Eq)]
pub struct TlsOptions {
    pub verify_peer: bool,
    pub verify_peer_name: bool,
    /// `local_cert`: a PEM file (or `file://` path) holding the certificate.
    pub local_cert: Option<String>,
    /// `local_pk`: the private key, when it is not in `local_cert`.
    pub local_pk: Option<String>,
    /// `passphrase` for an encrypted key.
    pub passphrase: Option<String>,
    /// `SNI_enabled` (default on) and `peer_name` / `SNI_server_name`.
    pub sni_enabled: bool,
    pub peer_name: Option<String>,
    /// `cafile` as written in the context (resolved by the caller into
    /// `ca_certs` / `ca_path`; also the openssl.cafile INI fallback).
    pub cafile: Option<String>,
    /// `capath`; without it (and without CA certs) the default store paths
    /// are used by a client.
    pub capath: Option<String>,
    /// CA certificates collected for the trust store by the cafile
    /// resolution (`php_openssl_load_stream_cafile` and the plain-path form),
    /// as PEM blocks.
    pub ca_certs: Vec<Vec<u8>>,
    /// The cafile when it resolved to a plain path; a server reads its CA
    /// names list (`SSL_load_client_CA_file`) from it.
    pub ca_path: Option<String>,
    /// `security_level` (xp_ssl.c:1658) and the `crypto_method` bitmask,
    /// which bounds the protocol versions together with the
    /// `min_proto_version` / `max_proto_version` flags.
    pub security_level: Option<i64>,
    pub crypto_method: Option<i64>,
    pub min_proto_version: i64,
    pub max_proto_version: i64,
    /// `allow_self_signed` and `verify_depth` drive the verify callback
    /// (xp_ssl.c's verify_callback).
    pub allow_self_signed: bool,
    pub verify_depth: Option<i64>,
    /// `ciphers` (OPENSSL_DEFAULT_STREAM_CIPHERS when unset).
    pub ciphers: Option<String>,
    /// `disable_compression` (default on) and `no_ticket`.
    pub disable_compression: bool,
    pub no_ticket: bool,
    /// `capture_peer_cert` / `capture_peer_cert_chain` stream metadata.
    pub capture_peer_cert: bool,
    pub capture_peer_cert_chain: bool,
    /// `alpn_protocols`, comma separated.
    pub alpn_protocols: Option<String>,
    /// `dh_param`, path to PEM DH parameters file for TLS servers.
    pub dh_param: Option<String>,
    /// `SNI_server_certs`: (host name, resolved cert path, resolved key
    /// path) in declaration order.
    pub sni_server_certs: Vec<(String, String, String)>,
    /// Enables the implicit verify_peer/verify_peer_name defaults of a client,
    /// and names the function the policy warnings come from.
    pub is_client: bool,
    pub fname: &'static str,
    /// `reneg_limit` / `reneg_window` (xp_ssl.c's server handshake bucket).
    /// A negative limit disables the limiter. The user callback lives beside
    /// the session, not here: `Zval` is not `Eq`.
    pub reneg_limit: i64,
    pub reneg_window: i64,
}

impl TlsOptions {
    /// OpenSSL's defaults: a client verifies both the chain and the name.
    pub fn client_default() -> TlsOptions {
        TlsOptions {
            verify_peer: true,
            verify_peer_name: true,
            sni_enabled: true,
            disable_compression: true,
            is_client: true,
            fname: "stream_socket_client",
            reneg_limit: -1,
            reneg_window: 300,
            ..Default::default()
        }
    }

    /// A server does not verify the client unless `verify_peer` is set.
    pub fn server_default() -> TlsOptions {
        TlsOptions {
            sni_enabled: true,
            disable_compression: true,
            fname: "stream_socket_accept",
            // OPENSSL_DEFAULT_RENEG_LIMIT / OPENSSL_DEFAULT_RENEG_WINDOW
            reneg_limit: 2,
            reneg_window: 300,
            ..Default::default()
        }
    }
}

/// The `STREAM_CRYPTO_METHOD_*` bits (ext/standard/php_network.h).
// php_stream_transport.h: the protocol bits start at 1<<1, and bit 0 marks a
// client.
const CRYPTO_TLS10: i64 = 1 << 3;
const CRYPTO_TLS11: i64 = 1 << 4;
const CRYPTO_TLS12: i64 = 1 << 5;
const CRYPTO_TLS13: i64 = 1 << 6;
const CRYPTO_IS_CLIENT: i64 = 1;
const CRYPTO_ANY: i64 = (1 << 1) | (1 << 2) | (1 << 3) | (1 << 4) | (1 << 5) | (1 << 6);

// OpenSSL 3 has no SSLv3, so PHP_OPENSSL_MIN_PROTO_VERSION is TLSv1.0.
const PROTO_MIN: i64 = CRYPTO_TLS10;
const PROTO_MAX: i64 = CRYPTO_TLS13;

/// `php_openssl_get_min_proto_version_flag`: the lowest enabled version bit
/// in [PROTO_MIN, PROTO_MAX], PROTO_MAX when none is set.
fn min_flag(flags: i64) -> i64 {
    let mut ver = PROTO_MIN;
    while ver <= PROTO_MAX {
        if flags & ver != 0 {
            return ver;
        }
        ver <<= 1;
    }
    PROTO_MAX
}

/// `php_openssl_get_max_proto_version_flag`: the highest enabled version bit,
/// STREAM_CRYPTO_METHOD_TLSv1_3 when none is set.
fn max_flag(flags: i64) -> i64 {
    let mut ver = PROTO_MAX;
    while ver >= PROTO_MIN {
        if flags & ver != 0 {
            return ver;
        }
        ver >>= 1;
    }
    CRYPTO_TLS13
}

/// `php_openssl_get_proto_version_flags`: the min/max options widen or narrow
/// the method flags to the inclusive range they name.
fn proto_flags(method: i64, min_version: i64, max_version: i64) -> i64 {
    let mut flags = method;
    let min = if min_version != 0 {
        min_version
    } else {
        min_flag(flags)
    };
    let max = if max_version != 0 {
        max_version
    } else {
        max_flag(flags)
    };
    let mut ver = PROTO_MIN;
    while ver <= PROTO_MAX {
        if ver >= min && ver <= max {
            flags |= ver;
        } else {
            flags &= !ver;
        }
        ver <<= 1;
    }
    flags
}

/// `php_openssl_map_proto_version`.
fn map_proto(flag: i64) -> SslVersion {
    match flag {
        CRYPTO_TLS13 => SslVersion::TLS1_3,
        CRYPTO_TLS12 => SslVersion::TLS1_2,
        CRYPTO_TLS11 => SslVersion::TLS1_1,
        CRYPTO_TLS10 => SslVersion::TLS1,
        // SSLv3 has no OpenSSL 3 mapping; the C's default is TLS1.2
        _ => SslVersion::TLS1_2,
    }
}

/// The min/max versions for the SSL_CTX: the bounds of the enabled range.
fn proto_range(o: &TlsOptions) -> (SslVersion, SslVersion) {
    let method = o.crypto_method.unwrap_or(CRYPTO_ANY) & !CRYPTO_IS_CLIENT;
    let flags = proto_flags(method, o.min_proto_version, o.max_proto_version);
    (map_proto(min_flag(flags)), map_proto(max_flag(flags)))
}

/// `OPENSSL_DEFAULT_STREAM_VERIFY_DEPTH` (php_openssl.h).
const DEFAULT_VERIFY_DEPTH: i64 = 9;

/// `OPENSSL_DEFAULT_STREAM_CIPHERS` (php_openssl.h), used when the context
/// names no `ciphers` list.
const DEFAULT_CIPHERS: &str = "ECDHE-RSA-AES128-GCM-SHA256:ECDHE-ECDSA-AES128-GCM-SHA256:\
ECDHE-RSA-AES256-GCM-SHA384:ECDHE-ECDSA-AES256-GCM-SHA384:DHE-RSA-AES128-GCM-SHA256:\
DHE-DSS-AES128-GCM-SHA256:kEDH+AESGCM:ECDHE-RSA-AES128-SHA256:ECDHE-ECDSA-AES128-SHA256:\
ECDHE-RSA-AES128-SHA:ECDHE-ECDSA-AES128-SHA:ECDHE-RSA-AES256-SHA384:ECDHE-ECDSA-AES256-SHA384:\
ECDHE-RSA-AES256-SHA:ECDHE-ECDSA-AES256-SHA:DHE-RSA-AES128-SHA256:DHE-RSA-AES128-SHA:\
DHE-DSS-AES128-SHA256:DHE-RSA-AES256-SHA256:DHE-DSS-AES256-SHA:DHE-RSA-AES256-SHA:AES128-GCM-SHA256:\
AES256-GCM-SHA384:AES128:AES256:HIGH:!SSLv2:!aNULL:!eNULL:!EXPORT:!DES:!MD5:!RC4:!ADH";

/// A connected, handshaken TLS session over a plain socket.  Reads and writes
/// complete synchronously; a zero timeout means "the caller already polled
/// the socket", so a `WANT_*` retries instead of failing.
pub struct TlsStream {
    inner: openssl::ssl::SslStream<std::net::TcpStream>,
}

impl TlsStream {
    pub(super) fn is_idle(&mut self) -> bool {
        matches!(
            self.inner.ssl_peek(&mut [0]),
            Err(error) if error.code() == ErrorCode::WANT_READ
        )
    }

    pub fn get_ref(&self) -> &std::net::TcpStream {
        self.inner.get_ref()
    }

    pub fn ssl(&self) -> &openssl::ssl::SslRef {
        self.inner.ssl()
    }

    /// `php_openssl_sockop_io` for ftp's own read loop: `SSL_read`, and on
    /// WANT_READ/WANT_WRITE wait for the event the session asked for and
    /// retry (xp_ssl.c:2085).  A close_notify is EOF; anything else is None.
    pub fn ssl_read_blocking(
        &mut self,
        buf: &mut [u8],
        timeout: Option<std::time::Duration>,
    ) -> Option<usize> {
        loop {
            match self.inner.ssl_read(buf) {
                Ok(n) => return Some(n),
                Err(e) => match e.code() {
                    ErrorCode::ZERO_RETURN => return Some(0),
                    ErrorCode::WANT_READ | ErrorCode::WANT_WRITE => {
                        let write = e.code() == ErrorCode::WANT_WRITE;
                        if !wait_tls(self, !write, timeout).unwrap_or(false) {
                            return None;
                        }
                    }
                    _ => return None,
                },
            }
        }
    }

    /// The write half of the same loop.
    pub fn ssl_write_blocking(
        &mut self,
        data: &[u8],
        timeout: Option<std::time::Duration>,
    ) -> Option<usize> {
        loop {
            match self.inner.ssl_write(data) {
                Ok(n) => return Some(n),
                Err(e) => match e.code() {
                    ErrorCode::WANT_READ | ErrorCode::WANT_WRITE => {
                        let write = e.code() == ErrorCode::WANT_WRITE;
                        if !wait_tls(self, !write, timeout).unwrap_or(false) {
                            return None;
                        }
                    }
                    _ => return None,
                },
            }
        }
    }

    /// `SSL_pending`: decrypted bytes already buffered inside the session.
    /// A plain `poll` on the descriptor cannot see them, so a caller that
    /// waits for readability must check this first (xp_ssl.c does the same in
    /// its PHP_STREAM_AS_FD_FOR_SELECT cast).
    pub fn pending(&self) -> usize {
        self.inner.ssl().pending()
    }

    /// Perform the handshake.
    pub fn connect(&mut self) -> Result<(), openssl::ssl::Error> {
        self.inner.connect()
    }

    pub fn accept(&mut self) -> Result<(), openssl::ssl::Error> {
        self.inner.accept()
    }

    /// `SSL_shutdown` (xp_ssl.c's crypto_enable(0)): send close_notify.  A
    /// first call returns "sent, waiting for the peer", which is success.
    pub fn shutdown_to_peer(&mut self) -> bool {
        match self.inner.shutdown() {
            Ok(_) => true,
            Err(e) => matches!(
                e.code(),
                ErrorCode::WANT_READ | ErrorCode::WANT_WRITE | ErrorCode::ZERO_RETURN
            ),
        }
    }

    /// The captured peer certificate as PEM, for `capture_peer_cert`.
    pub fn peer_cert_pem(&self) -> Option<Vec<u8>> {
        self.inner
            .ssl()
            .peer_certificate()
            .and_then(|c| c.to_pem().ok())
            .map(|b| b.to_vec())
    }

    /// Every certificate in the peer's chain, as PEM (`SSL_get_peer_cert_chain`).
    pub fn peer_chain_pem(&self) -> Option<Vec<Vec<u8>>> {
        let ssl = self.inner.ssl();
        ssl.peer_cert_chain().map(|chain| {
            chain
                .iter()
                .filter_map(|c| c.to_pem().ok().map(|b| b.to_vec()))
                .collect()
        })
    }

    /// xp_ssl.c's `META_DATA_API`: the `crypto` child array describing the
    /// negotiated session.
    pub fn crypto_meta(&self) -> Vec<(&'static str, Zval)> {
        let ssl = self.inner.ssl();
        let mut out: Vec<(&'static str, Zval)> = Vec::new();
        let proto = match ssl.version2() {
            Some(openssl::ssl::SslVersion::TLS1_3) => "TLSv1.3",
            Some(openssl::ssl::SslVersion::TLS1_2) => "TLSv1.2",
            Some(openssl::ssl::SslVersion::TLS1_1) => "TLSv1.1",
            Some(openssl::ssl::SslVersion::TLS1) => "TLSv1",
            Some(openssl::ssl::SslVersion::SSL3) => "SSLv3",
            _ => "UNKNOWN",
        };
        out.push(("protocol", Zval::Str(ZStr::from(proto))));
        if let Some(c) = ssl.current_cipher() {
            out.push(("cipher_name", Zval::Str(ZStr::from(c.name()))));
            out.push(("cipher_bits", Zval::Long(c.bits().secret as i64)));
            out.push((
                "cipher_version",
                Zval::Str(ZStr::from(c.standard_name().unwrap_or(""))),
            ));
        }
        if let Some(alpn) = ssl.selected_alpn_protocol() {
            out.push((
                "alpn_protocol",
                Zval::Str(ZStr::from(String::from_utf8_lossy(alpn).into_owned())),
            ));
        }
        out
    }
}

impl Drop for TlsStream {
    fn drop(&mut self) {
        crate::builtins::openssl_reneg::forget(crate::builtins::openssl_reneg::key(
            self.inner.ssl(),
        ));
    }
}

impl std::io::Read for TlsStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        std::io::Read::read(&mut self.inner, buf)
    }
}

impl std::io::Write for TlsStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        std::io::Write::write(&mut self.inner, buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        std::io::Write::flush(&mut self.inner)
    }
}

/// A TLS read.  The descriptor is non-blocking, so a blocking stream waits for
/// readability first (xp_socket.c's `php_sock_stream_wait_for_data`) and
/// retries; a non-blocking one reports the transient error.
pub(super) fn tls_read(
    s: &mut TlsStream,
    blocked: bool,
    timeout: Option<std::time::Duration>,
    buf: &mut [u8],
) -> io::Result<usize> {
    loop {
        // the crate's io::Read already retries WANT_READ internally and maps
        // a close_notify to EOF; only a resumed *write* comes back here
        match std::io::Read::read(s, buf) {
            Ok(n) => return Ok(n),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                if !blocked {
                    return Err(e);
                }
                if !wait_tls(s, true, timeout)? {
                    return Err(io::Error::from_raw_os_error(libc::ETIMEDOUT));
                }
            }
            Err(e) => return Err(e),
        }
    }
}

pub(super) fn tls_write(
    s: &mut TlsStream,
    blocked: bool,
    timeout: Option<std::time::Duration>,
    data: &[u8],
) -> io::Result<usize> {
    // The crate's io::Write loop swallows WANT_READ and turns WANT_WRITE into
    // a hard error, so drive SSL_write here and retry on either.
    loop {
        match s.inner.ssl_write(data) {
            Ok(n) => return Ok(n),
            Err(e) => match e.code() {
                ErrorCode::WANT_READ | ErrorCode::WANT_WRITE => {
                    if !blocked {
                        return Err(io::Error::from_raw_os_error(libc::EAGAIN));
                    }
                    let write = e.code() == ErrorCode::WANT_WRITE;
                    if !wait_tls(s, !write, timeout)? {
                        return Err(io::Error::from_raw_os_error(libc::ETIMEDOUT));
                    }
                }
                _ => return Err(io::Error::other(format!("{e:?}"))),
            },
        }
    }
}

fn wait_tls(s: &TlsStream, read: bool, timeout: Option<std::time::Duration>) -> io::Result<bool> {
    let fd = {
        use std::os::unix::io::AsRawFd;
        s.get_ref().as_raw_fd()
    };
    poll_ready(fd, !read, timeout)
}

/// `php_openssl_alpn_protos_parse`: comma-separated names become the
/// length-prefixed wire list.  None is the C's NULL (a name longer than 255).
pub fn alpn_wire(list: &str) -> Option<Vec<u8>> {
    let b = list.as_bytes();
    if b.len() >= 65535 {
        return None;
    }
    let mut out = vec![0u8; b.len() + 1];
    let mut start = 0usize;
    for i in 0..=b.len() {
        if i == b.len() || b[i] == b',' {
            if i - start > 255 {
                return None;
            }
            out[start] = (i - start) as u8;
            start = i + 1;
        } else {
            out[i + 1] = b[i];
        }
    }
    Some(out)
}

/// The verify callback xp_ssl.c installs with SSL_VERIFY_PEER:
/// `allow_self_signed` accepts a depth-0 self-signed chain end, and a chain
/// longer than `verify_depth` is reported as CERT_CHAIN_TOO_LONG.
fn install_verify_callback(
    ctx: &mut openssl::ssl::SslContextBuilder,
    allow_self_signed: bool,
    verify_depth: Option<i64>,
) {
    use openssl::ssl::SslVerifyMode;
    ctx.set_verify_callback(SslVerifyMode::PEER, move |ok, x509_ctx| {
        let mut ret = ok;
        let err = x509_ctx.error();
        let depth = x509_ctx.error_depth() as i64;
        if err.as_raw() == sys::X509_V_ERR_DEPTH_ZERO_SELF_SIGNED_CERT && allow_self_signed {
            ret = true;
        }
        let allowed = verify_depth.unwrap_or(DEFAULT_VERIFY_DEPTH);
        if depth > allowed {
            ret = false;
            crate::builtins::openssl::set_x509_ctx_error(
                x509_ctx,
                sys::X509_V_ERR_CERT_CHAIN_TOO_LONG,
            );
        }
        ret
    });
}

/// The SSL_CTX option bits xp_ssl.c's setup_crypto computes.
fn ctx_options(o: &TlsOptions) -> openssl::ssl::SslOptions {
    use openssl::ssl::SslOptions;
    let mut opts = SslOptions::ALL & !SslOptions::DONT_INSERT_EMPTY_FRAGMENTS;
    // Only for OpenSSL 3+, to keep OpenSSL 1.1.1 behavior (xp_ssl.c:1653)
    opts |= SslOptions::IGNORE_UNEXPECTED_EOF;
    if o.no_ticket {
        opts |= SslOptions::NO_TICKET;
    }
    if o.disable_compression {
        opts |= SslOptions::NO_COMPRESSION;
    }
    opts
}

/// `SSL_set_mode(SSL_MODE_ENABLE_PARTIAL_WRITE |
/// SSL_MODE_ACCEPT_MOVING_WRITE_BUFFER)`: xp_ssl.c sets both when the crypto
/// is enabled, so a large SSL_write reports progress in slices.
fn ctx_mode() -> openssl::ssl::SslMode {
    openssl::ssl::SslMode::ENABLE_PARTIAL_WRITE | openssl::ssl::SslMode::ACCEPT_MOVING_WRITE_BUFFER
}

/// Build the client `Ssl` with the context options applied.  Verification
/// follows xp_ssl.c: the chain is checked by OpenSSL's verifier
/// (`SSL_VERIFY_PEER`); the host name, fingerprint and the policy warnings
/// are applied after the handshake by `verify_peer_policy`.
fn client_ssl(o: &TlsOptions) -> Result<openssl::ssl::Ssl, String> {
    use openssl::ssl::{SslMethod, SslVerifyMode};
    let mut ctx = openssl::ssl::SslContext::builder(SslMethod::tls_client())
        .map_err(|e| format!("SSL context creation failure: {e}"))?;
    let mut store = openssl::x509::store::X509StoreBuilder::new()
        .map_err(|e| format!("SSL context creation failure: {e}"))?;
    for pem in &o.ca_certs {
        if let Ok(cert) = openssl::x509::X509::from_pem(pem) {
            let _ = store.add_cert(cert);
        }
    }
    if let Some(d) = &o.capath
        && let Ok(lookup) = store.add_lookup(openssl::x509::store::X509Lookup::hash_dir())
        && lookup.add_dir(d, openssl::ssl::SslFiletype::PEM).is_ok()
    {
        // the capath lookup is live on the store now
    }
    if o.ca_certs.is_empty() && o.capath.is_none() {
        // a client with no CA settings at all uses the default verify paths
        if store.set_default_paths().is_err() {
            return Err(
                "Unable to set default verify locations and no CA settings specified".to_string(),
            );
        }
    }
    ctx.set_cert_store(store.build());
    if o.verify_peer {
        install_verify_callback(&mut ctx, o.allow_self_signed, o.verify_depth);
    } else {
        // SSL_VERIFY_NONE: the handshake continues past a bad chain; the
        // policy check below reports what PHP itself verifies.
        ctx.set_verify(SslVerifyMode::NONE);
    }
    let cipher_list = o.ciphers.as_deref().unwrap_or(DEFAULT_CIPHERS);
    if ctx.set_cipher_list(cipher_list).is_err() {
        return Err(String::new());
    }
    // xp_ssl.c applies the level before loading the certificate: a weak cert
    // loads at level 0 and is refused at the default one
    if let Some(level) = o.security_level {
        set_security_level_raw(&mut ctx, level);
    }
    if let Some(list) = &o.alpn_protocols {
        let Some(wire) = alpn_wire(list) else {
            return Err("Failed parsing comma-separated TLS ALPN protocol string".to_string());
        };
        if ctx.set_alpn_protos(&wire).is_err() {
            return Err(
                "Failed setting TLS ALPN protocols, protocol names must not be empty".to_string(),
            );
        }
    }
    // php_openssl_set_local_cert runs for a client too: it presents this
    // certificate when the server asks for one
    if let Some(cert) = &o.local_cert
        && !cert.is_empty()
    {
        if cert.len() > 1024 || cert.contains('\0') {
            return Err(format!(
                "Unable to get real path of certificate file `{cert}'"
            ));
        }
        let key = o.local_pk.as_deref().unwrap_or(cert);
        set_local_cert(&mut ctx, cert, key)?;
    }
    ctx.set_options(ctx_options(o));
    let (min, max) = proto_range(o);
    if ctx.set_min_proto_version(Some(min)).is_err() {
        return Err("Failed to set minimum TLS protocol version".to_string());
    }
    if ctx.set_max_proto_version(Some(max)).is_err() {
        return Err("Failed to set maximum TLS protocol version".to_string());
    }
    ctx.set_mode(ctx_mode());
    let mut ssl = openssl::ssl::Ssl::new(&ctx.build())
        .map_err(|e| format!("SSL handle creation failure: {e}"))?;
    if o.sni_enabled
        && let Some(name) = &o.peer_name
        && !name.is_empty()
    {
        ssl.set_hostname(name).ok();
    }
    Ok(ssl)
}

/// xp_ssl.c passes the level through unchecked; a negative value behaves as
/// no constraints, which 0 also requests.
fn set_security_level_raw(ctx: &mut openssl::ssl::SslContextBuilder, level: i64) {
    ctx.set_security_level(level.clamp(0, u32::MAX as i64) as u32);
}

/// The CA names `SSL_load_client_CA_file` would give a server's cafile;
/// None when no cert parses.
fn ca_names_stack(o: &TlsOptions) -> Option<openssl::stack::Stack<openssl::x509::X509Name>> {
    let mut names = openssl::stack::Stack::<openssl::x509::X509Name>::new().ok()?;
    let mut any = false;
    for pem in &o.ca_certs {
        if let Ok(cert) = openssl::x509::X509::from_pem(pem)
            && let Ok(name) = cert.subject_name().to_owned()
            && names.push(name).is_ok()
        {
            any = true;
        }
    }
    any.then_some(names)
}

/// Load cert chain + private key into a server context builder, mirroring
/// `php_openssl_set_local_cert` / `php_openssl_create_sni_server_ctx`.
fn set_local_cert(
    ctx: &mut openssl::ssl::SslContextBuilder,
    cert: &str,
    key: &str,
) -> Result<(), String> {
    use openssl::ssl::SslFiletype;
    ctx.set_certificate_chain_file(std::path::Path::new(cert))
        .map_err(|_| {
            format!(
                "Unable to set local cert chain file `{cert}'; Check that your cafile/capath \
             settings include details of your certificate and its issuer"
            )
        })?;
    ctx.set_private_key_file(std::path::Path::new(key), SslFiletype::PEM)
        .map_err(|_| format!("Unable to set private key file `{key}'"))?;
    Ok(())
}

/// Build the server `Ssl`; `local_cert` (/ `local_pk`) must load when given.
fn server_ssl(o: &TlsOptions) -> Result<openssl::ssl::Ssl, String> {
    use openssl::ssl::{SslMethod, SslVerifyMode};
    let cert = o.local_cert.as_deref().unwrap_or("");
    // the crate's file setters unwrap a CString: a NUL path is reported by
    // the caller instead of panicking here
    if cert.len() > 1024 || cert.contains('\0') {
        return Err(format!(
            "Unable to get real path of certificate file `{cert}'"
        ));
    }
    let mut ctx = openssl::ssl::SslContext::builder(SslMethod::tls_server())
        .map_err(|e| format!("SSL context creation failure: {e}"))?;
    if o.verify_peer {
        let mut store = openssl::x509::store::X509StoreBuilder::new()
            .map_err(|e| format!("SSL context creation failure: {e}"))?;
        // php_openssl_enable_peer_verification: a server's cafile also feeds
        // the acceptable-CA list sent in the CertificateRequest
        if o.ca_path.is_some() {
            let Some(names) = ca_names_stack(o) else {
                return Err("SSL: failed loading CA names from cafile".to_string());
            };
            ctx.set_client_ca_list(names);
        }
        for pem in &o.ca_certs {
            if let Ok(cert) = openssl::x509::X509::from_pem(pem) {
                let _ = store.add_cert(cert);
            }
        }
        if let Some(d) = &o.capath
            && let Ok(lookup) = store.add_lookup(openssl::x509::store::X509Lookup::hash_dir())
        {
            let _ = lookup.add_dir(d, openssl::ssl::SslFiletype::PEM);
        }
        ctx.set_cert_store(store.build());
        install_verify_callback(&mut ctx, o.allow_self_signed, o.verify_depth);
    } else {
        ctx.set_verify(SslVerifyMode::NONE);
    }
    let cipher_list = o.ciphers.as_deref().unwrap_or(DEFAULT_CIPHERS);
    if ctx.set_cipher_list(cipher_list).is_err() {
        return Err(String::new());
    }
    // xp_ssl.c applies the level before loading the certificate: a weak cert
    // loads at level 0 and is refused at the default one
    if let Some(level) = o.security_level {
        set_security_level_raw(&mut ctx, level);
    }
    if !cert.is_empty() {
        // xp_ssl.c loads the key from local_pk when set, else from the
        // certificate path it just resolved
        let key = o.local_pk.as_deref().unwrap_or(cert);
        set_local_cert(&mut ctx, cert, key)?;
    }
    if let Some(dh_path) = &o.dh_param {
        let pem = std::fs::read(dh_path).map_err(|_| "Invalid dh_param".to_string())?;
        let dh = openssl::dh::Dh::params_from_pem(&pem)
            .map_err(|_| "Failed reading DH params".to_string())?;
        ctx.set_tmp_dh(&dh)
            .map_err(|_| "Failed assigning DH params".to_string())?;
    }
    ctx.set_options(ctx_options(o));
    let (min, max) = proto_range(o);
    if ctx.set_min_proto_version(Some(min)).is_err() {
        return Err("Failed to set minimum TLS protocol version".to_string());
    }
    if ctx.set_max_proto_version(Some(max)).is_err() {
        return Err("Failed to set maximum TLS protocol version".to_string());
    }
    ctx.set_mode(ctx_mode());
    // php_openssl_enable_server_sni: one SSL_CTX per host name, swapped in by
    // the servername callback (a non-match keeps the base context).
    if o.sni_enabled && !o.sni_server_certs.is_empty() {
        let mut map = std::collections::HashMap::new();
        for (name, cert, key) in &o.sni_server_certs {
            let mut sctx = openssl::ssl::SslContext::builder(SslMethod::tls_server())
                .map_err(|_| "Failed to create the SSL context".to_string())?;
            set_local_cert(&mut sctx, cert, key).map_err(|e| match e {
                m if m.starts_with("Unable to set local cert chain file") => {
                    format!(
                        "Failed setting local cert chain file `{}'; check that your cafile/capath settings include details of your certificate and its issuer",
                        cert
                    )
                }
                m if m.starts_with("Unable to set private key file") => {
                    format!("Failed setting private key from file `{key}'")
                }
                m => m,
            })?;
            if o.verify_peer {
                let mut store = openssl::x509::store::X509StoreBuilder::new()
                    .map_err(|e| format!("SSL context creation failure: {e}"))?;
                for pem in &o.ca_certs {
                    if let Ok(cert) = openssl::x509::X509::from_pem(pem) {
                        let _ = store.add_cert(cert);
                    }
                }
                sctx.set_cert_store(store.build());
                // the CA-names list travels with the ctx the CertificateRequest
                // is sent from (bug80770)
                if o.ca_path.is_some()
                    && let Some(names) = ca_names_stack(o)
                {
                    sctx.set_client_ca_list(names);
                }
                install_verify_callback(&mut sctx, o.allow_self_signed, o.verify_depth);
            }
            map.insert(name.clone(), sctx.build());
        }
        ctx.set_servername_callback(move |ssl, _alert| {
            use openssl::ssl::NameType;
            let Some(name) = ssl.servername(NameType::HOST_NAME) else {
                return Ok(());
            };
            for (pattern, sctx) in &map {
                if wildcard_name_match(name, pattern) {
                    let _ = ssl.set_ssl_context(sctx);
                    return Ok(());
                }
            }
            Ok(())
        });
    }
    openssl::ssl::Ssl::new(&ctx.build()).map_err(|e| format!("SSL handle creation failure: {e}"))
}

/// `php_openssl_matches_wildcard_name` (xp_ssl.c:412): case-insensitive, a
/// `*` only in the left-most component, matching any run without dots.
fn wildcard_name_match(subject: &str, pattern: &str) -> bool {
    if subject.eq_ignore_ascii_case(pattern) {
        return true;
    }
    let Some(star) = pattern.find('*') else {
        return false;
    };
    // the wildcard must be in the left-most component
    if pattern[..star].contains('.') {
        return false;
    }
    let prefix = &pattern[..star];
    let suffix = &pattern[star + 1..];
    if !prefix.is_empty()
        && !subject[..prefix.len().min(subject.len())].eq_ignore_ascii_case(prefix)
    {
        return false;
    }
    if subject.len() < prefix.len() {
        return false;
    }
    if suffix.len() + prefix.len() <= subject.len() {
        let tail = &subject[subject.len() - suffix.len()..];
        return tail.eq_ignore_ascii_case(suffix)
            && !subject[prefix.len()..subject.len() - suffix.len()].contains('.');
    }
    false
}

/// A failure of the TLS setup or handshake: (errno, OpenSSL text, warning).
/// The warning is the message php_openssl_handle_ssl_error (or the setup
/// step) would emit; the errno carries ETIMEDOUT for the handshake timeout.
pub type TlsResult = Result<TlsStream, (i32, String, String)>;

/// Drive SSL_connect/SSL_accept to completion, polling with a shared deadline
/// (xp_ssl.c's enable_crypto loop with `has_timeout`).
fn drive_handshake(
    s: &mut openssl::ssl::SslStream<std::net::TcpStream>,
    client: bool,
    timeout: Option<std::time::Duration>,
) -> Result<(), (i32, String, String)> {
    let fd = {
        use std::os::unix::io::AsRawFd;
        s.get_ref().as_raw_fd()
    };
    let deadline = timeout.map(|t| std::time::Instant::now() + t);
    loop {
        let r = if client { s.connect() } else { s.accept() };
        match r {
            Ok(()) => return Ok(()),
            Err(e) => match e.code() {
                ErrorCode::WANT_READ | ErrorCode::WANT_WRITE => {
                    let write = e.code() == ErrorCode::WANT_WRITE;
                    let wait =
                        deadline.map(|d| d.saturating_duration_since(std::time::Instant::now()));
                    if deadline.is_some() && wait.is_some_and(|w| w.is_zero()) {
                        return Err((
                            libc::ETIMEDOUT,
                            String::new(),
                            "SSL: Handshake timed out".to_string(),
                        ));
                    }
                    let wait = wait.unwrap_or_else(|| {
                        std::time::Duration::from_secs(DEFAULT_SOCKET_TIMEOUT as u64)
                    });
                    match poll_ready(fd, write, Some(wait)) {
                        Ok(true) => {}
                        Ok(false) => {
                            return Err((
                                libc::ETIMEDOUT,
                                String::new(),
                                "SSL: Handshake timed out".to_string(),
                            ));
                        }
                        Err(err) => {
                            return Err((0, String::new(), format!("SSL: {}", raw_strerror(&err))));
                        }
                    }
                }
                // ZERO_RETURN: the C retries nothing and reports nothing
                ErrorCode::ZERO_RETURN => return Err((0, String::new(), String::new())),
                _ => return Err((0, String::new(), ssl_error_message(&e))),
            },
        }
    }
}

/// Wrap a connected TCP stream in TLS.  `Err` carries the failure the
/// reference would print: (errno, OpenSSL error text, outer message).
pub fn tls_handshake(
    stream: TcpStream,
    server_name: &[u8],
    o: &TlsOptions,
    timeout: Option<std::time::Duration>,
) -> TlsResult {
    let std_stream = match stream.into_std() {
        Ok(s) => s,
        Err(e) => return Err((0, String::new(), format!("{e}"))),
    };
    // when the context names no peer, the URL's host is the SNI name
    let mut o2 = o.clone();
    if o2.peer_name.is_none() {
        o2.peer_name = Some(String::from_utf8_lossy(server_name).into_owned());
    }
    let ssl = match client_ssl(&o2) {
        Ok(s) => s,
        Err(e) => return Err((0, String::new(), e)),
    };
    let mut s = match openssl::ssl::SslStream::new(ssl, std_stream) {
        Ok(s) => s,
        Err(e) => return Err((0, error_text(&e), "SSL operation failed".to_string())),
    };
    drive_handshake(&mut s, true, timeout)?;
    Ok(TlsStream { inner: s })
}

/// The server side of `tls_handshake`, used by `stream_socket_accept` on an
/// `ssl://` listener.
pub fn tls_accept(
    stream: TcpStream,
    o: &TlsOptions,
    timeout: Option<std::time::Duration>,
) -> TlsResult {
    let std_stream = match stream.into_std() {
        Ok(s) => s,
        Err(e) => {
            crate::builtins::openssl_reneg::discard();
            return Err((0, String::new(), format!("{e}")));
        }
    };
    let ssl = match server_ssl(o) {
        Ok(s) => s,
        Err(e) => {
            crate::builtins::openssl_reneg::discard();
            return Err((0, String::new(), e));
        }
    };
    let mut s = match openssl::ssl::SslStream::new(ssl, std_stream) {
        Ok(s) => s,
        Err(e) => {
            crate::builtins::openssl_reneg::discard();
            return Err((0, error_text(&e), "SSL operation failed".to_string()));
        }
    };
    let ptr = crate::builtins::openssl_reneg::key(s.ssl());
    crate::builtins::openssl_reneg::arm(s.ssl(), o.reneg_limit, o.reneg_window);
    if let Err(e) = drive_handshake(&mut s, false, timeout) {
        crate::builtins::openssl_reneg::forget(ptr);
        return Err(e);
    }
    Ok(TlsStream { inner: s })
}

/// One step of a handshake on a non-blocking stream (xp_ssl.c's
/// `stream_socket_enable_crypto` returning 0 for "in progress").
pub enum HandshakeStep {
    /// The handshake finished; the session is ready.
    Done(TlsStream),
    /// In progress; the peer's flight has not fully arrived yet (bool = the
    /// session wants writability).
    Want(PendingTls, bool),
    /// A hard failure; the warning text is Zend-shaped (empty for ZERO_RETURN).
    Failed(String),
}

/// A TLS session whose handshake is driven one poll at a time.  The caller
/// keeps it on the stream between `stream_socket_enable_crypto` calls.
pub struct PendingTls {
    stream: openssl::ssl::SslStream<std::net::TcpStream>,
    client: bool,
}

impl PendingTls {
    /// Start a client handshake; the socket must be non-blocking.
    pub fn client(stream: TcpStream, server_name: &[u8], o: &TlsOptions) -> Result<Self, String> {
        let std_stream = stream.into_std().map_err(|e| format!("{e}"))?;
        let mut o2 = o.clone();
        if o2.peer_name.is_none() {
            o2.peer_name = Some(String::from_utf8_lossy(server_name).into_owned());
        }
        let ssl = client_ssl(&o2)?;
        let stream = openssl::ssl::SslStream::new(ssl, std_stream)
            .map_err(|e| format!("SSL operation failed: {e}"))?;
        Ok(Self {
            stream,
            client: true,
        })
    }

    /// Start a server handshake; the socket must be non-blocking.
    pub fn server(stream: TcpStream, o: &TlsOptions) -> Result<Self, String> {
        let std_stream = match stream.into_std() {
            Ok(s) => s,
            Err(e) => {
                crate::builtins::openssl_reneg::discard();
                return Err(format!("{e}"));
            }
        };
        let ssl = match server_ssl(o) {
            Ok(s) => s,
            Err(e) => {
                crate::builtins::openssl_reneg::discard();
                return Err(e);
            }
        };
        let stream = match openssl::ssl::SslStream::new(ssl, std_stream) {
            Ok(s) => s,
            Err(e) => {
                crate::builtins::openssl_reneg::discard();
                return Err(format!("SSL operation failed: {e}"));
            }
        };
        crate::builtins::openssl_reneg::arm(stream.ssl(), o.reneg_limit, o.reneg_window);
        Ok(Self {
            stream,
            client: false,
        })
    }

    /// Drive the handshake once, mapping WANT_* to the readiness the caller
    /// should poll for.
    pub fn step(mut self) -> HandshakeStep {
        let r = if self.client {
            self.stream.connect()
        } else {
            self.stream.accept()
        };
        match r {
            Ok(()) => HandshakeStep::Done(TlsStream { inner: self.stream }),
            Err(e) => match e.code() {
                ErrorCode::WANT_READ => HandshakeStep::Want(self, false),
                ErrorCode::WANT_WRITE => HandshakeStep::Want(self, true),
                other => {
                    let ptr = crate::builtins::openssl_reneg::key(self.stream.ssl());
                    crate::builtins::openssl_reneg::forget(ptr);
                    if other == ErrorCode::ZERO_RETURN {
                        HandshakeStep::Failed(String::new())
                    } else {
                        HandshakeStep::Failed(ssl_error_message(&e))
                    }
                }
            },
        }
    }

    pub fn raw_fd(&self) -> std::os::unix::io::RawFd {
        use std::os::unix::io::AsRawFd;
        self.stream.get_ref().as_raw_fd()
    }
}

/// `strerror` for the io error's raw os error, without the "(os error N)"
/// suffix Rust's Display adds (php_socket_strerror's plain text).
fn raw_strerror(err: &io::Error) -> String {
    match err.raw_os_error() {
        Some(code) => {
            // std formats os errors as "strerror text (os error N)": the
            // text is strerror's own, which is what php_socket_strerror prints
            let shown = io::Error::from_raw_os_error(code).to_string();
            match shown.strip_suffix(&format!(" (os error {code})")) {
                Some(text) => text.to_string(),
                None => shown,
            }
        }
        None => "Unknown error".to_string(),
    }
}

/// The default branch of php_openssl_handle_ssl_error.
fn with_queue(code: i32, queue: &str) -> String {
    if queue.is_empty() {
        format!("SSL operation failed with code {code}. ")
    } else if queue.contains("no shared cipher") {
        "SSL_R_NO_SHARED_CIPHER: no suitable shared cipher could be used.  \
         This could be because the server is missing an SSL certificate \
         (local_cert context option)"
            .to_string()
    } else {
        format!("SSL operation failed with code {code}. OpenSSL Error messages:\n{queue}")
    }
}

/// Build the message from the ssl::Error a single handshake step produced.
fn ssl_error_message(e: &openssl::ssl::Error) -> String {
    let code = e.code();
    if code == ErrorCode::SYSCALL {
        if let Some(io) = e.io_error() {
            return format!("SSL: {}", raw_strerror(io));
        }
        let text = e.ssl_error().map(error_text).unwrap_or_default();
        if text.is_empty() {
            // ERR queue was empty and the syscall failed without an errno the
            // crate kept: the C's "unexpected end of file" form
            return "SSL: fatal protocol error".to_string();
        }
        return with_queue(code.as_raw(), &text);
    }
    with_queue(
        code.as_raw(),
        &e.ssl_error().map(error_text).unwrap_or_default(),
    )
}

/// Drain OpenSSL's error queue into xp_ssl.c's shape: one line per error,
/// joined by newlines, plus the errno of the last system error.
pub fn take_error_queue() -> (i32, String) {
    let mut lines = Vec::new();
    while let Some(e) = openssl::error::Error::get() {
        lines.push(error_line(&e));
    }
    (0, lines.join("\n"))
}

/// `ERR_error_string_n`: "error:%08lX:lib::reason" (OpenSSL 3 leaves the
/// function name out and appends no data).
fn error_line(e: &openssl::error::Error) -> String {
    format!(
        "error:{:08X}:{}::{}",
        e.code(),
        e.library().unwrap_or(""),
        e.reason().unwrap_or("")
    )
}

fn error_text(e: &openssl::error::ErrorStack) -> String {
    e.errors()
        .iter()
        .map(error_line)
        .collect::<Vec<_>>()
        .join("\n")
}
