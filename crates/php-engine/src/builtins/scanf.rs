//! ext/standard/scanf.c: `sscanf()`.

use super::{arg, has_arg};
use crate::array::ZArray;
use crate::func::BuiltinFn;
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

const SUPPRESS: u32 = 1;
const NOSKIP: u32 = 2;
const SIGNOK: u32 = 4;
const NODIGITS: u32 = 8;
const NOZERO: u32 = 16;
const XOK: u32 = 32;
const PTOK: u32 = 64;
const EXPOK: u32 = 128;
const UNSIGNED: u32 = 256;

struct CharSet {
    chars: Vec<u8>,
    ranges: Vec<(u8, u8)>,
    exclude: bool,
}

impl CharSet {
    fn contains(&self, c: u8) -> bool {
        let mut m = self.chars.contains(&c) || self.ranges.iter().any(|&(s, e)| s <= c && c <= e);
        if self.exclude {
            m = !m;
        }
        m
    }
}

/// `BuildCharSet`; returns the format position just past the closing `]`.
fn build_charset(format: &[u8], mut i: usize) -> (CharSet, usize) {
    let at = |k: usize| format.get(k).copied().unwrap_or(0);
    let mut exclude = false;
    if at(i) == b'^' {
        exclude = true;
        i += 1;
    }
    let start = i;
    if at(i) == b']' {
        i += 1;
    }
    while at(i) != b']' {
        i += 1;
    }
    let body = &format[start..i];
    let mut chars = Vec::new();
    let mut ranges = Vec::new();
    let mut k = 0;
    // a leading `]` or `-` is literal
    if body.first().is_some_and(|&c| c == b']' || c == b'-') {
        chars.push(body[0]);
        k = 1;
    }
    while k < body.len() {
        let c = body[k];
        if c == b'-' && k + 1 < body.len() && body[k + 1] == b']' {
            chars.push(c);
            k += 1;
        } else if c == b'-' && k > 0 && k + 1 < body.len() {
            let lo = body[k - 1];
            let hi = body[k + 1];
            ranges.push(if lo < hi { (lo, hi) } else { (hi, lo) });
            k += 2;
        } else {
            if !(c == b'-' && k + 1 < body.len()) {
                chars.push(c);
            }
            k += 1;
        }
    }
    (
        CharSet {
            chars,
            ranges,
            exclude,
        },
        i + 1,
    )
}

fn is_space(c: u8) -> bool {
    matches!(c, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c)
}

/// `ValidateFormat`: count the assignment slots so the result array starts
/// out full of NULLs (`php_sscanf_internal` pre-fills `totalVars` entries).
fn validate_format(vm: &mut Vm, format: &[u8]) -> Option<usize> {
    // Zend tracks `objIndex` (incremented after every spec) and `xpgSize`
    // (the highest `%n$`); the result size is xpgSize when used, else objIndex.
    let mut obj_index = 0usize;
    let mut xpg_size = 0usize;
    let mut i = 0;
    while i < format.len() {
        if format[i] != b'%' {
            i += 1;
            continue;
        }
        i += 1;
        if format.get(i) == Some(&b'%') {
            i += 1;
            continue;
        }
        let mut suppressed = false;
        if format.get(i) == Some(&b'*') {
            suppressed = true;
            i += 1;
        } else if format.get(i).is_some_and(|c| c.is_ascii_digit()) {
            let start = i;
            while i < format.len() && format[i].is_ascii_digit() {
                i += 1;
            }
            if format.get(i) == Some(&b'$') {
                let n: usize = std::str::from_utf8(&format[start..i])
                    .ok()
                    .and_then(|x| x.parse().ok())
                    .unwrap_or(0);
                if n == 0 || n > 255 {
                    vm.throw_error_bytes("ValueError", b"\"%n$\" argument index out of range");
                    return None;
                }
                xpg_size = xpg_size.max(n);
                obj_index = n - 1;
                i += 1;
            }
        }
        while i < format.len() && format[i].is_ascii_digit() {
            i += 1;
        }
        if matches!(format.get(i), Some(b'l' | b'L' | b'h')) {
            i += 1;
        }
        match format.get(i).copied().unwrap_or(0) {
            b'n' | b'd' | b'D' | b'i' | b'o' | b'x' | b'X' | b'u' | b'f' | b'e' | b'E' | b'g'
            | b's' | b'c' => {}
            b'[' => {
                i += 1;
                if format.get(i) == Some(&b'^') {
                    i += 1;
                }
                if format.get(i) == Some(&b']') {
                    i += 1;
                }
                while format.get(i) != Some(&b']') {
                    if i >= format.len() {
                        vm.throw_error_bytes("ValueError", b"Unmatched [ in format string");
                        return None;
                    }
                    i += 1;
                }
            }
            c => {
                let m = format!("Bad scan conversion character \"{}\"", c as char);
                vm.throw_error_bytes("ValueError", m.as_bytes());
                return None;
            }
        }
        if !suppressed {
            obj_index += 1;
        }
        i += 1;
    }
    Some(if xpg_size > 0 { xpg_size } else { obj_index })
}

fn scan(vm: &mut Vm, string: &[u8], format: &[u8], vars: Option<&[Zval]>) -> (Zval, i64) {
    let Some(total) = validate_format(vm, format) else {
        return (Zval::Null, 0);
    };
    let mut out = ZArray::new();
    for i in 0..total {
        out.set(crate::array::Key::Int(i as i64), Zval::Null);
    }
    let mut s = 0usize;
    let mut f = 0usize;
    let mut conversions = 0i64;
    let mut next = 0usize;
    let at = |s: usize| string.get(s).copied().unwrap_or(0);
    while f < format.len() {
        let ch = format[f];
        f += 1;
        if is_space(ch) {
            while s < string.len() && is_space(at(s)) {
                s += 1;
            }
            continue;
        }
        if ch != b'%' {
            if s >= string.len() {
                return finish(out, conversions, true);
            }
            if at(s) != ch {
                return finish(out, conversions, false);
            }
            s += 1;
            continue;
        }
        // `%%` is a literal percent
        if format.get(f) == Some(&b'%') {
            f += 1;
            if s >= string.len() {
                return finish(out, conversions, true);
            }
            if at(s) != b'%' {
                return finish(out, conversions, false);
            }
            s += 1;
            continue;
        }
        let mut flags = 0u32;
        let mut ch = format.get(f).copied().unwrap_or(0);
        f += 1;
        // Zend's `objIndex` is a running counter, not the array length: a
        // `%n$` spec rewinds it, and later plain specs continue from there.
        let mut obj_index: Option<usize> = Some(next);
        if ch == b'*' {
            flags |= SUPPRESS;
            ch = format.get(f).copied().unwrap_or(0);
            f += 1;
        } else if ch.is_ascii_digit() {
            // `%n$` positional specifier
            let start = f - 1;
            let mut j = start;
            while j < format.len() && format[j].is_ascii_digit() {
                j += 1;
            }
            if format.get(j) == Some(&b'$') {
                let n: usize = std::str::from_utf8(&format[start..j])
                    .ok()
                    .and_then(|x| x.parse().ok())
                    .unwrap_or(0);
                f = j + 1;
                ch = format.get(f).copied().unwrap_or(0);
                f += 1;
                obj_index = Some(n.saturating_sub(1));
            }
        }
        let mut width: usize = 0;
        if ch.is_ascii_digit() {
            let start = f - 1;
            let mut j = start;
            while j < format.len() && format[j].is_ascii_digit() {
                j += 1;
            }
            width = std::str::from_utf8(&format[start..j])
                .ok()
                .and_then(|x| x.parse().ok())
                .unwrap_or(0);
            f = j;
            ch = format.get(f).copied().unwrap_or(0);
            f += 1;
        }
        if matches!(ch, b'l' | b'L' | b'h') {
            ch = format.get(f).copied().unwrap_or(0);
            f += 1;
        }
        let op;
        let mut base = 0u32;
        match ch {
            b'n' => {
                if flags & SUPPRESS == 0 {
                    let k = obj_index.unwrap_or(next);
                    match vars.as_ref().and_then(|a| a.get(k)) {
                        Some(Zval::Ref(r)) => r.set(Zval::Long(s as i64)),
                        _ => {
                            out.set(crate::array::Key::Int(k as i64), Zval::Long(s as i64));
                            Zval::Null
                        }
                    };
                    next = k + 1;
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
            _ => {
                let m = format!("Bad scan conversion character \"{}\"", ch as char);
                vm.throw_error_bytes("ValueError", m.as_bytes());
                return (Zval::Null, 0);
            }
        }
        if s >= string.len() {
            return finish(out, conversions, true);
        }
        if flags & NOSKIP == 0 {
            while s < string.len() && is_space(at(s)) {
                s += 1;
            }
            if s >= string.len() {
                return finish(out, conversions, true);
            }
        }
        let mut store = |out: &mut ZArray, v: Zval, idx: Option<usize>, suppressed: bool| {
            if suppressed {
                return;
            }
            let k = idx.unwrap_or(next);
            match vars.as_ref().and_then(|a| a.get(k)) {
                Some(Zval::Ref(r)) => r.set(v),
                _ => {
                    out.set(crate::array::Key::Int(k as i64), v);
                    Zval::Null
                }
            };
        };
        match op {
            b's' => {
                let w = if width == 0 { usize::MAX } else { width };
                let mut end = s;
                let mut left = w;
                while end < string.len() && !is_space(at(end)) {
                    end += 1;
                    left -= 1;
                    if left == 0 {
                        break;
                    }
                }
                let v = Zval::Str(ZStr::new(string[s..end].to_vec()));
                store(&mut out, v, obj_index, flags & SUPPRESS != 0);
                next = obj_index.unwrap_or(next) + 1;
                s = end;
            }
            b'[' => {
                let (set, after) = build_charset(format, f);
                f = after;
                let w = if width == 0 { usize::MAX } else { width };
                let mut end = s;
                let mut left = w;
                while end < string.len() && set.contains(at(end)) {
                    end += 1;
                    left -= 1;
                    if left == 0 {
                        break;
                    }
                }
                if end == s {
                    return finish(out, conversions, false);
                }
                let v = Zval::Str(ZStr::new(string[s..end].to_vec()));
                store(&mut out, v, obj_index, flags & SUPPRESS != 0);
                next = obj_index.unwrap_or(next) + 1;
                s = end;
            }
            b'i' => {
                let mut w = if width == 0 { 63 } else { width.min(63) };
                flags |= SIGNOK | NODIGITS | NOZERO;
                let mut buf: Vec<u8> = Vec::new();
                while w > 0 && s < string.len() {
                    let c = at(s);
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
                            if base <= 8 {
                                break;
                            }
                            flags &= !(SIGNOK | XOK | NODIGITS);
                        }
                        b'A'..=b'F' | b'a'..=b'f' => {
                            if base <= 10 {
                                break;
                            }
                            flags &= !(SIGNOK | XOK | NODIGITS);
                        }
                        b'+' | b'-' => {
                            if flags & SIGNOK == 0 {
                                break;
                            }
                            flags &= !SIGNOK;
                        }
                        b'x' | b'X' => {
                            if flags & XOK != 0 && buf.len() == 1 {
                                base = 16;
                                flags &= !XOK;
                            } else {
                                break;
                            }
                        }
                        _ => break,
                    }
                    buf.push(c);
                    s += 1;
                    w -= 1;
                }
                if flags & NODIGITS != 0 {
                    if s >= string.len() {
                        return finish(out, conversions, true);
                    }
                    return finish(out, conversions, false);
                }
                if matches!(buf.last(), Some(b'x' | b'X')) {
                    buf.pop();
                    s -= 1;
                }
                if flags & SUPPRESS == 0 {
                    let text = String::from_utf8_lossy(&buf).into_owned();
                    let v = parse_int(&text, base, flags & UNSIGNED != 0);
                    store(&mut out, v, obj_index, false);
                    next = obj_index.unwrap_or(next) + 1;
                }
            }
            _ => {
                // floating point
                let mut w = if width == 0 { 63 } else { width.min(63) };
                flags |= SIGNOK | NODIGITS | PTOK | EXPOK;
                let mut buf: Vec<u8> = Vec::new();
                while w > 0 && s < string.len() {
                    let c = at(s);
                    match c {
                        b'0'..=b'9' => {
                            flags &= !(SIGNOK | NODIGITS);
                        }
                        b'+' | b'-' => {
                            if flags & SIGNOK == 0 {
                                break;
                            }
                            flags &= !SIGNOK;
                        }
                        b'.' => {
                            if flags & PTOK == 0 {
                                break;
                            }
                            flags &= !(SIGNOK | PTOK);
                        }
                        b'e' | b'E' => {
                            if (flags & (NODIGITS | EXPOK)) != EXPOK {
                                break;
                            }
                            flags = (flags & !(EXPOK | PTOK)) | SIGNOK | NODIGITS;
                        }
                        _ => break,
                    }
                    buf.push(c);
                    s += 1;
                    w -= 1;
                }
                if flags & NODIGITS != 0 {
                    if flags & EXPOK != 0 {
                        if s >= string.len() {
                            return finish(out, conversions, true);
                        }
                        return finish(out, conversions, false);
                    }
                    buf.pop();
                    s -= 1;
                    if !matches!(buf.last(), Some(b'e' | b'E')) {
                        s -= 1;
                        buf.pop();
                    }
                }
                if flags & SUPPRESS == 0 {
                    let text = String::from_utf8_lossy(&buf).into_owned();
                    let d: f64 = text.parse().unwrap_or(0.0);
                    store(&mut out, Zval::Double(d), obj_index, false);
                    next = obj_index.unwrap_or(next) + 1;
                }
            }
        }
        conversions += 1;
    }
    finish(out, conversions, false)
}

/// `done:` in `php_sscanf_internal`.
fn finish(out: ZArray, conversions: i64, underflow: bool) -> (Zval, i64) {
    if underflow && conversions == 0 {
        return (Zval::Null, conversions);
    }
    (Zval::arr(out), conversions)
}

fn parse_int(text: &str, base: u32, unsigned: bool) -> Zval {
    let (neg, digits) = match text.as_bytes().first() {
        Some(b'-') => (true, &text[1..]),
        Some(b'+') => (false, &text[1..]),
        _ => (false, text),
    };
    let digits = digits.trim_start_matches("0x").trim_start_matches("0X");
    // Zend stores `(zend_long)strtoul(..)`; %u reprints a negative result as
    // unsigned (scanf.c:1037), so 2^64-1 is "-1" and prints as 18446744073709551615
    let v = u64::from_str_radix(digits, base.max(2)).unwrap_or(0) as i64;
    let v = if neg { v.wrapping_neg() } else { v };
    if unsigned && v < 0 {
        return Zval::Str(ZStr::from(format!("{}", v as u64)));
    }
    let v =
        i64::from_str_radix(digits, base.max(2)).unwrap_or(if neg { i64::MIN } else { i64::MAX });
    Zval::Long(if neg { v.wrapping_neg() } else { v })
}

fn sscanf(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let string = match arg(args, 0) {
        Zval::Str(s) => s.to_vec(),
        v => vm.zval_to_bytes_silent(&v),
    };
    let format = match arg(args, 1) {
        Zval::Str(s) => s.to_vec(),
        v => vm.zval_to_bytes_silent(&v),
    };
    let vars = if has_arg(args, 2) {
        Some(&args[2..])
    } else {
        None
    };
    // every supplied variable must be assigned exactly once
    if let Some(vs) = vars {
        if let Some(n) = validate_format(vm, &format) {
            if vs.len() > n {
                vm.throw_error_bytes(
                    "ValueError",
                    b"Variable is not assigned by any conversion specifiers",
                );
                return Zval::Null;
            }
        } else {
            return Zval::Null;
        }
    }
    let (r, conversions) = scan(vm, &string, &format, vars);
    if vars.is_some() {
        // with by-reference variables Zend returns the conversion count
        if matches!(r, Zval::Null) {
            Zval::Null
        } else {
            Zval::Long(conversions)
        }
    } else {
        r
    }
}

pub static FUNCS: &[(&str, BuiltinFn)] = &[("sscanf", sscanf)];
