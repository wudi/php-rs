//! PHP 8.5.14's bundled POSIX glob, with C-owned layout and Rust-owned results.
use std::ffi::{CStr, c_char, c_int, c_void};

unsafe extern "C" {
    fn php_rs_glob_open(pattern: *const c_char, flags: c_int, error: *mut c_int) -> *mut c_void;
    fn php_rs_glob_count(handle: *const c_void) -> usize;
    fn php_rs_glob_path(handle: *const c_void, index: usize) -> *const c_char;
    fn php_rs_glob_close(handle: *mut c_void);
}

pub const ONLYDIR: i64 = 1 << 30;
pub const AVAILABLE: i64 = 0x80 | 0x08 | 0x20 | 0x10 | 0x1000 | 0x04 | ONLYDIR;

pub fn expand(pattern: &CStr, flags: i32) -> Result<Vec<Vec<u8>>, i32> {
    struct Matches(*mut c_void);
    impl Drop for Matches {
        fn drop(&mut self) {
            // SAFETY: only a non-null handle returned by glob_open constructs
            // this owner, and its sole Drop releases it once.
            unsafe { php_rs_glob_close(self.0) }
        }
    }
    let mut error = 0;
    // SAFETY: pattern is NUL-terminated, error is writable, and the C shim
    // validates flags and frees partial results on failure.
    let handle = unsafe { php_rs_glob_open(pattern.as_ptr(), flags, &mut error) };
    if handle.is_null() {
        return if error == -3 {
            Ok(Vec::new())
        } else {
            Err(error)
        };
    }
    let matches = Matches(handle);
    // SAFETY: this handle remains alive until all returned C strings have
    // been copied; paths are indexed within the count provided by the shim.
    let count = unsafe { php_rs_glob_count(matches.0) };
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let path = unsafe { php_rs_glob_path(matches.0, i) };
        out.push(unsafe { CStr::from_ptr(path) }.to_bytes().to_vec());
    }
    Ok(out)
}
