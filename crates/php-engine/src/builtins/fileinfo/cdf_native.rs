//! CDF's errno convention at the OS ABI boundary.

#![deny(unsafe_code)]

// Genuine thread-local C errno accessor; no Rust state or storage is reconstructed.
#[allow(unsafe_code)]
pub(super) fn read_error(error: libc::c_int) -> libc::c_int {
    #[cfg(target_os = "macos")]
    let (errno, invalid_format) = (unsafe { libc::__error() }, libc::EFTYPE);
    #[cfg(target_os = "linux")]
    let (errno, invalid_format) = (unsafe { libc::__errno_location() }, libc::EINVAL);
    unsafe { errno.write(if error == 0 { invalid_format } else { error }) };
    -1
}
