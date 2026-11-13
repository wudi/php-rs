//! SIMH recognition for fileinfo. The BSD-licensed original detector and
//! output bridge are credited in third_party/fileinfo/libmagic/is_simh.c.

use std::ffi::c_int;

/// # Safety
/// A non-null buffer must point to `len` readable bytes.
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn php_rs_fileinfo_is_simh(data: *const u8, len: usize) -> c_int {
    if data.is_null() || len < 4 {
        return 0;
    }
    let input = unsafe { std::slice::from_raw_parts(data, len) };
    is_simh(input).into()
}

fn record_length(input: &mut &[u8]) -> Option<u32> {
    let (word, rest) = input.split_first_chunk::<4>()?;
    *input = rest;
    let word = u32::from_le_bytes(*word);
    if word == u32::MAX {
        return Some(word);
    }
    let size = word & 0x00ff_ffff;
    Some(size + (size & 1))
}

fn is_simh(mut input: &[u8]) -> bool {
    let mut marks = 0;
    let mut has_record = false;
    while let Some(size) = record_length(&mut input) {
        match size {
            u32::MAX => break,
            0 => {
                marks += 1;
                if marks == 10 {
                    break;
                }
            }
            _ => {
                let Some(rest) = input.get(size as usize..) else {
                    break;
                };
                input = rest;
                let Some(trailer) = record_length(&mut input) else {
                    break;
                };
                if trailer != size {
                    return false;
                }
                has_record = true;
            }
        }
    }
    has_record
}
