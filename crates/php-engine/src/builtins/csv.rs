//! ext/standard file.c: fgetcsv/fputcsv and string.c: str_getcsv.
//! A port of `php_fgetcsv` (file.c:1837) with its state machine.

use crate::args::Arguments as CallArgs;
use std::rc::Rc;

use super::{arg, has_arg};
use crate::array::{Key, ZArray};
use crate::resource::stream_of;
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

/// file.c:1606 PHP_CSV_NO_ESCAPE is EOF (-1).
const NO_ESCAPE: i32 = -1;
const ESCAPE_ERROR: i32 = -2;

/// file.c:1599 php_csv_handle_escape_argument. Returns the escape byte,
/// NO_ESCAPE for "", or ESCAPE_ERROR after raising.
pub(crate) fn handle_escape(vm: &mut Vm, v: Option<Zval>, arg_num: usize) -> i32 {
    match v {
        Some(Zval::Str(s)) if s.len() > 1 => {
            vm.arg_value_error(arg_num, "must be empty or a single character");
            ESCAPE_ERROR
        }
        Some(Zval::Str(s)) if s.is_empty() => NO_ESCAPE,
        Some(Zval::Str(s)) => s.as_bytes()[0] as i32,
        _ => {
            // omitted: deprecation, then the default "\\"
            let f = vm.current_function_name();
            vm.deprecated(format!(
                "{f}(): the $escape parameter must be provided as its default value will change"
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

fn fgetcsv(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let v = arg(args, 0);
    // num_args snapshotted before default fill (ZEND_NUM_ARGS semantics)
    let nargs = vm.frames.last().map(|f| f.num_args as usize).unwrap_or(0);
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
    let escape = handle_escape(vm, csv_escape_arg(args, nargs, 5), 5);
    if escape == ESCAPE_ERROR {
        return Zval::Bool(false);
    }
    // file.c:1799: null or 0 means "no limit"; any other negative throws.
    let len = if has_arg(args, 1) {
        match &arg(args, 1) {
            Zval::Null => 0,
            z => crate::vm::ops::to_long(z),
        }
    } else {
        0
    };
    if len != 0 && !(0..=i64::MAX - 1).contains(&len) {
        vm.arg_value_error(2, "must be between 0 and 9223372036854775806");
        return Zval::Bool(false);
    }
    // file.c:1799 maps null or 0 to -1 (no limit)
    let len = if len == 0 { -1 } else { len };
    let buf = if len < 0 {
        // grow mode: read to EOL with no length cap
        match s.get_line(usize::MAX, vm) {
            Some(b) => b,
            None => return Zval::Bool(false),
        }
    } else {
        // file.c:1824 emalloc(len + 1): an impossible request trips the
        // memory limit before anything is read. This emalloc is not fallible.
        if crate::mem::demand_infallible(len as usize + 1) {
            return Zval::Bool(false);
        }
        match s.get_line(len as usize + 1, vm) {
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
fn arg2(args: &CallArgs, i: usize) -> Option<Zval> {
    args.get(i).filter(|v| !v.is_undef()).map(|v| v.deref())
}

/// fputcsv/fgetcsv/str_getcsv's `escape`: C's ZPP (Z_PARAM_STR without a
/// default, file.c:1646 / string.c:5486) leaves escape_str NULL when the arg is
/// omitted — the arginfo default "\" is cosmetic — so the omitted case must
/// deprecate even when the vm filled it. `escape_idx` is the escape slot
/// (4 for str_getcsv, 5 for fputcsv, 5 for fgetcsv counting $length).
fn csv_escape_arg(args: &CallArgs, nargs: usize, escape_idx: usize) -> Option<Zval> {
    if nargs < escape_idx {
        None
    } else {
        arg2(args, escape_idx - 1)
    }
}

/// file.c:1594 php_bc_fgetcsv_empty_line: a blank line gives [null].
pub(crate) fn php_bc_fgetcsv_empty_line() -> Zval {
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
///
/// The C code walks a NUL-terminated buffer and treats the terminator as one
/// more character, so a trailing escape can swallow it (gh12151). A sentinel
/// byte after the line end reproduces those reads.
pub(crate) fn php_fgetcsv(
    vm: &mut Vm,
    stream: &mut Option<&mut crate::resource::Stream>,
    delimiter: u8,
    enclosure: u8,
    escape: i32,
    mut buf: Vec<u8>,
) -> Option<ZArray> {
    let _ = vm;
    let mut eol_len = buf.len() - lookup_trailing_eol(&buf);
    let mut limit = buf.len() - eol_len;
    buf.push(0);
    let mut values = ZArray::new();
    let mut first_field = true;
    let mut bptr = 0usize;

    loop {
        // inc_len is the width of the character at bptr: 0 at the line end.
        // It is only refreshed at the bottom of the loops, so the first pass
        // of the enclosure loop still sees the enclosure's own width.
        let mut inc_len = (bptr < limit) as usize;
        if inc_len == 1 {
            let mut t = bptr;
            while buf[t] != delimiter && is_space(buf[t]) {
                t += 1;
            }
            if buf[t] == enclosure && t < limit {
                bptr = t;
            }
        }
        if first_field && bptr == limit {
            // a blank line returns false -> php_bc_fgetcsv_empty_line
            return None;
        }
        first_field = false;

        let mut field: Vec<u8> = Vec::new();
        if inc_len != 0 && buf[bptr] == enclosure {
            // 2A. enclosure-delimited field
            let mut state = 0u8; // 0 normal, 1 escaped, 2 maybe-enclosure
            bptr += 1;
            let mut hunk = bptr;
            loop {
                let mut done = false;
                if inc_len == 0 {
                    if state == 2 {
                        // the byte before the end was the closing enclosure
                        field.extend_from_slice(&buf[hunk..bptr - 1]);
                        hunk = bptr;
                        done = true;
                    } else {
                        if state == 1 {
                            field.extend_from_slice(&buf[hunk..bptr]);
                            hunk = bptr;
                        }
                        if hunk != limit {
                            field.extend_from_slice(&buf[hunk..bptr]);
                            hunk = bptr;
                        }
                        // add the embedded line end to the field
                        field.extend_from_slice(&buf[limit..limit + eol_len]);
                        let line = match stream {
                            None => None,
                            Some(s) => s.get_line(usize::MAX, vm),
                        };
                        match line {
                            None => {
                                // unterminated enclosure: step back over the
                                // NUL the C string would have copied
                                if bptr > limit {
                                    if hunk == bptr {
                                        hunk -= 1;
                                    }
                                    bptr -= 1;
                                }
                                done = true;
                            }
                            Some(l) => {
                                buf = l;
                                eol_len = buf.len() - lookup_trailing_eol(&buf);
                                limit = buf.len() - eol_len;
                                buf.push(0);
                                bptr = 0;
                                hunk = 0;
                                state = 0;
                            }
                        }
                    }
                } else {
                    match state {
                        1 => {
                            bptr += 1;
                            state = 0;
                        }
                        2 => {
                            if buf[bptr] != enclosure {
                                // real enclosure: field done
                                field.extend_from_slice(&buf[hunk..bptr - 1]);
                                hunk = bptr;
                                done = true;
                            } else {
                                // "" inside enclosure: emit one enclosure char
                                field.extend_from_slice(&buf[hunk..bptr]);
                                bptr += 1;
                                hunk = bptr;
                                state = 0;
                            }
                        }
                        _ => {
                            if buf[bptr] == enclosure {
                                state = 2;
                            } else if escape != NO_ESCAPE && buf[bptr] as i32 == escape {
                                state = 1;
                            }
                            bptr += 1;
                        }
                    }
                }
                if done {
                    break;
                }
                inc_len = (bptr < limit) as usize;
            }
            // quit_loop_2: look for the delimiter after the field
            loop {
                if inc_len == 0 || buf[bptr] == delimiter {
                    break;
                }
                bptr += inc_len;
                inc_len = (bptr < limit) as usize;
            }
            field.extend_from_slice(&buf[hunk..bptr]);
            bptr += inc_len;
        } else {
            // 2B. non-enclosure field: up to the delimiter
            let hunk = bptr;
            loop {
                if inc_len == 0 || buf[bptr] == delimiter {
                    break;
                }
                bptr += inc_len;
                inc_len = (bptr < limit) as usize;
            }
            field.extend_from_slice(&buf[hunk..bptr]);
            // file.c:2081 comp_end: strip a trailing EOL run off the field
            let trimmed = lookup_trailing_eol(&field);
            field.truncate(trimmed);
            if buf[bptr] == delimiter {
                bptr += 1;
            }
        }
        values.push(Zval::Str(ZStr::new(std::mem::take(&mut field))));
        // file.c:2093: the loop runs again only when the last field ended at
        // a delimiter (so `a,b,` yields a trailing empty field)
        if inc_len == 0 {
            break;
        }
    }
    Some(values)
}

fn is_space(c: u8) -> bool {
    matches!(c, b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r')
}

// ---- fputcsv -------------------------------------------------------------------------------

fn fputcsv(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let v = arg(args, 0);
    // num_args snapshotted before default fill (ZEND_NUM_ARGS semantics)
    let nargs = vm.frames.last().map(|f| f.num_args as usize).unwrap_or(0);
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
    let escape = match handle_escape(vm, csv_escape_arg(args, nargs, 5), 5) {
        ESCAPE_ERROR => return Zval::Bool(false),
        e => e,
    };
    // file.c:1739 `if (eol_str)` — null falls back to the "\n" default
    let eol = match arg2(args, 5) {
        Some(Zval::Str(s)) => s.to_vec(),
        Some(_) | None => b"\n".to_vec(),
    };

    // file.c:1627 php_fputcsv
    let line = build_csv_line(vm, &fields, delimiter, enclosure, escape, &eol);
    match s.write(&line, vm) {
        Some(n) => Zval::Long(n as i64),
        None => Zval::Bool(false),
    }
}

/// file.c:1627 `php_fputcsv`: the line a field list turns into.
pub(crate) fn build_csv_line(
    vm: &mut Vm,
    fields: &ZArray,
    delimiter: u8,
    enclosure: u8,
    escape: i32,
    eol: &[u8],
) -> Vec<u8> {
    let count = fields.len();
    let mut line: Vec<u8> = Vec::new();
    for (i, (_, fv)) in fields.iter().enumerate() {
        // php_fputcsv converts each field with zval_try_get_string, so an
        // array field raises "Array to string conversion"
        let f = match vm.to_zstr(&fv.deref()) {
            Some(s) => s.to_vec(),
            None => return line,
        };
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
    line.extend_from_slice(eol);
    line
}

// ---- str_getcsv ----------------------------------------------------------------------------

fn str_getcsv(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let string = vm.zval_to_bytes_silent(&arg(args, 0));
    // C's ZPP has no default for escape (basic_functions Z_PARAM_STR), so the
    // omitted case deprecates even though the arginfo default is filled
    let nargs = vm.frames.last().map(|f| f.num_args as usize).unwrap_or(0);
    let Ok(d) = char_arg(vm, arg2(args, 1), 2) else {
        return Zval::Bool(false);
    };
    let delimiter = d.unwrap_or(b',');
    let Ok(e) = char_arg(vm, arg2(args, 2), 3) else {
        return Zval::Bool(false);
    };
    let enclosure = e.unwrap_or(b'"');
    let escape = match handle_escape(vm, csv_escape_arg(args, nargs, 4), 4) {
        ESCAPE_ERROR => return Zval::Bool(false),
        e => e,
    };
    match php_fgetcsv(vm, &mut None, delimiter, enclosure, escape, string) {
        None => php_bc_fgetcsv_empty_line(),
        Some(a) => Zval::arr(a),
    }
}

pub static FUNCS: &[crate::builtins::signatures::Function] = &[
    php_function!("standard", fgetcsv(
        php_param!(stream: none),
        php_param!(length: (null|int) = php_default!(null)),
        php_param!(separator: string = ("','", crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b","))))),
        php_param!(enclosure: string = ("'\"'", crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"\x22"))))),
        php_param!(escape: string = ("'\\\\'", crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"\x5c")))))
    ) -> (false|array)),
    php_function!("standard", fputcsv(
        php_param!(stream: none),
        php_param!(fields: array),
        php_param!(separator: string = ("','", crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b","))))),
        php_param!(enclosure: string = ("'\"'", crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"\x22"))))),
        php_param!(escape: string = ("'\\\\'", crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"\x5c"))))),
        php_param!(eol: string = ("\"\\n\"", crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"\x0a")))))
    ) -> (false|int)),
    php_function!("standard", str_getcsv(
        php_param!(string: string),
        php_param!(separator: string = ("','", crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b","))))),
        php_param!(enclosure: string = ("'\"'", crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"\x22"))))),
        php_param!(escape: string = ("'\\\\'", crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"\x5c")))))
    ) -> array),
];

// silence unused warnings for Key/Rc used by future extensions
#[allow(dead_code)]
fn _unused(k: Key, r: Rc<ZStr>) {
    let _ = (k, r);
}
