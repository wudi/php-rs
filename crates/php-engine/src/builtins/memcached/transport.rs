//! TCP / Unix Domain Socket / UDP transport and server failure tracking via `socket2`.

use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs, UdpSocket};
#[cfg(unix)]
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

use socket2::{Domain, Protocol, Socket, Type};

use super::options::{Options, ResultCode};

pub enum ConnStream {
    Tcp(TcpStream),
    #[cfg(unix)]
    Unix(UnixStream),
    Udp(UdpSocket),
}

impl Read for ConnStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Tcp(s) => s.read(buf),
            #[cfg(unix)]
            Self::Unix(s) => s.read(buf),
            Self::Udp(s) => s.recv(buf),
        }
    }
}

impl Write for ConnStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Self::Tcp(s) => s.write(buf),
            #[cfg(unix)]
            Self::Unix(s) => s.write(buf),
            Self::Udp(s) => s.send(buf),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Self::Tcp(s) => s.flush(),
            #[cfg(unix)]
            Self::Unix(s) => s.flush(),
            Self::Udp(_) => Ok(()),
        }
    }
}

pub struct ServerEntry {
    pub host: String,
    pub port: u16,
    pub weight: u32,
    pub stream: Option<ConnStream>,
    pub sasl_authenticated: bool,
    pub failure_count: i64,
    pub next_retry: Option<Instant>,
    pub ejected: bool,
}

impl ServerEntry {
    pub fn new(host: String, port: u16, weight: u32) -> Self {
        Self {
            host,
            port,
            weight,
            stream: None,
            sasl_authenticated: false,
            failure_count: 0,
            next_retry: None,
            ejected: false,
        }
    }

    pub fn is_unix_socket(&self) -> bool {
        self.port == 0 && self.host.starts_with('/')
    }

    pub fn is_active(&self) -> bool {
        if self.ejected {
            if let Some(retry_at) = self.next_retry {
                return Instant::now() >= retry_at;
            }
            return false;
        }
        true
    }

    pub fn key_string(&self) -> String {
        if self.is_unix_socket() {
            self.host.clone()
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }

    pub fn disconnect(&mut self) {
        self.stream = None;
        self.sasl_authenticated = false;
    }

    pub fn record_success(&mut self) {
        self.failure_count = 0;
        self.ejected = false;
        self.next_retry = None;
    }

    pub fn record_failure(&mut self, opts: &Options) -> bool {
        self.disconnect();
        self.failure_count += 1;
        if (opts.auto_eject_hosts || opts.remove_failed_servers)
            && opts.server_failure_limit > 0
            && self.failure_count >= opts.server_failure_limit
        {
            self.ejected = true;
            let delay_s = if opts.dead_timeout_s > 0 {
                opts.dead_timeout_s
            } else {
                opts.retry_timeout_s.max(0)
            };
            self.next_retry = if delay_s > 0 {
                Some(Instant::now() + Duration::from_secs(delay_s as u64))
            } else {
                None
            };
            return true;
        }
        false
    }

    pub fn ensure_connected(
        &mut self,
        opts: &Options,
    ) -> Result<&mut ConnStream, (ResultCode, io::Error)> {
        if self.ejected {
            if let Some(retry_at) = self.next_retry {
                if Instant::now() < retry_at {
                    return Err((
                        ResultCode::ServerMarkedDead,
                        io::Error::new(io::ErrorKind::NotConnected, "Server is marked dead"),
                    ));
                }
                self.ejected = false;
                self.next_retry = None;
                self.failure_count = 0;
            } else {
                return Err((
                    ResultCode::ServerMarkedDead,
                    io::Error::new(io::ErrorKind::NotConnected, "Server is marked dead"),
                ));
            }
        }

        if self.stream.is_none() {
            let stream = connect_stream(&self.host, self.port, opts)?;
            self.stream = Some(stream);
            self.sasl_authenticated = false;
        }
        Ok(self.stream.as_mut().expect("stream connected"))
    }
}

fn connect_stream(
    host: &str,
    port: u16,
    opts: &Options,
) -> Result<ConnStream, (ResultCode, io::Error)> {
    #[cfg(unix)]
    if port == 0 && host.starts_with('/') {
        let stream = UnixStream::connect(host).map_err(|e| (ResultCode::ConnectionFailure, e))?;
        let _ = stream.set_read_timeout(opts.recv_timeout());
        let _ = stream.set_write_timeout(opts.send_timeout());
        return Ok(ConnStream::Unix(stream));
    }

    let addr: SocketAddr = (host, port)
        .to_socket_addrs()
        .map_err(|e| (ResultCode::HostLookupFailure, e))?
        .next()
        .ok_or_else(|| {
            (
                ResultCode::HostLookupFailure,
                io::Error::new(
                    io::ErrorKind::AddrNotAvailable,
                    "Host lookup returned no addresses",
                ),
            )
        })?;

    if opts.use_udp {
        let bind_addr = if addr.is_ipv6() {
            "[::]:0"
        } else {
            "0.0.0.0:0"
        };
        let sock = UdpSocket::bind(bind_addr)
            .map_err(|e| (ResultCode::ConnectionSocketCreateFailure, e))?;
        sock.connect(addr)
            .map_err(|e| (ResultCode::ConnectionFailure, e))?;
        let _ = sock.set_read_timeout(opts.recv_timeout());
        let _ = sock.set_write_timeout(opts.send_timeout());
        return Ok(ConnStream::Udp(sock));
    }

    let domain = if addr.is_ipv6() {
        Domain::IPV6
    } else {
        Domain::IPV4
    };
    let sock = Socket::new(domain, Type::STREAM, Some(Protocol::TCP))
        .map_err(|e| (ResultCode::ConnectionSocketCreateFailure, e))?;

    if opts.tcp_nodelay {
        let _ = sock.set_tcp_nodelay(true);
    }
    if opts.tcp_keepalive {
        let _ = sock.set_keepalive(true);
    }
    if opts.socket_send_size > 0 {
        let _ = sock.set_send_buffer_size(opts.socket_send_size as usize);
    }
    if opts.socket_recv_size > 0 {
        let _ = sock.set_recv_buffer_size(opts.socket_recv_size as usize);
    }

    let connect_res = match opts.connect_timeout() {
        Some(timeout) => sock.connect_timeout(&addr.into(), timeout),
        None => sock.connect(&addr.into()),
    };
    if let Err(e) = connect_res {
        let code = if e.kind() == io::ErrorKind::TimedOut {
            ResultCode::Timeout
        } else {
            ResultCode::ConnectionFailure
        };
        return Err((code, e));
    }

    let stream: TcpStream = sock.into();
    let _ = stream.set_read_timeout(opts.recv_timeout());
    let _ = stream.set_write_timeout(opts.send_timeout());
    Ok(ConnStream::Tcp(stream))
}
