//! Compiled magic database decoding and rule value conversion.

use std::ffi::c_int;

const RECORD_SIZE: usize = 432;
const VERSION: u32 = 19;
const MAGIC: u32 = 0xf11e_041c;

/// # Safety
/// The input must point to at least `len` readable bytes. The output pointers
/// must point to one writable version word and two writable rule counts.
/// The embedded database may have padding after its final record.
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn php_rs_magic_database_header(
    data: *const u8,
    len: usize,
    version: *mut u32,
    counts: *mut [u32; 2],
    embedded: c_int,
) -> c_int {
    if len < 16 || data.is_null() {
        return -1;
    }
    let header = unsafe { &*data.cast::<[u8; 16]>() };
    let magic = [header[0], header[1], header[2], header[3]];
    let swap = if u32::from_ne_bytes(magic) == MAGIC {
        false
    } else if u32::from_ne_bytes(magic).swap_bytes() == MAGIC {
        true
    } else {
        return -1;
    };
    let read = |i: usize| {
        let value = u32::from_ne_bytes([header[i], header[i + 1], header[i + 2], header[i + 3]]);
        if swap { value.swap_bytes() } else { value }
    };
    let db_version = read(4);
    let rule_counts = [read(8), read(12)];
    unsafe {
        version.write(db_version);
        counts.write(rule_counts);
    }
    if db_version != VERSION {
        return -2;
    }
    if embedded == 0 && !len.is_multiple_of(RECORD_SIZE) {
        return -3;
    }
    let total = u64::from(rule_counts[0]) + u64::from(rule_counts[1]) + 1;
    let records = (len / RECORD_SIZE) as u64;
    if total > records || (embedded == 0 && total != records) {
        return -4;
    }
    swap.into()
}

/// # Safety
/// `data` must point to `count` writable v19 records in foreign byte order.
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn php_rs_magic_swap_records(data: *mut u8, count: u32) {
    if count == 0 {
        return;
    }
    let Some(len) = (count as usize).checked_mul(RECORD_SIZE) else {
        return;
    };
    let records = unsafe { std::slice::from_raw_parts_mut(data, len) };
    for record in records.chunks_exact_mut(RECORD_SIZE) {
        record[0..2].reverse(); // Continuation level.
        for word in record[12..24].chunks_exact_mut(4) {
            word.reverse(); // Offset, indirect offset, source line.
        }
        // IS_LIBMAGIC_STRING in libmagic/file.h. String values are byte
        // sequences, while numeric records hold an eight-byte mask and value.
        if matches!(record[6], 5 | 13 | 17..=20 | 41 | 45 | 46 | 59) {
            record[24..28].reverse();
            record[28..32].reverse();
        } else {
            record[24..32].reverse();
            record[32..40].reverse();
        }
    }
}

/// # Safety
/// The input must point to `len` readable bytes.
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn php_rs_magic_decode_varint(
    input: *const u8,
    len: usize,
    little_endian: c_int,
) -> u64 {
    if input.is_null() || len == 0 {
        return 0;
    }
    let bytes = unsafe { std::slice::from_raw_parts(input, len) };
    let continuation = bytes.iter().take_while(|&&byte| byte & 0x80 != 0).count();
    if little_endian != 0 {
        let end = (continuation + 1).min(bytes.len());
        // The magic rule printer shifts after each digit, including the last.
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

#[unsafe(no_mangle)]
pub(super) extern "C" fn php_rs_magic_pstring_length_size(length_flag: u32) -> usize {
    match length_flag {
        0x080 => 1,
        0x100 | 0x200 => 2,
        0x400 | 0x800 => 4,
        _ => 0,
    }
}

/// # Safety
/// The input must point to `len` writable bytes in the rule value buffer.
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn php_rs_magic_unpack_pstring(
    input: *mut u8,
    len: usize,
    length_flag: u32,
    includes_prefix: c_int,
) -> c_int {
    if input.is_null() || len < 4 {
        return 0;
    }
    let bytes = unsafe { std::slice::from_raw_parts_mut(input, len) };
    let width = php_rs_magic_pstring_length_size(length_flag);
    let length = match &bytes[..width] {
        [byte] => usize::from(*byte),
        [a, b] if length_flag == 0x100 => usize::from(u16::from_be_bytes([*a, *b])),
        [a, b] => usize::from(u16::from_le_bytes([*a, *b])),
        [a, b, c, d] if length_flag == 0x400 => u32::from_be_bytes([*a, *b, *c, *d]) as usize,
        [a, b, c, d] => u32::from_le_bytes([*a, *b, *c, *d]) as usize,
        _ => return 0,
    };
    let length = if includes_prefix != 0 {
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

/// # Safety
/// The input and output must point to readable and writable buffers of their
/// respective lengths. The buffers must not overlap, and the output must have
/// at least one byte.
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn php_rs_magic_copy_string16(
    input: *const u8,
    input_len: usize,
    output: *mut u8,
    output_len: usize,
    big_endian: c_int,
) {
    let input = unsafe { std::slice::from_raw_parts(input, input_len) };
    let output = unsafe { std::slice::from_raw_parts_mut(output, output_len) };
    let low_byte_index = usize::from(big_endian != 0);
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

/// # Safety
/// `value` must point to one initialized and writable integer.
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn php_rs_magic_integer_mask(
    value: *mut u64,
    mask: u64,
    op: u32,
    bits: u32,
) -> c_int {
    let width_mask = match bits {
        8 => u64::from(u8::MAX),
        16 => u64::from(u16::MAX),
        32 => u64::from(u32::MAX),
        64 => u64::MAX,
        _ => return -1,
    };
    let mut result = unsafe { value.read() };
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
            _ => return -1,
        };
    }
    if op & 0x40 != 0 {
        result = !result;
    }
    unsafe { value.write(result & width_mask) };
    0
}

macro_rules! float_mask {
    ($name:ident, $float:ty) => {
        #[unsafe(no_mangle)]
        pub(super) extern "C" fn $name(value: $float, mask: u64, op: u32) -> $float {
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

float_mask!(php_rs_magic_float_mask, f32);
float_mask!(php_rs_magic_double_mask, f64);
