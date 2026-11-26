//! Bounded operand formatting without Rust raw-pointer computation.
#![forbid(unsafe_code)]

use super::format_native::{self as native, Calendar};
use std::ffi::{CStr, c_int};
use std::io::Write;

pub(super) const LOCAL: c_int = 1;
pub(super) const WINDOWS: c_int = 2;
const LITTLE_ENDIAN_VARINT: c_int = 52;
const RAW: c_int = 0x100;

pub(super) fn write_bytes(buffer: &mut [u8], bytes: &[u8]) {
    if let Some((_, prefix)) = buffer.split_last_mut() {
        let len = prefix.len().min(bytes.len());
        buffer[..len].copy_from_slice(&bytes[..len]);
        buffer[len] = 0;
    }
}

pub(super) fn c_text(bytes: &[u8]) -> &CStr {
    CStr::from_bytes_until_nul(bytes).expect("formatted buffer is NUL terminated")
}

pub(super) fn terminated<const N: usize>(bytes: &[u8]) -> [u8; N] {
    let mut output = [0; N];
    write_bytes(&mut output, bytes);
    output
}

pub(super) fn decode_varint(bytes: &[u8], little: bool) -> u64 {
    let continuation = bytes.iter().take_while(|&&byte| byte & 0x80 != 0).count();
    if little {
        let end = (continuation + 1).min(bytes.len());
        bytes[..end]
            .iter()
            .rev()
            .fold(0, |value, byte| (value | u64::from(byte & 0x7f)) << 7)
    } else {
        let prefix = bytes[..continuation]
            .iter()
            .fold(0, |value, byte| (value | u64::from(byte & 0x7f)) << 7);
        prefix
            | bytes
                .get(continuation)
                .map_or(0, |byte| u64::from(byte & 0x7f))
    }
}

pub(super) fn file_fmtvarint(buffer: &mut [u8], input: &[u8; 128], kind: c_int) {
    let value = decode_varint(input, kind == LITTLE_ENDIAN_VARINT) as i64;
    let mut bytes = [0; 20];
    let mut output = bytes.as_mut_slice();
    let _ = write!(output, "{value}");
    let len = 20 - output.len();
    write_bytes(buffer, &bytes[..len]);
}

pub(super) fn file_fmtdatetime(buffer: &mut [u8], value: u64, flags: c_int) {
    let time = if flags & WINDOWS != 0 {
        super::cdf_time::timestamp_seconds(value as i64)
    } else {
        value as libc::time_t
    };
    if super::cdf_time::valid_timestamp(time)
        && let Some(formatted) = native::asctime(time, flags & LOCAL != 0, flags & LOCAL != 0)
    {
        let text = c_text(&formatted)
            .to_bytes()
            .split(|&byte| byte == b'\n')
            .next()
            .unwrap_or_default();
        write_bytes(buffer, text);
        return;
    }
    write_bytes(buffer, b"*Invalid datetime*");
}

fn format_calendar(buffer: &mut [u8], fields: Calendar, format: &CStr, fallback: &[u8]) {
    if !buffer.is_empty() && !native::strftime(buffer, fields, format) {
        write_bytes(buffer, fallback);
    }
}

pub(super) fn file_fmtdate(buffer: &mut [u8], value: u16) {
    let fields = Calendar {
        day: i32::from(value & 31),
        month: i32::from((value >> 5) & 15) - 1,
        year: i32::from(value >> 9) + 80,
        ..Calendar::default()
    };
    format_calendar(buffer, fields, c"%a, %b %d %Y", b"*Invalid date*");
}

pub(super) fn file_fmttime(buffer: &mut [u8], value: u16) {
    let fields = Calendar {
        second: i32::from(value & 31) * 2,
        minute: i32::from((value >> 5) & 63),
        hour: i32::from(value >> 11),
        ..Calendar::default()
    };
    format_calendar(buffer, fields, c"%T", b"*Invalid time*");
}

pub(super) fn file_printable(flags: c_int, buffer: &mut [u8], input: &[u8]) {
    if buffer.is_empty() {
        return;
    }
    let capacity = buffer.len();
    let raw = flags & RAW != 0;
    let _locale = (!raw).then(super::super::locale::locale_lock);
    let mut written = 0;
    for &byte in input {
        if written == capacity - 1 || byte == 0 {
            break;
        }
        if raw || native::is_print(byte) {
            buffer[written] = byte;
            written += 1;
        } else {
            if capacity - written < 5 {
                break;
            }
            buffer[written..written + 4].copy_from_slice(&[
                b'\\',
                b'0' + (byte >> 6),
                b'0' + ((byte >> 3) & 7),
                b'0' + (byte & 7),
            ]);
            written += 4;
        }
    }
    buffer[written] = 0;
}

pub(super) fn file_print_guid(buffer: &mut [u8], bytes: &[u8; 16]) {
    let first = u32::from_ne_bytes(bytes[..4].try_into().unwrap());
    let second = u16::from_ne_bytes(bytes[4..6].try_into().unwrap());
    let third = u16::from_ne_bytes(bytes[6..8].try_into().unwrap());
    let mut text = [0u8; 36];
    let mut output = text.as_mut_slice();
    let _ = write!(output, "{first:08X}-{second:04X}-{third:04X}-");
    for (index, byte) in bytes[8..].iter().enumerate() {
        if index == 2 {
            let _ = output.write_all(b"-");
        }
        let _ = write!(output, "{byte:02X}");
    }
    write_bytes(buffer, &text);
}

pub(super) fn file_fmtnum(buffer: &mut [u8], input: &CStr, base: c_int) {
    let Some(value) = native::parse_unsigned(input, base) else {
        write_bytes(buffer, b"*Invalid number*");
        return;
    };
    let mut text = [0u8; 20];
    let mut output = text.as_mut_slice();
    let _ = write!(output, "{value}");
    let written = 20 - output.len();
    write_bytes(buffer, &text[..written]);
}

pub(super) fn trim_space(bytes: &[u8]) -> (usize, usize) {
    let _locale = super::super::locale::locale_lock();
    let first = bytes
        .iter()
        .position(|&byte| !native::is_space(byte))
        .unwrap_or(bytes.len());
    let last = bytes
        .iter()
        .rposition(|&byte| !native::is_space(byte))
        .map_or(first, |i| i + 1);
    (first, last)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounded_copy_keeps_embedded_nuls_and_does_not_touch_the_remaining_capacity() {
        write_bytes(&mut [], b"abc");
        let mut one = [b'#'];
        write_bytes(&mut one, b"abc");
        assert_eq!(one, [0]);
        let mut short = [b'#'; 4];
        write_bytes(&mut short, b"abcdef");
        assert_eq!(&short, b"abc\0");
        let mut output = [b'#'; 6];
        write_bytes(&mut output, b"a\0b");
        assert_eq!(&output, b"a\0b\0##");
        assert_eq!(c_text(&output), c"a");
    }

    #[test]
    fn printer_varints_keep_terminal_shift_truncation_and_signed_rendering() {
        assert_eq!(decode_varint(&[], false), 0);
        assert_eq!(decode_varint(&[0x81, 2], false), 130);
        assert_eq!(decode_varint(&[0x81, 2], true), 32896);
        assert_eq!(decode_varint(&[0x81], false), 128);
        assert_eq!(decode_varint(&[0xff; 128], false), u64::MAX & !0x7f);
        assert_eq!(decode_varint(&[0xff; 128], true), u64::MAX & !0x7f);
        let mut output = [0; 32];
        file_fmtvarint(&mut output, &[0xff; 128], 51);
        assert_eq!(c_text(&output), c"-128");
    }

    #[test]
    fn native_numeric_parse_and_guid_rendering_keep_bounded_text_contracts() {
        for base in [-1, 1, 37, c_int::MAX] {
            assert_eq!(native::parse_unsigned(c"10", base), None);
        }
        assert_eq!(native::parse_unsigned(c"0x10", 0), Some(16));
        assert_eq!(native::parse_unsigned(c"z", 36), Some(35));
        let mut output = [0; 64];
        file_fmtnum(&mut output, c"18446744073709551615", 10);
        assert_eq!(c_text(&output), c"18446744073709551615");
        file_fmtnum(&mut output, c"18", 8);
        assert_eq!(c_text(&output), c"*Invalid number*");
        file_fmtnum(&mut output, c"", 8);
        #[cfg(target_os = "macos")]
        assert_eq!(c_text(&output), c"*Invalid number*");
        #[cfg(target_os = "linux")]
        assert_eq!(c_text(&output), c"0");
        let mut guid = [0u8; 16];
        guid[..4].copy_from_slice(&0x01234567u32.to_ne_bytes());
        guid[4..6].copy_from_slice(&0x89abu16.to_ne_bytes());
        guid[6..8].copy_from_slice(&0xcdefu16.to_ne_bytes());
        guid[8..].copy_from_slice(&[0, 1, 2, 3, 4, 5, 6, 7]);
        file_print_guid(&mut output, &guid);
        assert_eq!(c_text(&output), c"01234567-89AB-CDEF-0001-020304050607");
    }
}
