use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::thread;

use super::*;

fn read_exact(sock: &mut TcpStream, n: usize) -> Vec<u8> {
    let mut buf = vec![0u8; n];
    sock.read_exact(&mut buf).unwrap();
    buf
}

fn read_method(sock: &mut TcpStream) -> (u16, Method) {
    loop {
        let header = read_exact(sock, 7);
        let size = u32::from_be_bytes([header[3], header[4], header[5], header[6]]) as usize;
        let payload = read_exact(sock, size + 1);
        assert_eq!(payload[size], wire::FRAME_END);
        if header[0] == wire::FRAME_METHOD {
            let channel = u16::from_be_bytes([header[1], header[2]]);
            return (channel, wire::method_ids(&payload[..size]).unwrap().0);
        }
    }
}

fn write_method(sock: &mut TcpStream, channel: u16, method: Method, args: &[u8]) {
    sock.write_all(&wire::method_frame(channel, method, args))
        .unwrap();
}

fn deliver(channel: u16, tag: u8) -> Vec<u8> {
    let mut args = vec![1, b'c'];
    wire::put_u64(&mut args, u64::from(tag));
    args.extend_from_slice(&[0, 0, 0]);
    wire::method_frame(channel, m::BASIC_DELIVER, &args)
}

fn content(channel: u16, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    wire::append_content_header(&mut out, channel, body.len() as u64, &Default::default()).unwrap();
    wire::append_body_frames(&mut out, channel, body, wire::DEFAULT_FRAME_MAX);
    out
}

/// Connect to an in-process broker that answers the handshake and channel
/// opens, then runs `script`.
fn broker(script: impl FnOnce(&mut TcpStream) + Send + 'static) -> Client {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    thread::spawn(move || {
        let (mut sock, _) = listener.accept().unwrap();
        assert_eq!(read_exact(&mut sock, 8), wire::PROTOCOL_HEADER);
        write_method(&mut sock, 0, m::CONNECTION_START, &[0, 9]);
        assert_eq!(read_method(&mut sock).1, m::CONNECTION_START_OK);
        let mut tune = Vec::new();
        wire::put_u16(&mut tune, 8);
        wire::put_u32(&mut tune, 131_072);
        wire::put_u16(&mut tune, 0);
        write_method(&mut sock, 0, m::CONNECTION_TUNE, &tune);
        assert_eq!(read_method(&mut sock).1, m::CONNECTION_TUNE_OK);
        assert_eq!(read_method(&mut sock).1, m::CONNECTION_OPEN);
        write_method(&mut sock, 0, m::CONNECTION_OPEN_OK, &[0]);
        script(&mut sock);
    });
    Client::connect(&ConnectParams {
        host: b"127.0.0.1".to_vec(),
        port,
        rpc_timeout: 5.0,
        ..ConnectParams::default()
    })
    .unwrap()
}

fn accept_channel(sock: &mut TcpStream) {
    let (channel, method) = read_method(sock);
    assert_eq!(method, m::CHANNEL_OPEN);
    write_method(sock, channel, m::CHANNEL_OPEN_OK, &[0, 0, 0, 0]);
}

#[test]
fn events_during_rpc_keep_broker_order_across_channels() {
    let mut client = broker(|sock| {
        accept_channel(sock);
        accept_channel(sock);
        assert_eq!(read_method(sock), (1, m::CONFIRM_SELECT));
        let mut ack = vec![0, 0, 0, 0, 0, 0, 0, 7, 1];
        let mut out = wire::method_frame(1, m::BASIC_ACK, &ack);
        ack[8] = 0b11;
        out.extend(deliver(1, 1));
        out.extend(wire::method_frame(2, m::BASIC_NACK, &ack));
        out.extend(deliver(2, 2));
        out.extend(wire::method_frame(1, m::CONFIRM_SELECT_OK, &[]));
        // Interleaved content from both channels.
        out.extend(content(2, b"two"));
        out.extend(content(1, b"one"));
        sock.write_all(&out).unwrap();
        let _ = sock.read(&mut [0]);
    });
    assert_eq!(client.channel_max(), 8);
    let (a, gen_a) = client.channel_open().unwrap();
    let (b, gen_b) = client.channel_open().unwrap();
    assert_ne!(gen_a, gen_b);
    client.command(a, Command::ConfirmSelect).unwrap();
    assert!(client.has_buffered_input());

    let (ch, event) = client.next_event(Some(Duration::ZERO)).unwrap();
    assert!(ch == a && matches!(event, Event::Confirm(c) if c.delivery_tag == 7 && c.multiple));
    let (ch, event) = client.next_event(None).unwrap();
    assert!(ch == a && matches!(event, Event::Deliver(d) if d.message.body == b"one"));
    let (ch, event) = client.next_event(None).unwrap();
    assert!(ch == b && matches!(event, Event::Confirm(c) if c.nack == Some(true)));
    let (ch, event) = client.next_event(None).unwrap();
    assert!(ch == b && matches!(event, Event::Deliver(d) if d.message.body == b"two"));

    let err = client.next_event(Some(Duration::ZERO)).err().unwrap();
    assert!(err.is_timeout() && client.is_open());
    client.abort();
}

#[test]
fn server_close_and_bad_replies() {
    let mut client = broker(|sock| {
        accept_channel(sock);
        accept_channel(sock);
        read_method(sock);
        write_method(sock, 1, m::CHANNEL_CLOSE, &[1, 148, 1, b'x', 0, 0, 0, 0]);
        assert_eq!(read_method(sock), (1, m::CHANNEL_CLOSE_OK));
        read_method(sock);
        write_method(sock, 2, m::TX_COMMIT_OK, &[]);
        let _ = sock.read(&mut [0]);
    });
    let (a, gen_a) = client.channel_open().unwrap();
    let (b, gen_b) = client.channel_open().unwrap();
    let err = client.basic_get(a, b"q", false).err().unwrap();
    assert_eq!((err.kind, err.reply_code), (ErrorKind::ChannelClosed, 404));
    assert!(!client.channel_is_open(a, gen_a) && client.channel_is_open(b, gen_b));
    assert_eq!(client.used_channels(), 1);
    let err = client.basic_get(b, b"q", false).err().unwrap();
    assert_eq!(err.kind, ErrorKind::Protocol);
    assert!(!client.is_open());
}

#[test]
fn oversized_argument_keeps_connection() {
    let mut client = broker(|sock| {
        accept_channel(sock);
        let _ = sock.read(&mut [0]);
    });
    let (a, _) = client.channel_open().unwrap();
    let err = client.queue_purge(a, &[b'q'; 300]).unwrap_err();
    assert_eq!(err.kind, ErrorKind::Invalid);
    assert!(client.is_open());
    client.abort();
}

#[test]
fn failed_handshake_does_not_block() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let params = ConnectParams {
        host: b"127.0.0.1".to_vec(),
        port,
        rpc_timeout: 0.1,
        heartbeat: 1,
        ..ConnectParams::default()
    };
    let start = Instant::now();
    assert!(Client::connect(&params).is_err());
    assert!(start.elapsed() < Duration::from_secs(3));
}

#[test]
fn timeout_opt_rejects_non_finite() {
    assert!(timeout_opt(f64::INFINITY).is_none());
    assert!(timeout_opt(f64::NAN).is_none());
    assert!(timeout_opt(-1.0).is_none());
    assert!(timeout_opt(1.5).is_some());
    assert!(deadline_after(timeout_opt(1e20)).is_some());
    assert!(gmt_stamp().ends_with(" GMT") && gmt_stamp().len() == 29);
}
