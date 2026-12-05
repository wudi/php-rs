#![cfg(feature = "ext-memcached")]

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use php_engine::builtins::extensions::shared_registry;
use php_engine::{RequestGuard, Vm};

#[derive(Clone)]
struct StoredItem {
    value: Vec<u8>,
    flags: u32,
    cas: u64,
    expires_at: Option<Instant>,
}

struct MockStore {
    items: HashMap<Vec<u8>, StoredItem>,
    next_cas: u64,
    required_auth: Option<(String, String)>,
}

impl MockStore {
    fn new(required_auth: Option<(String, String)>) -> Self {
        Self {
            items: HashMap::new(),
            next_cas: 1,
            required_auth,
        }
    }

    fn alloc_cas(&mut self) -> u64 {
        let c = self.next_cas;
        self.next_cas += 1;
        c
    }

    fn get_live(&mut self, key: &[u8]) -> Option<StoredItem> {
        let expired = self
            .items
            .get(key)
            .and_then(|it| it.expires_at)
            .is_some_and(|t| Instant::now() >= t);
        if expired {
            self.items.remove(key);
            return None;
        }
        self.items.get(key).cloned()
    }
}

struct MockServer {
    port: u16,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl MockServer {
    fn start(required_auth: Option<(String, String)>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock memcached");
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();

        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);
        let store = Arc::new(Mutex::new(MockStore::new(required_auth)));

        let handle = thread::spawn(move || {
            while !stop_bg.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let st = Arc::clone(&store);
                        let stop_conn = Arc::clone(&stop_bg);
                        thread::spawn(move || handle_conn(stream, st, stop_conn));
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(2));
                    }
                    Err(_) => break,
                }
            }
        });

        Self {
            port,
            stop,
            handle: Some(handle),
        }
    }
}

impl Drop for MockServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn handle_conn(mut stream: TcpStream, store: Arc<Mutex<MockStore>>, stop: Arc<AtomicBool>) {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
    let mut authed = store.lock().unwrap().required_auth.is_none();

    while !stop.load(Ordering::Relaxed) {
        let mut first = [0u8; 1];
        match stream.read(&mut first) {
            Ok(0) => break,
            Ok(_) => {}
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                continue;
            }
            Err(_) => break,
        }

        if first[0] == 0x80 {
            if !handle_binary_packet(&mut stream, &store, &mut authed) {
                break;
            }
        } else if !handle_ascii_command(&mut stream, first[0], &store) {
            break;
        }
    }
}

fn read_ascii_line(stream: &mut TcpStream, first: u8) -> Option<String> {
    let mut buf = vec![first];
    let mut b = [0u8; 1];
    loop {
        if stream.read_exact(&mut b).is_err() {
            return None;
        }
        buf.push(b[0]);
        if buf.ends_with(b"\r\n") {
            buf.truncate(buf.len() - 2);
            return Some(String::from_utf8_lossy(&buf).into_owned());
        }
    }
}

fn parse_expiry(exp: u32) -> Option<Instant> {
    if exp == 0 {
        None
    } else if exp <= 60 * 60 * 24 * 30 {
        Some(Instant::now() + Duration::from_secs(u64::from(exp)))
    } else {
        None
    }
}

fn handle_ascii_command(stream: &mut TcpStream, first: u8, store: &Arc<Mutex<MockStore>>) -> bool {
    let Some(line) = read_ascii_line(stream, first) else {
        return false;
    };
    let parts: Vec<&str> = line.split_whitespace().collect();
    if parts.is_empty() {
        return true;
    }
    match parts[0] {
        "quit" => return false,
        "version" => {
            let _ = stream.write_all(b"VERSION 1.6.29-mock\r\n");
        }
        "flush_all" => {
            let noreply = parts.last() == Some(&"noreply");
            store.lock().unwrap().items.clear();
            if !noreply {
                let _ = stream.write_all(b"OK\r\n");
            }
        }
        "stats" => {
            let count = store.lock().unwrap().items.len();
            let _ = write!(
                stream,
                "STAT pid 12345\r\nSTAT curr_items {count}\r\nEND\r\n"
            );
        }
        "lru_crawler" => {
            let st = store.lock().unwrap();
            for k in st.items.keys() {
                let ks = String::from_utf8_lossy(k);
                let _ = write!(
                    stream,
                    "key={ks} exp=-1 la=1 cas=1 fetch=no cls=1 size=10\r\n"
                );
            }
            let _ = stream.write_all(b"END\r\n");
        }
        "get" | "gets" => {
            let with_cas = parts[0] == "gets";
            let mut st = store.lock().unwrap();
            for key in &parts[1..] {
                if let Some(it) = st.get_live(key.as_bytes()) {
                    if with_cas {
                        let _ = write!(
                            stream,
                            "VALUE {key} {} {} {}\r\n",
                            it.flags,
                            it.value.len(),
                            it.cas
                        );
                    } else {
                        let _ = write!(stream, "VALUE {key} {} {}\r\n", it.flags, it.value.len());
                    }
                    let _ = stream.write_all(&it.value);
                    let _ = stream.write_all(b"\r\n");
                }
            }
            let _ = stream.write_all(b"END\r\n");
        }
        "set" | "add" | "replace" | "append" | "prepend" | "cas" => {
            let cmd = parts[0];
            let key = parts[1].as_bytes().to_vec();
            let flags: u32 = parts[2].parse().unwrap_or(0);
            let exp: u32 = parts[3].parse().unwrap_or(0);
            let len: usize = parts[4].parse().unwrap_or(0);
            let cas_in: u64 = if cmd == "cas" {
                parts.get(5).and_then(|s| s.parse().ok()).unwrap_or(0)
            } else {
                0
            };
            let noreply = parts.last() == Some(&"noreply");

            let mut data = vec![0u8; len];
            if stream.read_exact(&mut data).is_err() {
                return false;
            }
            let mut crlf = [0u8; 2];
            if stream.read_exact(&mut crlf).is_err() {
                return false;
            }

            let mut st = store.lock().unwrap();
            let resp: &[u8] = match cmd {
                "set" => {
                    let cas = st.alloc_cas();
                    st.items.insert(
                        key,
                        StoredItem {
                            value: data,
                            flags,
                            cas,
                            expires_at: parse_expiry(exp),
                        },
                    );
                    b"STORED\r\n"
                }
                "add" => {
                    if st.get_live(&key).is_some() {
                        b"NOT_STORED\r\n"
                    } else {
                        let cas = st.alloc_cas();
                        st.items.insert(
                            key,
                            StoredItem {
                                value: data,
                                flags,
                                cas,
                                expires_at: parse_expiry(exp),
                            },
                        );
                        b"STORED\r\n"
                    }
                }
                "replace" => {
                    if st.get_live(&key).is_none() {
                        b"NOT_STORED\r\n"
                    } else {
                        let cas = st.alloc_cas();
                        st.items.insert(
                            key,
                            StoredItem {
                                value: data,
                                flags,
                                cas,
                                expires_at: parse_expiry(exp),
                            },
                        );
                        b"STORED\r\n"
                    }
                }
                "append" | "prepend" => {
                    if let Some(mut cur) = st.get_live(&key) {
                        if cmd == "append" {
                            cur.value.extend_from_slice(&data);
                        } else {
                            let mut combined = data;
                            combined.extend_from_slice(&cur.value);
                            cur.value = combined;
                        }
                        cur.cas = st.alloc_cas();
                        st.items.insert(key, cur);
                        b"STORED\r\n"
                    } else {
                        b"NOT_STORED\r\n"
                    }
                }
                "cas" => match st.get_live(&key) {
                    None => b"NOT_FOUND\r\n",
                    Some(cur) if cur.cas != cas_in => b"EXISTS\r\n",
                    Some(_) => {
                        let cas = st.alloc_cas();
                        st.items.insert(
                            key,
                            StoredItem {
                                value: data,
                                flags,
                                cas,
                                expires_at: parse_expiry(exp),
                            },
                        );
                        b"STORED\r\n"
                    }
                },
                _ => b"ERROR\r\n",
            };
            if !noreply {
                let _ = stream.write_all(resp);
            }
        }
        "delete" => {
            let key = parts[1].as_bytes();
            let noreply = parts.last() == Some(&"noreply");
            let removed = store.lock().unwrap().items.remove(key).is_some();
            if !noreply {
                let _ = stream.write_all(if removed {
                    b"DELETED\r\n"
                } else {
                    b"NOT_FOUND\r\n"
                });
            }
        }
        "incr" | "decr" => {
            let is_incr = parts[0] == "incr";
            let key = parts[1].as_bytes().to_vec();
            let delta: u64 = parts[2].parse().unwrap_or(1);
            let noreply = parts.last() == Some(&"noreply");
            let mut st = store.lock().unwrap();
            if let Some(mut cur) = st.get_live(&key) {
                let n: u64 = std::str::from_utf8(&cur.value)
                    .ok()
                    .and_then(|s| s.trim().parse().ok())
                    .unwrap_or(0);
                let next = if is_incr {
                    n.wrapping_add(delta)
                } else {
                    n.saturating_sub(delta)
                };
                cur.value = next.to_string().into_bytes();
                cur.cas = st.alloc_cas();
                st.items.insert(key, cur);
                if !noreply {
                    let _ = write!(stream, "{next}\r\n");
                }
            } else if !noreply {
                let _ = stream.write_all(b"NOT_FOUND\r\n");
            }
        }
        "touch" => {
            let key = parts[1].as_bytes().to_vec();
            let exp: u32 = parts[2].parse().unwrap_or(0);
            let noreply = parts.last() == Some(&"noreply");
            let mut st = store.lock().unwrap();
            if let Some(mut cur) = st.get_live(&key) {
                cur.expires_at = parse_expiry(exp);
                st.items.insert(key, cur);
                if !noreply {
                    let _ = stream.write_all(b"TOUCHED\r\n");
                }
            } else if !noreply {
                let _ = stream.write_all(b"NOT_FOUND\r\n");
            }
        }
        _ => {
            let _ = stream.write_all(b"ERROR\r\n");
        }
    }
    let _ = stream.flush();
    true
}

fn write_bin_res(
    stream: &mut TcpStream,
    opcode: u8,
    status: u16,
    extras: &[u8],
    key: &[u8],
    value: &[u8],
    cas: u64,
) {
    let mut hdr = [0u8; 24];
    hdr[0] = 0x81;
    hdr[1] = opcode;
    hdr[2..4].copy_from_slice(&(key.len() as u16).to_be_bytes());
    hdr[4] = extras.len() as u8;
    hdr[6..8].copy_from_slice(&status.to_be_bytes());
    let total = (extras.len() + key.len() + value.len()) as u32;
    hdr[8..12].copy_from_slice(&total.to_be_bytes());
    hdr[16..24].copy_from_slice(&cas.to_be_bytes());
    let _ = stream.write_all(&hdr);
    let _ = stream.write_all(extras);
    let _ = stream.write_all(key);
    let _ = stream.write_all(value);
}

fn handle_binary_packet(
    stream: &mut TcpStream,
    store: &Arc<Mutex<MockStore>>,
    authed: &mut bool,
) -> bool {
    let mut rest_hdr = [0u8; 23];
    if stream.read_exact(&mut rest_hdr).is_err() {
        return false;
    }
    let opcode = rest_hdr[0];
    let key_len = u16::from_be_bytes([rest_hdr[1], rest_hdr[2]]) as usize;
    let extras_len = usize::from(rest_hdr[3]);
    let total_body =
        u32::from_be_bytes([rest_hdr[7], rest_hdr[8], rest_hdr[9], rest_hdr[10]]) as usize;
    let cas_in = u64::from_be_bytes([
        rest_hdr[15],
        rest_hdr[16],
        rest_hdr[17],
        rest_hdr[18],
        rest_hdr[19],
        rest_hdr[20],
        rest_hdr[21],
        rest_hdr[22],
    ]);
    let val_len = total_body.saturating_sub(extras_len + key_len);

    let mut extras = vec![0u8; extras_len];
    let mut key = vec![0u8; key_len];
    let mut value = vec![0u8; val_len];
    if stream.read_exact(&mut extras).is_err()
        || stream.read_exact(&mut key).is_err()
        || stream.read_exact(&mut value).is_err()
    {
        return false;
    }

    if opcode == 0x21 {
        // SASL AUTH PLAIN: \0user\0pass
        let st = store.lock().unwrap();
        let ok = match &st.required_auth {
            None => true,
            Some((u, p)) => {
                let mut expected = vec![0u8];
                expected.extend_from_slice(u.as_bytes());
                expected.push(0);
                expected.extend_from_slice(p.as_bytes());
                value == expected
            }
        };
        if ok {
            *authed = true;
            write_bin_res(stream, opcode, 0x0000, &[], &[], b"Authenticated", 0);
        } else {
            write_bin_res(stream, opcode, 0x0020, &[], &[], b"Auth failure", 0);
        }
        let _ = stream.flush();
        return true;
    }

    if !*authed {
        write_bin_res(stream, opcode, 0x0020, &[], &[], b"Auth required", 0);
        let _ = stream.flush();
        return true;
    }

    match opcode {
        0x07 | 0x17 => return false, // QUIT / QUITQ
        0x0a => {
            write_bin_res(stream, 0x0a, 0x0000, &[], &[], &[], 0);
        }
        0x0b => {
            write_bin_res(stream, 0x0b, 0x0000, &[], &[], b"1.6.29-mock", 0);
        }
        0x00 | 0x0d => {
            // GET / GETKQ
            let quiet = opcode == 0x0d;
            let mut st = store.lock().unwrap();
            if let Some(it) = st.get_live(&key) {
                let k = if quiet { key.as_slice() } else { &[] };
                write_bin_res(
                    stream,
                    opcode,
                    0x0000,
                    &it.flags.to_be_bytes(),
                    k,
                    &it.value,
                    it.cas,
                );
            } else if !quiet {
                write_bin_res(stream, opcode, 0x0001, &[], &[], &[], 0);
            }
        }
        0x01 | 0x11 | 0x02 | 0x12 | 0x03 | 0x13 => {
            let quiet = matches!(opcode, 0x11..=0x13);
            let flags = if extras.len() >= 4 {
                u32::from_be_bytes([extras[0], extras[1], extras[2], extras[3]])
            } else {
                0
            };
            let exp = if extras.len() >= 8 {
                u32::from_be_bytes([extras[4], extras[5], extras[6], extras[7]])
            } else {
                0
            };
            let mut st = store.lock().unwrap();
            let (status, cas) = match opcode {
                0x01 | 0x11 => {
                    if cas_in != 0 {
                        match st.get_live(&key) {
                            None => (0x0001, 0),
                            Some(cur) if cur.cas != cas_in => (0x0002, 0),
                            Some(_) => {
                                let c = st.alloc_cas();
                                st.items.insert(
                                    key,
                                    StoredItem {
                                        value,
                                        flags,
                                        cas: c,
                                        expires_at: parse_expiry(exp),
                                    },
                                );
                                (0x0000, c)
                            }
                        }
                    } else {
                        let c = st.alloc_cas();
                        st.items.insert(
                            key,
                            StoredItem {
                                value,
                                flags,
                                cas: c,
                                expires_at: parse_expiry(exp),
                            },
                        );
                        (0x0000, c)
                    }
                }
                0x02 | 0x12 => {
                    if st.get_live(&key).is_some() {
                        (0x0002, 0)
                    } else {
                        let c = st.alloc_cas();
                        st.items.insert(
                            key,
                            StoredItem {
                                value,
                                flags,
                                cas: c,
                                expires_at: parse_expiry(exp),
                            },
                        );
                        (0x0000, c)
                    }
                }
                _ => {
                    if st.get_live(&key).is_none() {
                        (0x0001, 0)
                    } else {
                        let c = st.alloc_cas();
                        st.items.insert(
                            key,
                            StoredItem {
                                value,
                                flags,
                                cas: c,
                                expires_at: parse_expiry(exp),
                            },
                        );
                        (0x0000, c)
                    }
                }
            };
            if !quiet || status != 0 {
                write_bin_res(stream, opcode, status, &[], &[], &[], cas);
            }
        }
        0x04 | 0x14 => {
            let quiet = opcode == 0x14;
            let removed = store.lock().unwrap().items.remove(&key).is_some();
            if !quiet || !removed {
                write_bin_res(
                    stream,
                    opcode,
                    if removed { 0x0000 } else { 0x0001 },
                    &[],
                    &[],
                    &[],
                    0,
                );
            }
        }
        0x05 | 0x06 => {
            let is_incr = opcode == 0x05;
            let delta = u64::from_be_bytes(extras[0..8].try_into().unwrap());
            let initial = u64::from_be_bytes(extras[8..16].try_into().unwrap());
            let exp = u32::from_be_bytes(extras[16..20].try_into().unwrap());
            let mut st = store.lock().unwrap();
            if let Some(mut cur) = st.get_live(&key) {
                let n: u64 = std::str::from_utf8(&cur.value)
                    .ok()
                    .and_then(|s| s.trim().parse().ok())
                    .unwrap_or(0);
                let next = if is_incr {
                    n.wrapping_add(delta)
                } else {
                    n.saturating_sub(delta)
                };
                cur.value = next.to_string().into_bytes();
                let c = st.alloc_cas();
                cur.cas = c;
                st.items.insert(key, cur);
                write_bin_res(stream, opcode, 0x0000, &[], &[], &next.to_be_bytes(), c);
            } else if exp == u32::MAX {
                write_bin_res(stream, opcode, 0x0001, &[], &[], &[], 0);
            } else {
                let c = st.alloc_cas();
                st.items.insert(
                    key,
                    StoredItem {
                        value: initial.to_string().into_bytes(),
                        flags: 0,
                        cas: c,
                        expires_at: parse_expiry(exp),
                    },
                );
                write_bin_res(stream, opcode, 0x0000, &[], &[], &initial.to_be_bytes(), c);
            }
        }
        0x08 | 0x18 => {
            store.lock().unwrap().items.clear();
            if opcode == 0x08 {
                write_bin_res(stream, 0x08, 0x0000, &[], &[], &[], 0);
            }
        }
        0x0e | 0x0f => {
            let mut st = store.lock().unwrap();
            if let Some(mut cur) = st.get_live(&key) {
                if opcode == 0x0e {
                    cur.value.extend_from_slice(&value);
                } else {
                    let mut combined = value;
                    combined.extend_from_slice(&cur.value);
                    cur.value = combined;
                }
                let c = st.alloc_cas();
                cur.cas = c;
                st.items.insert(key, cur);
                write_bin_res(stream, opcode, 0x0000, &[], &[], &[], c);
            } else {
                write_bin_res(stream, opcode, 0x0005, &[], &[], &[], 0);
            }
        }
        0x10 => {
            let count = store.lock().unwrap().items.len().to_string();
            write_bin_res(
                stream,
                0x10,
                0x0000,
                &[],
                b"curr_items",
                count.as_bytes(),
                0,
            );
            write_bin_res(stream, 0x10, 0x0000, &[], &[], &[], 0);
        }
        0x1c => {
            let exp = u32::from_be_bytes(extras[0..4].try_into().unwrap());
            let mut st = store.lock().unwrap();
            if let Some(mut cur) = st.get_live(&key) {
                cur.expires_at = parse_expiry(exp);
                st.items.insert(key, cur);
                write_bin_res(stream, 0x1c, 0x0000, &[], &[], &[], 0);
            } else {
                write_bin_res(stream, 0x1c, 0x0001, &[], &[], &[], 0);
            }
        }
        _ => {
            write_bin_res(stream, opcode, 0x0081, &[], &[], &[], 0);
        }
    }
    let _ = stream.flush();
    true
}

fn run_php(code: &str) -> String {
    let _request = RequestGuard::begin();
    let mut vm = Vm::with_extensions("cli", shared_registry()).unwrap();
    vm.capture_output();
    let src = code.trim_start().strip_prefix("<?php").unwrap_or(code);
    let status = vm.run_direct(src);
    let out = String::from_utf8_lossy(&vm.take_output()).into_owned();
    assert_eq!(status, 0, "PHP failed with status {status}:\n{out}");
    out
}

#[test]
fn memcached_metadata_and_constants() {
    let out = run_php(
        r#"<?php
        var_dump(extension_loaded('memcached'));
        var_dump(class_exists('Memcached'));
        var_dump(class_exists('MemcachedException'));
        var_dump(Memcached::HAVE_JSON);
        var_dump(Memcached::HAVE_IGBINARY);
        var_dump(Memcached::HAVE_MSGPACK);
        var_dump(Memcached::HAVE_SESSION);
        var_dump(Memcached::HAVE_SASL);
        var_dump(ini_get('memcached.compression_type'));
        var_dump(ini_get('memcached.sess_prefix'));
        "#,
    );
    assert_eq!(
        out,
        concat!(
            "bool(true)\n",
            "bool(true)\n",
            "bool(true)\n",
            "bool(true)\n",
            "bool(true)\n",
            "bool(true)\n",
            "bool(true)\n",
            "bool(true)\n",
            "string(6) \"fastlz\"\n",
            "string(14) \"memc.sess.key.\"\n",
        )
    );
}

#[test]
fn memcached_ascii_and_binary_crud_cas_multi_delayed() {
    let srv = MockServer::start(None);
    for binary in [0, 1] {
        let code = format!(
            r#"<?php
            $m = new Memcached();
            $m->setOption(Memcached::OPT_BINARY_PROTOCOL, {binary});
            $m->setOption(Memcached::OPT_PREFIX_KEY, 'app:');
            $m->addServer('127.0.0.1', {port});

            var_dump($m->set('str', 'hello'));
            var_dump($m->get('str'));
            var_dump($m->set('num', 42));
            var_dump($m->get('num'));
            var_dump($m->set('flt', 3.5));
            var_dump($m->get('flt'));
            var_dump($m->set('flg', true));
            var_dump($m->get('flg'));

            // add / replace
            var_dump($m->add('str', 'nope'));
            var_dump($m->getResultCode() === Memcached::RES_NOTSTORED || $m->getResultCode() === Memcached::RES_DATA_EXISTS);
            var_dump($m->replace('str', 'world'));
            var_dump($m->get('str'));

            // CAS
            $ext = $m->get('str', null, Memcached::GET_EXTENDED);
            var_dump($ext['value']);
            var_dump($m->cas($ext['cas'], 'str', 'cas_ok'));
            var_dump($m->get('str'));
            var_dump($m->cas($ext['cas'], 'str', 'cas_stale'));
            var_dump($m->getResultCode() === Memcached::RES_DATA_EXISTS);

            // setMulti / getMulti with GET_PRESERVE_ORDER
            var_dump($m->setMulti(['k1' => 'v1', 'k2' => 'v2']));
            $multi = $m->getMulti(['k2', 'missing', 'k1'], Memcached::GET_PRESERVE_ORDER);
            var_dump(array_keys($multi));
            var_dump($multi['k1'], $multi['missing'], $multi['k2']);

            // getDelayed + fetch / fetchAll
            var_dump($m->getDelayed(['k1', 'k2'], true));
            $all = $m->fetchAll();
            var_dump(count($all));

            // increment / decrement
            $m->set('cnt', 10);
            var_dump($m->increment('cnt', 5));
            var_dump($m->decrement('cnt', 3));

            // append / prepend (requires compression off)
            $m->setOption(Memcached::OPT_COMPRESSION, false);
            $m->set('ap', 'mid');
            var_dump($m->append('ap', '_end'));
            var_dump($m->prepend('ap', 'start_'));
            var_dump($m->get('ap'));

            // touch / delete / version / stats / flush
            var_dump($m->touch('ap', 60));
            var_dump($m->delete('ap'));
            var_dump($m->get('ap'));
            $ver = $m->getVersion();
            var_dump(str_contains(current($ver), '1.6.29-mock'));
            var_dump($m->flush());
            "#,
            binary = binary,
            port = srv.port
        );
        let out = run_php(&code);
        assert!(
            out.contains("string(5) \"hello\"")
                && out.contains("int(42)")
                && out.contains("float(3.5)")
                && out.contains("string(6) \"cas_ok\"")
                && out.contains("string(13) \"start_mid_end\"")
                && out.contains("int(15)")
                && out.contains("int(12)"),
            "unexpected output for binary={binary}:\n{out}"
        );
    }
}

#[test]
fn memcached_all_serializers_and_compressors() {
    let srv = MockServer::start(None);
    let code = format!(
        r#"<?php
        $m = new Memcached();
        $m->addServer('127.0.0.1', {port});
        $payload = [
            'name' => 'php-rs',
            'nums' => [1, 2, 3, -99, 100000],
            'nested' => ['ok' => true, 'empty' => null, 'pi' => 3.14],
            'big' => str_repeat('abcdefghij', 400),
        ];

        $serializers = [
            Memcached::SERIALIZER_PHP,
            Memcached::SERIALIZER_JSON_ARRAY,
            Memcached::SERIALIZER_MSGPACK,
            Memcached::SERIALIZER_IGBINARY,
        ];
        $compressors = [
            Memcached::COMPRESSION_FASTLZ,
            Memcached::COMPRESSION_ZLIB,
        ];

        foreach ($serializers as $ser) {{
            foreach ($compressors as $comp) {{
                $m->setOption(Memcached::OPT_SERIALIZER, $ser);
                $m->setOption(Memcached::OPT_COMPRESSION, true);
                $m->setOption(Memcached::OPT_COMPRESSION_TYPE, $comp);
                $k = "ser_" . $ser . "_" . $comp;
                $m->set($k, $payload);
                $got = $m->get($k);
                if ($got !== $payload) {{
                    echo "MISMATCH ser=$ser comp=$comp\n";
                }}
            }}
        }}
        echo "ALL_OK\n";
        "#,
        port = srv.port
    );
    let out = run_php(&code);
    assert_eq!(out, "ALL_OK\n");
}

#[test]
fn memcached_callbacks_persistent_ketama_and_sasl() {
    let srv1 = MockServer::start(None);
    let srv2 = MockServer::start(None);
    let sasl_srv = MockServer::start(Some(("alice".into(), "secret".into())));

    // Callbacks + Ketama + Persistent pool across two requests
    let code1 = format!(
        r#"<?php
        $init_calls = 0;
        $m = new Memcached('pool_test', function($obj, $id) use (&$init_calls) {{
            $init_calls++;
            $obj->setOption(Memcached::OPT_LIBKETAMA_COMPATIBLE, true);
            $obj->addServers([
                ['127.0.0.1', {p1}, 10],
                ['127.0.0.1', {p2}, 20],
            ]);
        }});
        var_dump($m->isPersistent(), $m->isPristine(), $init_calls, count($m->getServerList()));

        // Read-through cache_cb
        $val = $m->get('miss_cb', function($memc, $key, &$value) {{
            $value = 'computed_' . $key;
            return true;
        }});
        var_dump($val);
        var_dump($m->get('miss_cb'));

        // SASL PLAIN auth (binary protocol)
        $auth = new Memcached();
        $auth->setOption(Memcached::OPT_BINARY_PROTOCOL, true);
        $auth->setSaslAuthData('alice', 'secret');
        $auth->addServer('127.0.0.1', {psasl});
        var_dump($auth->set('secret_key', 'top_secret'));
        var_dump($auth->get('secret_key'));

        // Bad SASL credentials
        $bad = new Memcached();
        $bad->setOption(Memcached::OPT_BINARY_PROTOCOL, true);
        $bad->setSaslAuthData('alice', 'wrong');
        $bad->addServer('127.0.0.1', {psasl});
        var_dump($bad->set('secret_key', 'nope'));
        var_dump($bad->getResultCode() === Memcached::RES_AUTH_FAILURE);
        "#,
        p1 = srv1.port,
        p2 = srv2.port,
        psasl = sasl_srv.port
    );
    let out1 = run_php(&code1);
    assert_eq!(
        out1,
        concat!(
            "bool(true)\n",
            "bool(true)\n",
            "int(1)\n",
            "int(2)\n",
            "string(16) \"computed_miss_cb\"\n",
            "string(16) \"computed_miss_cb\"\n",
            "bool(true)\n",
            "string(10) \"top_secret\"\n",
            "bool(false)\n",
            "bool(true)\n",
        )
    );

    // Second VM reuses the same persistent pool!
    let code2 = r#"<?php
        $init_calls = 0;
        $m = new Memcached('pool_test', function($obj, $id) use (&$init_calls) {
            $init_calls++;
        });
        var_dump($m->isPersistent(), $m->isPristine(), $init_calls, count($m->getServerList()));
        var_dump($m->get('miss_cb'));
    "#;
    let out2 = run_php(code2);
    assert_eq!(
        out2,
        concat!(
            "bool(true)\n",
            "bool(false)\n",
            "int(0)\n",
            "int(2)\n",
            "string(16) \"computed_miss_cb\"\n",
        )
    );
}

#[test]
fn memcached_session_save_handler() {
    let srv = MockServer::start(None);
    let code1 = format!(
        r#"<?php
        ini_set('session.save_handler', 'memcached');
        ini_set('session.save_path', '127.0.0.1:{port}');
        ini_set('memcached.sess_binary_protocol', '1');
        session_id('phprsmemcsess01');
        session_start();
        $_SESSION['user'] = 'eagle';
        $_SESSION['count'] = 7;
        session_write_close();
        echo "WROTE\n";
        "#,
        port = srv.port
    );
    assert_eq!(run_php(&code1), "WROTE\n");

    let code2 = format!(
        r#"<?php
        ini_set('session.save_handler', 'memcached');
        ini_set('session.save_path', '127.0.0.1:{port}');
        ini_set('memcached.sess_binary_protocol', '1');
        session_id('phprsmemcsess01');
        session_start();
        var_dump($_SESSION['user'], $_SESSION['count']);
        session_destroy();
        "#,
        port = srv.port
    );
    assert_eq!(run_php(&code2), "string(5) \"eagle\"\nint(7)\n");
}
