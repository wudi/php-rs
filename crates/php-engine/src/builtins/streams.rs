//! ext/standard/file.c: the minimal stream layer (plain files and stdio).

use super::{arg, has_arg};
use crate::func::BuiltinFn;
use crate::resource::{ResourceKind, Stream, StreamData, make_resource, stream_of};
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

/// `strerror` text, which is what PHP prints (Rust's adds "(os error N)").
fn os_error_text(code: i32) -> String {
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

fn fopen(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let path = vm.zval_to_bytes_silent(&arg(args, 0));
    let mode = vm.zval_to_bytes_silent(&arg(args, 1));
    let shown = String::from_utf8_lossy(&path);
    let Some((readable, writable, opts)) = parse_mode(&mode) else {
        vm.warn(format!(
            "fopen({shown}): Failed to open stream: `{mode}' is not a valid mode for fopen",
            mode = String::from_utf8_lossy(&mode)
        ));
        return Zval::Bool(false);
    };
    match opts.open(std::ffi::OsStr::from_bytes(&path)) {
        Ok(file) => make_resource(
            vm,
            ResourceKind::Stream(Stream {
                data: StreamData::File(file),
                path: ZStr::new(path),
                mode: ZStr::new(mode),
                readable,
                writable,
                eof: false,
            }),
        ),
        Err(e) => {
            let text = e.raw_os_error().map(os_error_text).unwrap_or(e.to_string());
            vm.warn(format!("fopen({shown}): Failed to open stream: {text}"));
            Zval::Bool(false)
        }
    }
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
        vm.notice(format!(
            "fread(): Read of {len} bytes failed with errno=9 Bad file descriptor"
        ));
        return Zval::Bool(false);
    }
    match s.read_exact_up_to(len as usize) {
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

fn fwrite(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let v = arg(args, 0);
    let Some(mut s) = stream_of(vm, &v) else {
        return Zval::Bool(false);
    };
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
    if !s.writable {
        vm.notice(format!(
            "fwrite(): Write of {n} bytes failed with errno=9 Bad file descriptor"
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
    let mut s = stream_of(vm, &v).unwrap();
    match s.write(&data[..n], vm) {
        Some(k) => Zval::Long(k as i64),
        None => Zval::Bool(false),
    }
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
    Zval::Long(if s.seek(offset, whence) { 0 } else { -1 })
}

fn rewind(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let v = arg(args, 0);
    let Some(mut s) = stream_of(vm, &v) else {
        return Zval::Bool(false);
    };
    Zval::Bool(s.seek(0, 0))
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
        if off >= 0 && !s.seek(off, 0) {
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
    ("feof", feof),
    ("fclose", fclose),
    ("ftell", ftell),
    ("fseek", fseek),
    ("rewind", rewind),
    ("fflush", fflush),
    ("ftruncate", ftruncate),
    ("stream_get_contents", stream_get_contents),
];
