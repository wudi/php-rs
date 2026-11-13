//! Strict UTF conversions shared by the intl extensions.

use super::icu::{U_BUFFER_OVERFLOW_ERROR, U_INVALID_CHAR_FOUND};

pub(super) fn utf16(bytes: &[u8]) -> Result<Vec<u16>, i32> {
    if bytes.len() >= i32::MAX as usize {
        return Err(U_BUFFER_OVERFLOW_ERROR);
    }
    let text = std::str::from_utf8(bytes).map_err(|_| U_INVALID_CHAR_FOUND)?;
    Ok(text.encode_utf16().collect())
}

pub(crate) fn utf16_or_empty(bytes: &[u8]) -> Vec<u16> {
    utf16(bytes).unwrap_or_default()
}

pub(super) fn utf16_invalid(bytes: &[u8]) -> bool {
    std::str::from_utf8(bytes).is_err()
}

pub(super) fn utf8(units: &[u16]) -> Result<Vec<u8>, i32> {
    String::from_utf16(units)
        .map(String::into_bytes)
        .map_err(|_| U_INVALID_CHAR_FOUND)
}

pub(crate) fn utf8_or_none(units: &[u16]) -> Option<Vec<u8>> {
    utf8(units).ok()
}

pub(super) fn utf8_offset_to_utf16(bytes: &[u8], offset: i32) -> Result<i32, i32> {
    if offset < 0 || offset as usize > bytes.len() {
        return Ok(offset);
    }
    let prefix =
        std::str::from_utf8(&bytes[..offset as usize]).map_err(|_| U_INVALID_CHAR_FOUND)?;
    Ok(prefix.encode_utf16().count() as i32)
}
