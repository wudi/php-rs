//! OS open/fstat probe for include/require of non-regular paths.
//!
//! Lives outside `vm/` so the libc open/isatty sequence can keep Zend's
//! `ENOTTY` caption without lifting `deny(unsafe_code)` on the VM module.

use std::path::Path;

/// `plain_wrapper.c:1225`: open for include, reject `!S_ISREG`. On success the
/// caller still reads through `ByteBuffer::read_file`; this only mirrors the
/// stream open + isatty errno Zend leaves for the "Failed to open stream"
/// caption.
pub(crate) fn reject_non_regular(path: &Path) -> Result<(), String> {
    use std::os::unix::ffi::OsStrExt;
    let Ok(c_path) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
        // NULs are rejected earlier; treat as missing
        return Err(crate::builtins::streams::os_error_text(libc::ENOENT));
    };
    let fd = unsafe { libc::open(c_path.as_ptr(), libc::O_RDONLY) };
    if fd < 0 {
        let code = std::io::Error::last_os_error()
            .raw_os_error()
            .unwrap_or(libc::ENOENT);
        return Err(crate::builtins::streams::os_error_text(code));
    }
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    let r = unsafe { libc::fstat(fd, &mut st) };
    if r == 0 && (st.st_mode & libc::S_IFMT) != libc::S_IFREG {
        // php_stream_fopen_from_fd_* probes isatty on the new fd; that leaves
        // ENOTTY for directories and /dev/null before the !S_ISREG reject
        unsafe {
            libc::isatty(fd);
        }
        let code = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
        unsafe {
            libc::close(fd);
        }
        return Err(crate::builtins::streams::os_error_text(code));
    }
    unsafe {
        libc::close(fd);
    }
    if r != 0 {
        let code = std::io::Error::last_os_error()
            .raw_os_error()
            .unwrap_or(libc::ENOENT);
        return Err(crate::builtins::streams::os_error_text(code));
    }
    Ok(())
}
