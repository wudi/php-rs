//! ext/standard/uuencode.c: `convert_uuencode()` / `convert_uudecode()`.

use super::arg;
use crate::func::BuiltinFn;
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

fn enc(c: u8) -> u8 {
    if c != 0 { (c & 0o77) + b' ' } else { b'`' }
}

/// `php_uuencode`.
pub(crate) fn uuencode_pub(src: &[u8]) -> Vec<u8> {
    uuencode(src)
}

fn uuencode(src: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(src.len() * 3 / 2 + 46);
    let e = src.len();
    let mut s = 0usize;
    let mut len = 45usize;
    while s + 3 < e {
        let mut ee = s + len;
        if ee > e {
            ee = e;
            len = ee - s;
            if len % 3 != 0 {
                ee = s + (len / 3) * 3;
            }
        }
        out.push(enc(len as u8));
        while s < ee {
            let c0 = src[s];
            let c1 = src[s + 1];
            let c2 = src[s + 2];
            out.push(enc(c0 >> 2));
            out.push(enc(((c0 << 4) & 0o60) | ((c1 >> 4) & 0o17)));
            out.push(enc(((c1 << 2) & 0o74) | ((c2 >> 6) & 0o3)));
            out.push(enc(c2 & 0o77));
            s += 3;
        }
        if len == 45 {
            out.push(b'\n');
        }
    }
    if s < e {
        if len == 45 {
            out.push(enc((e - s) as u8));
            len = 0;
        }
        let c0 = src[s];
        let c1 = *src.get(s + 1).unwrap_or(&0);
        let c2 = *src.get(s + 2).unwrap_or(&0);
        out.push(enc(c0 >> 2));
        out.push(enc(((c0 << 4) & 0o60) | ((c1 >> 4) & 0o17)));
        out.push(if e - s > 1 {
            enc(((c1 << 2) & 0o74) | ((c2 >> 6) & 0o3))
        } else {
            enc(0)
        });
        out.push(if e - s > 2 { enc(c2 & 0o77) } else { enc(0) });
    }
    if len < 45 {
        out.push(b'\n');
    }
    out.push(enc(0));
    out.push(b'\n');
    out
}

fn dec(c: u8) -> u8 {
    c.wrapping_sub(b' ') & 0o77
}

/// `php_uudecode`; `None` is the failure path.
pub(crate) fn uudecode_pub(src: &[u8]) -> Option<Vec<u8>> {
    uudecode(src)
}

fn uudecode(src: &[u8]) -> Option<Vec<u8>> {
    if src.is_empty() {
        return None;
    }
    let e = src.len();
    let mut p: Vec<u8> = Vec::new();
    let mut s = 0usize;
    let mut total_len = 0usize;
    let mut len;
    loop {
        if s >= e {
            len = 0;
            break;
        }
        len = dec(src[s]) as usize;
        s += 1;
        if len == 0 {
            break;
        }
        if len > e {
            return None;
        }
        total_len += len;
        let mut ee = s + if len == 45 {
            60
        } else {
            (len as f64 * 1.33).floor() as usize
        };
        if ee > e {
            return None;
        }
        while s < ee {
            if s + 4 > e {
                return None;
            }
            p.push((dec(src[s]) << 2) | (dec(src[s + 1]) >> 4));
            p.push((dec(src[s + 1]) << 4) | (dec(src[s + 2]) >> 2));
            p.push((dec(src[s + 2]) << 6) | dec(src[s + 3]));
            s += 4;
        }
        if len < 45 {
            break;
        }
        s += 1; // skip \n
    }
    if total_len > p.len() {
        let at = |k: usize| src.get(s + k).copied().unwrap_or(0);
        p.push((dec(at(0)) << 2) | (dec(at(1)) >> 4));
        if total_len > 1 {
            p.push((dec(at(1)) << 4) | (dec(at(2)) >> 2));
            if total_len > 2 {
                p.push((dec(at(2)) << 6) | dec(at(3)));
            }
        }
    }
    p.truncate(total_len);
    Some(p)
}

fn convert_uuencode(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let st = match arg(args, 0) {
        Zval::Str(s) => s.to_vec(),
        v => vm.zval_to_bytes_silent(&v),
    };
    Zval::Str(ZStr::new(uuencode(&st)))
}

fn convert_uudecode(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let st = match arg(args, 0) {
        Zval::Str(s) => s.to_vec(),
        v => vm.zval_to_bytes_silent(&v),
    };
    match uudecode(&st) {
        Some(d) => Zval::Str(ZStr::new(d)),
        None => {
            let f = vm.current_function_name();
            vm.warn(format!(
                "{f}(): Argument #1 ($data) is not a valid uuencoded string"
            ));
            Zval::Bool(false)
        }
    }
}

pub static FUNCS: &[(&str, BuiltinFn)] = &[
    ("convert_uuencode", convert_uuencode),
    ("convert_uudecode", convert_uudecode),
];
