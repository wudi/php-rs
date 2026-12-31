//! TCP/TLS byte transport with a cursor read buffer and a reusable write buffer.

use std::io::{Read, Write};
use std::net::{Shutdown, TcpStream, ToSocketAddrs};
use std::os::fd::AsRawFd;
use std::time::{Duration, Instant};

use super::error::{AmqpError, ConnectParams, Result, SOCKET_ERROR, deadline_after, timeout_opt};
use super::wire::{self, Frame};

const READ_CHUNK: usize = 16 * 1024;
const SHRINK_ABOVE: usize = 256 * 1024;

enum Stream {
    Plain(TcpStream),
    #[cfg(feature = "native-openssl")]
    Tls(Box<openssl::ssl::SslStream<TcpStream>>),
}

impl Stream {
    fn tcp(&self) -> &TcpStream {
        match self {
            Self::Plain(s) => s,
            #[cfg(feature = "native-openssl")]
            Self::Tls(s) => s.get_ref(),
        }
    }

    /// Whether decrypted bytes are waiting inside the TLS layer.
    fn has_pending(&self) -> bool {
        match self {
            Self::Plain(_) => false,
            #[cfg(feature = "native-openssl")]
            Self::Tls(s) => s.ssl().pending() > 0,
        }
    }
}

fn retry_interrupted<T>(mut op: impl FnMut() -> std::io::Result<T>) -> std::io::Result<T> {
    loop {
        match op() {
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            other => return other,
        }
    }
}

impl Read for Stream {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        retry_interrupted(|| match self {
            Self::Plain(s) => s.read(buf),
            #[cfg(feature = "native-openssl")]
            Self::Tls(s) => s.read(buf),
        })
    }
}

impl Write for Stream {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        retry_interrupted(|| match self {
            Self::Plain(s) => s.write(buf),
            #[cfg(feature = "native-openssl")]
            Self::Tls(s) => s.write(buf),
        })
    }

    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Self::Plain(_) => Ok(()),
            #[cfg(feature = "native-openssl")]
            Self::Tls(s) => retry_interrupted(|| s.flush()),
        }
    }
}

pub(crate) struct Transport {
    stream: Stream,
    /// Initialized storage; `start..end` holds unread bytes.
    read_buf: Vec<u8>,
    start: usize,
    end: usize,
    write_buf: Vec<u8>,
    write_timeout: Option<Duration>,
}

impl Transport {
    pub fn connect(params: &ConnectParams) -> Result<Self> {
        let given = |p: &Option<Vec<u8>>| p.as_ref().is_some_and(|p| !p.is_empty());
        if (given(&params.cert) || given(&params.key)) && !params.wants_tls() {
            return Err(AmqpError::invalid(
                "Socket error: a TLS client certificate or key was configured without a CA certificate (cacert or default_ca); refusing to fall back to an unencrypted connection.",
            ));
        }
        let host = String::from_utf8_lossy(&params.host);
        let tcp = connect_tcp(&host, params.port, params.connect_timeout)?;
        let mut transport = Self {
            stream: maybe_tls(tcp, params)?,
            read_buf: vec![0; READ_CHUNK],
            start: 0,
            end: 0,
            write_buf: Vec::with_capacity(4096),
            write_timeout: None,
        };
        transport.set_write_timeout(timeout_opt(params.write_timeout))?;
        Ok(transport)
    }

    pub fn set_write_timeout(&mut self, timeout: Option<Duration>) -> Result<()> {
        if self.write_timeout != timeout {
            match self.stream.tcp().set_write_timeout(timeout) {
                // macOS returns EINVAL after the peer closed; the next I/O
                // reports that.
                Err(e) if e.kind() != std::io::ErrorKind::InvalidInput => return Err(e.into()),
                _ => self.write_timeout = timeout,
            }
        }
        Ok(())
    }

    pub fn clone_tcp(&self) -> std::io::Result<TcpStream> {
        self.stream.tcp().try_clone()
    }

    pub fn has_buffered_input(&self) -> bool {
        self.start < self.end || self.stream.has_pending()
    }

    /// Whether the peer is still there, without consuming input.
    pub fn is_alive(&self) -> bool {
        let tcp = self.stream.tcp();
        match crate::net::poll_ready(tcp.as_raw_fd(), false, Some(Duration::ZERO)) {
            Ok(false) => true,
            Ok(true) => tcp.peek(&mut [0]).is_ok_and(|n| n > 0),
            Err(_) => false,
        }
    }

    pub fn shutdown(&self) {
        let _ = self.stream.tcp().shutdown(Shutdown::Both);
    }

    /// The buffer for building the next write. Callers clear it first.
    pub fn write_buf(&mut self) -> &mut Vec<u8> {
        &mut self.write_buf
    }

    pub fn flush(&mut self) -> Result<()> {
        self.stream.write_all(&self.write_buf)?;
        self.stream.flush()?;
        self.write_buf.clear();
        if self.write_buf.capacity() > SHRINK_ABOVE {
            self.write_buf.shrink_to(READ_CHUNK);
        }
        Ok(())
    }

    pub fn write_all(&mut self, data: &[u8]) -> Result<()> {
        self.stream.write_all(data)?;
        self.stream.flush()?;
        Ok(())
    }

    /// Read more bytes. A zero timeout polls; `None` blocks.
    pub fn fill(&mut self, timeout: Option<Duration>) -> Result<()> {
        if let Some(timeout) = timeout
            && !self.stream.has_pending()
        {
            // poll() counts whole milliseconds and truncates.
            let wait = Duration::from_millis(timeout.as_micros().div_ceil(1000) as u64);
            if !crate::net::poll_ready(self.stream.tcp().as_raw_fd(), false, Some(wait))? {
                return Err(AmqpError::timeout());
            }
        }
        if self.start == self.end {
            self.start = 0;
            self.end = 0;
            if self.read_buf.len() > SHRINK_ABOVE {
                self.read_buf.truncate(READ_CHUNK);
                self.read_buf.shrink_to_fit();
            }
        } else if self.read_buf.len() - self.end < READ_CHUNK / 4 {
            self.read_buf.copy_within(self.start..self.end, 0);
            self.end -= self.start;
            self.start = 0;
            if self.read_buf.len() - self.end < READ_CHUNK / 4 {
                self.read_buf.resize(self.read_buf.len() * 2, 0);
            }
        }
        let n = self.stream.read(&mut self.read_buf[self.end..])?;
        if n == 0 {
            return Err(AmqpError::io(SOCKET_ERROR));
        }
        self.end += n;
        Ok(())
    }

    /// The next complete buffered frame, left in the buffer.
    pub fn peek_frame(&self, frame_max: u32) -> Result<Option<wire::FrameView<'_>>> {
        Ok(wire::try_parse_frame_view(
            &self.read_buf[self.start..self.end],
            frame_max,
        )?)
    }

    pub fn consume(&mut self, used: usize) {
        self.start += used;
    }
}

pub(crate) fn owned_frame(kind: u8, channel: u16, payload: &[u8]) -> Frame {
    Frame {
        kind,
        channel,
        payload: payload.to_vec(),
        stale: false,
    }
}

fn connect_tcp(host: &str, port: u16, timeout: f64) -> Result<TcpStream> {
    let addrs: Vec<_> = (host, port)
        .to_socket_addrs()
        .map_err(|_| {
            AmqpError::invalid("Socket error: could not connect to host, hostname lookup failed")
        })?
        .collect();
    if addrs.is_empty() {
        return Err(AmqpError::invalid(format!(
            "Socket error: could not connect to host, No address associated with hostname ({host})"
        )));
    }
    let deadline = deadline_after(timeout_opt(timeout));
    let timed_out = || AmqpError::io("Socket error: could not connect to host, request timed out");
    let mut last = AmqpError::io("Socket error: could not connect to host, connection failed");
    for addr in addrs {
        let result = match deadline.map(|d| d.saturating_duration_since(Instant::now())) {
            Some(left) if left.is_zero() => return Err(timed_out()),
            Some(left) => TcpStream::connect_timeout(&addr, left),
            None => TcpStream::connect(addr),
        };
        match result {
            Ok(s) => {
                let _ = s.set_nodelay(true);
                return Ok(s);
            }
            Err(e) if e.kind() == std::io::ErrorKind::TimedOut => last = timed_out(),
            Err(e) => {
                last = AmqpError::io(format!("Socket error: could not connect to host, {e}"));
            }
        }
    }
    Err(last)
}

fn maybe_tls(tcp: TcpStream, params: &ConnectParams) -> Result<Stream> {
    if !params.wants_tls() {
        return Ok(Stream::Plain(tcp));
    }
    #[cfg(feature = "native-openssl")]
    {
        tls_handshake(tcp, params)
    }
    #[cfg(not(feature = "native-openssl"))]
    {
        let _ = tcp;
        Err(AmqpError::invalid(
            "TLS connections require the native-openssl engine feature",
        ))
    }
}

#[cfg(feature = "native-openssl")]
fn path_str(path: &[u8]) -> Result<&str> {
    std::str::from_utf8(path).map_err(|_| AmqpError::invalid("TLS path is not valid UTF-8"))
}

#[cfg(feature = "native-openssl")]
fn tls_handshake(tcp: TcpStream, params: &ConnectParams) -> Result<Stream> {
    use openssl::ssl::{SslConnector, SslMethod, SslVerifyMode};
    let mut builder = SslConnector::builder(SslMethod::tls())
        .map_err(|e| AmqpError::invalid(format!("TLS setup failed: {e}")))?;
    if params.verify {
        builder.set_verify(SslVerifyMode::PEER);
    } else {
        builder.set_verify(SslVerifyMode::NONE);
    }
    if params.default_ca {
        builder
            .set_default_verify_paths()
            .map_err(|e| AmqpError::invalid(format!("TLS CA setup failed: {e}")))?;
    }
    if let Some(path) = params.cacert.as_deref().filter(|p| !p.is_empty()) {
        builder
            .set_ca_file(path_str(path)?)
            .map_err(|_| AmqpError::invalid("Socket error: could not set CA certificate."))?;
    }
    if let (Some(cert), Some(key)) = (
        params.cert.as_deref().filter(|p| !p.is_empty()),
        params.key.as_deref().filter(|p| !p.is_empty()),
    ) {
        builder
            .set_certificate_file(path_str(cert)?, openssl::ssl::SslFiletype::PEM)
            .map_err(|e| {
                AmqpError::invalid(format!("Socket error: could not set client cert, {e}"))
            })?;
        builder
            .set_private_key_file(path_str(key)?, openssl::ssl::SslFiletype::PEM)
            .map_err(|e| {
                AmqpError::invalid(format!("Socket error: could not set client cert, {e}"))
            })?;
    }
    let connector = builder.build();
    let host = String::from_utf8_lossy(&params.host);
    let mut ssl = connector
        .configure()
        .map_err(|e| AmqpError::invalid(format!("TLS setup failed: {e}")))?;
    if !params.verify {
        ssl.set_verify_hostname(false);
    }
    let ssl = ssl
        .into_ssl(&host)
        .map_err(|e| AmqpError::invalid(format!("TLS setup failed: {e}")))?;
    let _ = tcp.set_read_timeout(Some(super::error::handshake_timeout(params)));
    let mut stream = openssl::ssl::SslStream::new(ssl, tcp)
        .map_err(|e| AmqpError::invalid(format!("TLS setup failed: {e}")))?;
    stream
        .connect()
        .map_err(|e| AmqpError::io(format!("TLS handshake failed: {e}")))?;
    let _ = stream.get_ref().set_read_timeout(None);
    Ok(Stream::Tls(Box::new(stream)))
}

#[cfg(test)]
mod tests {
    use super::wire::WireError;
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::thread;

    #[test]
    fn cursor_buffer_reads_split_frame() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let frame = wire::encode_frame(wire::FRAME_METHOD, 1, b"abcd");
        thread::spawn(move || {
            let (mut sock, _) = listener.accept().unwrap();
            sock.write_all(&frame[..3]).unwrap();
            thread::sleep(Duration::from_millis(20));
            sock.write_all(&frame[3..]).unwrap();
            let mut sink = [0u8; 8];
            let _ = sock.read(&mut sink);
        });
        let params = ConnectParams {
            host: b"127.0.0.1".to_vec(),
            port: addr.port(),
            ..ConnectParams::default()
        };
        let mut transport = Transport::connect(&params).unwrap();
        let frame = loop {
            if let Some((kind, channel, payload, used)) =
                transport.peek_frame(wire::DEFAULT_FRAME_MAX).unwrap()
            {
                let frame = owned_frame(kind, channel, payload);
                transport.consume(used);
                break frame;
            }
            transport.fill(Some(Duration::from_secs(5))).unwrap();
        };
        assert_eq!(frame.kind, wire::FRAME_METHOD);
        assert_eq!(frame.channel, 1);
        assert_eq!(frame.payload, b"abcd");
        assert!(
            transport
                .fill(Some(Duration::ZERO))
                .unwrap_err()
                .is_timeout()
        );
        assert!(!transport.has_buffered_input());
    }

    #[test]
    fn rejects_oversized_frame_header() {
        let mut buf = vec![wire::FRAME_METHOD, 0, 1];
        buf.extend_from_slice(&(wire::ABS_FRAME_MAX + 1).to_be_bytes());
        assert_eq!(
            wire::try_parse_frame_view(&buf, wire::DEFAULT_FRAME_MAX),
            Err(WireError::TooLarge)
        );
    }

    #[test]
    fn cert_without_ca_is_rejected() {
        let params = ConnectParams {
            cert: Some(b"/tmp/client.pem".to_vec()),
            key: Some(b"/tmp/client.key".to_vec()),
            ..ConnectParams::default()
        };
        let err = match Transport::connect(&params) {
            Ok(_) => panic!("expected TLS cert without CA to fail"),
            Err(e) => e,
        };
        assert!(err.message.contains("without a CA certificate"));
    }
}
