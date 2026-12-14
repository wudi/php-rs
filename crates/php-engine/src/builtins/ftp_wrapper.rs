//! The `ftp://` and `ftps://` stream wrappers: a port of
//! ext/standard/ftp_fopen_wrapper.c. Reads, directory listings, `stat` and
//! recursive `mkdir`; write modes, `unlink`/`rename`/`rmdir` are not
//! implemented here (the ftp_* extension functions are separate).
//!
//! Protocol parsing uses the C's 512-byte `tmp_line` buffers. MDTM parsing
//! stops at the current reply's NUL rather than reading a previous reply's tail.

use crate::builtins::fs::StatBuf;
use crate::builtins::streams::Opened;
#[cfg(feature = "ext-openssl")]
use crate::net::Sock;
use crate::net::{self, NetSocket};
use crate::resource::StreamData;
use crate::vm::Vm;
use crate::zval::Zval;

/// `sizeof(tmp_line)`.
const TMP_SIZE: usize = 512;
/// Most bytes one `GET_FTP_RESULT` line holds: `php_stream_gets` was given
/// `sizeof(tmp_line) - 1` and itself stops one short of that.
const LINE_MAX: usize = TMP_SIZE - 2;
/// `sizeof(ent->d_name)` in the dirstream reader.
const DIRENT_MAX: usize = 256;

/// One C `tmp_line`: the buffer is only NUL-terminated after each line, so a
/// shorter reply leaves the previous line's tail visible past the NUL.
struct Tmp {
    buf: [u8; TMP_SIZE],
    /// index of the NUL after the last line written
    len: usize,
}

impl Tmp {
    fn new() -> Tmp {
        Tmp {
            buf: [0; TMP_SIZE],
            len: 0,
        }
    }

    /// `tmp_line[0] = '\0'`: the caller's error text is emptied, the stale
    /// tail stays (callers that only parse already rely on it).
    fn clear(&mut self) {
        self.buf[0] = 0;
        self.len = 0;
    }

    /// The C string `%s` prints: bytes up to the NUL.
    fn msg(&self) -> Vec<u8> {
        self.buf[..self.len].to_vec()
    }
}

struct Conn {
    net: NetSocket,
    /// bytes read past the current line
    pending: Vec<u8>,
    /// `use_ssl_on_data`: the data connection needs TLS (`PROT P`)
    ssl_data: bool,
}

/// The parts of the URL the wrapper reads (`php_uri`).
struct Url {
    host: Vec<u8>,
    port: u16,
    user: Option<Vec<u8>>,
    pass: Option<Vec<u8>>,
    path: Vec<u8>,
    ssl: bool,
}

fn parse_url(url: &[u8]) -> Option<Url> {
    let u = crate::builtins::string::url_parse(url)?;
    let host = u.host?.into_owned();
    let path = u.path?.into_owned();
    let ssl = u
        .scheme
        .as_deref()
        .is_some_and(|s| s.len() > 3 && s[3].eq_ignore_ascii_case(&b's'));
    Some(Url {
        host,
        port: u.port.filter(|&p| p != 0).unwrap_or(21),
        user: u.user.map(std::borrow::Cow::into_owned),
        pass: u.pass.map(std::borrow::Cow::into_owned),
        path,
        ssl,
    })
}

fn default_timeout() -> Option<std::time::Duration> {
    Some(std::time::Duration::from_secs(
        net::DEFAULT_SOCKET_TIMEOUT as u64,
    ))
}

fn write(c: &mut Conn, data: &[u8]) {
    let _ = c.net.write(data);
}

fn write_cmd(c: &mut Conn, cmd: &[u8], arg: &[u8]) {
    let mut line = Vec::with_capacity(cmd.len() + arg.len() + 3);
    line.extend_from_slice(cmd);
    line.push(b' ');
    line.extend_from_slice(arg);
    line.extend_from_slice(b"\r\n");
    write(c, &line);
}

/// `php_stream_gets(stream, buffer, ...)`: a line through `\n`, at most
/// `max - 1` bytes long; `None` at end of data.
fn gets(c: &mut Conn, max: usize) -> Option<Vec<u8>> {
    let limit = max - 1;
    let mut out = Vec::new();
    loop {
        if !c.pending.is_empty() {
            let room = limit - out.len();
            let window = &c.pending[..room.min(c.pending.len())];
            if let Some(i) = window.iter().position(|&b| b == b'\n') {
                out.extend(c.pending.drain(..=i));
                return Some(out);
            }
            let take = room.min(c.pending.len());
            out.extend(c.pending.drain(..take));
            if out.len() >= limit {
                return Some(out);
            }
            continue;
        }
        match c.net.read(8192) {
            Ok(b) if !b.is_empty() => c.pending = b,
            _ => break,
        }
    }
    (!out.is_empty()).then_some(out)
}

fn strtol(s: &[u8]) -> i64 {
    let mut i = 0;
    while i < s.len() && s[i].is_ascii_whitespace() {
        i += 1;
    }
    let mut neg = false;
    if i < s.len() && (s[i] == b'+' || s[i] == b'-') {
        neg = s[i] == b'-';
        i += 1;
    }
    let mut v: i64 = 0;
    while i < s.len() && s[i].is_ascii_digit() {
        v = v.saturating_mul(10).saturating_add((s[i] - b'0') as i64);
        i += 1;
    }
    if neg { -v } else { v }
}

fn atoi(s: &[u8]) -> i64 {
    strtol(s)
}

/// `GET_FTP_RESULT`: reads lines into `tmp` until a complete `ddd ` status
/// line; returns its code, or the code of the last line at end of data.
fn get_result(c: &mut Conn, tmp: &mut Tmp) -> i64 {
    tmp.clear();
    while let Some(line) = gets(c, TMP_SIZE - 1) {
        let n = line.len().min(LINE_MAX);
        tmp.buf[..n].copy_from_slice(&line[..n]);
        tmp.buf[n] = 0;
        tmp.len = n;
        let complete = n >= 4
            && tmp.buf[0].is_ascii_digit()
            && tmp.buf[1].is_ascii_digit()
            && tmp.buf[2].is_ascii_digit()
            && tmp.buf[3] == b' ';
        if complete {
            return strtol(&tmp.buf[..n]);
        }
    }
    strtol(&tmp.buf[..tmp.len])
}

fn tls_control(vm: &mut Vm, c: &mut Conn, ctx: &Option<Zval>, host: &[u8]) -> bool {
    #[cfg(not(feature = "ext-openssl"))]
    {
        let _ = (vm, c, ctx, host);
        false
    }
    #[cfg(feature = "ext-openssl")]
    {
        let sock = std::mem::replace(&mut c.net.sock, Sock::None);
        let Sock::Tcp(s) = sock else {
            return false;
        };
        let mut o = crate::builtins::sockets::tls_options(vm, ctx, false);
        if o.verify_peer && !crate::builtins::sockets::resolve_cafile(vm, &mut o) {
            return false;
        }
        match net::tls_handshake(s, host, &o, default_timeout()) {
            Ok(t) => {
                c.net.sock = Sock::Tls(Box::new(t));
                c.net.tls = true;
                true
            }
            Err(_) => false,
        }
    }
}

/// `php_ftp_fopen_connect`: the greeting, the FTPS negotiation and the login.
fn connect(vm: &mut Vm, url: &[u8], ctx: &Option<Zval>) -> Result<(Conn, Url), Vec<String>> {
    let u = match parse_url(url) {
        Some(u) => u,
        None => return Err(Vec::new()),
    };
    let sock = match net::connect(net::Family::Tcp, &u.host, u.port, default_timeout()) {
        Ok(s) => s,
        Err((_, msg)) => return Err(vec![msg]),
    };
    let mut net = NetSocket::new(sock);
    net.timeout = default_timeout();
    let mut c = Conn {
        net,
        pending: Vec::new(),
        ssl_data: false,
    };
    let mut tmp = Tmp::new();

    // the greeting: 220-... continuation lines end at "220 ..."
    let result = get_result(&mut c, &mut tmp);
    if !(200..=299).contains(&result) {
        return Err(Vec::new());
    }

    if u.ssl {
        write(&mut c, b"AUTH TLS\r\n");
        let mut result = get_result(&mut c, &mut tmp);
        let mut reuseid = false;
        if result != 234 {
            write(&mut c, b"AUTH SSL\r\n");
            result = get_result(&mut c, &mut tmp);
            if result != 334 {
                return Err(vec!["Server doesn't support FTPS.".to_string()]);
            }
            reuseid = true;
        }
        if !tls_control(vm, &mut c, ctx, &u.host) {
            return Err(vec!["Unable to activate SSL mode".to_string()]);
        }
        write(&mut c, b"PBSZ 0\r\n");
        let _ = get_result(&mut c, &mut tmp);
        write(&mut c, b"PROT P\r\n");
        let result = get_result(&mut c, &mut tmp);
        c.ssl_data = (200..=299).contains(&result) || reuseid;
    }

    let mut errors = Vec::new();
    let user = match &u.user {
        Some(v) => crate::builtins::string::url_decode(v, false),
        None => b"anonymous".to_vec(),
    };
    if user.iter().any(|&b| b < 0x20) {
        errors.push(format!("Invalid login {}", String::from_utf8_lossy(&user)));
        return Err(errors);
    }
    let mut line = b"USER ".to_vec();
    line.extend_from_slice(&user);
    line.extend_from_slice(b"\r\n");
    write(&mut c, &line);
    let mut result = get_result(&mut c, &mut tmp);
    if (300..=399).contains(&result) {
        let pass = match &u.pass {
            Some(v) => crate::builtins::string::url_decode(v, false),
            // FG(from_address) is not modelled; the wrapper defaults to it
            None => b"anonymous".to_vec(),
        };
        if pass.iter().any(|&b| b < 0x20) {
            errors.push(format!(
                "Invalid password {}",
                String::from_utf8_lossy(&pass)
            ));
            return Err(errors);
        }
        let mut line = b"PASS ".to_vec();
        line.extend_from_slice(&pass);
        line.extend_from_slice(b"\r\n");
        write(&mut c, &line);
        result = get_result(&mut c, &mut tmp);
    }
    if !(200..=299).contains(&result) {
        return Err(errors);
    }
    Ok((c, u))
}

/// `php_fopen_do_pasv`: EPSV first, then PASV. `None` is the C's port 0.
/// The address is `None` when EPSV answered (the caller falls back to the
/// URL host).
fn do_pasv(c: &mut Conn) -> Option<(Option<Vec<u8>>, u16)> {
    let mut tmp = Tmp::new();
    write(c, b"EPSV\r\n");
    let result = get_result(c, &mut tmp);
    if result == 229 {
        let t = tmp.msg();
        let mut bars = 0;
        for (i, &b) in t.iter().enumerate().skip(4) {
            if b == b'|' {
                bars += 1;
                if bars == 3 {
                    let port = strtol(&t[i + 1..]);
                    return (port > 0).then_some((None, port as u16));
                }
            }
        }
        return None;
    }

    write(c, b"PASV\r\n");
    if get_result(c, &mut tmp) != 227 {
        return None;
    }
    let t = tmp.msg();
    let mut i = 4;
    while i < t.len() && !t[i].is_ascii_digit() {
        i += 1;
    }
    if i == t.len() {
        return None;
    }
    let mut ip = Vec::new();
    for _ in 0..4 {
        let start = i;
        while i < t.len() && t[i].is_ascii_digit() {
            i += 1;
        }
        ip.extend_from_slice(&t[start..i]);
        if i == t.len() || t[i] != b',' {
            return None;
        }
        ip.push(b'.');
        i += 1;
    }
    ip.pop();
    if ip.len() >= 16 {
        return None;
    }
    let msb = (strtol(&t[i..]) as u16).wrapping_mul(256);
    let mut j = i;
    while j < t.len() && t[j].is_ascii_digit() {
        j += 1;
    }
    if j == t.len() || t[j] != b',' {
        return None;
    }
    let lsb = strtol(&t[j + 1..]) as u16;
    Some((Some(ip), msb.wrapping_add(lsb)))
}

/// `php_stream_xport_create(tcp://host:port, CONNECT)`: the data connection.
fn open_data(host: &[u8], port: u16) -> Result<NetSocket, String> {
    let sock =
        net::connect(net::Family::Tcp, host, port, default_timeout()).map_err(|(_, msg)| msg)?;
    let mut net = NetSocket::new(sock);
    net.timeout = default_timeout();
    Ok(net)
}

fn tls_data(vm: &mut Vm, ctx: &Option<Zval>, host: &[u8], net: NetSocket) -> Option<NetSocket> {
    #[cfg(not(feature = "ext-openssl"))]
    {
        let _ = (vm, ctx, host, net);
        None
    }
    #[cfg(feature = "ext-openssl")]
    {
        let Sock::Tcp(s) = net.sock else {
            return None;
        };
        let mut o = crate::builtins::sockets::tls_options(vm, ctx, false);
        if o.verify_peer && !crate::builtins::sockets::resolve_cafile(vm, &mut o) {
            return None;
        }
        match net::tls_handshake(s, host, &o, default_timeout()) {
            Ok(t) => {
                let mut out = NetSocket::new(Sock::Tls(Box::new(t)));
                out.timeout = default_timeout();
                Some(out)
            }
            Err(_) => None,
        }
    }
}

fn ssl_error(errors: &mut Vec<String>) {
    errors.push("Unable to activate SSL mode".to_string());
}

/// `php_stream_url_wrap_ftp`, read mode only.
pub(crate) fn open(
    vm: &mut Vm,
    path: &[u8],
    mode: &[u8],
    ctx: &Option<Zval>,
) -> Result<Opened, Vec<String>> {
    // write modes are not implemented; the two mode errors the C reports are
    if mode.contains(&b'+')
        && (mode.contains(&b'r') || mode.contains(&b'w') || mode.contains(&b'a'))
    {
        return Err(vec![
            "FTP does not support simultaneous read/write connections".to_string(),
        ]);
    }
    if mode.contains(&b'w') || mode.contains(&b'a') {
        return Err(Vec::new());
    }
    if !mode.contains(&b'r') {
        return Err(vec!["Unknown file open mode".to_string()]);
    }

    let (mut c, u) = connect(vm, path, ctx)?;
    let mut tmp = Tmp::new();
    let mut errors = Vec::new();

    write(&mut c, b"TYPE I\r\n");
    if !(200..=299).contains(&get_result(&mut c, &mut tmp)) {
        return Err(errors);
    }

    write_cmd(&mut c, b"SIZE", &u.path);
    let result = get_result(&mut c, &mut tmp);
    if !(200..=299).contains(&result) {
        // the file must exist when reading
        if !tmp.msg().is_empty() {
            errors.push(format!(
                "FTP server reports {}",
                String::from_utf8_lossy(&tmp.msg())
            ));
        }
        return Err(errors);
    }

    let Some((ip, port)) = do_pasv(&mut c) else {
        // tmp still holds the SIZE reply, which is what the C reports
        if !tmp.msg().is_empty() {
            errors.push(format!(
                "FTP server reports {}",
                String::from_utf8_lossy(&tmp.msg())
            ));
        }
        return Err(errors);
    };

    write_cmd(&mut c, b"RETR", &u.path);
    let host = ip.unwrap_or_else(|| u.host.clone());
    let mut data = match open_data(&host, port) {
        Ok(d) => d,
        Err(msg) => {
            errors.push(format!("Failed to set up data channel: {msg}"));
            return Err(errors);
        }
    };
    let result = get_result(&mut c, &mut tmp);
    if result != 150 && result != 125 {
        if !tmp.msg().is_empty() {
            errors.push(format!(
                "FTP server reports {}",
                String::from_utf8_lossy(&tmp.msg())
            ));
        }
        return Err(errors);
    }
    if c.ssl_data {
        match tls_data(vm, ctx, &host, data) {
            Some(d) => data = d,
            None => {
                ssl_error(&mut errors);
                return Err(errors);
            }
        }
    }

    let mut o = Opened::new(StreamData::Net(data), Some("FTP"), "tcp_socket/ssl", mode);
    o.context = ctx.clone();
    Ok(o)
}

/// `php_stream_ftp_opendir`: TYPE A, PASV, NLST, then the listing lines.
pub(crate) fn read_dir(
    vm: &mut Vm,
    path: &[u8],
    ctx: &Option<Zval>,
) -> Result<Vec<Vec<u8>>, String> {
    let (mut c, u) = match connect(vm, path, ctx) {
        Ok(v) => v,
        Err(e) => {
            // php_stream_xport_create registers its control stream even when
            // the connect fails, so the failed attempt still spends an id
            crate::resource::burn_resource_id(vm);
            return Err(join(e));
        }
    };
    // the control stream, the passive data stream and the dirstream itself
    // are all registered streams that opendir() discards/keeps in Zend
    crate::resource::burn_resource_id(vm);
    crate::resource::burn_resource_id(vm);
    let mut tmp = Tmp::new();

    write(&mut c, b"TYPE A\r\n");
    if !(200..=299).contains(&get_result(&mut c, &mut tmp)) {
        return Err(join(nonempty(tmp.msg())));
    }
    // the C drops the TYPE reply before the passive connection
    tmp.clear();

    let Some((ip, port)) = do_pasv(&mut c) else {
        return Err(join(nonempty(tmp.msg())));
    };
    let host = ip.unwrap_or_else(|| u.host.clone());
    let mut data = open_data(&host, port).map_err(|_| "operation failed".to_string())?;

    write_cmd(&mut c, b"NLST", &u.path);
    let result = get_result(&mut c, &mut tmp);
    if result != 150 && result != 125 {
        return Err(join(nonempty(tmp.msg())));
    }
    if c.ssl_data {
        data = tls_data(vm, ctx, &host, data)
            .ok_or_else(|| "Unable to activate SSL mode".to_string())?;
    }
    Ok(read_listing(&mut data))
}

fn nonempty(msg: Vec<u8>) -> Vec<String> {
    if msg.is_empty() {
        Vec::new()
    } else {
        vec![format!(
            "FTP server reports {}",
            String::from_utf8_lossy(&msg)
        )]
    }
}

fn join(errors: Vec<String>) -> String {
    if errors.is_empty() {
        "operation failed".to_string()
    } else {
        errors.join("\n")
    }
}

/// `php_basename` with no suffix (ext/standard/string.c:1407, ASCII locale).
fn basename(s: &[u8]) -> Vec<u8> {
    let mut end = s.len();
    while end > 0 && s[end - 1] == b'/' {
        end -= 1;
    }
    if end == 0 {
        return Vec::new();
    }
    let mut start = end - 1;
    while start > 0 && s[start - 1] != b'/' {
        start -= 1;
    }
    s[start..end].to_vec()
}

/// `php_ftp_dirstream_read`: 255-byte lines, basenamed then trimmed.
fn read_listing(net: &mut NetSocket) -> Vec<Vec<u8>> {
    let mut raw = Vec::new();
    loop {
        match net.read(8192) {
            Ok(b) if !b.is_empty() => raw.extend_from_slice(&b),
            _ => break,
        }
    }
    let mut out = Vec::new();
    let mut i = 0;
    while i < raw.len() {
        let room = DIRENT_MAX - 1;
        let end = raw[i..].iter().position(|&b| b == b'\n');
        let take = match end {
            Some(j) if j < room => j + 1,
            _ => room.min(raw.len() - i),
        };
        let mut name = basename(&raw[i..i + take]);
        name.truncate(room);
        while matches!(name.last(), Some(b'\n' | b'\r' | b'\t' | b' ')) {
            name.pop();
        }
        out.push(name);
        i += take;
    }
    out
}

/// `php_stream_ftp_url_stat`.
pub(crate) fn url_stat(vm: &mut Vm, path: &[u8], ctx: &Option<Zval>) -> Option<StatBuf> {
    let (mut c, u) = connect(vm, path, ctx).ok()?;
    let mut tmp = Tmp::new();
    let mut mode: i64 = 0o644;

    write_cmd(&mut c, b"CWD", &u.path);
    if (200..=299).contains(&get_result(&mut c, &mut tmp)) {
        mode |= 0o040000 | 0o111;
    } else {
        mode |= 0o100000;
    }

    write(&mut c, b"TYPE I\r\n");
    if !(200..=299).contains(&get_result(&mut c, &mut tmp)) {
        return None;
    }

    write_cmd(&mut c, b"SIZE", &u.path);
    let result = get_result(&mut c, &mut tmp);
    let size = if (200..=299).contains(&result) {
        let m = tmp.msg();
        atoi(m.get(4..).unwrap_or(b""))
    } else if mode & 0o040000 != 0 {
        0
    } else {
        return None;
    };

    write_cmd(&mut c, b"MDTM", &u.path);
    let result = get_result(&mut c, &mut tmp);
    let mtime = if result == 213 {
        // PHP 8.5.14 bounds the digit search by the reply's terminating NUL.
        let mut p = 4;
        while p < tmp.len && tmp.buf[p] != 0 && !tmp.buf[p].is_ascii_digit() {
            p += 1;
        }
        if p >= tmp.len || tmp.buf[p] == 0 {
            -1
        } else {
            mdtm_stamp(crate::zval::prefix_nul(&tmp.buf[p..tmp.len])).unwrap_or(-1)
        }
    } else {
        -1
    };

    Some(StatBuf {
        dev: 0,
        ino: 0,
        mode,
        nlink: 1,
        uid: 0,
        gid: 0,
        rdev: -1,
        size,
        atime: -1,
        mtime,
        ctime: -1,
        blksize: 4096,
        blocks: (4095 + size) / 4096,
    })
}

/// `sscanf(p, "%4d%2d%2d%2d%2d%2d")` followed by the GMT-offset correction:
/// the reference's mktime dance makes the digits a UTC timestamp.
fn mdtm_stamp(s: &[u8]) -> Option<i64> {
    let mut v = [0i64; 6];
    let mut i = 0;
    for (k, width) in [4usize, 2, 2, 2, 2, 2].into_iter().enumerate() {
        while i < s.len() && s[i].is_ascii_whitespace() {
            i += 1;
        }
        let start = i;
        while i < s.len() && s[i].is_ascii_digit() && i - start < width {
            i += 1;
        }
        if i == start {
            return None;
        }
        v[k] = strtol(&s[start..i]);
    }
    let (y, mo, d, h, mi, sec) = (v[0], v[1], v[2], v[3], v[4], v[5]);
    Some(utc_epoch(y, mo, d, h, mi, sec))
}

/// Days from 1970-01-01 (Howard Hinnant's civil_from_days, inverted).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

fn utc_epoch(y: i64, mo: i64, d: i64, h: i64, mi: i64, s: i64) -> i64 {
    days_from_civil(y, mo, d) * 86400 + h * 3600 + mi * 60 + s
}

/// `php_stream_ftp_mkdir`, including the recursive walk.
pub(crate) fn mkdir(vm: &mut Vm, path: &[u8], recursive: bool, ctx: &Option<Zval>) -> bool {
    let Ok((mut c, u)) = connect(vm, path, ctx) else {
        return false;
    };
    let mut tmp = Tmp::new();
    let mut result;

    if !recursive {
        write_cmd(&mut c, b"MKD", &u.path);
        result = get_result(&mut c, &mut tmp);
    } else {
        let original = u.path.clone();
        let e = original.len();
        let mut buf = original;
        let mut p: Option<usize> = None;
        loop {
            // strrchr(buf, '/') on the truncated string
            let limit = buf.iter().position(|&b| b == 0).unwrap_or(e);
            match buf[..limit].iter().rposition(|&b| b == b'/') {
                None => break,
                Some(i) => {
                    buf[i] = 0;
                    let name = cstr(&buf);
                    let arg = if name.is_empty() { b"/".to_vec() } else { name };
                    write_cmd(&mut c, b"CWD", &arg);
                    result = get_result(&mut c, &mut tmp);
                    if (200..=299).contains(&result) {
                        buf[i] = b'/';
                        p = Some(i);
                        break;
                    }
                }
            }
        }

        let name = cstr(&buf);
        let arg = if name.is_empty() { b"/".to_vec() } else { name };
        write_cmd(&mut c, b"MKD", &arg);
        result = get_result(&mut c, &mut tmp);

        if (200..=299).contains(&result) {
            let mut i = p.unwrap_or(0);
            while i < e {
                if buf[i] == 0 && i + 1 < e && buf[i + 1] != 0 {
                    buf[i] = b'/';
                    write_cmd(&mut c, b"MKD", &cstr(&buf));
                    result = get_result(&mut c, &mut tmp);
                    if !(200..=299).contains(&result) {
                        if !tmp.msg().is_empty() {
                            vm.warn(String::from_utf8_lossy(&tmp.msg()));
                        }
                        break;
                    }
                }
                i += 1;
            }
        }
    }
    (200..=299).contains(&result)
}

fn cstr(buf: &[u8]) -> Vec<u8> {
    let n = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    buf[..n].to_vec()
}
