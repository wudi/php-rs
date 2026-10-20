//! ext/standard file.c: fgetcsv/fputcsv and string.c: str_getcsv.
//! A port of `php_fgetcsv` (file.c:1837) with its state machine.

use std::rc::Rc;

use super::{arg, has_arg};
use crate::array::{Key, ZArray};
use crate::func::BuiltinFn;
use crate::resource::stream_of;
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

/// file.c:1606 PHP_CSV_NO_ESCAPE is EOF (-1).
const NO_ESCAPE: i32 = -1;
const ESCAPE_ERROR: i32 = -2;

/// file.c:1599 php_csv_handle_escape_argument. Returns the escape byte,
/// NO_ESCAPE for "", or ESCAPE_ERROR after raising.
fn handle_escape(vm: &mut Vm, v: Option<Zval>, arg_num: usize, fname: &str) -> i32 {
    match v {
        Some(Zval::Str(s)) if s.len() > 1 => {
            vm.arg_value_error(arg_num, "must be empty or a single character");
            ESCAPE_ERROR
        }
        Some(Zval::Str(s)) if s.is_empty() => NO_ESCAPE,
        Some(Zval::Str(s)) => s.as_bytes()[0] as i32,
        _ => {
            // omitted: deprecation, then the default "\\"
            vm.deprecated(format!(
                "{fname}(): the $escape parameter must be provided as its default value will change"
            ));
            if vm.exception.is_some() {
                return ESCAPE_ERROR;
            }
            b'\\' as i32
        }
    }
}

/// Single-char separator/enclosure argument check (file.c:1666).
/// Ok(None) = not passed (use the default); Err = ValueError raised.
fn char_arg(vm: &mut Vm, v: Option<Zval>, arg_num: usize) -> Result<Option<u8>, ()> {
    match v {
        Some(z) => {
            let b = vm.zval_to_bytes_silent(&z);
            if b.len() != 1 {
                vm.arg_value_error(arg_num, "must be a single character");
                return Err(());
            }
            Ok(Some(b[0]))
        }
        None => Ok(None), // not passed: keep the default
    }
}

// ---- fgetcsv -------------------------------------------------------------------------------

fn fgetcsv(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let v = arg(args, 0);
    let Some(mut s) = stream_of(vm, &v) else {
        return Zval::Bool(false);
    };
    // file.c:1783: parameter checks run in order — separator, enclosure,
    // escape (deprecation), then length.
    let Ok(d) = char_arg(vm, arg2(args, 2), 3) else {
        return Zval::Bool(false);
    };
    let delimiter = d.unwrap_or(b',');
    let Ok(e) = char_arg(vm, arg2(args, 3), 4) else {
        return Zval::Bool(false);
    };
    let enclosure = e.unwrap_or(b'"');
    let Some(escape) = None_or_escape(vm, args, 4) else {
        return Zval::Bool(false);
    };
    // file.c:1799: null or 0 means "no limit"; any other negative throws.
    let len = if has_arg(args, 1) {
        match &arg(args, 1) {
            Zval::Null => 0,
            z => crate::vm::ops::to_long(z),
        }
    } else {
        0
    };
    if len != 0 && (len < 0 || len > i64::MAX - 1) {
        vm.arg_value_error(2, "must be between 0 and 9223372036854775806");
        return Zval::Bool(false);
    }
    // file.c:1799 maps null or 0 to -1 (no limit)
    let len = if len == 0 { -1 } else { len };
    let buf = if len < 0 {
        // grow mode: read to EOL with no length cap
        match s.get_line(usize::MAX) {
            Some(b) => b,
            None => return Zval::Bool(false),
        }
    } else {
        match s.get_line(len as usize + 1) {
            Some(b) => b,
            None => return Zval::Bool(false),
        }
    };
    let values = php_fgetcsv(vm, &mut Some(&mut s), delimiter, enclosure, escape, buf);
    match values {
        None => php_bc_fgetcsv_empty_line(),
        Some(a) => Zval::arr(a),
    }
}

/// arg i or None when not passed (used for defaulting).
fn arg2(args: &[Zval], i: usize) -> Option<Zval> {
    args.get(i).filter(|v| !v.is_undef()).map(|v| v.deref())
}

fn None_or_escape(vm: &mut Vm, args: &mut [Zval], i: usize) -> Option<i32> {
    let e = handle_escape(vm, arg2(args, i), i + 1, "fgetcsv");
    (e != ESCAPE_ERROR).then_some(e)
}

/// file.c:1594 php_bc_fgetcsv_empty_line: a blank line gives [null].
fn php_bc_fgetcsv_empty_line() -> Zval {
    let mut a = ZArray::new();
    a.push(Zval::Null);
    Zval::arr(a)
}

/// file.c:1565: trim a trailing EOL (`\n` or `\r\n`) off the end of `buf`.
fn lookup_trailing_eol(buf: &[u8]) -> usize {
    let n = buf.len();
    if n >= 2 && buf[n - 2] == b'\r' && buf[n - 1] == b'\n' {
        n - 2
    } else if n >= 1 && buf[n - 1] == b'\n' {
        n - 1
    } else {
        n
    }
}

/// file.c:1837 php_fgetcsv, the parser state machine. `stream` is None for
/// str_getcsv (unterminated enclosures stop at the data end).
fn php_fgetcsv(
    vm: &mut Vm,
    stream: &mut Option<&mut crate::resource::Stream>,
    delimiter: u8,
    enclosure: u8,
    escape: i32,
    mut buf: Vec<u8>,
) -> Option<ZArray> {
    let _ = vm;
    // limit: end of the logical line (EOL stripped); line_end.. is the EOL run
    let mut limit = lookup_trailing_eol(&buf);
    let mut values = ZArray::new();
    let mut first_field = true;
    let mut bptr = 0usize;
    let mut ended_at_delim = true; // loop entered once

    loop {
        // 1. skip whitespace before an enclosure (file.c:1867: the skip only
        // runs when the first byte is a one-byte char, then spaces and
        // delimiters are stepped over to find an enclosure)
        if bptr < limit {
            let mut t = bptr;
            while t < limit
                && buf[t] != delimiter
                && (buf[t] == b' '
                    || buf[t] == b'\t'
                    || buf[t] == b'\n'
                    || buf[t] == b'\r'
                    || buf[t] == 0x0b
                    || buf[t] == 0x0c)
            {
                t += 1;
            }
            if t < limit && buf[t] == enclosure && t != bptr {
                bptr = t;
            }
        }
        if first_field && bptr >= limit {
            // a blank line returns false -> php_bc_fgetcsv_empty_line
            return None;
        }
        first_field = false;

        let mut field: Vec<u8> = Vec::new();
        // 2A. enclosure-delimited field
        if bptr < limit && buf[bptr] == enclosure {
            bptr += 1;
            let mut hunk = bptr;
            let mut state = 0u8; // 0 normal, 1 escaped, 2 maybe-enclosure
            loop {
                if bptr >= limit {
                    // state 2: the byte at limit-1 was the closing enclosure
                    // (file.c:1896 copies bptr - hunk_begin - 1)
                    if state == 2 {
                        field.extend_from_slice(&buf[hunk..limit - 1]);
                        hunk = limit;
                        break;
                    }
                    if state == 1 {
                        field.extend_from_slice(&buf[hunk..limit]);
                        hunk = limit;
                    }
                    if hunk < limit || state == 0 {
                        field.extend_from_slice(&buf[hunk..limit]);
                        hunk = limit;
                    }
                    // add the embedded EOL back and pull a new line
                    field.extend_from_slice(&buf[limit..]);
                    match stream {
                        None => break, // str_getcsv: unterminated enclosure
                        Some(s) => {
                            let line = match s.get_line(usize::MAX) {
                                Some(l) => l,
                                None => break,
                            };
                            buf = line;
                            limit = lookup_trailing_eol(&buf);
                            bptr = 0;
                            hunk = 0;
                            state = 0;
                        }
                    }
                    continue;
                }
                let c = buf[bptr];
                match state {
                    1 => {
                        bptr += 1;
                        state = 0;
                    }
                    2 => {
                        if c != enclosure {
                            // real enclosure: field done
                            field.extend_from_slice(&buf[hunk..bptr - 1]);
                            hunk = bptr;
                            break;
                        }
                        // "" inside enclosure: emit one enclosure char
                        // (file.c:1987 copies hunk..bptr, then advances)
                        field.extend_from_slice(&buf[hunk..bptr]);
                        bptr += 1;
                        hunk = bptr;
                        state = 0;
                    }
                    _ => {
                        if c == enclosure {
                            state = 2;
                        } else if escape != NO_ESCAPE && c == escape as u8 {
                            state = 1;
                        }
                        bptr += 1;
                    }
                }
            }
            // quit_loop_2/3: look for the delimiter after the field
            while bptr < limit && buf[bptr] != delimiter {
                bptr += 1;
            }
            field.extend_from_slice(&buf[hunk..bptr]);
            ended_at_delim = bptr < limit;
            bptr += ended_at_delim as usize; // skip the delimiter
        } else {
            // 2B. non-enclosure field: up to the delimiter
            let hunk = bptr;
            while bptr < limit && buf[bptr] != delimiter {
                bptr += 1;
            }
            field.extend_from_slice(&buf[hunk..bptr]);
            // file.c:2081 comp_end: strip a trailing EOL run off the field
            let trimmed = lookup_trailing_eol(&field);
            field.truncate(trimmed);
            ended_at_delim = bptr < limit;
            bptr += ended_at_delim as usize;
        }
        values.push(Zval::Str(ZStr::new(std::mem::take(&mut field))));
        // file.c:2093: the loop runs again only when the last field ended at
        // a delimiter (so `a,b,` yields a trailing empty field)
        if !ended_at_delim {
            break;
        }
    }
    Some(values)
}

// ---- fputcsv -------------------------------------------------------------------------------

fn fputcsv(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let v = arg(args, 0);
    let Some(mut s) = stream_of(vm, &v) else {
        return Zval::Bool(false);
    };
    let Some(fields) = arg(args, 1).as_arr().cloned() else {
        // ZPP would have raised this before we ran
        vm.arg_type_error(2, "must be of type array, null given");
        return Zval::Bool(false);
    };
    // file.c:1650: each parameter is checked in order and throws on error
    let Ok(d) = char_arg(vm, arg2(args, 2), 3) else {
        return Zval::Bool(false);
    };
    let delimiter = d.unwrap_or(b',');
    let Ok(e) = char_arg(vm, arg2(args, 3), 4) else {
        return Zval::Bool(false);
    };
    let enclosure = e.unwrap_or(b'"');
    let escape = match handle_escape(vm, arg2(args, 4), 5, "fputcsv") {
        ESCAPE_ERROR => return Zval::Bool(false),
        e => e,
    };
    // file.c:1739 `if (eol_str)` — null falls back to the "\n" default
    let eol = match arg2(args, 5) {
        Some(Zval::Str(s)) => s.to_vec(),
        Some(_) | None => b"\n".to_vec(),
    };

    // file.c:1627 php_fputcsv
    let count = fields.len();
    let mut line: Vec<u8> = Vec::new();
    for (i, (_, fv)) in fields.iter().enumerate() {
        let f = vm.zval_to_bytes_silent(&fv.deref());
        let needs = f.contains(&delimiter)
            || f.contains(&enclosure)
            || (escape != NO_ESCAPE && f.contains(&(escape as u8)))
            || f.contains(&b'\n')
            || f.contains(&b'\r')
            || f.contains(&b'\t')
            || f.contains(&b' ');
        if needs {
            line.push(enclosure);
            let mut escaped = false;
            for &c in &f {
                if escape != NO_ESCAPE && c == escape as u8 {
                    escaped = true;
                } else if !escaped && c == enclosure {
                    line.push(enclosure);
                } else {
                    escaped = false;
                }
                line.push(c);
            }
            line.push(enclosure);
        } else {
            line.extend_from_slice(&f);
        }
        if i + 1 != count {
            line.push(delimiter);
        }
    }
    line.extend_from_slice(&eol);
    match s.write(&line, vm) {
        Some(n) => Zval::Long(n as i64),
        None => Zval::Bool(false),
    }
}

// ---- str_getcsv ----------------------------------------------------------------------------

fn str_getcsv(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let string = vm.zval_to_bytes_silent(&arg(args, 0));
    let Ok(d) = char_arg(vm, arg2(args, 1), 2) else {
        return Zval::Bool(false);
    };
    let delimiter = d.unwrap_or(b',');
    let Ok(e) = char_arg(vm, arg2(args, 2), 3) else {
        return Zval::Bool(false);
    };
    let enclosure = e.unwrap_or(b'"');
    let escape = match handle_escape(vm, arg2(args, 3), 4, "str_getcsv") {
        ESCAPE_ERROR => return Zval::Bool(false),
        e => e,
    };
    match php_fgetcsv(vm, &mut None, delimiter, enclosure, escape, string) {
        None => php_bc_fgetcsv_empty_line(),
        Some(a) => Zval::arr(a),
    }
}

pub static FUNCS: &[(&str, BuiltinFn)] = &[
    ("fgetcsv", fgetcsv),
    ("fputcsv", fputcsv),
    ("str_getcsv", str_getcsv),
];

// silence unused warnings for Key/Rc used by future extensions
#[allow(dead_code)]
fn _unused(k: Key, r: Rc<ZStr>) {
    let _ = (k, r);
}
