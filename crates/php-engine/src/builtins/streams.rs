//! ext/standard/file.c: the minimal stream layer (plain files and stdio).

use super::{arg, has_arg};
use crate::func::BuiltinFn;
use crate::resource::{ResourceKind, Stream, StreamData, make_resource, stream_of};
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

/// `strerror` text, which is what PHP prints (Rust's adds "(os error N)").
pub(crate) fn os_error_text(code: i32) -> String {
    let p = unsafe { libc::strerror(code) };
    if p.is_null() {
        return format!("Unknown error {code}");
    }
    unsafe { std::ffi::CStr::from_ptr(p) }
        .to_string_lossy()
        .into_owned()
}

/// fopen mode -> (readable, writable, OpenOptions setup). None = bad mode.
pub fn parse_mode(mode: &[u8]) -> Option<(bool, bool, std::fs::OpenOptions)> {
    let base: Vec<u8> = mode
        .iter()
        .copied()
        .filter(|c| *c != b'b' && *c != b't')
        .collect();
    let mut opts = std::fs::OpenOptions::new();
    let (r, w) = match base.as_slice() {
        b"r" => {
            opts.read(true);
            (true, false)
        }
        b"r+" => {
            opts.read(true).write(true);
            (true, true)
        }
        b"w" => {
            opts.write(true).create(true).truncate(true);
            (false, true)
        }
        b"w+" => {
            opts.read(true).write(true).create(true).truncate(true);
            (true, true)
        }
        b"a" => {
            opts.write(true).create(true).append(true);
            (false, true)
        }
        b"a+" => {
            opts.read(true).write(true).create(true).append(true);
            (true, true)
        }
        b"x" => {
            opts.write(true).create_new(true);
            (false, true)
        }
        b"x+" => {
            opts.read(true).write(true).create_new(true);
            (true, true)
        }
        b"c" => {
            opts.write(true).create(true);
            (false, true)
        }
        b"c+" => {
            opts.read(true).write(true).create(true);
            (true, true)
        }
        _ => return None,
    };
    Some((r, w, opts))
}

/// php_stream_mode_from_str (main/streams/memory.c:271): 'a' append,
/// 'w' or '+' writable, otherwise read-only.
fn temp_mode(mode: &[u8]) -> (bool, bool) {
    let w = mode.contains(&b'a') || mode.contains(&b'w') || mode.contains(&b'+');
    let r = !mode.contains(&b'w') || mode.contains(&b'+');
    (r, w)
}

/// `data://` RFC2397: [mediatype][;base64],<data> (php_fopen_wrapper.c:641).
fn data_url_decode(path: &[u8]) -> Result<Vec<u8>, String> {
    // path is what follows "data:"; "//" is optional (memory.c:631)
    let path = path.strip_prefix(b"//").unwrap_or(path);
    let Some(comma) = path.iter().position(|&b| b == b',') else {
        return Err("rfc2397: no comma in URL".into());
    };
    let (meta, data) = (&path[..comma], &path[comma + 1..]);
    // parameters are only allowed after a mediatype (memory.c:668)
    if !meta.is_empty() && !meta.contains(&b';') && !meta.contains(&b'/') {
        return Err("rfc2397: illegal media type".into());
    }
    if meta.starts_with(b";") && !meta.starts_with(b";base64,") && meta != b";base64" {
        return Err("rfc2397: illegal media type".into());
    }
    let base64 = meta.ends_with(b";base64");
    if base64 {
        let mut out = Vec::new();
        // php_base64_decode_ex with strict=1: [A-Za-z0-9+/]*={0,2}
        let b64 = |c: u8| match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => 255,
        };
        let mut vals: Vec<u8> = data
            .iter()
            .filter(|&&c| b64(c) != 255)
            .map(|&c| b64(c))
            .collect();
        let pad = data.iter().rev().take_while(|&&c| c == b'=').count().min(2);
        if vals.len() % 4 != 0 || pad as usize > vals.len() % 4.max(1) {
            if data.iter().any(|&c| c != b'=' && b64(c) == 255) || data.ends_with(b"===") {
                return Err("rfc2397: unable to decode".into());
            }
        }
        let mut i = 0;
        while i + 4 <= vals.len() {
            out.extend_from_slice(&[
                (vals[i] << 2) | (vals[i + 1] >> 4),
                (vals[i + 1] << 4) | (vals[i + 2] >> 2),
                (vals[i + 2] << 6) | vals[i + 3],
            ]);
            i += 4;
        }
        let rem = vals.len() - i;
        if rem == 2 {
            out.push((vals[i] << 2) | (vals[i + 1] >> 4));
        } else if rem == 3 {
            out.push((vals[i] << 2) | (vals[i + 1] >> 4));
            out.push((vals[i + 1] << 4) | (vals[i + 2] >> 2));
        }
        return Ok(out);
    }
    // php_url_decode
    let mut out = Vec::with_capacity(data.len());
    let mut i = 0;
    while i < data.len() {
        match data[i] {
            b'%' if i + 2 < data.len() => {
                let hex = |c: u8| (c as char).to_digit(16).map(|v| v as u8).ok_or(());
                match (hex(data[i + 1]), hex(data[i + 2])) {
                    (Ok(a), Ok(b)) => {
                        out.push(a * 16 + b);
                        i += 3;
                    }
                    _ => {
                        out.push(data[i]);
                        i += 1;
                    }
                }
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    Ok(out)
}

fn fopen(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let path = vm.zval_to_bytes_silent(&arg(args, 0));
    let mode = vm.zval_to_bytes_silent(&arg(args, 1));
    let shown = String::from_utf8_lossy(&path);
    // URL wrappers (php://, data://) interpret the mode themselves and never
    // reject it (php_fopen_wrapper.c); plain files use fopen mode parsing.
    let lower = path.to_ascii_lowercase();
    let url_wrap = lower.starts_with(b"php://") || lower.starts_with(b"data://");
    let (readable, writable) = if url_wrap {
        // data:// stays read-only for "r" (php_fopen_wrapper.c:731); php://
        // memory/temp use php_stream_mode_from_str (memory.c:271).
        if lower.starts_with(b"data://") {
            (
                true,
                !(mode.first() == Some(&b'r') && !mode.contains(&b'+')),
            )
        } else {
            temp_mode(&mode)
        }
    } else {
        let Some((r, w, _)) = parse_mode(&mode) else {
            vm.warn(format!(
                "fopen({shown}): Failed to open stream: `{mode}' is not a valid mode for fopen",
                mode = String::from_utf8_lossy(&mode)
            ));
            return Zval::Bool(false);
        };
        (r, w)
    };
    match open_wrapper(vm, &path, &mode, readable, writable) {
        Some(data) => make_resource(
            vm,
            ResourceKind::Stream(Stream {
                data,
                path: ZStr::new(path),
                mode: ZStr::new(mode),
                readable,
                writable,
                eof: false,
                position: 0,
                pushback: Vec::new(),
            }),
        ),
        None => Zval::Bool(false),
    }
}

/// Wrapper dispatch (fopen_wrappers.c:php_stream_locate_url_wrapper).
/// Returns Some(StreamData) on success; on None all warnings have been raised.
fn open_wrapper(
    vm: &mut Vm,
    path: &[u8],
    mode: &[u8],
    readable: bool,
    writable: bool,
) -> Option<StreamData> {
    open_wrapper_as(vm, path, mode, readable, writable, "fopen")
}

/// `php_stream_open_wrapper_ex` as `file_get_contents` and friends use it.
pub fn open_for_read(vm: &mut Vm, path: &[u8], fname: &str) -> Option<Vec<u8>> {
    let data = open_wrapper_as(vm, path, b"rb", true, false, fname)?;
    let mut s = Stream {
        data,
        path: ZStr::from_slice(path),
        mode: ZStr::from_slice(b"rb"),
        readable: true,
        writable: false,
        eof: false,
        position: 0,
        pushback: Vec::new(),
    };
    let mut out = Vec::new();
    loop {
        match s.read_exact_up_to(8192) {
            Some(b) if b.is_empty() => break,
            Some(b) => out.extend_from_slice(&b),
            None => return None,
        }
    }
    Some(out)
}

/// `zend_stream_fixup` -> `php_stream_open_wrapper_ex` as the highlight and
/// strip builtins use it: same wrappers and warnings, but the message names
/// the caller. A URL wrapper needs allow_url_include (STREAM_OPEN_FOR_INCLUDE).
pub fn open_for_scanning(vm: &mut Vm, path: &[u8], fname: &str) -> Option<Vec<u8>> {
    let lower = path.to_ascii_lowercase();
    let shown = String::from_utf8_lossy(path);
    if lower.starts_with(b"data:") {
        if !ini_on(vm, "allow_url_include") {
            vm.warn(format!(
                "{fname}(): data:// wrapper is disabled in the server configuration by allow_url_include=0"
            ));
            vm.warn(format!(
                "{fname}({shown}): Failed to open stream: no suitable wrapper could be found"
            ));
            return None;
        }
        return match data_url_decode(&path[5..]) {
            Ok(buf) => Some(buf),
            Err(msg) => {
                vm.warn(format!("{fname}({shown}): Failed to open stream: {msg}"));
                None
            }
        };
    }
    open_for_read(vm, path, fname)
}

fn ini_on(vm: &Vm, name: &str) -> bool {
    match vm.ini.get(name.as_bytes()) {
        Some(v) => !matches!(v.as_bytes(), b"" | b"0" | b"Off" | b"off" | b"false"),
        None => false,
    }
}

fn open_wrapper_as(
    vm: &mut Vm,
    path: &[u8],
    mode: &[u8],
    readable: bool,
    writable: bool,
    fname: &str,
) -> Option<StreamData> {
    let lower = path.to_ascii_lowercase();
    let shown = String::from_utf8_lossy(path);
    if lower.starts_with(b"php://") {
        return open_php(vm, path, &lower[6..], &path[6..], fname);
    }
    if lower.starts_with(b"data://") {
        return match data_url_decode(&path[7..]) {
            Ok(buf) => Some(StreamData::Memory {
                buf,
                pos: 0,
                smax: usize::MAX,
                spill: None,
            }),
            Err(msg) => {
                // php_stream_wrapper_log_error -> wrapper error list -> caption
                vm.warn(format!("{fname}({shown}): Failed to open stream: {msg}"));
                None
            }
        };
    }
    if lower.starts_with(b"file://") {
        // file:// requires an absolute path; the wrapper rejects the rest
        // (plain_wrapper.c:php_plain_files_url_opener).
        let rest = &path[7..];
        if !rest.starts_with(b"/") {
            vm.warn(format!(
                "{fname}(): Remote host file access not supported, {shown}"
            ));
            vm.warn(format!(
                "{fname}({shown}): Failed to open stream: no suitable wrapper could be found"
            ));
            return None;
        }
        let f = std::fs::OpenOptions::new()
            .read(readable)
            .write(writable)
            .truncate(false)
            .open(std::ffi::OsStr::from_bytes(&rest))
            .ok()?;
        return Some(StreamData::File(f));
    }
    if lower.windows(3).any(|w| w == b"://") {
        // streams.c:1290: warns, then falls through to the plain files wrapper,
        // which tries to open the whole URL as a path (and fails with ENOENT).
        let scheme_end = lower.windows(3).position(|w| w == b"://").unwrap();
        vm.warn(format!(
            "{fname}(): Unable to find the wrapper \"{}\" - did you forget to enable it when you configured PHP?",
            String::from_utf8_lossy(&lower[..scheme_end])
        ));
    }
    match std::fs::OpenOptions::new()
        .read(readable)
        .write(writable)
        .truncate(mode.starts_with(b"w"))
        .create(mode.starts_with(b"w") || mode.starts_with(b"a") || mode.starts_with(b"c"))
        .open(std::ffi::OsStr::from_bytes(&abs_path(vm, path)))
    {
        Ok(f) => Some(StreamData::File(f)),
        Err(e) => {
            let text = if path.len() >= 1023 {
                // expand_filepath rejects MAXPATHLEN-1 with EINVAL (zend_virtual_cwd.c:1022)
                os_error_text(libc::EINVAL)
            } else {
                e.raw_os_error().map(os_error_text).unwrap_or(e.to_string())
            };
            vm.warn(format!("{fname}({shown}): Failed to open stream: {text}"));
            None
        }
    }
}

/// PHP resolves relative paths against the VM cwd, not the process cwd.
fn abs_path(vm: &Vm, p: &[u8]) -> Vec<u8> {
    if p.starts_with(b"/") {
        p.to_vec()
    } else {
        let mut out = vm.cwd.as_bytes().to_vec();
        if !out.ends_with(b"/") {
            out.push(b'/');
        }
        out.extend_from_slice(p);
        out
    }
}

/// php:// sub-wrappers (ext/standard/php_fopen_wrapper.c:158).
/// `lower`/`orig` are the URL part after `php://` (lowercased / original).
fn open_php(
    vm: &mut Vm,
    path: &[u8],
    lower: &[u8],
    orig: &[u8],
    fname: &str,
) -> Option<StreamData> {
    let shown = String::from_utf8_lossy(path);
    let fail = |vm: &mut Vm, msg: &str| {
        // wrapper log error + the generic caption (streams.c:2367)
        vm.warn(format!("{fname}(): {msg}"));
        vm.warn(format!(
            "{fname}({shown}): Failed to open stream: operation failed"
        ));
    };
    if lower.starts_with(b"temp") {
        // default spill threshold is 2MB (php_memory_streams.h:22)
        let mut smax = 2 * 1024 * 1024usize;
        if lower.starts_with(b"temp/maxmemory:") {
            smax = match strtol(&orig[b"temp/maxmemory:".len()..]) {
                Some(n) if n >= 0 => n as usize,
                Some(_) => {
                    vm.arg_value_error(2, "must be greater than or equal to 0");
                    return None;
                }
                None => 0,
            };
        }
        return Some(StreamData::Memory {
            buf: Vec::new(),
            pos: 0,
            smax,
            spill: None,
        });
    }
    if lower == b"memory" {
        return Some(StreamData::Memory {
            buf: Vec::new(),
            pos: 0,
            smax: usize::MAX,
            spill: None,
        });
    }
    match lower {
        b"output" | b"stdout" => return Some(StreamData::Stdout),
        b"stderr" => return Some(StreamData::Stderr),
        b"stdin" | b"input" => return Some(StreamData::Stdin),
        b"fd/0" => return Some(StreamData::Stdin),
        b"fd/1" => return Some(StreamData::Stdout),
        b"fd/2" => return Some(StreamData::Stderr),
        _ => {}
    }
    if lower.starts_with(b"fd/") {
        let rest = &orig[3..];
        if !rest.is_empty() && rest.iter().all(|b| b.is_ascii_digit()) {
            let n: i64 = std::str::from_utf8(rest).ok()?.parse().ok()?;
            let fd = unsafe { libc::dup(n as libc::c_int) };
            if fd < 0 {
                let err = std::io::Error::last_os_error();
                vm.warn(format!(
                    "{fname}({shown}): Failed to open stream: Error duping file descriptor {n}; possibly it doesn't exist: [{}]: {}",
                    err.raw_os_error().unwrap_or(0),
                    os_error_text(err.raw_os_error().unwrap_or(0))
                ));
                return None;
            }
            use std::os::unix::io::FromRawFd;
            // SAFETY: fd is a fresh dup() we now own
            return Some(StreamData::File(unsafe { std::fs::File::from_raw_fd(fd) }));
        }
        fail(
            vm,
            "php://fd/ stream must be specified in the form php://fd/<orig fd>",
        );
        return None;
    }
    // shortcut: php://filter (resource= chains) is not implemented
    fail(vm, "Invalid php:// URL specified");
    None
}

/// `ZEND_STRTOL`-style decimal parse (leading whitespace, optional sign);
/// junk after digits is ignored like strtol.
fn strtol(s: &[u8]) -> Option<i64> {
    let s = s
        .iter()
        .position(|b| !b.is_ascii_whitespace())
        .map(|i| &s[i..])
        .unwrap_or(s);
    let (neg, s) = match s.first() {
        Some(b'-') => (true, &s[1..]),
        Some(b'+') => (false, &s[1..]),
        _ => (false, s),
    };
    let digits: &[u8] = &s[..s.iter().take_while(|b| b.is_ascii_digit()).count()];
    if digits.is_empty() {
        return Some(0);
    }
    let n: i64 = std::str::from_utf8(digits).ok()?.parse().ok()?;
    Some(if neg { -n } else { n })
}

fn fread(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let v = arg(args, 0);
    let Some(mut s) = stream_of(vm, &v) else {
        return Zval::Bool(false);
    };
    let len = crate::vm::ops::to_long(&arg(args, 1));
    if len <= 0 {
        vm.arg_value_error(2, "must be greater than 0");
        return Zval::Bool(false);
    }
    if !s.readable {
        // memory/temp streams are PHP_STREAM_FLAG_SUPPRESS_ERRORS: the EBADF
        // notice is silenced and the read just returns nothing (memory.c:305)
        if !matches!(s.data, StreamData::Memory { .. }) {
            vm.notice(format!(
                "fread(): Read of {len} bytes failed with errno=9 Bad file descriptor"
            ));
        }
        return Zval::Str(ZStr::empty());
    }
    // streams.c:800: plain files, memory and temp read until `len` or EOF.
    // Every other stream (pipe, socket, pty) returns after one read so a
    // short result is not followed by a read that blocks until the writer
    // closes.
    let greedy = matches!(s.data, StreamData::File(_) | StreamData::Memory { .. });
    let got = if greedy {
        s.read_exact_up_to(len as usize)
    } else {
        s.read_some(len as usize)
    };
    match got {
        Some(b) => Zval::Str(ZStr::new(b)),
        None => Zval::Bool(false),
    }
}

fn fgetc(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let v = arg(args, 0);
    let Some(mut s) = stream_of(vm, &v) else {
        return Zval::Bool(false);
    };
    match s.read_some(1) {
        Some(b) if b.is_empty() => Zval::Bool(false),
        Some(b) => Zval::Str(ZStr::new(b)),
        None => Zval::Bool(false),
    }
}

fn fgets(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let v = arg(args, 0);
    let Some(mut s) = stream_of(vm, &v) else {
        return Zval::Bool(false);
    };
    // default length is 1024*8 (php_stream_get_line)
    let len = if has_arg(args, 1) {
        crate::vm::ops::to_long(&arg(args, 1))
    } else {
        8192
    };
    if len <= 0 {
        vm.arg_value_error(2, "must be greater than 0");
        return Zval::Bool(false);
    }
    match s.read_line(len as usize) {
        Some(b) if b.is_empty() => Zval::Bool(false),
        Some(b) => Zval::Str(ZStr::new(b)),
        None => Zval::Bool(false),
    }
}

/// Shared body of `fwrite()`/`fprintf()`.
pub(crate) fn stream_write(vm: &mut Vm, v: &Zval, data: &[u8], n: usize, fname: &str) -> Zval {
    let Some(mut s) = stream_of(vm, v) else {
        return Zval::Bool(false);
    };
    if !s.writable {
        vm.notice(format!(
            "{fname}(): Write of {n} bytes failed with errno=9 Bad file descriptor"
        ));
        return Zval::Bool(false);
    }
    let is_stdout = matches!(s.data, StreamData::Stdout);
    drop(s);
    if is_stdout {
        // STDOUT shares the VM's output buffer so echo and fwrite interleave
        vm.output_write(&data[..n]);
        return Zval::Long(n as i64);
    }
    let mut s = stream_of(vm, v).unwrap();
    match s.write(&data[..n], vm) {
        Some(k) => Zval::Long(k as i64),
        None => Zval::Bool(false),
    }
}

fn fprintf(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let v = arg(args, 0);
    let f = match arg(args, 1) {
        Zval::Str(s) => s.clone(),
        _ => ZStr::empty(),
    };
    match super::string::php_sprintf(vm, &f, &args[2..], 2) {
        Some(o) => {
            let n = o.len();
            stream_write(vm, &v, &o, n, "fprintf")
        }
        None => Zval::Null,
    }
}

fn vfprintf(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let v = arg(args, 0);
    let f = match arg(args, 1) {
        Zval::Str(s) => s.clone(),
        _ => ZStr::empty(),
    };
    let a: Vec<Zval> = match arg(args, 2) {
        Zval::Arr(a) => a.values().cloned().collect(),
        _ => Vec::new(),
    };
    match super::string::php_sprintf(vm, &f, &a, -1) {
        Some(o) => {
            let n = o.len();
            stream_write(vm, &v, &o, n, "vfprintf")
        }
        None => Zval::Null,
    }
}

fn fwrite(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let v = arg(args, 0);
    let data = vm.zval_to_bytes_silent(&arg(args, 1));
    let n = if has_arg(args, 2) {
        let l = crate::vm::ops::to_long(&arg(args, 2));
        if l < 0 {
            0
        } else {
            (l as usize).min(data.len())
        }
    } else {
        data.len()
    };
    stream_write(vm, &v, &data, n, "fwrite")
}

fn feof(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let v = arg(args, 0);
    let Some(s) = stream_of(vm, &v) else {
        return Zval::Bool(false);
    };
    Zval::Bool(s.eof)
}

fn fclose(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let v = arg(args, 0);
    let Zval::Resource(r) = &v else {
        vm.arg_type_error(1, "must be an open stream resource");
        return Zval::Bool(false);
    };
    if !matches!(*r.kind.borrow(), ResourceKind::Stream(_)) {
        vm.arg_type_error(1, "must be an open stream resource");
        return Zval::Bool(false);
    }
    // dropping the File closes the fd
    *r.kind.borrow_mut() = ResourceKind::Closed;
    Zval::Bool(true)
}

fn ftell(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let v = arg(args, 0);
    let Some(mut s) = stream_of(vm, &v) else {
        return Zval::Bool(false);
    };
    match s.tell() {
        Some(p) => Zval::Long(p as i64),
        None => Zval::Bool(false),
    }
}

fn fseek(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let v = arg(args, 0);
    let Some(mut s) = stream_of(vm, &v) else {
        return Zval::Long(-1);
    };
    let offset = crate::vm::ops::to_long(&arg(args, 1));
    let whence = if has_arg(args, 2) {
        crate::vm::ops::to_long(&arg(args, 2))
    } else {
        0
    };
    Zval::Long(if s.seek_sync(offset, whence) { 0 } else { -1 })
}

fn rewind(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let v = arg(args, 0);
    let Some(mut s) = stream_of(vm, &v) else {
        return Zval::Bool(false);
    };
    Zval::Bool(s.seek_sync(0, 0))
}

fn fflush(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let v = arg(args, 0);
    let Some(mut s) = stream_of(vm, &v) else {
        return Zval::Bool(false);
    };
    Zval::Bool(s.flush())
}

fn ftruncate(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let v = arg(args, 0);
    let Some(mut s) = stream_of(vm, &v) else {
        return Zval::Bool(false);
    };
    let size = crate::vm::ops::to_long(&arg(args, 1));
    if size < 0 {
        vm.arg_value_error(2, "must be greater than or equal to 0");
        return Zval::Bool(false);
    }
    Zval::Bool(s.truncate(size as u64))
}

/// `stream_get_contents`: read to EOF from the current position.
pub fn stream_get_contents(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let v = arg(args, 0);
    let Some(mut s) = stream_of(vm, &v) else {
        return Zval::Bool(false);
    };
    let max = if has_arg(args, 1) {
        crate::vm::ops::to_long(&arg(args, 1))
    } else {
        -1
    };
    if has_arg(args, 2) {
        let off = crate::vm::ops::to_long(&arg(args, 2));
        if off >= 0 && !s.seek_sync(off, 0) {
            return Zval::Bool(false);
        }
    }
    let mut out = Vec::new();
    loop {
        if max >= 0 && out.len() >= max as usize {
            break;
        }
        let n = if max >= 0 {
            (max as usize - out.len()).min(8192)
        } else {
            8192
        };
        match s.read_exact_up_to(n) {
            Some(b) if b.is_empty() => break,
            Some(b) => out.extend_from_slice(&b),
            None => return Zval::Bool(false),
        }
    }
    Zval::Str(ZStr::new(out))
}

/// The three stdio constants, allocated as stream resources 1, 2, 3.
pub fn register_stdio(vm: &mut Vm) {
    let stdio = [
        ("STDIN", StreamData::Stdin, true, false, "php://stdin"),
        ("STDOUT", StreamData::Stdout, false, true, "php://stdout"),
        ("STDERR", StreamData::Stderr, false, true, "php://stderr"),
    ];
    for (name, data, readable, writable, path) in stdio {
        let r = make_resource(
            vm,
            ResourceKind::Stream(Stream {
                data,
                path: ZStr::from(path),
                mode: ZStr::from(if readable { "r" } else { "w" }),
                readable,
                writable,
                eof: false,
                position: 0,
                pushback: Vec::new(),
            }),
        );
        vm.define_constant(ZStr::from(name), r, true);
    }
}

use std::os::unix::ffi::OsStrExt;

pub static FUNCS: &[(&str, BuiltinFn)] = &[
    ("fopen", fopen),
    ("fread", fread),
    ("fgetc", fgetc),
    ("fgets", fgets),
    ("fwrite", fwrite),
    ("fprintf", fprintf),
    ("vfprintf", vfprintf),
    ("feof", feof),
    ("fclose", fclose),
    ("ftell", ftell),
    ("fseek", fseek),
    ("rewind", rewind),
    ("fflush", fflush),
    ("ftruncate", ftruncate),
    ("stream_get_contents", stream_get_contents),
];
