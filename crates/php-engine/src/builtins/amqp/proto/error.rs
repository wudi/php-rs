//! Protocol-layer errors and connection parameters. No PHP types.

use std::time::{Duration, Instant};

use super::wire::{DEFAULT_FRAME_MAX, WireError};

#[derive(Debug, Clone)]
pub(crate) struct ConnectParams {
    pub host: Vec<u8>,
    pub port: u16,
    pub vhost: Vec<u8>,
    pub login: Vec<u8>,
    pub password: Vec<u8>,
    pub connect_timeout: f64,
    pub read_timeout: f64,
    pub write_timeout: f64,
    pub rpc_timeout: f64,
    pub channel_max: u16,
    pub frame_max: u32,
    pub heartbeat: u16,
    pub cacert: Option<Vec<u8>>,
    pub cert: Option<Vec<u8>>,
    pub key: Option<Vec<u8>>,
    pub verify: bool,
    pub default_ca: bool,
    pub sasl_method: i64,
    pub connection_name: Option<Vec<u8>>,
    pub persistent: bool,
}

impl Default for ConnectParams {
    fn default() -> Self {
        Self {
            host: b"localhost".to_vec(),
            port: 5672,
            vhost: b"/".to_vec(),
            login: b"guest".to_vec(),
            password: b"guest".to_vec(),
            connect_timeout: 0.0,
            read_timeout: 0.0,
            write_timeout: 0.0,
            rpc_timeout: 0.0,
            channel_max: 256,
            frame_max: DEFAULT_FRAME_MAX,
            heartbeat: 0,
            cacert: None,
            cert: None,
            key: None,
            verify: true,
            default_ca: false,
            sasl_method: 0,
            connection_name: None,
            persistent: false,
        }
    }
}

impl ConnectParams {
    pub fn wants_tls(&self) -> bool {
        self.cacert.as_ref().is_some_and(|p| !p.is_empty()) || self.default_ca
    }
}

/// What failed. The binding layer maps each kind to an exception class.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ErrorKind {
    /// The request could not be encoded or satisfied locally. Nothing was
    /// sent and the connection stays usable.
    Invalid,
    /// An event wait expired. The connection stays usable.
    Timeout,
    /// The broker closed one channel.
    ChannelClosed,
    /// The broker closed the connection.
    ConnectionClosed,
    /// The socket failed. The connection is gone.
    Io,
    /// The peer violated the protocol or an RPC expired. The connection is gone.
    Protocol,
}

#[derive(Debug, Clone)]
pub(crate) struct AmqpError {
    pub message: String,
    pub reply_code: u16,
    pub kind: ErrorKind,
}

pub(crate) type Result<T> = std::result::Result<T, AmqpError>;

pub(crate) const TIMED_OUT: &str = "request timed out";
pub(crate) const SOCKET_ERROR: &str = "a socket error occurred";
pub(crate) const WRONG_METHOD: &str = "unexpected method received";
pub(crate) const INVALID_DATA: &str = "invalid AMQP data";

impl AmqpError {
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            reply_code: 0,
            kind,
        }
    }

    pub fn invalid(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Invalid, message)
    }

    pub fn timeout() -> Self {
        Self::new(ErrorKind::Timeout, TIMED_OUT)
    }

    pub fn io(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Io, message)
    }

    pub fn protocol(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Protocol, message)
    }

    pub fn is_timeout(&self) -> bool {
        self.kind == ErrorKind::Timeout
    }

    pub fn is_fatal(&self) -> bool {
        matches!(
            self.kind,
            ErrorKind::ConnectionClosed | ErrorKind::Protocol | ErrorKind::Io
        )
    }

    /// An expired wait in the middle of an exchange leaves the stream out of
    /// step, so the connection cannot be reused.
    pub fn into_fatal(mut self) -> Self {
        if self.is_timeout() {
            self.kind = ErrorKind::Protocol;
        }
        self
    }
}

impl From<WireError> for AmqpError {
    fn from(e: WireError) -> Self {
        Self::protocol(e.to_string())
    }
}

impl From<std::io::Error> for AmqpError {
    fn from(e: std::io::Error) -> Self {
        match e.kind() {
            std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock => Self::timeout(),
            _ => Self::io(SOCKET_ERROR),
        }
    }
}

/// Convert a timeout in seconds to a `Duration`. Zero, negative and
/// non-finite values mean no limit.
pub(crate) fn timeout_opt(secs: f64) -> Option<Duration> {
    if !secs.is_finite() || secs <= 0.0 {
        return None;
    }
    Duration::try_from_secs_f64(secs.min(f64::from(i32::MAX))).ok()
}

pub(crate) fn deadline_after(timeout: Option<Duration>) -> Option<Instant> {
    timeout.and_then(|d| Instant::now().checked_add(d))
}

/// Limit for each handshake step. A shorter configured timeout still applies.
pub(crate) fn handshake_timeout(params: &ConnectParams) -> Duration {
    [params.rpc_timeout, params.read_timeout]
        .into_iter()
        .filter_map(timeout_opt)
        .fold(Duration::from_secs(12), Duration::min)
}
