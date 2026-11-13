//! Formatting and diagnostics for the magic rule evaluator.

use std::ffi::{CStr, c_char, c_int};

use super::{magic_set, state};

macro_rules! render {
    ($format:expr $(, $arg:expr)* $(,)?) => {{
        let format = $format;
        // All arguments at these call sites are plain values or pointers.
        let len = libc::snprintf(std::ptr::null_mut(), 0, format $(, $arg)*);
        let mut bytes = Vec::new();
        if len >= 0 && bytes.try_reserve_exact(len as usize + 1).is_ok() {
            bytes.resize(len as usize + 1, 0u8);
            let written = libc::snprintf(bytes.as_mut_ptr().cast(), bytes.len(), format $(, $arg)*);
            bytes.truncate(if written < 0 { 0 } else { (written as usize).min(len as usize) });
        }
        bytes
    }};
}

macro_rules! file_printf {
    ($ms:expr, $format:expr $(, $arg:expr)* $(,)?) => {{
        let ms = $ms;
        if $crate::builtins::fileinfo::state::has_error(ms) {
            0
        } else {
            let mut bytes = [0u8; 1025];
            let len = libc::snprintf(bytes.as_mut_ptr().cast(), bytes.len(), $format $(, $arg)*);
            $crate::builtins::fileinfo::output::append_formatted(ms, &bytes, len)
        }
    }};
}

macro_rules! file_error {
    ($ms:expr, $errno:expr, $format:expr $(, $arg:expr)* $(,)?) => {{
        let errno = $errno;
        let bytes = $crate::builtins::fileinfo::output::render!($format $(, $arg)*);
        $crate::builtins::fileinfo::output::error($ms, errno, 0, &bytes)
    }};
}

macro_rules! file_magerror {
    ($ms:expr, $format:expr $(, $arg:expr)* $(,)?) => {{
        let ms = $ms;
        let bytes = $crate::builtins::fileinfo::output::render!($format $(, $arg)*);
        $crate::builtins::fileinfo::output::error(ms, 0, (*ms).line, &bytes)
    }};
}

macro_rules! file_magwarn {
    ($format:expr $(, $arg:expr)* $(,)?) => {{
        let bytes = $crate::builtins::fileinfo::output::render!($format $(, $arg)*);
        $crate::builtins::fileinfo::capture_diagnostic(2, &bytes)
    }};
}

pub(super) use {file_error, file_magerror, file_magwarn, file_printf, render};

pub(super) unsafe fn append_formatted(ms: *mut magic_set, bytes: &[u8], len: c_int) -> c_int {
    let len = len.max(0) as usize;
    let previous = unsafe { state::printed_len(ms) };
    if len > 1024 || previous + len > 1024 * 1024 {
        unsafe { state::clear_output(ms) };
        let message = format!("Output buffer space exceeded {len}+{previous}");
        unsafe { error(ms, 0, 0, message.as_bytes()) };
        return -1;
    }
    if !unsafe { state::append_output(ms, &bytes[..len]) } {
        return -1;
    }
    0
}

pub(super) unsafe fn error(ms: *mut magic_set, errno: c_int, line: usize, bytes: &[u8]) {
    if unsafe { state::has_error(ms) } {
        return;
    }
    if line != 0 {
        unsafe {
            state::clear_output(ms);
            state::append_output(ms, format!("line {line}:").as_bytes());
        }
    }
    let existing = unsafe { state::output(ms) };
    if !existing.is_null() && unsafe { *existing != 0 } {
        unsafe { state::append_output(ms, b" ") };
    }
    let previous = unsafe { state::printed_len(ms) };
    if bytes.len() <= 1024 && previous + bytes.len() <= 1024 * 1024 {
        unsafe { state::append_output(ms, bytes) };
        if errno > 0 {
            let text = unsafe { CStr::from_ptr(libc::strerror(errno)) };
            unsafe {
                state::append_output(ms, b" (");
                state::append_output(ms, text.to_bytes());
                state::append_output(ms, b")");
            }
        }
    } else {
        unsafe {
            state::clear_output(ms);
            state::append_output(
                ms,
                format!("Output buffer space exceeded {}+{previous}", bytes.len()).as_bytes(),
            );
        }
    }
    unsafe { state::set_error(ms, errno) };
}

fn current_errno() -> c_int {
    std::io::Error::last_os_error().raw_os_error().unwrap_or(0)
}

pub(super) unsafe fn file_oomem(ms: *mut magic_set, len: usize) {
    let errno = current_errno();
    unsafe {
        error(
            ms,
            errno,
            0,
            format!("cannot allocate {len} bytes").as_bytes(),
        )
    };
}

pub(super) unsafe fn file_badread(ms: *mut magic_set) {
    unsafe { error(ms, current_errno(), 0, b"error reading") };
}

pub(super) unsafe fn file_separator(ms: *mut magic_set) -> c_int {
    if unsafe { state::has_error(ms) } {
        return 0;
    }
    unsafe { append_formatted(ms, b"\n- ", 3) }
}

pub(super) enum RuleArgument {
    Text(*const c_char),
    Word(u32),
    Quad(u64),
    Float(f64),
}

// The database may contain arbitrary bytes. Validate the conversion and its
// argument type before calling snprintf, including for compiled magic files.
fn check_rule_format(format: &[u8], argument: &RuleArgument) -> Result<(), String> {
    let mut i = 0;
    let mut used = false;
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
        while format.get(i).is_some_and(|byte| b"#0.'+- ".contains(byte)) {
            i += 1;
        }
        if format.get(i) == Some(&b'*') {
            return Err("* not allowed in format".to_owned());
        }
        for field in ["width", "precision"] {
            let mut number = 0u32;
            while let Some(digit @ b'0'..=b'9') = format.get(i) {
                number = number
                    .saturating_mul(10)
                    .saturating_add(u32::from(digit - b'0'));
                i += 1;
            }
            if number >= 1024 {
                return Err(format!("field {field} too large: {number}"));
            }
            if field == "width" && format.get(i) == Some(&b'.') {
                i += 1;
            } else {
                break;
            }
        }
        let length_start = i;
        while format.get(i).is_some_and(|byte| b"hljztL".contains(byte)) {
            i += 1;
        }
        let length = &format[length_start..i];
        let conversion = format.get(i).copied().unwrap_or(0);
        if !conversion.is_ascii_alphabetic() {
            return Err(format!("bad format char: {}", char::from(conversion)));
        }
        let valid = match argument {
            RuleArgument::Text(_) => length.is_empty() && conversion == b's',
            RuleArgument::Word(_) => {
                matches!(length, b"" | b"h" | b"hh")
                    && b"diuoxXc".contains(&conversion)
                    && (conversion != b'c' || length.is_empty())
            }
            RuleArgument::Quad(_) => length == b"ll" && b"diuoxX".contains(&conversion),
            RuleArgument::Float(_) => {
                matches!(length, b"" | b"l") && b"eEfFgGaA".contains(&conversion)
            }
        };
        if used || !valid {
            return Err("invalid conversion for rule operand".to_owned());
        }
        used = true;
        i += 1;
    }
    Ok(())
}

pub(super) unsafe fn print_rule(
    ms: *mut magic_set,
    format: *const c_char,
    argument: RuleArgument,
) -> c_int {
    if unsafe { state::has_error(ms) } {
        return 0;
    }
    let format_bytes = unsafe { CStr::from_ptr(format) }.to_bytes();
    if let Err(reason) = check_rule_format(format_bytes, &argument) {
        let message = format!(
            "Bad magic format \x60{}' ({reason})",
            String::from_utf8_lossy(format_bytes)
        );
        unsafe {
            state::clear_output(ms);
            error(ms, 0, 0, message.as_bytes());
        }
        return -1;
    }
    unsafe {
        match argument {
            RuleArgument::Text(value) => file_printf!(ms, format, value),
            RuleArgument::Word(value) => file_printf!(ms, format, value),
            RuleArgument::Quad(value) => file_printf!(ms, format, value),
            RuleArgument::Float(value) => file_printf!(ms, format, value),
        }
    }
}
