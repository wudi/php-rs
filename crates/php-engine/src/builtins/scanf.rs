//! ext/standard/scanf.c: `sscanf()` and the scanner shared with `fscanf()`.

use super::arg;
use crate::args::Arguments as CallArgs;
use crate::array::ZArray;
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

const NOSKIP: u32 = 0x1;
const SUPPRESS: u32 = 0x2;
const UNSIGNED: u32 = 0x4;
const SIGNOK: u32 = 0x10;
const NODIGITS: u32 = 0x20;
const NOZERO: u32 = 0x40;
const XOK: u32 = 0x80;
const PTOK: u32 = 0x100;
const EXPOK: u32 = 0x200;

/// `SCAN_MAX_ARGS`, the artificial limit for `%n$` with no variables.
const MAX_ARGS: u64 = 0xFF;
const STATIC_LIST_SIZE: usize = 16;

struct CharSet {
    chars: Vec<u8>,
    ranges: Vec<(u8, u8)>,
    exclude: bool,
}

impl CharSet {
    fn contains(&self, c: u8) -> bool {
        let m = self.chars.contains(&c) || self.ranges.iter().any(|&(s, e)| s <= c && c <= e);
        if self.exclude { !m } else { m }
    }
}

/// `BuildCharSet`; `format` points just past the `[`. Returns the set and the
/// position just past the closing `]`.
fn build_charset(format: &[u8], mut fmt: usize) -> (CharSet, usize) {
    let at = |k: usize| format.get(k).copied().unwrap_or(0);
    let mut exclude = false;
    let mut ch = fmt;
    if at(ch) == b'^' {
        exclude = true;
        fmt += 1;
        ch = fmt;
    }
    // scan for the closing `]` the same way the C does, then build
    let mut end = fmt + 1;
    if at(ch) == b']' {
        ch = end;
        end += 1;
    }
    while ch < format.len() && at(ch) != b']' {
        ch = end;
        end += 1;
    }
    let mut chars = Vec::new();
    let mut ranges = Vec::new();
    ch = fmt;
    fmt += 1;
    let mut start = at(ch);
    if at(ch) == b']' || at(ch) == b'-' {
        chars.push(at(ch));
        ch = fmt;
        fmt += 1;
    }
    while ch < format.len() && at(ch) != b']' {
        if at(fmt) == b'-' {
            start = at(ch);
        } else if at(ch) == b'-' {
            if at(fmt) == b']' {
                chars.push(start);
                chars.push(at(ch));
            } else {
                ch = fmt;
                fmt += 1;
                let hi = at(ch);
                ranges.push(if start < hi { (start, hi) } else { (hi, start) });
            }
        } else {
            chars.push(at(ch));
        }
        ch = fmt;
        fmt += 1;
    }
    (
        CharSet {
            chars,
            ranges,
            exclude,
        },
        fmt,
    )
}

fn is_space(c: u8) -> bool {
    matches!(c, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c)
}

fn parse_uint(format: &[u8], start: usize) -> (u64, usize) {
    let mut v: u64 = 0;
    let mut i = start;
    while let Some(&c) = format.get(i) {
        if !c.is_ascii_digit() {
            break;
        }
        v = v.saturating_mul(10).saturating_add((c - b'0') as u64);
        i += 1;
    }
    (v, i)
}

/// `ValidateFormat`. Returns `totalVars`, or `None` after throwing a
/// `ValueError`.
fn validate_format(vm: &mut Vm, format: &[u8], num_vars: usize) -> Option<usize> {
    let at = |k: usize| format.get(k).copied().unwrap_or(0);
    let mut nassign = vec![0u32; num_vars.max(STATIC_LIST_SIZE)];
    let mut xpg_size = 0u64;
    let mut obj_index = 0u64;
    let mut got_xpg = false;
    let mut got_seq = false;
    let mut f = 0usize;
    while f < format.len() {
        let mut ch = at(f);
        f += 1;
        if ch != b'%' {
            continue;
        }
        ch = at(f);
        f += 1;
        if ch == b'%' {
            continue;
        }
        let mut suppress = false;
        if ch == b'*' {
            suppress = true;
            ch = at(f);
            f += 1;
        } else if ch.is_ascii_digit() {
            let (value, end) = parse_uint(format, f - 1);
            if at(end) != b'$' {
                // notXpg
                got_seq = true;
                if got_xpg {
                    vm.throw_error_bytes(
                        "ValueError",
                        b"cannot mix \"%\" and \"%n$\" conversion specifiers",
                    );
                    return None;
                }
            } else {
                f = end + 1;
                ch = at(f);
                f += 1;
                got_xpg = true;
                if got_seq {
                    vm.throw_error_bytes(
                        "ValueError",
                        b"cannot mix \"%\" and \"%n$\" conversion specifiers",
                    );
                    return None;
                }
                if value < 1 || (num_vars > 0 && value > num_vars as u64) {
                    vm.throw_error_bytes("ValueError", b"\"%n$\" argument index out of range");
                    return None;
                }
                if num_vars == 0 {
                    if value > MAX_ARGS {
                        vm.throw_error_bytes("ValueError", b"\"%n$\" argument index out of range");
                        return None;
                    }
                    xpg_size = xpg_size.max(value);
                }
                obj_index = value - 1;
            }
        } else {
            // notXpg
            got_seq = true;
            if got_xpg {
                vm.throw_error_bytes(
                    "ValueError",
                    b"cannot mix \"%\" and \"%n$\" conversion specifiers",
                );
                return None;
            }
        }
        // width specifier, then an ignored `l`/`L`/`h` size specifier
        if ch.is_ascii_digit() {
            let (_, end) = parse_uint(format, f - 1);
            f = end;
            ch = at(f);
            f += 1;
        }
        if matches!(ch, b'l' | b'L' | b'h') {
            ch = at(f);
            f += 1;
        }
        if !suppress && num_vars > 0 && obj_index >= num_vars as u64 {
            vm.throw_error_bytes(
                "ValueError",
                b"Different numbers of variable names and field specifiers",
            );
            return None;
        }
        match ch {
            b'n' | b'd' | b'D' | b'i' | b'o' | b'x' | b'X' | b'u' | b'f' | b'e' | b'E' | b'g'
            | b's' | b'c' => {}
            b'[' => {
                if f >= format.len() {
                    return bad_set(vm);
                }
                ch = at(f);
                f += 1;
                if ch == b'^' {
                    if f >= format.len() {
                        return bad_set(vm);
                    }
                    ch = at(f);
                    f += 1;
                }
                if ch == b']' {
                    if f >= format.len() {
                        return bad_set(vm);
                    }
                    ch = at(f);
                    f += 1;
                }
                while ch != b']' {
                    if f >= format.len() {
                        return bad_set(vm);
                    }
                    ch = at(f);
                    f += 1;
                }
            }
            c => {
                // a NUL `%c` truncates the C-built message at the NUL
                let m = if c == 0 {
                    b"Bad scan conversion character \"".to_vec()
                } else {
                    format!("Bad scan conversion character \"{}\"", c as char).into_bytes()
                };
                vm.throw_error_bytes("ValueError", &m);
                return None;
            }
        }
        if !suppress {
            if obj_index >= nassign.len() as u64 {
                let new_space = if xpg_size > 0 {
                    xpg_size as usize
                } else {
                    nassign.len() + STATIC_LIST_SIZE
                };
                nassign.resize(new_space, 0);
            }
            nassign[obj_index as usize] += 1;
            obj_index += 1;
        }
    }

    let total = if num_vars == 0 {
        if xpg_size > 0 {
            xpg_size as usize
        } else {
            obj_index as usize
        }
    } else {
        num_vars
    };
    if nassign.len() < total {
        nassign.resize(total, 0);
    }
    for &n in nassign.iter().take(total) {
        if n > 1 {
            vm.throw_error_bytes(
                "ValueError",
                b"Variable is assigned by multiple \"%n$\" conversion specifiers",
            );
            return None;
        }
        if xpg_size == 0 && n == 0 {
            vm.throw_error_bytes(
                "ValueError",
                b"Variable is not assigned by any conversion specifiers",
            );
            return None;
        }
    }
    Some(total)
}

fn bad_set(vm: &mut Vm) -> Option<usize> {
    vm.throw_error_bytes("ValueError", b"Unmatched [ in format string");
    None
}

fn parse_int(text: &str, base: u32, unsigned: bool) -> Zval {
    let (neg, digits) = match text.as_bytes().first() {
        Some(b'-') => (true, &text[1..]),
        Some(b'+') => (false, &text[1..]),
        _ => (false, text),
    };
    let digits = digits.trim_start_matches("0x").trim_start_matches("0X");
    let mag = u64::from_str_radix(digits, base.max(2)).unwrap_or(u64::MAX);
    if unsigned {
        // `(zend_long) strtoull(...)`: a negative result is printed unsigned
        let u = if neg { mag.wrapping_neg() } else { mag };
        let v = u as i64;
        if v < 0 {
            return Zval::Str(ZStr::from(format!("{u}")));
        }
        return Zval::Long(v);
    }
    let v = if neg {
        if mag > 1u64 << 63 {
            i64::MIN
        } else {
            (mag as i64).wrapping_neg()
        }
    } else if mag > i64::MAX as u64 {
        i64::MAX
    } else {
        mag as i64
    };
    Zval::Long(v)
}

/// `php_sscanf_internal` with `varStart == 0`. `vars` are the caller's
/// by-reference slots; `None` means the result array form.
pub(crate) fn scan_internal(
    vm: &mut Vm,
    string: &[u8],
    format: &[u8],
    vars: Option<&CallArgs>,
) -> Zval {
    // The C works on NUL-terminated buffers, so an embedded NUL truncates.
    let n = string.iter().position(|&c| c == 0).unwrap_or(string.len());
    let string = &string[..n];
    let n = format.iter().position(|&c| c == 0).unwrap_or(format.len());
    let format = &format[..n];
    let num_vars = vars.map_or(0, |v| v.len());
    let Some(total) = validate_format(vm, format, num_vars) else {
        return Zval::Null;
    };

    let mut out = ZArray::new();
    if num_vars == 0 {
        for i in 0..total {
            out.set(crate::array::Key::Int(i as i64), Zval::Null);
        }
    }

    let at = |s: usize| string.get(s).copied().unwrap_or(0);
    let fat = |k: usize| format.get(k).copied().unwrap_or(0);
    let mut s = 0usize;
    let mut f = 0usize;
    let mut conversions = 0i64;
    let mut underflow = false;
    let mut obj_index = 0usize;

    // Assign one conversion result at `obj_index`, mirroring the C's
    // `if (numVars && objIndex >= argCount) break;` (skip, keep the index).
    let assign = |vars: Option<&CallArgs>, out: &mut ZArray, obj_index: &mut usize, v: Zval| {
        match vars {
            Some(vs) => {
                if *obj_index >= vs.len() {
                    return;
                }
                if let Some(Zval::Ref(r)) = vs.get(*obj_index).as_deref() {
                    r.set(v);
                }
            }
            None => {
                out.set(crate::array::Key::Int(*obj_index as i64), v);
            }
        }
        *obj_index += 1;
    };

    while f < format.len() {
        let mut ch = fat(f);
        f += 1;
        if is_space(ch) {
            while s < string.len() && is_space(at(s)) {
                s += 1;
            }
            continue;
        }
        if ch != b'%' {
            // literal
            if s >= string.len() {
                underflow = true;
                break;
            }
            let sch = at(s);
            s += 1;
            if ch != sch {
                break;
            }
            continue;
        }
        ch = fat(f);
        f += 1;
        if ch == b'%' {
            // literal percent
            if s >= string.len() {
                underflow = true;
                break;
            }
            let sch = at(s);
            s += 1;
            if b'%' != sch {
                break;
            }
            continue;
        }
        let mut flags = 0u32;
        if ch == b'*' {
            flags |= SUPPRESS;
            ch = fat(f);
            f += 1;
        } else if ch.is_ascii_digit() {
            let (value, end) = parse_uint(format, f - 1);
            if fat(end) == b'$' {
                obj_index = value as usize - 1;
                f = end + 1;
                ch = fat(f);
                f += 1;
            }
        }
        let mut width: usize = 0;
        if ch.is_ascii_digit() {
            let (w, end) = parse_uint(format, f - 1);
            width = w as usize;
            f = end;
            ch = fat(f);
            f += 1;
        }
        if matches!(ch, b'l' | b'L' | b'h') {
            ch = fat(f);
            f += 1;
        }
        let op;
        let mut base = 0u32;
        match ch {
            b'n' => {
                if flags & SUPPRESS == 0 && obj_index < vars.map_or(usize::MAX, |v| v.len()) {
                    assign(vars, &mut out, &mut obj_index, Zval::Long(s as i64));
                }
                conversions += 1;
                continue;
            }
            b'd' | b'D' => {
                op = b'i';
                base = 10;
            }
            b'i' => {
                op = b'i';
                base = 0;
            }
            b'o' => {
                op = b'i';
                base = 8;
            }
            b'x' | b'X' => {
                op = b'i';
                base = 16;
            }
            b'u' => {
                op = b'i';
                base = 10;
                flags |= UNSIGNED;
            }
            b'f' | b'e' | b'E' | b'g' => op = b'f',
            b's' => op = b's',
            b'c' => {
                op = b's';
                flags |= NOSKIP;
                if width == 0 {
                    width = 1;
                }
            }
            b'[' => {
                op = b'[';
                flags |= NOSKIP;
            }
            _ => unreachable!("ValidateFormat rejects unknown conversions"),
        }
        if s >= string.len() {
            underflow = true;
            break;
        }
        if flags & NOSKIP == 0 {
            while s < string.len() && is_space(at(s)) {
                s += 1;
            }
            if s >= string.len() {
                underflow = true;
                break;
            }
        }
        match op {
            b's' => {
                let mut w = if width == 0 { usize::MAX } else { width };
                let mut end = s;
                while end < string.len() && !is_space(at(end)) {
                    end += 1;
                    w -= 1;
                    if w == 0 {
                        break;
                    }
                }
                let v = Zval::Str(ZStr::new(string[s..end].to_vec()));
                if flags & SUPPRESS == 0 {
                    assign(vars, &mut out, &mut obj_index, v);
                }
                s = end;
            }
            b'[' => {
                let (set, after) = build_charset(format, f);
                f = after;
                let mut w = if width == 0 { usize::MAX } else { width };
                let mut end = s;
                while end < string.len() && set.contains(at(end)) {
                    end += 1;
                    w -= 1;
                    if w == 0 {
                        break;
                    }
                }
                if end == s {
                    break;
                }
                let v = Zval::Str(ZStr::new(string[s..end].to_vec()));
                if flags & SUPPRESS == 0 {
                    assign(vars, &mut out, &mut obj_index, v);
                }
                s = end;
            }
            b'i' => {
                let mut w = if width == 0 { 63 } else { width.min(63) };
                flags |= SIGNOK | NODIGITS | NOZERO;
                let mut buf: Vec<u8> = Vec::new();
                while w > 0 && s < string.len() {
                    let c = at(s);
                    let mut take = true;
                    match c {
                        b'0' => {
                            if base == 16 {
                                flags |= XOK;
                            }
                            if base == 0 {
                                base = 8;
                                flags |= XOK;
                            }
                            if flags & NOZERO != 0 {
                                flags &= !(SIGNOK | NODIGITS | NOZERO);
                            } else {
                                flags &= !(SIGNOK | XOK | NODIGITS);
                            }
                        }
                        b'1'..=b'7' => {
                            if base == 0 {
                                base = 10;
                            }
                            flags &= !(SIGNOK | XOK | NODIGITS);
                        }
                        b'8' | b'9' => {
                            if base == 0 {
                                base = 10;
                            }
                            take = base > 8;
                            if take {
                                flags &= !(SIGNOK | XOK | NODIGITS);
                            }
                        }
                        b'A'..=b'F' | b'a'..=b'f' => {
                            take = base > 10;
                            if take {
                                flags &= !(SIGNOK | XOK | NODIGITS);
                            }
                        }
                        b'+' | b'-' => {
                            take = flags & SIGNOK != 0;
                            if take {
                                flags &= !SIGNOK;
                            }
                        }
                        b'x' | b'X' => {
                            take = flags & XOK != 0 && buf.len() == 1;
                            if take {
                                base = 16;
                                flags &= !XOK;
                            }
                        }
                        _ => take = false,
                    }
                    if !take {
                        break;
                    }
                    buf.push(c);
                    s += 1;
                    w -= 1;
                }
                if flags & NODIGITS != 0 {
                    if s >= string.len() {
                        underflow = true;
                    }
                    break;
                }
                if matches!(buf.last(), Some(b'x' | b'X')) {
                    buf.pop();
                    s -= 1;
                }
                if flags & SUPPRESS == 0 {
                    let text = String::from_utf8_lossy(&buf).into_owned();
                    let v = parse_int(&text, base, flags & UNSIGNED != 0);
                    assign(vars, &mut out, &mut obj_index, v);
                }
            }
            _ => {
                // floating point
                let mut w = if width == 0 { 63 } else { width.min(63) };
                flags |= SIGNOK | NODIGITS | PTOK | EXPOK;
                let mut buf: Vec<u8> = Vec::new();
                while w > 0 && s < string.len() {
                    let c = at(s);
                    let mut take = true;
                    match c {
                        b'0'..=b'9' => flags &= !(SIGNOK | NODIGITS),
                        b'+' | b'-' => {
                            take = flags & SIGNOK != 0;
                            if take {
                                flags &= !SIGNOK;
                            }
                        }
                        b'.' => {
                            take = flags & PTOK != 0;
                            if take {
                                flags &= !(SIGNOK | PTOK);
                            }
                        }
                        b'e' | b'E' => {
                            take = (flags & (NODIGITS | EXPOK)) == EXPOK;
                            if take {
                                flags = (flags & !(EXPOK | PTOK)) | SIGNOK | NODIGITS;
                            }
                        }
                        _ => take = false,
                    }
                    if !take {
                        break;
                    }
                    buf.push(c);
                    s += 1;
                    w -= 1;
                }
                if flags & NODIGITS != 0 {
                    if flags & EXPOK != 0 {
                        if s >= string.len() {
                            underflow = true;
                        }
                        break;
                    }
                    // a bad exponent ('e' and maybe a sign): back up
                    let last = buf.pop();
                    s -= 1;
                    if !matches!(last, Some(b'e' | b'E')) {
                        buf.pop();
                        s -= 1;
                    }
                }
                if flags & SUPPRESS == 0 {
                    let text = String::from_utf8_lossy(&buf).into_owned();
                    let d: f64 = text.parse().unwrap_or(0.0);
                    assign(vars, &mut out, &mut obj_index, Zval::Double(d));
                }
            }
        }
        conversions += 1;
    }

    // done:
    if underflow && conversions == 0 {
        return if num_vars > 0 {
            Zval::Long(-1)
        } else {
            Zval::Null
        };
    }
    if num_vars > 0 {
        Zval::Long(conversions)
    } else {
        Zval::arr(out)
    }
}

fn sscanf(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let string = match arg(args, 0) {
        Zval::Str(s) => s.to_vec(),
        v => vm.zval_to_bytes_silent(&v),
    };
    let format = match arg(args, 1) {
        Zval::Str(s) => s.to_vec(),
        v => vm.zval_to_bytes_silent(&v),
    };
    let vars = if args.len() > 2 {
        Some(&args.slice(2..))
    } else {
        None
    };
    scan_internal(vm, &string, &format, vars)
}

pub static FUNCS: &[crate::builtins::signatures::Function] = &[php_function!("standard", sscanf(
        php_param!(string: string),
        php_param!(format: string),
        php_param!(&...vars: mixed)
    ) -> (null|int|array))];
