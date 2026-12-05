//! Buffered TCP + OpenSSL TLS/STARTTLS transport over `crate::net::NetSocket`.

use std::time::Duration;

use crate::net::{self, Family, NetSocket, Sock, TlsOptions, tls_handshake};
use crate::vm::Vm;

pub(super) struct Transport {
    socket: NetSocket,
    buf: Vec<u8>,
    pos: usize,
    host: String,
    validate_cert: bool,
    pub(super) is_tls: bool,
    pub(super) debug: bool,
}

pub(super) struct ConnectConfig<'a> {
    pub(super) host: &'a str,
    pub(super) port: u16,
    pub(super) implicit_tls: bool,
    pub(super) validate_cert: bool,
    pub(super) connect_timeout: Option<Duration>,
    pub(super) read_timeout: Option<Duration>,
    pub(super) debug: bool,
}

impl Transport {
    pub(super) fn connect(vm: &mut Vm, cfg: &ConnectConfig<'_>) -> Result<Self, String> {
        if vm.sandbox.is_some() && !crate::sandbox::check_net(vm, cfg.host.as_bytes()) {
            return Err("Permission denied".to_owned());
        }
        let sock = net::connect_opt(
            Family::Tcp,
            cfg.host.as_bytes(),
            cfg.port,
            cfg.connect_timeout,
            true,
        )
        .map_err(|(_, e)| format!("Can't connect to {},{}: {e}", cfg.host, cfg.port))?;

        let mut socket = NetSocket::new(sock);
        socket.timeout = cfg.read_timeout;
        let mut transport = Self {
            socket,
            buf: Vec::with_capacity(8192),
            pos: 0,
            host: cfg.host.to_owned(),
            validate_cert: cfg.validate_cert,
            is_tls: false,
            debug: cfg.debug,
        };
        if cfg.implicit_tls {
            transport.upgrade_tls(cfg.connect_timeout)?;
        }
        Ok(transport)
    }

    /// Upgrade an existing plain TCP connection to TLS (for IMAPS/POP3S or STARTTLS/STLS).
    pub(super) fn upgrade_tls(&mut self, timeout: Option<Duration>) -> Result<(), String> {
        if self.is_tls {
            return Ok(());
        }
        let old_sock = std::mem::replace(&mut self.socket.sock, Sock::None);
        let Sock::Tcp(tcp) = old_sock else {
            self.socket.sock = old_sock;
            return Err("Cannot upgrade non-TCP socket to TLS".to_owned());
        };
        let mut opts = TlsOptions::client_default();
        opts.verify_peer = self.validate_cert;
        opts.verify_peer_name = self.validate_cert;
        opts.allow_self_signed = !self.validate_cert;
        opts.fname = "imap_open";

        match tls_handshake(tcp, self.host.as_bytes(), &opts, timeout) {
            Ok(tls_stream) => {
                self.socket.sock = Sock::Tls(Box::new(tls_stream));
                self.socket.tls_stream = true;
                self.is_tls = true;
                self.buf.clear();
                self.pos = 0;
                Ok(())
            }
            Err((_, _, msg)) => Err(format!("TLS/SSL failure for {}: {msg}", self.host)),
        }
    }

    pub(super) fn write_all(&mut self, mut data: &[u8]) -> Result<(), String> {
        if self.debug {
            eprintln!("IMAP C: {}", String::from_utf8_lossy(data).trim_end());
        }
        while !data.is_empty() {
            match self.socket.write(data) {
                Ok(0) => return Err("Connection closed while writing".to_owned()),
                Ok(n) => data = &data[n..],
                Err(code) => {
                    return Err(format!("Write error: {}", net::err_text(code)));
                }
            }
        }
        Ok(())
    }

    fn fill_buf(&mut self) -> Result<usize, String> {
        if self.pos > 0 {
            self.buf.drain(..self.pos);
            self.pos = 0;
        }
        match self.socket.read(8192) {
            Ok(bytes) => {
                let n = bytes.len();
                self.buf.extend_from_slice(&bytes);
                Ok(n)
            }
            Err(code) => {
                if self.socket.timed_out {
                    Err("Connection timed out".to_owned())
                } else {
                    Err(format!("Read error: {}", net::err_text(code)))
                }
            }
        }
    }

    /// Read a single line ending in `\n` (stripping trailing `\r\n` or `\n`).
    pub(super) fn read_line(&mut self) -> Result<Vec<u8>, String> {
        loop {
            if let Some(rel) = memchr::memchr(b'\n', &self.buf[self.pos..]) {
                let end = self.pos + rel;
                let mut line = self.buf[self.pos..end].to_vec();
                self.pos = end + 1;
                if line.last() == Some(&b'\r') {
                    line.pop();
                }
                return Ok(line);
            }
            let n = self.fill_buf()?;
            if n == 0 {
                if self.pos < self.buf.len() {
                    let mut line = self.buf[self.pos..].to_vec();
                    self.pos = self.buf.len();
                    if line.last() == Some(&b'\r') {
                        line.pop();
                    }
                    return Ok(line);
                }
                return Err("Unexpected EOF from server".to_owned());
            }
        }
    }

    /// Read exactly `len` raw bytes (used for IMAP `{N}` literals).
    pub(super) fn read_exact(&mut self, len: usize) -> Result<Vec<u8>, String> {
        let mut out = Vec::with_capacity(len);
        while out.len() < len {
            let avail = self.buf.len() - self.pos;
            if avail > 0 {
                let take = avail.min(len - out.len());
                out.extend_from_slice(&self.buf[self.pos..self.pos + take]);
                self.pos += take;
            } else {
                let n = self.fill_buf()?;
                if n == 0 {
                    return Err("Unexpected EOF while reading literal".to_owned());
                }
            }
        }
        Ok(out)
    }

    pub(super) fn is_alive(&self) -> bool {
        !self.socket.eof && !self.socket.fatal && net::check_liveness(&self.socket.sock)
    }

    pub(super) fn close(&mut self) {
        self.socket.close_tls();
        self.socket.shutdown(2);
    }
}
