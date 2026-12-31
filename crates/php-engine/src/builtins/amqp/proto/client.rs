//! AMQP 0-9-1 client: handshake, RPC, publishing and one ordered event stream.
//!
//! Frames that arrive while another exchange is in progress wait in a single
//! connection-wide queue, so every wait loop sees events in broker order.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use super::error::{
    AmqpError, ConnectParams, ErrorKind, INVALID_DATA, Result, SOCKET_ERROR, WRONG_METHOD,
    deadline_after, handshake_timeout, timeout_opt,
};
use super::methods::{self as m, Method};
use super::transport::{Transport, owned_frame};
use super::wire::{self, BasicProperties, Cursor, Frame, Table, WireError};

const CLOSE_WAIT: Duration = Duration::from_secs(1);
const MAX_BODY: u64 = 256 * 1024 * 1024;
/// Largest up-front reservation for an announced body.
const BODY_RESERVE: usize = 1024 * 1024;
/// `connection.close` and `channel.close` arguments for a normal shutdown.
const NORMAL_CLOSE: [u8; 7] = [0, 200, 0, 0, 0, 0, 0];

/// Unique across connections, so a stale handle never matches a new channel.
static NEXT_GENERATION: AtomicU64 = AtomicU64::new(1);

pub(crate) struct Message {
    pub properties: BasicProperties,
    pub body: Vec<u8>,
}

pub(crate) struct Delivery {
    pub consumer_tag: Vec<u8>,
    pub delivery_tag: u64,
    pub redelivered: bool,
    pub exchange: Vec<u8>,
    pub routing_key: Vec<u8>,
    pub message: Message,
}

pub(crate) struct Returned {
    pub reply_code: u16,
    pub reply_text: Vec<u8>,
    pub exchange: Vec<u8>,
    pub routing_key: Vec<u8>,
    pub message: Message,
}

#[derive(Clone, Copy)]
pub(crate) struct Confirm {
    pub delivery_tag: u64,
    pub multiple: bool,
    /// `Some(requeue)` for a negative acknowledgement.
    pub nack: Option<bool>,
}

/// An asynchronous method from the broker.
pub(crate) enum Event {
    Deliver(Delivery),
    Return(Returned),
    Confirm(Confirm),
    /// The broker closed this channel.
    Closed(AmqpError),
    Other(Method),
}

impl Event {
    pub fn method(&self) -> Method {
        match self {
            Self::Deliver(_) => m::BASIC_DELIVER,
            Self::Return(_) => m::BASIC_RETURN,
            Self::Confirm(c) if c.nack.is_some() => m::BASIC_NACK,
            Self::Confirm(_) => m::BASIC_ACK,
            Self::Closed(_) => m::CHANNEL_CLOSE,
            Self::Other(method) => *method,
        }
    }
}

pub(crate) struct Publish<'a> {
    pub exchange: &'a [u8],
    pub routing_key: &'a [u8],
    pub mandatory: bool,
    pub immediate: bool,
    pub props: &'a BasicProperties,
    pub body: &'a [u8],
}

pub(crate) struct Bind<'a> {
    pub dest: &'a [u8],
    pub source: &'a [u8],
    pub routing_key: &'a [u8],
    pub arguments: &'a Table,
}

#[derive(Clone, Copy)]
pub(crate) enum BindOp {
    ExchangeBind,
    ExchangeUnbind,
    QueueBind,
    QueueUnbind,
}

#[derive(Clone, Copy)]
pub(crate) enum Command {
    TxSelect,
    TxCommit,
    TxRollback,
    ConfirmSelect,
}

/// A method reply. The first four payload bytes are the method identifier.
struct Reply {
    method: Method,
    payload: Vec<u8>,
}

impl Reply {
    fn args(&self) -> Cursor<'_> {
        Cursor::new(&self.payload[4..])
    }
}

type Encode = std::result::Result<(), WireError>;

fn no_args(_: &mut Vec<u8>) -> Encode {
    Ok(())
}

fn raw(bytes: &[u8]) -> impl FnOnce(&mut Vec<u8>) -> Encode + '_ {
    move |out| {
        out.extend_from_slice(bytes);
        Ok(())
    }
}

pub(crate) struct Client {
    transport: Transport,
    frame_max: u32,
    channel_max: u16,
    heartbeat: u16,
    read_timeout: Option<Duration>,
    rpc_timeout: Option<Duration>,
    /// Generation of each open channel, indexed by channel id - 1; 0 is free.
    channels: Vec<u64>,
    used_channels: u16,
    pending: VecDeque<Frame>,
    open: bool,
    owner_pid: u32,
    last_send: Instant,
    last_recv: Instant,
}

impl Client {
    pub fn connect(params: &ConnectParams) -> Result<Self> {
        let now = Instant::now();
        let mut client = Self {
            transport: Transport::connect(params)?,
            frame_max: wire::ABS_FRAME_MAX,
            channel_max: params.channel_max.max(1),
            heartbeat: 0,
            read_timeout: timeout_opt(params.read_timeout),
            rpc_timeout: timeout_opt(params.rpc_timeout),
            channels: Vec::new(),
            used_channels: 0,
            pending: VecDeque::new(),
            open: true,
            owner_pid: std::process::id(),
            last_send: now,
            last_recv: now,
        };
        let rpc_timeout = client.rpc_timeout.replace(handshake_timeout(params));
        if let Err(e) = client.handshake(params) {
            client.abort();
            return Err(e);
        }
        client.rpc_timeout = rpc_timeout;
        Ok(client)
    }

    pub fn set_timeouts(&mut self, read: f64, write: f64, rpc: f64) -> Result<()> {
        self.read_timeout = timeout_opt(read);
        self.rpc_timeout = timeout_opt(rpc);
        self.transport.set_write_timeout(timeout_opt(write))
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn is_foreign(&self) -> bool {
        self.owner_pid != std::process::id()
    }

    pub fn owner_pid(&self) -> u32 {
        self.owner_pid
    }

    /// Whether an idle connection can serve another request.
    pub fn is_reusable(&self) -> bool {
        self.open && !self.is_foreign() && self.transport.is_alive()
    }

    pub fn frame_max(&self) -> u32 {
        self.frame_max
    }

    pub fn channel_max(&self) -> u16 {
        self.channel_max
    }

    pub fn heartbeat(&self) -> u16 {
        self.heartbeat
    }

    pub fn used_channels(&self) -> u16 {
        self.used_channels
    }

    pub fn clone_tcp(&self) -> std::io::Result<std::net::TcpStream> {
        self.transport.clone_tcp()
    }

    pub fn has_buffered_input(&self) -> bool {
        !self.pending.is_empty() || self.transport.has_buffered_input()
    }

    /// Drop the connection without a closing handshake.
    pub fn abort(&mut self) {
        if self.open && !self.is_foreign() {
            self.transport.shutdown();
        }
        self.open = false;
        self.channels = Vec::new();
        self.used_channels = 0;
        self.pending = VecDeque::new();
    }

    /// Close the connection when `result` left the stream unusable.
    fn guard<T>(&mut self, result: Result<T>) -> Result<T> {
        result.map_err(|e| {
            let e = e.into_fatal();
            if e.is_fatal() {
                self.abort();
            }
            e
        })
    }

    fn ensure_open(&self) -> Result<()> {
        if self.open && !self.is_foreign() {
            Ok(())
        } else {
            Err(AmqpError::io(SOCKET_ERROR))
        }
    }

    // -----------------------------------------------------------------------
    // Frames
    // -----------------------------------------------------------------------

    fn encode(
        &mut self,
        channel: u16,
        method: Method,
        args: impl FnOnce(&mut Vec<u8>) -> Encode,
    ) -> Result<()> {
        self.ensure_open()?;
        let out = self.transport.write_buf();
        out.clear();
        wire::encode_method(out, channel, method, args)
            .map_err(|e| AmqpError::invalid(e.to_string()))
    }

    fn flush(&mut self) -> Result<()> {
        let result = self.transport.flush();
        self.guard(result)?;
        if self.heartbeat > 0 {
            self.last_send = Instant::now();
        }
        Ok(())
    }

    fn send(
        &mut self,
        channel: u16,
        method: Method,
        args: impl FnOnce(&mut Vec<u8>) -> Encode,
    ) -> Result<()> {
        self.encode(channel, method, args)?;
        self.flush()
    }

    pub fn send_heartbeat(&mut self) -> Result<()> {
        self.ensure_open()?;
        let out = self.transport.write_buf();
        out.clear();
        wire::append_frame(out, wire::FRAME_HEARTBEAT, 0, &[]);
        self.flush()
    }

    fn heartbeat_interval(&self) -> Option<Duration> {
        (self.heartbeat > 0).then(|| Duration::from_secs(u64::from(self.heartbeat)))
    }

    /// Wait for input until `deadline`, keeping heartbeats going. Input that
    /// is already available always wins over a liveness check.
    fn fill(&mut self, deadline: Option<Instant>) -> Result<()> {
        loop {
            let left = deadline.map(|d| d.saturating_duration_since(Instant::now()));
            let Some(interval) = self.heartbeat_interval() else {
                return self.transport.fill(left.or(self.read_timeout));
            };
            let beat = interval / 2;
            let since_send = self.last_send.elapsed();
            if since_send >= beat {
                self.send_heartbeat()?;
                continue;
            }
            let slice = beat - since_send;
            let wait = left.map_or(slice, |left| left.min(slice));
            match self.transport.fill(Some(wait)) {
                Ok(()) => {
                    self.last_recv = Instant::now();
                    return Ok(());
                }
                Err(e) if e.is_timeout() => {
                    if self.last_recv.elapsed() >= interval * 2 {
                        return Err(AmqpError::io(SOCKET_ERROR));
                    }
                    if deadline.is_some_and(|d| Instant::now() >= d) {
                        return Err(e);
                    }
                }
                Err(e) => return Err(e),
            }
        }
    }

    /// Take the next frame from the socket.
    fn recv<T>(
        &mut self,
        deadline: Option<Instant>,
        take: impl FnOnce(u8, u16, &[u8]) -> T,
    ) -> Result<T> {
        self.ensure_open()?;
        loop {
            let taken = match self.transport.peek_frame(self.frame_max) {
                Ok(None) => {
                    self.fill(deadline)?;
                    continue;
                }
                Ok(Some((_, channel, ..))) if channel > self.channel_max => {
                    Err(AmqpError::protocol(INVALID_DATA))
                }
                Ok(Some((kind, channel, payload, used))) => {
                    let value = take(kind, channel, payload);
                    self.transport.consume(used);
                    Ok(value)
                }
                Err(e) => Err(e),
            };
            return self.guard(taken);
        }
    }

    fn recv_frame(&mut self, deadline: Option<Instant>) -> Result<Frame> {
        loop {
            let frame = self.recv(deadline, owned_frame)?;
            if frame.kind != wire::FRAME_HEARTBEAT {
                return Ok(frame);
            }
        }
    }

    // -----------------------------------------------------------------------
    // RPC
    // -----------------------------------------------------------------------

    fn close_error(args: &[u8], kind: ErrorKind) -> Result<AmqpError> {
        let mut cur = Cursor::new(args);
        let reply_code = cur.u16()?;
        let text = cur.shortstr()?;
        let scope = if kind == ErrorKind::ConnectionClosed {
            "connection"
        } else {
            "channel"
        };
        Ok(AmqpError {
            message: format!(
                "Server {scope} error: {reply_code}, message: {}",
                String::from_utf8_lossy(&text)
            ),
            reply_code,
            kind,
        })
    }

    /// Acknowledge a close sent by the broker and return its error.
    fn server_close(&mut self, channel: u16, method: Method, args: &[u8]) -> AmqpError {
        let result = if method == m::CONNECTION_CLOSE {
            Self::close_error(args, ErrorKind::ConnectionClosed).inspect(|_| {
                let _ = self.send(0, m::CONNECTION_CLOSE_OK, no_args);
            })
        } else if channel == 0 {
            Err(AmqpError::protocol(WRONG_METHOD))
        } else {
            Self::close_error(args, ErrorKind::ChannelClosed).and_then(|e| {
                self.send(channel, m::CHANNEL_CLOSE_OK, no_args)?;
                self.release(channel);
                Ok(e)
            })
        };
        match self.guard(result) {
            Ok(e) | Err(e) => e,
        }
    }

    fn call(
        &mut self,
        channel: u16,
        method: Method,
        expect: &[Method],
        args: impl FnOnce(&mut Vec<u8>) -> Encode,
    ) -> Result<Reply> {
        self.send(channel, method, args)?;
        let result = self.await_reply(channel, expect, self.rpc_timeout);
        self.guard(result)
    }

    fn await_reply(
        &mut self,
        channel: u16,
        expect: &[Method],
        timeout: Option<Duration>,
    ) -> Result<Reply> {
        let deadline = deadline_after(timeout);
        loop {
            let frame = self.recv_frame(deadline)?;
            let Some((method, args)) = frame.method() else {
                if frame.kind == wire::FRAME_METHOD {
                    return Err(WireError::Truncated.into());
                }
                self.pending.push_back(frame);
                continue;
            };
            if method == m::CONNECTION_CLOSE
                || (method == m::CHANNEL_CLOSE && frame.channel == channel)
            {
                return Err(self.server_close(channel, method, args));
            }
            if frame.channel == channel {
                if expect.contains(&method) {
                    return Ok(Reply {
                        method,
                        payload: frame.payload,
                    });
                }
                if !matches!(
                    method,
                    m::BASIC_DELIVER | m::BASIC_RETURN | m::BASIC_ACK | m::BASIC_NACK
                ) {
                    return Err(AmqpError::protocol(WRONG_METHOD));
                }
            }
            self.pending.push_back(frame);
        }
    }

    fn rpc(
        &mut self,
        channel: u16,
        method: Method,
        expect: Method,
        args: impl FnOnce(&mut Vec<u8>) -> Encode,
    ) -> Result<()> {
        self.call(channel, method, &[expect], args).map(drop)
    }

    fn decode<T>(&mut self, decoded: std::result::Result<T, WireError>) -> Result<T> {
        self.guard(decoded.map_err(AmqpError::from))
    }

    fn handshake(&mut self, params: &ConnectParams) -> Result<()> {
        self.transport.write_all(wire::PROTOCOL_HEADER)?;
        self.await_reply(0, &[m::CONNECTION_START], self.rpc_timeout)?;

        let props = wire::client_properties(
            params.persistent,
            gmt_stamp().as_bytes(),
            params.connection_name.as_deref(),
        );
        let tune = self.call(0, m::CONNECTION_START_OK, &[m::CONNECTION_TUNE], |out| {
            wire::encode_table_into(out, &props, 0)?;
            if params.sasl_method == 1 {
                wire::put_shortstr(out, b"EXTERNAL")?;
                wire::put_longstr(out, b"");
            } else {
                wire::put_shortstr(out, b"PLAIN")?;
                wire::put_longstr(
                    out,
                    &[b"\0", &params.login[..], b"\0", &params.password].concat(),
                );
            }
            wire::put_shortstr(out, b"en_US")
        })?;

        let mut cur = tune.args();
        let (server_channels, server_frame, server_beat) = (cur.u16()?, cur.u32()?, cur.u16()?);
        if server_channels > 0 {
            self.channel_max = self.channel_max.min(server_channels);
        }
        let mut frame_max = params.frame_max.max(wire::MIN_FRAME_MAX);
        if server_frame > 0 {
            frame_max = frame_max.min(server_frame).max(wire::MIN_FRAME_MAX);
        }
        self.frame_max = frame_max;
        let heartbeat = match (params.heartbeat, server_beat) {
            (0, _) => 0,
            (c, 0) => c,
            (c, s) => c.min(s),
        };
        let channel_max = self.channel_max;
        self.send(0, m::CONNECTION_TUNE_OK, |out| {
            wire::put_u16(out, channel_max);
            wire::put_u32(out, frame_max);
            wire::put_u16(out, heartbeat);
            Ok(())
        })?;
        self.rpc(0, m::CONNECTION_OPEN, m::CONNECTION_OPEN_OK, |out| {
            wire::put_shortstr(out, &params.vhost)?;
            out.extend_from_slice(&[0, 0]);
            Ok(())
        })?;
        self.heartbeat = heartbeat;
        self.last_send = Instant::now();
        self.last_recv = self.last_send;
        Ok(())
    }

    pub fn close(&mut self) {
        if self.ensure_open().is_err() {
            return;
        }
        self.close_channels();
        if self
            .send(0, m::CONNECTION_CLOSE, raw(&NORMAL_CLOSE))
            .is_ok()
        {
            let _ = self.await_reply(0, &[m::CONNECTION_CLOSE_OK], Some(CLOSE_WAIT));
        }
        self.abort();
    }

    // -----------------------------------------------------------------------
    // Content
    // -----------------------------------------------------------------------

    /// Take the next frame of `channel`, queueing frames of other channels.
    fn recv_on<T>(&mut self, channel: u16, take: impl FnOnce(u8, &[u8]) -> Result<T>) -> Result<T> {
        if let Some(at) = self.pending.iter().position(|f| f.channel == channel)
            && let Some(frame) = self.pending.remove(at)
        {
            return take(frame.kind, &frame.payload);
        }
        let mut take = Some(take);
        loop {
            let step = self.recv(None, |kind, ch, payload| {
                if kind == wire::FRAME_HEARTBEAT {
                    None
                } else if ch == channel {
                    take.take().map(|take| Ok(take(kind, payload)))
                } else {
                    Some(Err(owned_frame(kind, ch, payload)))
                }
            })?;
            match step {
                None => {}
                Some(Ok(result)) => return result,
                Some(Err(frame)) => {
                    if let Some((m::CONNECTION_CLOSE, args)) = frame.method() {
                        return Err(self.server_close(0, m::CONNECTION_CLOSE, args));
                    }
                    self.pending.push_back(frame);
                }
            }
        }
    }

    fn read_message(&mut self, channel: u16) -> Result<Message> {
        let result = self.assemble(channel);
        self.guard(result)
    }

    fn assemble(&mut self, channel: u16) -> Result<Message> {
        let (size, properties) = self.recv_on(channel, |kind, payload| {
            if kind != wire::FRAME_HEADER {
                return Err(AmqpError::protocol(WRONG_METHOD));
            }
            Ok(wire::decode_content_header(payload)?)
        })?;
        if size > MAX_BODY {
            return Err(AmqpError::protocol(
                "message body exceeds the configured limit",
            ));
        }
        let size = size as usize;
        let mut body = Vec::with_capacity(size.min(BODY_RESERVE));
        while body.len() < size {
            self.recv_on(channel, |kind, payload| {
                if kind != wire::FRAME_BODY {
                    return Err(AmqpError::protocol(WRONG_METHOD));
                }
                if payload.len() > size - body.len() {
                    return Err(AmqpError::protocol(INVALID_DATA));
                }
                body.extend_from_slice(payload);
                Ok(())
            })?;
        }
        Ok(Message { properties, body })
    }

    fn read_delivery(
        &mut self,
        channel: u16,
        cur: &mut Cursor<'_>,
        pushed: bool,
    ) -> Result<Delivery> {
        let head = (|| {
            let consumer_tag = if pushed { cur.shortstr()? } else { Vec::new() };
            let delivery_tag = cur.u64()?;
            let redelivered = wire::bit(cur.u8()?, 0);
            Ok((
                consumer_tag,
                delivery_tag,
                redelivered,
                cur.shortstr()?,
                cur.shortstr()?,
            ))
        })();
        let (consumer_tag, delivery_tag, redelivered, exchange, routing_key) = self.decode(head)?;
        Ok(Delivery {
            consumer_tag,
            delivery_tag,
            redelivered,
            exchange,
            routing_key,
            message: self.read_message(channel)?,
        })
    }

    fn read_return(&mut self, channel: u16, cur: &mut Cursor<'_>) -> Result<Returned> {
        let head = (|| {
            Ok((
                cur.u16()?,
                cur.shortstr()?,
                cur.shortstr()?,
                cur.shortstr()?,
            ))
        })();
        let (reply_code, reply_text, exchange, routing_key) = self.decode(head)?;
        Ok(Returned {
            reply_code,
            reply_text,
            exchange,
            routing_key,
            message: self.read_message(channel)?,
        })
    }

    // -----------------------------------------------------------------------
    // Events
    // -----------------------------------------------------------------------

    /// The next asynchronous event on any channel. A zero timeout polls.
    /// Only the wait for the first frame is bounded by `timeout`.
    pub fn next_event(&mut self, timeout: Option<Duration>) -> Result<(u16, Event)> {
        self.ensure_open()?;
        let frame = loop {
            let Some(frame) = self.pending.pop_front() else {
                break None;
            };
            if !frame.stale {
                break Some(frame);
            }
            let delivery =
                self.read_delivery(frame.channel, &mut Cursor::new(&frame.payload[4..]), true)?;
            self.reject(frame.channel, delivery.delivery_tag, true)?;
        };
        let frame = match frame {
            Some(frame) => frame,
            None => {
                let timeout = timeout.or(self.read_timeout);
                let received = self.recv_frame(deadline_after(timeout));
                match received {
                    Err(e) if e.is_timeout() => return Err(e),
                    other => self.guard(other)?,
                }
            }
        };
        let channel = frame.channel;
        let Some((method, args)) = frame.method() else {
            return self.guard(Err(AmqpError::protocol(WRONG_METHOD)));
        };
        let mut cur = Cursor::new(args);
        let event = match method {
            m::CONNECTION_CLOSE => return Err(self.server_close(0, method, args)),
            m::CHANNEL_CLOSE => {
                let e = self.server_close(channel, method, args);
                if e.is_fatal() {
                    return Err(e);
                }
                Event::Closed(e)
            }
            m::BASIC_DELIVER => Event::Deliver(self.read_delivery(channel, &mut cur, true)?),
            m::BASIC_RETURN => Event::Return(self.read_return(channel, &mut cur)?),
            m::BASIC_ACK | m::BASIC_NACK => {
                let decoded = (|| Ok((cur.u64()?, cur.u8()?)))();
                let (delivery_tag, bits) = self.decode(decoded)?;
                Event::Confirm(Confirm {
                    delivery_tag,
                    multiple: wire::bit(bits, 0),
                    nack: (method == m::BASIC_NACK).then(|| wire::bit(bits, 1)),
                })
            }
            other => Event::Other(other),
        };
        Ok((channel, event))
    }

    // -----------------------------------------------------------------------
    // Channels
    // -----------------------------------------------------------------------

    fn slot(&mut self, channel: u16) -> Option<&mut u64> {
        self.channels.get_mut(usize::from(channel).checked_sub(1)?)
    }

    pub fn channel_is_open(&self, channel: u16, generation: u64) -> bool {
        generation != 0
            && usize::from(channel)
                .checked_sub(1)
                .and_then(|i| self.channels.get(i))
                == Some(&generation)
    }

    fn release(&mut self, channel: u16) {
        if let Some(slot) = self.slot(channel)
            && *slot != 0
        {
            *slot = 0;
            self.used_channels -= 1;
        }
    }

    /// Open a channel and return its id and generation.
    pub fn channel_open(&mut self) -> Result<(u16, u64)> {
        // Start after the used slots so a just-freed id is not reused at once.
        let max = u32::from(self.channel_max);
        let start = if self.used_channels < self.channel_max {
            u32::from(self.used_channels)
        } else {
            0
        };
        let index = (0..max)
            .map(|i| ((start + i) % max) as usize)
            .find(|&i| self.channels.get(i).is_none_or(|&g| g == 0))
            .ok_or_else(|| {
                AmqpError::invalid(
                    "Could not create channel. Connection has no open channel slots remaining.",
                )
            })?;
        let id = (index + 1) as u16;
        self.rpc(id, m::CHANNEL_OPEN, m::CHANNEL_OPEN_OK, raw(&[0]))?;
        if self.channels.len() <= index {
            self.channels.resize(index + 1, 0);
        }
        let generation = NEXT_GENERATION.fetch_add(1, Ordering::Relaxed);
        self.channels[index] = generation;
        self.used_channels += 1;
        Ok((id, generation))
    }

    pub fn channel_close(&mut self, channel: u16) -> Result<()> {
        self.release(channel);
        let result = self.call(
            channel,
            m::CHANNEL_CLOSE,
            &[m::CHANNEL_CLOSE_OK],
            raw(&NORMAL_CLOSE),
        );
        self.pending.retain(|f| f.channel != channel);
        match result {
            // The broker closed the channel at the same time.
            Err(e) if e.kind == ErrorKind::ChannelClosed => Ok(()),
            other => other.map(drop),
        }
    }

    /// Close every channel and forget queued events.
    pub fn close_channels(&mut self) {
        for index in 0..self.channels.len() {
            if self.channels.get(index).is_some_and(|&g| g != 0) {
                let _ = self.channel_close((index + 1) as u16);
            }
        }
        self.pending.clear();
    }

    // -----------------------------------------------------------------------
    // Operations
    // -----------------------------------------------------------------------

    pub fn command(&mut self, channel: u16, command: Command) -> Result<()> {
        let (method, expect, args): (_, _, &[u8]) = match command {
            Command::TxSelect => (m::TX_SELECT, m::TX_SELECT_OK, &[]),
            Command::TxCommit => (m::TX_COMMIT, m::TX_COMMIT_OK, &[]),
            Command::TxRollback => (m::TX_ROLLBACK, m::TX_ROLLBACK_OK, &[]),
            Command::ConfirmSelect => (m::CONFIRM_SELECT, m::CONFIRM_SELECT_OK, &[0]),
        };
        self.rpc(channel, method, expect, raw(args))
    }

    pub fn qos(&mut self, channel: u16, size: u32, count: u16, global: bool) -> Result<()> {
        self.rpc(channel, m::BASIC_QOS, m::BASIC_QOS_OK, |out| {
            wire::put_u32(out, size);
            wire::put_u16(out, count);
            wire::put_bits(out, u8::from(global));
            Ok(())
        })
    }

    pub fn exchange_declare(
        &mut self,
        channel: u16,
        name: &[u8],
        kind: &[u8],
        flags: u8,
        arguments: &Table,
    ) -> Result<()> {
        self.rpc(
            channel,
            m::EXCHANGE_DECLARE,
            m::EXCHANGE_DECLARE_OK,
            |out| {
                wire::put_u16(out, 0);
                wire::put_shortstr(out, name)?;
                wire::put_shortstr(out, kind)?;
                wire::put_bits(out, flags);
                wire::encode_table_into(out, arguments, 0)
            },
        )
    }

    pub fn exchange_delete(&mut self, channel: u16, name: &[u8], if_unused: bool) -> Result<()> {
        self.rpc(channel, m::EXCHANGE_DELETE, m::EXCHANGE_DELETE_OK, |out| {
            named(out, name, u8::from(if_unused))
        })
    }

    pub fn bind(&mut self, channel: u16, op: BindOp, spec: Bind<'_>) -> Result<()> {
        let (method, expect) = match op {
            BindOp::ExchangeBind => (m::EXCHANGE_BIND, m::EXCHANGE_BIND_OK),
            BindOp::ExchangeUnbind => (m::EXCHANGE_UNBIND, m::EXCHANGE_UNBIND_OK),
            BindOp::QueueBind => (m::QUEUE_BIND, m::QUEUE_BIND_OK),
            BindOp::QueueUnbind => (m::QUEUE_UNBIND, m::QUEUE_UNBIND_OK),
        };
        self.rpc(channel, method, expect, |out| {
            wire::put_u16(out, 0);
            wire::put_shortstr(out, spec.dest)?;
            wire::put_shortstr(out, spec.source)?;
            wire::put_shortstr(out, spec.routing_key)?;
            if !matches!(op, BindOp::QueueUnbind) {
                wire::put_bits(out, 0);
            }
            wire::encode_table_into(out, spec.arguments, 0)
        })
    }

    /// Returns the queue name and its message count.
    pub fn queue_declare(
        &mut self,
        channel: u16,
        name: &[u8],
        flags: u8,
        arguments: &Table,
    ) -> Result<(Vec<u8>, u32)> {
        let reply = self.call(channel, m::QUEUE_DECLARE, &[m::QUEUE_DECLARE_OK], |out| {
            named(out, name, flags)?;
            wire::encode_table_into(out, arguments, 0)
        })?;
        let mut cur = reply.args();
        self.decode((|| Ok((cur.shortstr()?, cur.u32()?)))())
    }

    pub fn queue_purge(&mut self, channel: u16, queue: &[u8]) -> Result<u32> {
        let reply = self.call(channel, m::QUEUE_PURGE, &[m::QUEUE_PURGE_OK], |out| {
            named(out, queue, 0)
        })?;
        self.decode(reply.args().u32())
    }

    pub fn queue_delete(&mut self, channel: u16, queue: &[u8], flags: u8) -> Result<u32> {
        let reply = self.call(channel, m::QUEUE_DELETE, &[m::QUEUE_DELETE_OK], |out| {
            named(out, queue, flags)
        })?;
        self.decode(reply.args().u32())
    }

    pub fn publish(&mut self, channel: u16, spec: Publish<'_>) -> Result<()> {
        let flags = u8::from(spec.mandatory) | (u8::from(spec.immediate) << 1);
        self.encode(channel, m::BASIC_PUBLISH, |out| {
            wire::put_u16(out, 0);
            wire::put_shortstr(out, spec.exchange)?;
            wire::put_shortstr(out, spec.routing_key)?;
            wire::put_bits(out, flags);
            Ok(())
        })?;
        let frame_max = self.frame_max;
        let out = self.transport.write_buf();
        wire::append_content_header(out, channel, spec.body.len() as u64, spec.props)
            .map_err(|e| AmqpError::invalid(e.to_string()))?;
        wire::append_body_frames(out, channel, spec.body, frame_max);
        self.flush()
    }

    pub fn basic_get(
        &mut self,
        channel: u16,
        queue: &[u8],
        no_ack: bool,
    ) -> Result<Option<Delivery>> {
        let reply = self.call(
            channel,
            m::BASIC_GET,
            &[m::BASIC_GET_OK, m::BASIC_GET_EMPTY],
            |out| named(out, queue, u8::from(no_ack)),
        )?;
        if reply.method == m::BASIC_GET_EMPTY {
            return Ok(None);
        }
        self.read_delivery(channel, &mut reply.args(), false)
            .map(Some)
    }

    pub fn consume(
        &mut self,
        channel: u16,
        queue: &[u8],
        tag: &[u8],
        flags: u8,
        arguments: &Table,
    ) -> Result<Vec<u8>> {
        let reply = self.call(channel, m::BASIC_CONSUME, &[m::BASIC_CONSUME_OK], |out| {
            wire::put_u16(out, 0);
            wire::put_shortstr(out, queue)?;
            wire::put_shortstr(out, tag)?;
            wire::put_bits(out, flags);
            wire::encode_table_into(out, arguments, 0)
        })?;
        self.decode(reply.args().shortstr())
    }

    /// Cancel a consumer. With `requeue`, deliveries already queued for it
    /// go back to the broker when a later wait reaches them.
    pub fn cancel(&mut self, channel: u16, tag: &[u8], requeue: bool) -> Result<Vec<u8>> {
        let reply = self.call(channel, m::BASIC_CANCEL, &[m::BASIC_CANCEL_OK], |out| {
            wire::put_shortstr(out, tag)?;
            wire::put_bits(out, 0);
            Ok(())
        })?;
        let cancelled = self.decode(reply.args().shortstr())?;
        if requeue {
            for frame in self.pending.iter_mut().filter(|f| f.channel == channel) {
                if let Some((m::BASIC_DELIVER, args)) = frame.method()
                    && Cursor::new(args).shortstr().is_ok_and(|t| t == cancelled)
                {
                    frame.stale = true;
                }
            }
        }
        Ok(cancelled)
    }

    pub fn ack(&mut self, channel: u16, tag: u64, multiple: bool) -> Result<()> {
        self.settle(channel, m::BASIC_ACK, tag, u8::from(multiple))
    }

    pub fn nack(&mut self, channel: u16, tag: u64, multiple: bool, requeue: bool) -> Result<()> {
        let flags = u8::from(multiple) | (u8::from(requeue) << 1);
        self.settle(channel, m::BASIC_NACK, tag, flags)
    }

    pub fn reject(&mut self, channel: u16, tag: u64, requeue: bool) -> Result<()> {
        self.settle(channel, m::BASIC_REJECT, tag, u8::from(requeue))
    }

    fn settle(&mut self, channel: u16, method: Method, tag: u64, flags: u8) -> Result<()> {
        self.send(channel, method, |out| {
            wire::put_u64(out, tag);
            wire::put_bits(out, flags);
            Ok(())
        })
    }

    pub fn recover(&mut self, channel: u16, requeue: bool) -> Result<()> {
        self.rpc(
            channel,
            m::BASIC_RECOVER,
            m::BASIC_RECOVER_OK,
            raw(&[u8::from(requeue)]),
        )
    }
}

/// Reserved field, a name and a flag byte.
fn named(out: &mut Vec<u8>, name: &[u8], flags: u8) -> Encode {
    wire::put_u16(out, 0);
    wire::put_shortstr(out, name)?;
    wire::put_bits(out, flags);
    Ok(())
}

impl Drop for Client {
    fn drop(&mut self) {
        self.close();
    }
}

/// Current UTC time as `D, d M Y H:i:s GMT`.
fn gmt_stamp() -> String {
    const DAYS: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let days = secs / 86_400;
    // Civil date from days since the epoch.
    let z = days + 719_468;
    let era = z / 146_097;
    let doe = z % 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = (mp + 2) % 12;
    let year = yoe + era * 400 + u64::from(month < 2);
    format!(
        "{}, {day:02} {} {year} {:02}:{:02}:{:02} GMT",
        DAYS[(days % 7) as usize],
        MONTHS[month as usize],
        secs / 3600 % 24,
        secs / 60 % 60,
        secs % 60
    )
}

#[cfg(test)]
#[path = "client_tests.rs"]
mod tests;
