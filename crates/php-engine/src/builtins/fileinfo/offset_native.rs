//! Native numeric conversion required by libmagic's octal indirect offsets.
#![deny(unsafe_code)]

#[allow(unsafe_code)] // Genuine strtoull ABI: initialized, terminated stack input.
pub(super) fn parse_octal(snapshot: &[u8; 128]) -> u64 {
    let mut octal = [0u8; 129];
    octal[..128].copy_from_slice(snapshot);
    let _locale = super::super::locale::locale_lock();
    unsafe { libc::strtoull(octal.as_ptr().cast(), std::ptr::null_mut(), 8) as u64 }
}
