#![forbid(unsafe_code)]

//! Formatting and diagnostics for the magic rule evaluator.

use std::ffi::{CStr, c_int};

use super::{magic_set, state};

macro_rules! render {
    ($format:expr $(, $arg:expr)* $(,)?) => {{
        $crate::builtins::fileinfo::printf::render($format, &[$($crate::builtins::fileinfo::printf::Argument::from($arg)),*])
    }};
}
macro_rules! file_printf {
    ($ms:expr, $format:expr $(, $arg:expr)* $(,)?) => {{
        let ms = &mut *$ms;
        if $crate::builtins::fileinfo::state::has_error(ms) { 0 } else {
            $crate::builtins::fileinfo::output::formatted(ms, $format, &[$($crate::builtins::fileinfo::printf::Argument::from($arg)),*])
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
        let ms = &mut *$ms;
        let bytes = $crate::builtins::fileinfo::output::render!($format $(, $arg)*);
        $crate::builtins::fileinfo::output::error(ms, 0, ms.line, &bytes)
    }};
}

macro_rules! file_magwarn {
    ($format:expr $(, $arg:expr)* $(,)?) => {{
        let bytes = $crate::builtins::fileinfo::output::render!($format $(, $arg)*);
        $crate::builtins::fileinfo::capture_diagnostic(2, &bytes)
    }};
}

pub(super) use {file_error, file_magerror, file_magwarn, file_printf, render};

pub(super) fn append_formatted(ms: &mut magic_set, bytes: &[u8], len: c_int) -> c_int {
    let len = len.max(0) as usize;
    let previous = { state::printed_len(ms) };
    if len > 1024 || previous + len > 1024 * 1024 {
        {
            state::clear_output(ms)
        };
        let message = format!("Output buffer space exceeded {len}+{previous}");
        {
            error(ms, 0, 0, message.as_bytes())
        };
        return -1;
    }
    if !{ state::append_output(ms, &bytes[..len]) } {
        return -1;
    }
    0
}

pub(super) fn error(ms: &mut magic_set, errno: c_int, line: usize, bytes: &[u8]) {
    if state::has_error(ms) {
        return;
    }
    if line != 0 {
        {
            state::clear_output(ms);
            state::append_output(ms, format!("line {line}:").as_bytes());
        }
    }
    let existing =
        state::output(ms).is_some_and(|bytes| bytes.first().is_some_and(|&byte| byte != 0));
    if existing {
        {
            state::append_output(ms, b" ")
        };
    }
    let previous = { state::printed_len(ms) };
    if bytes.len() <= 1024 && previous + bytes.len() <= 1024 * 1024 {
        {
            state::append_output(ms, bytes)
        };
        if errno > 0 {
            let text = super::format_native::error_text(errno);
            {
                state::append_output(ms, b" (");
                state::append_output(ms, &text);
                state::append_output(ms, b")");
            }
        }
    } else {
        {
            state::clear_output(ms);
            state::append_output(
                ms,
                format!("Output buffer space exceeded {}+{previous}", bytes.len()).as_bytes(),
            );
        }
    }
    {
        state::set_error(ms, errno)
    };
}

fn current_errno() -> c_int {
    std::io::Error::last_os_error().raw_os_error().unwrap_or(0)
}

pub(super) fn file_oomem(ms: &mut magic_set, len: usize) {
    let errno = current_errno();
    {
        error(
            ms,
            errno,
            0,
            format!("cannot allocate {len} bytes").as_bytes(),
        )
    };
}

pub(super) fn file_badread(ms: &mut magic_set) {
    {
        error(ms, current_errno(), 0, b"error reading")
    };
}

pub(super) fn file_separator(ms: &mut magic_set) -> c_int {
    if state::has_error(ms) {
        return 0;
    }
    append_formatted(ms, b"\n- ", 3)
}

pub(super) use super::rule_format::RuleArgument;
use super::rule_format::check_rule_format;

pub(super) fn print_rule(ms: &mut magic_set, format: &CStr, argument: RuleArgument<'_>) -> c_int {
    if state::has_error(ms) {
        return 0;
    }
    let format_bytes = format.to_bytes();
    let signed = match check_rule_format(format_bytes, &argument) {
        Ok(signed) => signed,
        Err(reason) => {
            let message = format!(
                "Bad magic format \x60{}' ({reason})",
                String::from_utf8_lossy(format_bytes)
            );
            {
                state::clear_output(ms);
                error(ms, 0, 0, message.as_bytes());
            }
            return -1;
        }
    };
    let arg = match argument {
        RuleArgument::Text(value) => super::printf::Argument::Text(value),
        RuleArgument::Word(value) if signed => super::printf::Argument::Signed(value as c_int),
        RuleArgument::Word(value) => super::printf::Argument::Unsigned(value),
        RuleArgument::Quad(value) if signed => super::printf::Argument::Signed64(value as i64),
        RuleArgument::Quad(value) => super::printf::Argument::Unsigned64(value),
        RuleArgument::Float(value) => super::printf::Argument::Float(value),
    };
    formatted(ms, format, &[arg])
}

pub(super) fn formatted(
    ms: &mut magic_set,
    format: &CStr,
    args: &[super::printf::Argument<'_>],
) -> c_int {
    if state::has_error(ms) {
        return 0;
    }
    let mut bytes = [0u8; 1025];
    match super::printf::write(&mut bytes, format, args) {
        Ok(len) => append_formatted(ms, &bytes, len),
        Err(reason) => {
            state::clear_output(ms);
            error(
                ms,
                0,
                0,
                format!("Bad magic format `{}' ({reason})", format.to_string_lossy()).as_bytes(),
            );
            -1
        }
    }
}
