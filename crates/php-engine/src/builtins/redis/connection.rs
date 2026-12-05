//! RESP transport on the engine's TCP, Unix socket, and TLS implementations.

use std::io::{self, Read, Write};
use std::time::Duration;

use redis::{Cmd, Parser, Value};

use crate::net::{self, Family, NetSocket, Sock};
use crate::vm::Vm;
use crate::zval::Zval;

pub(super) type Result<T> = std::result::Result<T, String>;

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(super) struct Endpoint {
    pub host: Vec<u8>,
    pub port: u16,
    pub unix: bool,
    pub tls: bool,
}

impl Endpoint {
    pub fn new(host: &[u8], port: u16) -> Self {
        let unix = host.starts_with(b"/") || host.starts_with(b"unix://");
        let tls = host.starts_with(b"tls://") || host.starts_with(b"ssl://");
        let host = host
            .strip_prefix(b"unix://")
            .or_else(|| host.strip_prefix(b"tls://"))
            .or_else(|| host.strip_prefix(b"ssl://"))
            .or_else(|| host.strip_prefix(b"tcp://"))
            .unwrap_or(host);
        let host = host
            .strip_prefix(b"[")
            .and_then(|host| host.strip_suffix(b"]"))
            .unwrap_or(host)
            .to_vec();
        Self {
            host,
            port,
            unix,
            tls,
        }
    }
}

pub(super) fn timeout(seconds: f64) -> Option<Duration> {
    (seconds > 0.0)
        .then(|| Duration::try_from_secs_f64(seconds).ok())
        .flatten()
}

struct SocketIo {
    socket: NetSocket,
    received: usize,
    sent: usize,
}

impl Read for SocketIo {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if buffer.is_empty() {
            return Ok(0);
        }
        let bytes = self.socket.read(buffer.len()).map_err(|_| {
            if self.socket.timed_out {
                io::Error::from(io::ErrorKind::TimedOut)
            } else {
                io::Error::from(io::ErrorKind::ConnectionReset)
            }
        })?;
        buffer[..bytes.len()].copy_from_slice(&bytes);
        self.received += bytes.len();
        Ok(bytes.len())
    }
}

impl Write for SocketIo {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        let written = self
            .socket
            .write(buffer)
            .map_err(io::Error::from_raw_os_error)?;
        self.sent += written;
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub(super) struct Connection {
    io: SocketIo,
    parser: Parser,
    pub(super) lease: Option<super::pool::Lease>,
}

impl Connection {
    pub fn open(
        vm: &mut Vm,
        endpoint: &Endpoint,
        connect_timeout: f64,
        read_timeout: f64,
        context: &Option<Zval>,
    ) -> Result<Self> {
        if vm.sandbox.is_some() && !crate::sandbox::check_net(vm, &endpoint.host) {
            return Err("Permission denied".into());
        }
        let fallback =
            timeout(super::super::pcre::ini_long(vm, b"default_socket_timeout", 60) as f64);
        let deadline = timeout(connect_timeout).or(fallback);
        let family = if endpoint.unix {
            Family::Unix
        } else {
            Family::Tcp
        };
        let sock = net::connect_opt(family, &endpoint.host, endpoint.port, deadline, true)
            .map_err(|(_, error)| error)?;
        let sock = if endpoint.tls {
            #[cfg(feature = "ext-openssl")]
            {
                let host = String::from_utf8_lossy(&endpoint.host);
                let shown = format!("tls://{host}:{}", endpoint.port);
                let function = vm.current_function_name();
                super::super::sockets::tls_connect(
                    vm,
                    sock,
                    super::super::sockets::Tls::On(None),
                    &endpoint.host,
                    context,
                    deadline,
                    &shown,
                    &function,
                )
                .map(|(socket, _, _)| socket)
                .map_err(|()| "Unable to connect to Redis over TLS".to_owned())?
            }
            #[cfg(not(feature = "ext-openssl"))]
            {
                let _ = context;
                return Err("Unable to find the socket transport \"tls\"".into());
            }
        } else {
            sock
        };
        let mut socket = NetSocket::new(sock);
        socket.timeout = timeout(read_timeout).or(fallback);
        Ok(Self {
            io: SocketIo {
                socket,
                received: 0,
                sent: 0,
            },
            parser: Parser::new(),
            lease: None,
        })
    }

    pub fn set_timeout(&mut self, duration: Option<Duration>) {
        self.io.socket.timeout = duration;
    }

    pub fn counts(&self) -> (usize, usize) {
        (self.io.sent, self.io.received)
    }

    pub fn clear_counts(&mut self) {
        self.io.sent = 0;
        self.io.received = 0;
    }

    pub fn alive(&self) -> bool {
        !self.io.socket.eof && !self.io.socket.fatal && net::check_liveness(&self.io.socket.sock)
    }

    pub fn idle(&self, timeout: Duration) -> bool {
        matches!(
            net::poll_ready(self.io.socket.raw_fd(), false, Some(timeout)),
            Ok(false)
        )
    }

    pub fn set_keepalive(&self, enabled: bool) -> bool {
        let socket = match &self.io.socket.sock {
            Sock::Tcp(socket) => socket2::SockRef::from(socket),
            #[cfg(feature = "native-openssl")]
            Sock::Tls(socket) => socket2::SockRef::from(socket.get_ref()),
            _ => return false,
        };
        socket.set_keepalive(enabled).is_ok()
    }

    pub fn send(&mut self, bytes: &[u8]) -> Result<()> {
        self.io.write_all(bytes).map_err(|error| error.to_string())
    }

    pub fn receive(&mut self) -> Result<Value> {
        self.parser
            .parse_value(&mut self.io)
            .map_err(|error| error.to_string())
    }

    pub fn request(&mut self, command: &Cmd) -> Result<Value> {
        self.send(&command.get_packed_command())?;
        self.receive()
    }
}
