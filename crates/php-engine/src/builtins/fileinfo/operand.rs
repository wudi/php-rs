//! Byte-valued rule operands and endian/mask conversions.
#![forbid(unsafe_code)]

use std::ffi::c_int;

pub(super) fn pstring_width(length_flag: u32) -> usize {
    match length_flag {
        0x080 => 1,
        0x100 | 0x200 => 2,
        0x400 | 0x800 => 4,
        _ => 0,
    }
}

fn unpack_pstring(bytes: &mut [u8; 128], length_flag: u32, includes_prefix: bool) -> c_int {
    let len = bytes.len();
    let width = pstring_width(length_flag);
    let length = match &bytes[..width] {
        [byte] => usize::from(*byte),
        [a, b] if length_flag == 0x100 => usize::from(u16::from_be_bytes([*a, *b])),
        [a, b] => usize::from(u16::from_le_bytes([*a, *b])),
        [a, b, c, d] if length_flag == 0x400 => u32::from_be_bytes([*a, *b, *c, *d]) as usize,
        [a, b, c, d] => u32::from_le_bytes([*a, *b, *c, *d]) as usize,
        _ => return 0,
    };
    let length = if includes_prefix {
        length.wrapping_sub(width)
    } else {
        length
    };
    if length == usize::MAX {
        return 0;
    }
    let copied = length.min(len - width);
    bytes.copy_within(width..width + copied, 0);
    bytes[copied] = 0;
    1
}

pub(super) fn copy_string16(input: &[u8], output: &mut [u8; 128], big_endian: bool) {
    let low_byte_index = usize::from(big_endian);
    let high_byte_index = 1 - low_byte_index;
    let capacity = output.len() - 1;
    let mut copied = 0;
    // Magic string16 compares the low byte of each code unit. A nonzero
    // high byte prevents a zero low byte from terminating the string.
    for pair in input.chunks(2).take(capacity) {
        let Some(&low) = pair.get(low_byte_index) else {
            break;
        };
        let high = pair.get(high_byte_index).copied().unwrap_or_default();
        output[copied] = if low == 0 && high != 0 { b' ' } else { low };
        copied += 1;
    }
    output[copied] = 0;
    output[capacity] = 0;
}

fn integer_mask(mut result: u64, mask: u64, op: u8, width_mask: u64) -> Option<u64> {
    if mask != 0 {
        let operand = mask & width_mask;
        result = match op & 7 {
            0 => result & operand,
            1 => result | operand,
            2 => result ^ operand,
            3 => result.wrapping_add(operand),
            4 => result.wrapping_sub(operand),
            5 => result.wrapping_mul(operand),
            6 if operand != 0 => result / operand,
            7 if operand != 0 => result % operand,
            _ => return None,
        };
    }
    if op & 0x40 != 0 {
        result = !result;
    }
    Some(result & width_mask)
}

macro_rules! float_mask {
    ($name:ident, $float:ty) => {
        fn $name(value: $float, mask: u64, op: u8) -> $float {
            if mask == 0 {
                return value;
            }
            let operand = mask as $float;
            match op & 7 {
                3 => value + operand,
                4 => value - operand,
                5 => value * operand,
                6 => value / operand,
                _ => value,
            }
        }
    };
}

float_mask!(mask_float, f32);
float_mask!(mask_double, f64);

pub(super) fn flip_type(kind: u8, flip: c_int) -> u8 {
    if flip == 0 {
        return kind;
    }
    match kind {
        7 => 10,
        10 => 7,
        8 | 9 => kind + 3,
        11 | 12 => kind - 3,
        15 | 25 | 28 | 31 | 34 | 37 | 43 => kind + 1,
        16 | 26 | 29 | 32 | 35 | 38 | 44 => kind - 1,
        _ => kind,
    }
}

#[derive(Clone, Copy)]
enum Endian {
    Native,
    Little,
    Big,
    Middle,
}

fn read_operand(bytes: &[u8; 128], width: usize, endian: Endian) -> u64 {
    let bytes = &bytes[..width];
    match endian {
        Endian::Native if cfg!(target_endian = "little") => {
            read_ordered(bytes.iter().rev().copied())
        }
        Endian::Little => read_ordered(bytes.iter().rev().copied()),
        Endian::Native | Endian::Big => read_ordered(bytes.iter().copied()),
        Endian::Middle => read_ordered([bytes[1], bytes[0], bytes[3], bytes[2]]),
    }
}

fn read_ordered(bytes: impl IntoIterator<Item = u8>) -> u64 {
    bytes
        .into_iter()
        .fold(0, |number, byte| (number << 8) | u64::from(byte))
}

pub(super) fn convert(
    value: &mut [u8; 128],
    kind: u8,
    mask: u64,
    flags: u32,
    op: u8,
    flip: c_int,
) -> c_int {
    let kind = flip_type(kind, flip);
    use Endian::{Big, Little, Middle, Native};
    let (width, endian) = match kind {
        1 => (1, Native),
        // The DOS variants use the host-order operand in PHP's evaluator.
        2 | 53..=58 => (2, Native),
        7 => (2, Big),
        10 => (2, Little),
        4 | 6 | 14 | 33 => (4, Native),
        8 | 9 | 15 | 34 => (4, Big),
        11 | 12 | 16 | 35 => (4, Little),
        21..=23 => (4, Middle),
        24 | 27 | 30 | 36 | 42 | 50 => (8, Native),
        26 | 29 | 32 | 37 | 44 => (8, Big),
        25 | 28 | 31 | 38 | 43 => (8, Little),
        5 | 18 | 19 | 59 => {
            value[127] = 0;
            return 1;
        }
        13 => {
            let length_flag = flags & 0xf80;
            if pstring_width(length_flag) == 0 {
                return -2;
            }
            return unpack_pstring(value, length_flag, flags & 0x1000 != 0);
        }
        3 | 17 | 20 | 45..=49 => return 1,
        _ => return -3,
    };

    let raw = read_operand(value, width, endian);
    let converted = match kind {
        33..=35 => u64::from(mask_float(f32::from_bits(raw as u32), mask, op).to_bits()),
        36..=38 => mask_double(f64::from_bits(raw), mask, op).to_bits(),
        _ => {
            let width_mask = u64::MAX >> (64 - width * 8);
            let Some(result) = integer_mask(raw, mask, op, width_mask) else {
                return -1;
            };
            result
        }
    };
    let native = converted.to_ne_bytes();
    let start = if cfg!(target_endian = "little") {
        0
    } else {
        8 - width
    };
    value[..width].copy_from_slice(&native[start..start + width]);
    1
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn endian_masks_write_only_the_native_operand_width() {
        let mut value = [0xa5; 128];
        value[..4].copy_from_slice(&0x12345678u32.to_be_bytes());
        assert_eq!(convert(&mut value, 8, 0xff, 0, 0, 0), 1);
        assert_eq!(&value[..4], &0x78u32.to_ne_bytes());
        assert!(value[4..].iter().all(|&b| b == 0xa5));
        let before = value;
        assert_eq!(convert(&mut value, 8, 1u64 << 32, 0, 6, 0), -1);
        assert_eq!(value, before);
    }
    #[test]
    fn float_masks_and_flipped_endian_use_byte_snapshots() {
        let mut value = [0; 128];
        value[..4].copy_from_slice(&1.5f32.to_be_bytes());
        assert_eq!(convert(&mut value, 34, 2, 0, 5, 0), 1);
        assert_eq!(&value[..4], &3f32.to_ne_bytes());
        value[..8].copy_from_slice(&0x0102030405060708u64.to_be_bytes());
        assert_eq!(convert(&mut value, 25, 0, 0, 0, 1), 1);
        assert_eq!(&value[..8], &0x0102030405060708u64.to_ne_bytes());
    }
    #[test]
    fn pascal_prefix_errors_and_truncation_preserve_conversion_results() {
        let mut value = [0xcc; 128];
        value[..5].copy_from_slice(b"\0\x03abc");
        assert_eq!(convert(&mut value, 13, 0, 0x100, 0, 0), 1);
        assert_eq!(&value[..4], b"abc\0");
        let before = value;
        assert_eq!(convert(&mut value, 13, 0, 0, 0, 0), -2);
        assert_eq!(value, before);
    }
}
