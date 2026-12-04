//! ext/standard/pack.c: `pack()` / `unpack()`.

use super::{arg, has_arg};
use crate::args::Arguments as CallArgs;
use crate::array::{Key, ZArray};
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

fn zs(v: Vec<u8>) -> Zval {
    Zval::Str(ZStr::new(v))
}

/// A parsed format code with its repeat count (`*` is -1).
struct Code {
    code: u8,
    arg: i64,
}

/// `php_pack`'s format pre-pass: resolves every repeat count against the
/// argument list and raises Zend's ValueErrors / warnings.
fn parse_codes(vm: &mut Vm, format: &[u8], args: &CallArgs) -> Option<Vec<Code>> {
    let num_args = args.len().saturating_sub(1);
    let mut out = Vec::new();
    let mut current = 0usize;
    let mut i = 0;
    while i < format.len() {
        let code = format[i];
        i += 1;
        let mut arg: i64 = 1;
        if i < format.len() {
            let c = format[i];
            if c == b'*' {
                arg = -1;
                i += 1;
            } else if c.is_ascii_digit() {
                let start = i;
                while i < format.len() && format[i].is_ascii_digit() {
                    i += 1;
                }
                arg = std::str::from_utf8(&format[start..i])
                    .ok()
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(0);
            }
        }
        match code {
            // never uses an argument
            b'x' | b'X' | b'@' => {
                if arg < 0 {
                    vm.warn(format!("pack(): Type {}: '*' ignored", code as char));
                    arg = 1;
                }
            }
            // always uses one argument
            b'a' | b'A' | b'Z' | b'h' | b'H' => {
                if current >= num_args {
                    vm.throw_error_bytes(
                        "ValueError",
                        format!("Type {}: not enough arguments", code as char).as_bytes(),
                    );
                    return None;
                }
                if arg < 0 {
                    arg = vm.zval_to_bytes_silent(&args.at(current + 1)).len() as i64;
                    if code == b'Z' {
                        arg += 1;
                    }
                }
                current += 1;
            }
            b'q' | b'Q' | b'J' | b'P' | b'c' | b'C' | b's' | b'S' | b'i' | b'I' | b'l' | b'L'
            | b'n' | b'N' | b'v' | b'V' | b'f' | b'g' | b'G' | b'd' | b'e' | b'E' => {
                if arg < 0 {
                    arg = num_args as i64 - current as i64;
                }
                if current as i64 > i32::MAX as i64 - arg || current as i64 + arg > num_args as i64
                {
                    vm.throw_error_bytes(
                        "ValueError",
                        format!("Type {}: too few arguments", code as char).as_bytes(),
                    );
                    return None;
                }
                current = (current as i64 + arg) as usize;
            }
            _ => {
                vm.throw_error_bytes(
                    "ValueError",
                    format!("Type {}: unknown format code", code as char).as_bytes(),
                );
                return None;
            }
        }
        out.push(Code { code, arg });
    }
    if current < num_args {
        vm.warn(format!("pack(): {} arguments unused", num_args - current));
    }
    Some(out)
}

fn value_size(code: u8) -> i64 {
    match code {
        b'a' | b'A' | b'Z' | b'h' | b'H' => 0,
        b'c' | b'C' | b'x' => 1,
        b's' | b'S' | b'n' | b'v' => 2,
        b'i' | b'I' | b'l' | b'L' | b'N' | b'V' => 4,
        b'q' | b'Q' | b'J' | b'P' | b'f' | b'g' | b'G' | b'd' | b'e' | b'E' => 8,
        _ => 0,
    }
}

/// `php_pack` for a little-endian machine.
fn put_int(out: &mut [u8], v: i64, size: usize, big: bool) {
    let b = (v as u64).to_le_bytes();
    let mut chunk = [0u8; 8];
    chunk[..size].copy_from_slice(&b[..size]);
    if big {
        chunk[..size].reverse();
    }
    out[..size].copy_from_slice(&chunk[..size]);
}

fn pack(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let format = match arg(args, 0) {
        Zval::Str(s) => s.to_vec(),
        _ => Vec::new(),
    };
    let Some(codes) = parse_codes(vm, &format, args) else {
        return Zval::Null;
    };
    let mut out = Vec::new();
    let mut ai = 1usize;
    let str_arg = |vm: &mut Vm, ai: &mut usize| -> Vec<u8> {
        let v = match args.get(*ai) {
            Some(v) => vm.zval_to_bytes_silent(&v),
            None => Vec::new(),
        };
        *ai += 1;
        v
    };
    for Code { code, arg: n } in codes {
        match code {
            b'a' | b'A' | b'Z' => {
                let st = str_arg(vm, &mut ai);
                let n = if n < 0 {
                    st.len() as i64 + if code == b'Z' { 1 } else { 0 }
                } else {
                    n
                };
                let arg_cp = if code == b'Z' {
                    (n - 1).max(0) as usize
                } else {
                    n as usize
                };
                let pad = if code == b'A' { b' ' } else { 0 };
                let mut piece = vec![pad; n as usize];
                let take = st.len().min(arg_cp);
                piece[..take].copy_from_slice(&st[..take]);
                out.extend_from_slice(&piece);
            }
            b'h' | b'H' => {
                let st = str_arg(vm, &mut ai);
                let mut arg = if n < 0 { st.len() as i64 } else { n };
                if arg as usize > st.len() {
                    vm.warn(format!(
                        "pack(): Type {}: not enough characters in string",
                        code as char
                    ));
                    arg = st.len() as i64;
                }
                let mut nibbleshift = if code == b'h' { 0 } else { 4 };
                let mut byte = 0u8;
                let mut have = false;
                for &ch in st.iter().take(arg.max(0) as usize) {
                    let mut v = match ch {
                        b'0'..=b'9' => ch - b'0',
                        b'A'..=b'F' => ch - b'A' + 10,
                        b'a'..=b'f' => ch - b'a' + 10,
                        _ => {
                            vm.warn(format!(
                                "pack(): Type {}: illegal hex digit {}",
                                code as char, ch as char
                            ));
                            0
                        }
                    };
                    v <<= nibbleshift;
                    if !have {
                        byte = v;
                        have = true;
                    } else {
                        byte |= v;
                        out.push(byte);
                        byte = 0;
                        have = false;
                    }
                    nibbleshift = (nibbleshift + 4) & 7;
                }
                if have {
                    out.push(byte);
                }
            }
            b'c' | b'C' => {
                let n = if n < 0 { (args.len() - ai) as i64 } else { n };
                for _ in 0..n.max(0) {
                    // php_pack uses zval_get_long: an out-of-range float warns
                    let v = vm.to_long_cast(&arg(args, ai));
                    ai += 1;
                    out.push(v as u8);
                }
            }
            b's' | b'S' | b'n' | b'v' | b'i' | b'I' | b'l' | b'L' | b'N' | b'V' | b'q' | b'Q'
            | b'J' | b'P' => {
                let size = value_size(code);
                let big = matches!(code, b'n' | b'N' | b'J');
                let n = if n < 0 { (args.len() - ai) as i64 } else { n };
                for _ in 0..n.max(0) {
                    // php_pack uses zval_get_long: an out-of-range float warns
                    let v = vm.to_long_cast(&arg(args, ai));
                    ai += 1;
                    let start = out.len();
                    out.resize(start + size as usize, 0);
                    put_int(&mut out[start..], v, size as usize, big);
                }
            }
            b'f' | b'g' | b'G' | b'd' | b'e' | b'E' => {
                let is_double = matches!(code, b'd' | b'e' | b'E');
                let n = if n < 0 { (args.len() - ai) as i64 } else { n };
                for _ in 0..n.max(0) {
                    let v = crate::vm::ops::to_double(&arg(args, ai));
                    ai += 1;
                    let big = matches!(code, b'G' | b'E');
                    if is_double {
                        let mut b = v.to_le_bytes();
                        if big {
                            b.reverse();
                        }
                        out.extend_from_slice(&b);
                    } else {
                        let mut b = (v as f32).to_le_bytes();
                        if big {
                            b.reverse();
                        }
                        out.extend_from_slice(&b);
                    }
                }
            }
            b'x' => out.resize(out.len() + n.max(0) as usize, 0),
            b'X' => {
                // the first pass warned and reset a '*' repeat to 1 already
                if out.len() < n as usize {
                    vm.warn("pack(): Type X: outside of string");
                }
                let keep = out.len().saturating_sub(n.max(0) as usize);
                out.truncate(keep);
            }
            b'@' => {
                if n < 0 {
                    out.clear();
                } else {
                    out.resize(n as usize, 0);
                }
            }
            _ => {}
        }
    }
    zs(out)
}

fn unpack(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let format = match arg(args, 0) {
        Zval::Str(s) => s.to_vec(),
        _ => Vec::new(),
    };
    let input = match arg(args, 1) {
        Zval::Str(s) => s.to_vec(),
        _ => Vec::new(),
    };
    let offset = if has_arg(args, 2) {
        crate::vm::ops::to_long(&arg(args, 2))
    } else {
        0
    };
    if offset < 0 || offset as usize > input.len() {
        vm.arg_value_error(3, "must be contained in argument #2 ($data)");
        return Zval::Null;
    }
    let input = &input[offset as usize..];
    let mut result = ZArray::new();
    let mut pos = 0usize;
    let mut i = 0;
    while i < format.len() {
        let ty = format[i];
        i += 1;
        let mut repetitions: i64 = 1;
        if i < format.len() {
            let c = format[i];
            if c.is_ascii_digit() {
                let start = i;
                while i < format.len() && format[i].is_ascii_digit() {
                    i += 1;
                }
                // strtol overflow or a value outside int fails the whole call
                let n: Option<i64> = std::str::from_utf8(&format[start..i])
                    .ok()
                    .and_then(|s| s.parse().ok());
                match n {
                    Some(n) if n <= i32::MAX as i64 => repetitions = n,
                    _ => {
                        vm.warn(format!("unpack(): Type {}: integer overflow", ty as char));
                        return Zval::Bool(false);
                    }
                }
            } else if c == b'*' {
                repetitions = -1;
                i += 1;
            }
        }
        let name_start = i;
        while i < format.len() && format[i] != b'/' {
            i += 1;
        }
        let name = &format[name_start..i.min(name_start + 200)];
        if i < format.len() {
            i += 1; // skip '/'
        }
        let argb = repetitions;
        let mut size: i64 = match ty {
            b'X' => -1,
            b'@' => 0,
            b'a' | b'A' | b'Z' => size_of_var(repetitions),
            b'h' | b'H' => {
                if repetitions > 0 {
                    (repetitions + 1) / 2
                } else {
                    repetitions
                }
            }
            b'c' | b'C' | b'x' => 1,
            b's' | b'S' | b'n' | b'v' => 2,
            b'i' | b'I' => 4,
            b'l' | b'L' | b'N' | b'V' => 4,
            b'q' | b'Q' | b'J' | b'P' => 8,
            b'f' | b'g' | b'G' => 4,
            b'd' | b'e' | b'E' => 8,
            _ => {
                let m = format!("Invalid format type {}", ty as char);
                vm.throw_error_bytes("ValueError", m.as_bytes());
                return Zval::Null;
            }
        };
        let mut reps = if matches!(ty, b'a' | b'A' | b'Z' | b'h' | b'H') {
            1
        } else {
            repetitions
        };
        if ty == b'X' && reps < 0 {
            // the docref is expanded from the caller's location, not the
            // current frame's
            let (file, line) = vm.current_location();
            vm.error_at(
                crate::vm::E::WARNING,
                "unpack(): Type X: '*' ignored",
                file,
                line,
            );
            reps = 1;
        }
        let mut idx = 0i64;
        let mut pos_i = pos as i64;
        while idx != reps {
            if pos_i + size <= input.len() as i64 {
                let key = if name.is_empty() {
                    Key::Int(idx + 1)
                } else if reps == 1 {
                    Key::from_bytes(name)
                } else {
                    let mut k = name.to_vec();
                    k.extend_from_slice((idx + 1).to_string().as_bytes());
                    Key::from_bytes(&k)
                };
                let p = pos_i as usize;
                let mut skip = false;
                let val = match ty {
                    b'x' => {
                        skip = true;
                        Zval::Null
                    }
                    b'X' => {
                        if pos_i < size {
                            pos_i = -size;
                            idx = reps - 1;
                            if reps >= 0 {
                                vm.warn("unpack(): Type X: outside of string");
                            }
                        }
                        skip = true;
                        Zval::Null
                    }
                    b'@' => {
                        if reps <= input.len() as i64 {
                            pos_i = reps;
                        } else {
                            vm.warn("unpack(): Type @: outside of string");
                        }
                        idx = reps - 1;
                        skip = true;
                        Zval::Null
                    }
                    b'a' | b'A' | b'Z' => {
                        let mut len = input.len() - p;
                        if size >= 0 && len as i64 > size {
                            len = size as usize;
                        }
                        size = len as i64;
                        let slice = &input[p..p + len];
                        let v = match ty {
                            b'a' => slice.to_vec(),
                            b'A' => {
                                let mut l = slice.len();
                                while l > 0
                                    && matches!(slice[l - 1], b'\0' | b' ' | b'\t' | b'\r' | b'\n')
                                {
                                    l -= 1;
                                }
                                slice[..l].to_vec()
                            }
                            _ => {
                                let l = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
                                slice[..l].to_vec()
                            }
                        };
                        zs(v)
                    }
                    b'h' | b'H' => {
                        let mut len = (input.len() - p) * 2;
                        if size >= 0 && len as i64 > size * 2 {
                            len = size as usize * 2;
                        }
                        if len > 0 && argb > 0 {
                            len -= (argb % 2) as usize;
                        }
                        let mut nibbleshift = if ty == b'h' { 0 } else { 4 };
                        let mut first = true;
                        let mut ipos = 0usize;
                        let mut buf = Vec::with_capacity(len);
                        for _ in 0..len {
                            let mut cc = (input[p + ipos] >> nibbleshift) & 0xf;
                            cc = if cc < 10 { cc + b'0' } else { cc + b'a' - 10 };
                            buf.push(cc);
                            nibbleshift = (nibbleshift + 4) & 7;
                            if first {
                                first = false;
                            } else {
                                ipos += 1;
                                first = true;
                            }
                        }
                        zs(buf)
                    }
                    b'c' => Zval::Long(input[p] as i8 as i64),
                    b'C' => Zval::Long(input[p] as i64),
                    b's' | b'S' | b'n' | b'v' => {
                        let b = [input[p], input[p + 1]];
                        let x = u16::from_le_bytes(b);
                        let v = match ty {
                            b's' => x as i16 as i64,
                            b'n' => u16::from_be_bytes(b) as i64,
                            _ => x as i64,
                        };
                        Zval::Long(v)
                    }
                    b'i' | b'I' | b'l' | b'L' | b'N' | b'V' => {
                        let mut b = [0u8; 4];
                        b.copy_from_slice(&input[p..p + 4]);
                        let x = u32::from_le_bytes(b);
                        let v = match ty {
                            b'i' => x as i32 as i64,
                            b'l' => x as i32 as i64,
                            b'N' => u32::from_be_bytes(b) as i64,
                            _ => x as i64,
                        };
                        Zval::Long(v)
                    }
                    b'q' | b'Q' | b'J' | b'P' => {
                        let mut b = [0u8; 8];
                        b.copy_from_slice(&input[p..p + 8]);
                        let x = u64::from_le_bytes(b);
                        let v = match ty {
                            b'q' => x as i64,
                            b'J' => u64::from_be_bytes(b) as i64,
                            _ => x as i64,
                        };
                        Zval::Long(v)
                    }
                    b'f' | b'g' | b'G' => {
                        let mut b = [0u8; 4];
                        b.copy_from_slice(&input[p..p + 4]);
                        if ty == b'G' {
                            b.reverse();
                        }
                        Zval::Double(f32::from_le_bytes(b) as f64)
                    }
                    _ => {
                        let mut b = [0u8; 8];
                        b.copy_from_slice(&input[p..p + 8]);
                        if ty == b'E' {
                            b.reverse();
                        }
                        Zval::Double(f64::from_le_bytes(b))
                    }
                };
                if !skip {
                    result.set(key, val);
                }
                pos_i += size;
                if pos_i < 0 {
                    if size != -1 {
                        vm.warn(format!("unpack(): Type {}: outside of string", ty as char));
                    }
                    pos_i = 0;
                }
            } else if reps < 0 {
                break;
            } else {
                let have = input.len() as i64 - pos_i;
                vm.warn(format!(
                    "unpack(): Type {}: not enough input values, need {} values but only {} {} provided",
                    ty as char,
                    size,
                    have,
                    if have == 1 { "was" } else { "were" }
                ));
                return Zval::Bool(false);
            }
            idx += 1;
        }
        pos = pos_i.max(0) as usize;
    }
    Zval::arr(result)
}

fn size_of_var(n: i64) -> i64 {
    n
}

pub static FUNCS: &[crate::builtins::signatures::Function] = &[
    php_function!("standard", pack(
        php_param!(format: string),
        php_param!(...values: mixed)
    ) -> string),
    php_function!("standard", unpack(
        php_param!(format: string),
        php_param!(string: string),
        php_param!(offset: int = php_default!(0))
    ) -> (false|array)),
];
