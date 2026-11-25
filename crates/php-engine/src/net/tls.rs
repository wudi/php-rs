//! OpenSSL TLS backend shared by socket transports and FTP-SSL.

use super::{DEFAULT_SOCKET_TIMEOUT, poll_ready};
use crate::zval::{ZStr, Zval};
use openssl::ssl::{ErrorCode, SslVersion};
use std::io;
use tokio::net::TcpStream;

/// The `ssl` context options that change TLS setup (xp_ssl.c).
#[derive(Default, Clone)]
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
    /// `cafile` / `capath`; without them the default store paths are used.
    pub cafile: Option<String>,
    pub capath: Option<String>,
    /// `security_level` (xp_ssl.c:1658) and the `crypto_method` bitmask,
    /// which bounds the protocol versions.
    pub security_level: Option<i64>,
    pub crypto_method: Option<i64>,
    /// `capture_peer_cert` / `capture_peer_cert_chain` stream metadata.
    pub capture_peer_cert: bool,
    pub capture_peer_cert_chain: bool,
    /// `peer_fingerprint`: a hash name or `[name => hash]` pairs.
    pub peer_fingerprint: Option<Zval>,
    /// `alpn_protocols`, comma separated.
    pub alpn_protocols: Option<String>,
    /// Enables the implicit verify_peer/verify_peer_name defaults of a client,
    /// and names the function the policy warnings come from.
    pub is_client: bool,
    pub fname: &'static str,
}

impl TlsOptions {
    /// OpenSSL's defaults: a client verifies both the chain and the name.
    pub fn client_default() -> TlsOptions {
        TlsOptions {
            verify_peer: true,
            verify_peer_name: true,
            sni_enabled: true,
            is_client: true,
            fname: "stream_socket_client",
            ..Default::default()
        }
    }

    /// A server does not verify the client unless `verify_peer` is set.
    pub fn server_default() -> TlsOptions {
        TlsOptions {
            sni_enabled: true,
            fname: "stream_socket_accept",
            ..Default::default()
        }
    }
}

/// The `STREAM_CRYPTO_METHOD_*` bits (ext/standard/php_network.h).
// php_stream_transport.h: the protocol bits start at 1<<1, and bit 0 marks a
// client.
const CRYPTO_SSL2: i64 = 1 << 1;
const CRYPTO_SSL3: i64 = 1 << 2;
const CRYPTO_TLS10: i64 = 1 << 3;
const CRYPTO_TLS11: i64 = 1 << 4;
const CRYPTO_TLS12: i64 = 1 << 5;
const CRYPTO_TLS13: i64 = 1 << 6;
const CRYPTO_IS_CLIENT: i64 = 1;
const CRYPTO_ANY: i64 = (1 << 1) | (1 << 2) | (1 << 3) | (1 << 4) | (1 << 5) | (1 << 6);

/// `php_openssl_get_min_proto_version` / `_max_` (xp_ssl.c:1150): the enabled
/// versions become one inclusive range; SSLv2 has no bound in OpenSSL 3.
fn proto_range(method: i64) -> (Option<SslVersion>, Option<SslVersion>) {
    let has = |b: i64| method & b != 0;
    let min = if has(CRYPTO_SSL2) || has(CRYPTO_SSL3) {
        // SSLv2/SSLv3 are not compiled into OpenSSL 3: a range that starts
        // there simply has no lower bound, and OpenSSL refuses the handshake
        // (which is exactly what the reference's test expectations record).
        None
    } else if has(CRYPTO_TLS10) {
        Some(SslVersion::TLS1)
    } else if has(CRYPTO_TLS11) {
        Some(SslVersion::TLS1_1)
    } else if has(CRYPTO_TLS12) {
        Some(SslVersion::TLS1_2)
    } else if has(CRYPTO_TLS13) {
        Some(SslVersion::TLS1_3)
    } else {
        None
    };
    let max = if has(CRYPTO_TLS13) {
        Some(SslVersion::TLS1_3)
    } else if has(CRYPTO_TLS12) {
        Some(SslVersion::TLS1_2)
    } else if has(CRYPTO_TLS11) {
        Some(SslVersion::TLS1_1)
    } else if has(CRYPTO_TLS10) {
        Some(SslVersion::TLS1)
    } else if has(CRYPTO_SSL3) {
        Some(SslVersion::SSL3)
    } else if has(CRYPTO_SSL2) {
        Some(SslVersion::SSL3)
    } else {
        None
    };
    (min, max)
}

/// A connected, handshaken TLS session over a plain socket.  Reads and writes
/// complete synchronously; a zero timeout means "the caller already polled
/// the socket", so a `WANT_*` retries instead of failing.
pub struct TlsStream {
    inner: openssl::ssl::SslStream<std::net::TcpStream>,
}

impl TlsStream {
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

/// Retry a non-blocking SSL operation until it completes: a zero timeout
/// means "as long as the socket stays readable/writable" (the caller already
/// polled it), any other timeout is a per-syscall bound that
/// `stream_set_timeout` re-applies.
fn ssl_retry<T>(
    fd: std::os::unix::io::RawFd,
    mut f: impl FnMut() -> Result<T, openssl::ssl::Error>,
    timeout: Option<std::time::Duration>,
) -> io::Result<T> {
    loop {
        match f() {
            Ok(v) => return Ok(v),
            Err(e) => match e.code() {
                // the descriptor is non-blocking, so wait for the event the
                // session asked for (xp_ssl.c's php_pollfd_for)
                ErrorCode::WANT_READ | ErrorCode::WANT_WRITE => {
                    let write = e.code() == ErrorCode::WANT_WRITE;
                    // a zero timeout means "the caller already polled"; any
                    // other bound is how long the wait may last
                    let wait = timeout.unwrap_or(std::time::Duration::from_secs(
                        DEFAULT_SOCKET_TIMEOUT as u64,
                    ));
                    if wait.is_zero() {
                        if !poll_ready(fd, write, Some(std::time::Duration::ZERO))? {
                            return Err(io::Error::from_raw_os_error(libc::EAGAIN));
                        }
                        continue;
                    }
                    if !poll_ready(fd, write, Some(wait))? {
                        return Err(io::Error::from_raw_os_error(libc::ETIMEDOUT));
                    }
                }
                ErrorCode::ZERO_RETURN => {
                    return Err(io::Error::from_raw_os_error(libc::ECONNRESET));
                }
                _ => {
                    return Err(e
                        .into_io_error()
                        .unwrap_or_else(|e| io::Error::other(format!("{e:?}"))));
                }
            },
        }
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
    let mut loaded = false;
    if let Some(f) = &o.cafile
        && store
            .add_lookup(openssl::x509::store::X509Lookup::file())
            .and_then(|l| l.load_cert_file(std::path::Path::new(f), openssl::ssl::SslFiletype::PEM))
            .is_ok()
    {
        loaded = true;
    }
    if let Some(d) = &o.capath
        && let Ok(lookup) = store.add_lookup(openssl::x509::store::X509Lookup::hash_dir())
        && lookup.add_dir(d, openssl::ssl::SslFiletype::PEM).is_ok()
    {
        loaded = true;
    }
    if !loaded {
        let _ = store.set_default_paths();
    }
    ctx.set_cert_store(store.build());
    if o.verify_peer {
        ctx.set_verify(SslVerifyMode::PEER);
    } else {
        // SSL_VERIFY_NONE: the handshake continues past a bad chain; the
        // policy check below reports what PHP itself verifies.
        ctx.set_verify(SslVerifyMode::NONE);
    }
    if let Some(level) = o.security_level {
        ctx.set_security_level(level.clamp(0, 5) as u32);
    }
    let (min, max) = proto_range(o.crypto_method.unwrap_or(CRYPTO_ANY) & !CRYPTO_IS_CLIENT);
    if let Some(v) = min {
        ctx.set_min_proto_version(Some(v)).ok();
    }
    if let Some(v) = max {
        ctx.set_max_proto_version(Some(v)).ok();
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

/// Build the server `Ssl`; `local_cert` (/ `local_pk`) must load.
fn server_ssl(o: &TlsOptions) -> Result<openssl::ssl::Ssl, String> {
    use openssl::ssl::{SslFiletype, SslMethod, SslVerifyMode};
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
    if !cert.is_empty() {
        let cert_path = std::path::Path::new(cert);
        ctx.set_certificate_chain_file(cert_path).map_err(|_| {
            format!(
                "Unable to set local cert chain file `{cert}'; Check that your cafile/capath \
                 settings include details of your certificate and its issuer"
            )
        })?;
        // xp_ssl.c loads the key from local_pk when set, else from the
        // certificate path it just resolved
        let key = o.local_pk.as_deref().unwrap_or(cert);
        ctx.set_private_key_file(std::path::Path::new(key), SslFiletype::PEM)
            .map_err(|_| format!("Unable to set private key file `{key}'"))?;
    }
    if o.verify_peer {
        ctx.set_verify(SslVerifyMode::PEER);
    }
    if let Some(level) = o.security_level {
        ctx.set_security_level(level.clamp(0, 5) as u32);
    }
    let (min, max) = proto_range(o.crypto_method.unwrap_or(CRYPTO_ANY) & !CRYPTO_IS_CLIENT);
    if let Some(v) = min {
        ctx.set_min_proto_version(Some(v)).ok();
    }
    if let Some(v) = max {
        ctx.set_max_proto_version(Some(v)).ok();
    }
    openssl::ssl::Ssl::new(&ctx.build()).map_err(|e| format!("SSL handle creation failure: {e}"))
}

/// Wrap a connected TCP stream in TLS.  `Err` carries the failure the
/// reference would print: (errno, OpenSSL error text, outer message).
pub fn tls_handshake(
    stream: TcpStream,
    server_name: &[u8],
    o: &TlsOptions,
    timeout: Option<std::time::Duration>,
) -> Result<TlsStream, (i32, String, String)> {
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
    let fd = {
        use std::os::unix::io::AsRawFd;
        s.get_ref().as_raw_fd()
    };
    match ssl_retry(
        fd,
        || {
            s.connect()?;
            Ok(())
        },
        timeout,
    ) {
        Ok(()) => Ok(TlsStream { inner: s }),
        Err(err) => {
            if err.raw_os_error() == Some(libc::ETIMEDOUT) {
                return Err((
                    libc::ETIMEDOUT,
                    String::new(),
                    "SSL: Handshake timed out".to_string(),
                ));
            }
            let (_, text) = take_error_queue();
            Err((0, text, "SSL operation failed".to_string()))
        }
    }
}

/// The server side of `tls_handshake`, used by `stream_socket_accept` on an
/// `ssl://` listener.
pub fn tls_accept(
    stream: TcpStream,
    o: &TlsOptions,
    timeout: Option<std::time::Duration>,
) -> Result<TlsStream, (i32, String, String)> {
    let std_stream = match stream.into_std() {
        Ok(s) => s,
        Err(e) => return Err((0, String::new(), format!("{e}"))),
    };
    let ssl = match server_ssl(o) {
        Ok(s) => s,
        Err(e) => {
            return Err((0, String::new(), e));
        }
    };
    let mut s = match openssl::ssl::SslStream::new(ssl, std_stream) {
        Ok(s) => s,
        Err(e) => return Err((0, error_text(&e), "SSL operation failed".to_string())),
    };
    let fd = {
        use std::os::unix::io::AsRawFd;
        s.get_ref().as_raw_fd()
    };
    match ssl_retry(
        fd,
        || {
            s.accept()?;
            Ok(())
        },
        timeout,
    ) {
        Ok(()) => Ok(TlsStream { inner: s }),
        Err(err) => {
            if err.raw_os_error() == Some(libc::ETIMEDOUT) {
                return Err((
                    libc::ETIMEDOUT,
                    String::new(),
                    "SSL: Handshake timed out".to_string(),
                ));
            }
            let (_, text) = take_error_queue();
            Err((0, text, "SSL operation failed".to_string()))
        }
    }
}

/// Drain OpenSSL's error queue into xp_ssl.c's shape: one line per error,
/// joined by newlines, plus the errno of the last system error.
pub fn take_error_queue() -> (i32, String) {
    let mut lines = Vec::new();
    while let Some(e) = openssl::error::Error::get() {
        lines.push(format!("{e}"));
    }
    (0, lines.join("\n"))
}

fn error_text(e: &openssl::error::ErrorStack) -> String {
    e.errors()
        .iter()
        .map(|x| format!("{x}"))
        .collect::<Vec<_>>()
        .join("\n")
}
