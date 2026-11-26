/*
 * Copyright (c) Ian F. Darwin 1986-1995.
 * Software written by Ian F. Darwin and others;
 * maintained 1995-present by Christos Zoulas and others.
 *
 * Redistribution and use in source and binary forms, with or without
 * modification, are permitted provided that the following conditions
 * are met:
 * 1. Redistributions of source code must retain the above copyright
 *    notice immediately at the beginning of the file, without modification,
 *    this list of conditions, and the following disclaimer.
 * 2. Redistributions in binary form must reproduce the above copyright
 *    notice, this list of conditions and the following disclaimer in the
 *    documentation and/or other materials provided with the distribution.
 *
 * THIS SOFTWARE IS PROVIDED BY THE AUTHOR AND CONTRIBUTORS ``AS IS'' AND
 * ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE
 * IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE
 * ARE DISCLAIMED. IN NO EVENT SHALL THE AUTHOR OR CONTRIBUTORS BE LIABLE FOR
 * ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL
 * DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS
 * OR SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION)
 * HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT
 * LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY
 * OUT OF THE USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF
 * SUCH DAMAGE.
 */

//! Formatting for libmagic's rule operands.

use super::output::{RuleArgument, file_magerror, file_oomem, file_printf, print_rule};
use std::ffi::{c_char, c_int};
use std::io::Write;

use super::magic_set;

pub(super) use super::format_bytes::file_printable;
use super::format_bytes::{
    LOCAL, WINDOWS, c_text, file_fmtdate, file_fmtdatetime, file_fmtnum, file_fmttime,
    file_fmtvarint, file_print_guid, terminated, trim_space,
};

// libmagic uses %[-0-9.]*s to select a string operand for numeric rules.
fn string_format(format: &[u8]) -> bool {
    format.split(|&byte| byte == b'%').skip(1).any(|part| {
        part.iter()
            .copied()
            .find(|byte| !byte.is_ascii_digit() && !matches!(byte, b'-' | b'.'))
            == Some(b's')
    })
}

fn before_nul(bytes: &[u8]) -> &[u8] {
    bytes.split(|&byte| byte == 0).next().unwrap_or_default()
}

fn expand(mut input: &[u8], executable: bool, output: &mut [u8]) -> Option<()> {
    let mut output = output.split_last_mut()?.1;
    while let Some(start) = input.windows(2).position(|pair| pair == b"${") {
        let (literal, rest) = input.split_at(start);
        output.write_all(literal).ok()?;
        let rest = rest[2..].strip_prefix(b"x?")?;
        let colon = rest.iter().position(|&byte| byte == b':')?;
        let after_colon = &rest[colon + 1..];
        let close = after_colon.iter().position(|&byte| byte == b'}')?;
        let replacement = if executable {
            &rest[..colon]
        } else {
            &after_colon[..close]
        };
        output.write_all(replacement).ok()?;
        input = &after_colon[close + 1..];
    }
    // Reserve one byte for the terminator, including when output is full.
    output.write_all(input).ok()
}

pub(super) fn print_separator(ms: &mut magic_set, first_line: c_int) -> c_int {
    if first_line != 0 {
        0
    } else {
        unsafe { super::output::file_separator(ms) }
    }
}

pub(super) fn annotation(
    ms: &mut magic_set,
    rule: &super::evaluator::Rule,
    flags: c_int,
    first_line: c_int,
) -> c_int {
    use super::detectors::{APPLE, EXTENSION, MIME_TYPE};

    let mut formatted = [0u8; 128];
    let text = if flags & APPLE != 0 && rule.apple[0] != 0 {
        before_nul(&rule.apple)
    } else if flags & EXTENSION != 0 && rule.extension[0] != 0 {
        before_nul(&rule.extension)
    } else if flags & MIME_TYPE != 0 && rule.mime[0] != 0 {
        let mime = before_nul(&rule.mime);
        let executable = ms.mode & 0o111 != 0;
        if expand(mime, executable, &mut formatted).is_none() {
            mime
        } else {
            before_nul(&formatted)
        }
    } else {
        return 0;
    };
    // Copy the selected bytes into a terminated string for the shared writer.
    let mut text_buffer = [0u8; 129];
    text_buffer[..text.len()].copy_from_slice(text);
    if print_separator(ms, first_line) == -1
        || unsafe {
            file_printf!(
                &mut *ms,
                c"%s".as_ptr(),
                text_buffer.as_ptr().cast::<c_char>()
            )
        } == -1
    {
        -1
    } else {
        1
    }
}

use super::evaluator::Rule;

fn write_escaped(mut output: impl Write, bytes: &[u8]) -> std::io::Result<()> {
    for &byte in bytes {
        match byte {
            b' '..=b'~' => output.write_all(&[byte])?,
            7 => output.write_all(b"\\a")?,
            8 => output.write_all(b"\\b")?,
            12 => output.write_all(b"\\f")?,
            b'\n' => output.write_all(b"\\n")?,
            b'\r' => output.write_all(b"\\r")?,
            b'\t' => output.write_all(b"\\t")?,
            11 => output.write_all(b"\\v")?,
            _ => write!(output, "\\{byte:03o}")?,
        }
    }
    Ok(())
}

fn dump_rule(mut output: impl Write, rule: &Rule) -> std::io::Result<()> {
    const OPS: &[u8; 8] = b"&|^+-*/%";
    let description = before_nul(&rule.description);
    output.write_all(if description.is_empty() {
        before_nul(&rule.description[1..])
    } else {
        b"*unknown*"
    })?;
    write!(
        output,
        ", {}: {} {}",
        rule.line,
        &">>>>>>>>"[..usize::from(rule.level() & 7) + 1],
        rule.offset
    )?;
    if rule.flags & 1 != 0 {
        let name = super::database::rule_type_name(rule.indirect_kind).unwrap_or("*bad in_type*");
        let inverse = if rule.indirect_op & 0x40 != 0 {
            "~"
        } else {
            ""
        };
        let op = char::from(OPS[usize::from(rule.indirect_op & 7)]);
        write!(output, "({name},{inverse}{op}{}),", rule.indirect_offset)?;
    }
    let name = super::database::rule_type_name(rule.kind).unwrap_or("*bad type");
    let unsigned = if rule.flags & 8 != 0 { "u" } else { "" };
    write!(output, " {unsigned}{name}")?;
    if rule.mask_op & 0x40 != 0 {
        output.write_all(b"~")?;
    }
    if matches!(rule.kind, 5 | 13 | 17..=20 | 41 | 45 | 46 | 59) {
        let range = u32::from_ne_bytes(rule.operands[..4].try_into().unwrap());
        let flags = u32::from_ne_bytes(rule.operands[4..8].try_into().unwrap());
        if flags != 0 {
            output.write_all(b"/")?;
            for (bit, &modifier) in b"WwcCstbBHhLlJ".iter().enumerate() {
                if flags & (1 << bit) != 0 {
                    output.write_all(&[modifier])?;
                }
            }
        }
        if range != 0 {
            write!(output, "/{range}")?;
        }
    } else {
        let op = OPS[usize::from(rule.mask_op & 7)];
        output.write_all(&[op])?;
        let mask = u64::from_ne_bytes(rule.operands[..8].try_into().unwrap());
        if mask != 0 {
            write!(output, "{mask:08x}")?;
        }
    }
    output.write_all(&[b',', rule.relation])?;
    if rule.relation != b'x' {
        dump_operand(&mut output, rule)?;
    }
    output.write_all(b",\"")?;
    output.write_all(description)?;
    output.write_all(b"\"]\n")
}

fn dump_operand(mut output: impl Write, rule: &Rule) -> std::io::Result<()> {
    let value = &rule.operands[8..];
    let word = u32::from_ne_bytes(value[..4].try_into().unwrap());
    let quad = u64::from_ne_bytes(value[..8].try_into().unwrap());
    let short = u16::from_ne_bytes(value[..2].try_into().unwrap());
    let mut text = [0; 256];
    let comma = match rule.kind {
        1 | 2 | 4 | 7 | 8 | 10 | 11 | 23 | 41 => return write!(output, "{}", word as i32),
        24..=26 | 50 => return write!(output, "{}", quad as i64),
        5 | 13 | 17..=20 => {
            return write_escaped(
                output,
                &value[..usize::from(rule.value_len).min(value.len())],
            );
        }
        6 | 9 | 12 | 14..=16 | 21 | 22 | 27..=32 | 42..=44 => {
            let (time, flags) = match rule.kind {
                6 | 9 | 12 | 21 => (u64::from(word), 0),
                14..=16 | 22 => (u64::from(word), LOCAL),
                27..=29 => (quad, 0),
                30..=32 => (quad, LOCAL),
                _ => (quad, WINDOWS),
            };
            file_fmtdatetime(&mut text, time, flags);
            true
        }
        33..=38 => {
            let float = if rule.kind <= 35 {
                f64::from(f32::from_bits(word))
            } else {
                f64::from_bits(quad)
            };
            super::format_native::float(&mut text, float, true);
            false
        }
        51 | 52 => {
            file_fmtvarint(&mut text, value.try_into().unwrap(), c_int::from(rule.kind));
            false
        }
        53..=55 => {
            file_fmtdate(&mut text, short);
            true
        }
        56..=58 => {
            file_fmttime(&mut text, short);
            true
        }
        59 => {
            let number = terminated::<129>(before_nul(value));
            file_fmtnum(&mut text, c_text(&number), 8);
            false
        }
        3 => return Ok(()),
        45 | 46 | 48 => {
            output.write_all(b"'")?;
            output.write_all(before_nul(value))?;
            return output.write_all(b"'");
        }
        49 => {
            file_print_guid(&mut text, value[..16].try_into().unwrap());
            false
        }
        kind => return write!(output, "*bad type {kind}*"),
    };
    output.write_all(c_text(&text).to_bytes())?;
    if comma {
        output.write_all(b",")?;
    }
    Ok(())
}

pub(super) fn debug_rule(ms: &mut magic_set, rule: &Rule, offset: u32) {
    let value = &ms.value;
    let mut stderr = std::io::stderr().lock();
    let _ = write!(stderr, "mget/{} @{}: ", value.len(), offset as i32);
    let _ = write_escaped(&mut stderr, value);
    let _ = stderr.write_all(b"\n\n");
    let _ = dump_rule(&mut stderr, rule);
}

/// The magic state and rule must remain valid during formatting.
pub(super) fn description(ms: &mut magic_set, rule: &Rule, current_input: &[u8]) -> c_int {
    let entry = rule;
    let original = terminated::<65>(before_nul(&entry.description));
    if matches!(entry.kind, 3 | 47) {
        return unsafe {
            file_printf!(&mut *ms, c"%s".as_ptr(), original.as_ptr().cast::<c_char>())
        };
    }
    if matches!(entry.kind, 41 | 45 | 46) {
        return 0;
    }

    let mut expanded = [0; 65];
    let executable = ms.mode & 0o111 != 0;
    let format = if expand(before_nul(&original), executable, &mut expanded).is_some() {
        c_text(&expanded)
    } else {
        c_text(&original)
    };
    let flags = ms.flags;
    let search = &ms.search;
    let bytes = &mut ms.value;
    let modifiers = u32::from_ne_bytes(entry.operands[4..8].try_into().unwrap());
    let operand = &entry.operands[8..];
    let mut text = [0u8; 512];

    let integer_width = match entry.kind {
        1 => 1,
        2 | 7 | 10 => 2,
        4 | 8 | 11 | 23 => 4,
        24..=26 | 50 => 8,
        _ => 0,
    };
    if integer_width != 0 {
        let unsigned = entry.flags & 0x08 != 0;
        let integer = match integer_width {
            1 if unsigned => i64::from(bytes[0]),
            1 => i64::from(bytes[0] as i8),
            2 if unsigned => i64::from(u16::from_ne_bytes(bytes[..2].try_into().unwrap())),
            2 => i64::from(i16::from_ne_bytes(bytes[..2].try_into().unwrap())),
            4 if unsigned => i64::from(u32::from_ne_bytes(bytes[..4].try_into().unwrap())),
            4 => i64::from(i32::from_ne_bytes(bytes[..4].try_into().unwrap())),
            _ => i64::from_ne_bytes(bytes[..8].try_into().unwrap()),
        };
        return match string_format(format.to_bytes()) {
            true => {
                let mut buffer = [0u8; 21];
                let mut writer = buffer.as_mut_slice();
                if unsigned {
                    let _ = write!(writer, "{}", integer as u64);
                } else {
                    let _ = write!(writer, "{integer}");
                }
                print_rule(ms, format, RuleArgument::Text(c_text(&buffer)))
            }
            _ if integer_width == 8 => print_rule(ms, format, RuleArgument::Quad(integer as u64)),
            _ => print_rule(ms, format, RuleArgument::Word(integer as u32)),
        };
    }

    match entry.kind {
        5 | 13 | 18 | 19 | 48 => {
            let string = if entry.kind != 48 && matches!(entry.relation, b'=' | b'!') {
                operand
            } else if entry.kind == 48 {
                bytes.as_slice()
            } else {
                let mut end = before_nul(bytes).len();
                if operand[0] == 0
                    && let Some(line) = bytes[..end]
                        .iter()
                        .position(|byte| matches!(byte, b'\r' | b'\n'))
                {
                    bytes[line] = 0;
                    end = line;
                }
                if modifiers & (1 << 13) != 0 {
                    let (first, last) = trim_space(&bytes[..end]);
                    if last < end {
                        bytes[last] = 0;
                    }
                    &bytes[first..last]
                } else {
                    &bytes[..end]
                }
            };
            file_printable(flags, &mut text, string);
        }
        6 | 9 | 12 | 21 | 14..=16 | 22 | 27..=32 | 42..=44 => {
            let (timestamp, flags) = match entry.kind {
                6 | 9 | 12 | 21 => (
                    u64::from(u32::from_ne_bytes(bytes[..4].try_into().unwrap())),
                    0,
                ),
                14..=16 | 22 => (
                    u64::from(u32::from_ne_bytes(bytes[..4].try_into().unwrap())),
                    LOCAL,
                ),
                27..=29 => (u64::from_ne_bytes(bytes[..8].try_into().unwrap()), 0),
                30..=32 => (u64::from_ne_bytes(bytes[..8].try_into().unwrap()), LOCAL),
                _ => (u64::from_ne_bytes(bytes[..8].try_into().unwrap()), WINDOWS),
            };
            file_fmtdatetime(&mut text[..26], timestamp, flags);
        }
        33..=38 => {
            let number = if entry.kind <= 35 {
                f64::from(f32::from_ne_bytes(bytes[..4].try_into().unwrap()))
            } else {
                f64::from_ne_bytes(bytes[..8].try_into().unwrap())
            };
            return match string_format(format.to_bytes()) {
                true => {
                    super::format_native::float(&mut text[..128], number, false);
                    print_rule(ms, format, RuleArgument::Text(c_text(&text)))
                }
                false => print_rule(ms, format, RuleArgument::Float(number)),
            };
        }
        17 | 20 => {
            let search = &*search;
            let Some(matched) = search.matched(current_input) else {
                let size = search.match_len;
                unsafe { file_oomem(ms, size) };
                return -1;
            };
            let data = before_nul(matched);
            let data = if modifiers & (1 << 13) != 0 {
                let (first, last) = trim_space(data);
                &data[first..last]
            } else {
                data
            };
            file_printable(flags, &mut text, data);
        }
        49 => {
            file_print_guid(&mut text[..128], bytes[..16].try_into().unwrap());
        }
        53..=55 => {
            let date = u16::from_ne_bytes(bytes[..2].try_into().unwrap());
            file_fmtdate(&mut text[..26], date);
        }
        56..=58 => {
            let time = u16::from_ne_bytes(bytes[..2].try_into().unwrap());
            file_fmttime(&mut text[..26], time);
        }
        59 => {
            let number = terminated::<129>(before_nul(operand));
            file_fmtnum(&mut text[..128], c_text(&number), 8);
        }
        _ => {
            unsafe {
                file_magerror!(
                    &mut *ms,
                    c"invalid m->type (%d) in mprint()".as_ptr(),
                    c_int::from(entry.kind),
                )
            };
            return -1;
        }
    }
    let result = print_rule(ms, format, RuleArgument::Text(c_text(&text)));
    if result != -1
        && entry.kind == 13
        && !matches!(entry.relation, b'=' | b'!')
        && unsafe { super::database::checked_pstring_width(ms, modifiers) } == 0
    {
        return -1;
    }
    result
}

#[cfg(test)]
mod printable_tests {
    use super::*;

    #[test]
    fn bounded_escaping_reserves_terminator_and_preserves_unused_bytes() {
        let mut short = [b'#'; 4];
        file_printable(0, &mut short, b"\x01");
        assert_eq!(short, [0, b'#', b'#', b'#']);
        let mut exact = [b'#'; 6];
        file_printable(0, &mut exact, b"\x01\0ignored");
        assert_eq!(exact, *b"\\001\0#");
        let mut raw = [b'#'; 3];
        file_printable(0x100, &mut raw, b"\x01\0ignored");
        assert_eq!(raw, [1, 0, b'#']);
        file_printable(0, &mut [], b"abc");
        let mut single = [b'#'];
        file_printable(0, &mut single, b"abc");
        assert_eq!(single, [0]);
    }
}
