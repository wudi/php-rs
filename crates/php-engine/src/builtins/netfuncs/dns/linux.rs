//! DNS record searches use the resolver's search list and nameservers,
//! independently of hosts-file lookups. Preserve the response wire image
//! for authority, additional and raw records.

use super::super::{HOST_NOT_FOUND, NO_DATA, NO_RECOVERY, T_AAAA, TRY_AGAIN};
use super::{Answer, HFIXEDSZ, MAX_PACKET, question};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpStream, UdpSocket};
use std::os::unix::ffi::OsStrExt;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

struct Config {
    servers: Vec<SocketAddr>,
    search: Vec<Vec<u8>>,
    ndots: usize,
    attempts: usize,
    timeout: usize,
    rotate: bool,
    tcp: bool,
    no_tld: bool,
    no_aaaa: bool,
    edns: bool,
    trust_ad: bool,
}

fn words(line: &[u8]) -> impl Iterator<Item = &[u8]> {
    line.split(u8::is_ascii_whitespace)
        .filter(|w| !w.is_empty())
}

impl Config {
    fn parse(contents: &[u8]) -> Self {
        let mut config = Self {
            servers: Vec::new(),
            search: Vec::new(),
            ndots: 1,
            attempts: 2,
            timeout: 5,
            rotate: false,
            tcp: false,
            no_tld: false,
            no_aaaa: false,
            edns: false,
            trust_ad: false,
        };
        for line in contents.split(|&b| b == b'\n') {
            let mut fields = words(line).take_while(|w| !matches!(w[0], b'#' | b';'));
            match fields.next() {
                Some(b"nameserver") if config.servers.len() < 3 => {
                    if let Some(address) = fields.next().and_then(nameserver) {
                        config.servers.push(address);
                    }
                }
                Some(b"domain") => config.search = fields.take(1).map(<[u8]>::to_vec).collect(),
                Some(b"search") => config.search = fields.map(<[u8]>::to_vec).collect(),
                Some(b"options") => config.options(fields),
                _ => {}
            }
        }
        if config.servers.is_empty() {
            config.servers.push(SocketAddr::from(([127, 0, 0, 1], 53)));
        }
        config
    }

    fn options<'a>(&mut self, fields: impl Iterator<Item = &'a [u8]>) {
        for field in fields {
            let mut parts = field.splitn(2, |&b| b == b':');
            let key = parts.next().unwrap_or_default();
            let value = parts
                .next()
                .and_then(|s| std::str::from_utf8(s).ok()?.parse::<usize>().ok());
            match (key, value) {
                (b"ndots", Some(n)) => self.ndots = n.min(15),
                (b"attempts", Some(n)) => self.attempts = n.min(5),
                (b"timeout", Some(n)) => self.timeout = n.min(30),
                (b"rotate", _) => self.rotate = true,
                (b"use-vc" | b"usevc" | b"tcp", _) => self.tcp = true,
                (b"no-tld-query" | b"no_tld_query", _) => self.no_tld = true,
                (b"no-aaaa", _) => self.no_aaaa = true,
                (b"edns0", _) => self.edns = true,
                (b"trust-ad", _) => self.trust_ad = true,
                _ => {}
            }
        }
    }

    fn load() -> Self {
        let mut config = Self::parse(&std::fs::read("/etc/resolv.conf").unwrap_or_default());
        let _guard = crate::builtins::errfuncs::env_lock();
        if let Some(domains) = std::env::var_os("LOCALDOMAIN") {
            config.search = words(domains.as_bytes()).map(<[u8]>::to_vec).collect();
        } else if config.search.is_empty() {
            let mut host = [0u8; 256];
            // SAFETY: gethostname writes at most the size of the supplied array.
            if unsafe { libc::gethostname(host.as_mut_ptr().cast(), host.len()) } == 0 {
                let name = host.split(|b| *b == 0).next().unwrap_or_default();
                if let Some(dot) = name.iter().position(|&b| b == b'.') {
                    config.search.push(name[dot + 1..].to_vec());
                }
            }
        }
        if let Some(options) = std::env::var_os("RES_OPTIONS") {
            config.options(words(options.as_bytes()));
        }
        config
    }

    fn search(&self, name: &[u8], ty: u16) -> Result<Answer, i32> {
        if name.ends_with(b".") {
            return self.lookup(name, ty);
        }
        let dots = name.iter().filter(|&&b| b == b'.').count();
        let mut first = None;
        if dots >= self.ndots {
            match self.lookup(name, ty) {
                Ok(answer) => return Ok(answer),
                Err(error) => first = Some(error),
            }
        }
        let mut error = HOST_NOT_FOUND;
        let mut nodata = false;
        let mut temporary = false;
        let mut root = false;
        for domain in &self.search {
            let suffix = domain.strip_prefix(b".").unwrap_or(domain);
            root |= suffix.is_empty();
            match self.lookup(&[name, b".", suffix].concat(), ty) {
                Ok(answer) => return Ok(answer),
                Err(e) => error = e,
            }
            match error {
                NO_DATA => nodata = true,
                HOST_NOT_FOUND => {}
                TRY_AGAIN => temporary = true,
                _ => break,
            }
        }
        if let Some(error) = first {
            return Err(error);
        }
        if !root && (dots != 0 || self.search.is_empty() || !self.no_tld) {
            match self.lookup(name, ty) {
                Ok(answer) => return Ok(answer),
                Err(e) => error = e,
            }
        }
        Err(if nodata {
            NO_DATA
        } else if temporary {
            TRY_AGAIN
        } else {
            error
        })
    }

    fn lookup(&self, name: &[u8], ty: u16) -> Result<Answer, i32> {
        if name.is_empty() || name.len() >= 1024 {
            return Err(NO_RECOVERY);
        }
        let suppress = self.no_aaaa && ty == T_AAAA as u16;
        let mut packet = question(name, if suppress { 1 } else { ty }).ok_or(NO_RECOVERY)?;
        getrandom::fill(&mut packet[..2]).map_err(|_| NO_RECOVERY)?;
        let question_end = packet.len();
        if self.trust_ad {
            packet[3] |= 0x20;
        }
        if self.edns && !suppress {
            packet[11] = 1;
            // Empty OPT pseudo-record, advertising a 1200-byte UDP payload.
            packet.extend_from_slice(&[0, 0, 41, 4, 176, 0, 0, 0, 0, 0, 0]);
        }
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let count = self.servers.len();
        let start = if self.rotate {
            NEXT.fetch_add(1, Ordering::Relaxed) % count
        } else {
            0
        };
        for _ in 0..self.attempts {
            for index in 0..count {
                let server = self.servers[(start + index) % count];
                let secs = if index == 0 {
                    self.timeout
                } else {
                    (self.timeout << index) / count
                };
                let timeout = Duration::from_secs(secs.max(1) as u64);
                let Ok((buf, used_tcp)) =
                    exchange(server, &packet, question_end, timeout, self.tcp)
                else {
                    continue;
                };
                let answer = Answer { buf };
                match answer.buf[3] & 0x0f {
                    0 if suppress || answer.hdr(6) == 0 => {
                        if !suppress
                            && answer.buf[2] & 4 == 0
                            && answer.buf[3] & 0x80 == 0
                            && answer.hdr(10) == 0
                        {
                            continue;
                        }
                        return Err(NO_DATA);
                    }
                    0 => return Ok(answer),
                    // UDP rejects these replies and tries another server.
                    // TCP returns the response code to the query layer.
                    2 | 4 | 5 if !used_tcp => continue,
                    2 => return Err(TRY_AGAIN),
                    3 => return Err(HOST_NOT_FOUND),
                    _ => return Err(NO_RECOVERY),
                }
            }
        }
        Err(TRY_AGAIN)
    }
}

fn nameserver(bytes: &[u8]) -> Option<SocketAddr> {
    let address = std::str::from_utf8(bytes).ok()?;
    if let Some((v6, zone)) = address.split_once('%') {
        let mut addr = std::net::SocketAddrV6::new(v6.parse().ok()?, 53, 0, 0);
        let scope = if let Ok(id) = zone.parse() {
            id
        } else {
            let interface = std::ffi::CString::new(zone).ok()?;
            // SAFETY: interface is a terminated string valid through the call.
            unsafe { libc::if_nametoindex(interface.as_ptr()) }
        };
        addr.set_scope_id(scope);
        return Some(addr.into());
    }
    Some(SocketAddr::new(address.parse::<IpAddr>().ok()?, 53))
}

pub(super) fn search(name: &[u8], ty: u16) -> Result<Answer, i32> {
    let config = Config::load();
    let aliases = {
        let _guard = crate::builtins::errfuncs::env_lock();
        std::env::var_os("HOSTALIASES")
    };
    if !name.contains(&b'.')
        && let Some(file) = aliases
        && let Ok(file) = std::fs::File::open(file)
    {
        let mut reader = BufReader::new(file);
        let mut line = Vec::new();
        loop {
            line.clear();
            // The host alias reader uses a fixed-size line buffer.
            let read = reader.by_ref().take(8192).read_until(b'\n', &mut line);
            if !matches!(read, Ok(1..)) {
                break;
            }
            let mut fields = words(&line);
            if fields
                .next()
                .is_some_and(|alias| alias.eq_ignore_ascii_case(name))
                && let Some(target) = fields.next()
            {
                return config.lookup(target, ty);
            }
        }
    }
    config.search(name, ty)
}

fn matches_question(reply: &[u8], request: &[u8], end: usize) -> bool {
    if reply.len() < HFIXEDSZ || reply[..2] != request[..2] || reply[2] & 0x80 == 0 {
        return false;
    }
    // Some servers reject a request without echoing the question.
    if reply.len() == HFIXEDSZ && reply[4..6] == [0, 0] {
        return matches!(reply[3] & 15, 2 | 4 | 5);
    }
    reply[4..6] == [0, 1]
        && reply.get(HFIXEDSZ..end).is_some_and(|q| {
            q[..q.len() - 4].eq_ignore_ascii_case(&request[HFIXEDSZ..end - 4])
                && q[q.len() - 4..] == request[end - 4..end]
        })
}

fn remaining(deadline: Instant) -> io::Result<Duration> {
    deadline
        .checked_duration_since(Instant::now())
        .filter(|time| !time.is_zero())
        .ok_or_else(|| io::ErrorKind::TimedOut.into())
}

fn exchange(
    server: SocketAddr,
    request: &[u8],
    end: usize,
    timeout: Duration,
    tcp: bool,
) -> io::Result<(Vec<u8>, bool)> {
    let deadline = Instant::now() + timeout;
    if !tcp {
        // A connected socket accepts datagrams only from this nameserver.
        let socket = UdpSocket::bind(if server.is_ipv4() {
            "0.0.0.0:0"
        } else {
            "[::]:0"
        })?;
        socket.connect(server)?;
        socket.send(request)?;
        let mut buf = vec![0; MAX_PACKET];
        loop {
            socket.set_read_timeout(Some(remaining(deadline)?))?;
            let n = socket.recv(&mut buf)?;
            if !matches_question(&buf[..n], request, end) {
                continue;
            }
            if buf[2] & 2 != 0 {
                break; // TC requires retrying this question over TCP.
            }
            buf.truncate(n);
            return Ok((buf, false));
        }
    }
    let mut stream = TcpStream::connect_timeout(&server, remaining(deadline)?)?;
    stream.set_write_timeout(Some(remaining(deadline)?))?;
    stream.write_all(&(request.len() as u16).to_be_bytes())?;
    stream.write_all(request)?;
    let mut read = |mut bytes: &mut [u8]| -> io::Result<()> {
        while !bytes.is_empty() {
            stream.set_read_timeout(Some(remaining(deadline)?))?;
            let n = stream.read(bytes)?;
            if n == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            bytes = &mut bytes[n..];
        }
        Ok(())
    };
    loop {
        let mut length = [0; 2];
        read(&mut length)?;
        let mut reply = vec![0; u16::from_be_bytes(length) as usize];
        read(&mut reply)?;
        if matches_question(&reply, request, end) {
            return Ok((reply, true));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::os::fd::AsRawFd;

    #[test]
    fn resolver_configuration() {
        let config = Config::parse(b"domain old.test\nsearch first.test second.test # comment\n\
            nameserver 192.0.2.1\nnameserver fe80::1%3\noptions ndots:2 attempts:1 timeout:4 rotate use-vc");
        assert_eq!(config.search, [b"first.test".as_slice(), b"second.test"]);
        assert_eq!(config.servers[0], "192.0.2.1:53".parse().unwrap());
        assert_eq!(config.servers[1], "[fe80::1%3]:53".parse().unwrap());
        assert_eq!((config.ndots, config.attempts, config.timeout), (2, 1, 4));
        assert!(config.rotate && config.tcp);
    }

    #[test]
    fn search_rejects_unrelated_datagrams_and_retries_truncation_over_tcp() {
        let tcp = TcpListener::bind("127.0.0.1:0").unwrap();
        let server = tcp.local_addr().unwrap();
        let udp = UdpSocket::bind(server).unwrap();
        let timeout = Some(Duration::from_secs(3));
        udp.set_read_timeout(timeout).unwrap();
        let mut config =
            Config::parse(b"search first.test second.test\noptions attempts:1 timeout:2");
        config.servers = vec![server];
        let worker = std::thread::spawn(move || {
            let mut buf = [0u8; 512];
            for (name, flags) in [
                ("mx.first.test", [0x81, 0x83]),
                ("mx.second.test", [0x83, 0x80]),
            ] {
                let (len, peer) = udp.recv_from(&mut buf).unwrap();
                let q = &mut buf[..len];
                assert_eq!(&q[2..], &question(name.as_bytes(), 15).unwrap()[2..]);
                q[2..4].copy_from_slice(&flags);
                if flags[0] & 2 != 0 {
                    let mut wrong = q.to_vec();
                    wrong[2] &= !2;
                    wrong[3] |= 3;
                    wrong[0] ^= 1;
                    udp.send_to(&wrong, peer).unwrap();
                    wrong[0] ^= 1;
                    wrong[13] = b'x';
                    udp.send_to(&wrong, peer).unwrap();
                    udp.send_to(&wrong[..14], peer).unwrap();
                }
                udp.send_to(q, peer).unwrap();
            }
            assert!(crate::net::poll_ready(tcp.as_raw_fd(), false, timeout).unwrap());
            let (mut stream, _) = tcp.accept().unwrap();
            stream.set_read_timeout(timeout).unwrap();
            let mut length = [0; 2];
            stream.read_exact(&mut length).unwrap();
            let mut reply = vec![0; u16::from_be_bytes(length) as usize];
            stream.read_exact(&mut reply).unwrap();
            assert_eq!(&reply[2..], &question(b"mx.second.test", 15).unwrap()[2..]);
            reply[2..4].copy_from_slice(&[0x81, 0x80]);
            reply[7] = 1;
            // Preference 10, then a target using the question as a suffix.
            reply.extend_from_slice(
                b"\xc0\x0c\x00\x0f\x00\x01\x00\x00\x00\x1e\x00\x09\x00\x0a\x04mail\xc0\x0c",
            );
            stream
                .write_all(&(reply.len() as u16).to_be_bytes())
                .unwrap();
            stream.write_all(&reply).unwrap();
        });
        let answer = config.search(b"mx", 15).unwrap();
        worker.join().unwrap();
        let end = answer.buf.len();
        assert_eq!(answer.hdr(end - 9), 10);
        assert_eq!(
            answer.expand(end - 7, end),
            Some((b"mail.mx.second.test".to_vec(), 7))
        );
    }
}
