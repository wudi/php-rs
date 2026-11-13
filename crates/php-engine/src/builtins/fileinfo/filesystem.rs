//! Local path handling for Fileinfo.

use std::ffi::{c_char, c_int};
use std::fs::File;
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use super::{magic_errno, magic_error, magic_set, with_error_capture};
use crate::{Vm, zval::Zval};

const BYTES_MAX: c_int = 6;
// NUL plus one union VALUETYPE for magic rules that read near the end.
const READ_PADDING: usize = 129;

unsafe extern "C" {
    fn magic_getparam(ms: *mut magic_set, param: c_int, value: *mut usize) -> c_int;
    fn file_reset(ms: *mut magic_set, check_loaded: c_int) -> c_int;
    fn file_getbuffer(ms: *mut magic_set) -> *const c_char;
}

pub(super) fn classify(vm: &mut Vm, magic: *mut magic_set, path: &[u8], fname: &str) -> Zval {
    if crate::builtins::fs::check_open_basedir(vm, path) {
        return Zval::Bool(false);
    }
    let abs = crate::builtins::fs::abs_path(vm, path);
    let file = match File::open(Path::new(std::ffi::OsStr::from_bytes(&abs))) {
        Ok(file) => file,
        Err(error) => {
            let shown = String::from_utf8_lossy(path);
            let reason = crate::builtins::streams::os_error_text(
                error.raw_os_error().unwrap_or(libc::EINVAL),
            );
            vm.warn(format!("{fname}({shown}): Failed to open stream: {reason}"));
            return Zval::Bool(false);
        }
    };

    let fd = file.as_raw_fd();
    let mut stat = std::mem::MaybeUninit::uninit();
    if unsafe { libc::fstat(fd, stat.as_mut_ptr()) } != 0 {
        return Zval::Bool(false);
    }
    let stat = unsafe { stat.assume_init() };
    if stat.st_mode & libc::S_IFMT == libc::S_IFDIR {
        return Zval::from("directory");
    }

    let mut max = 0;
    if unsafe { magic_getparam(magic, BYTES_MAX, &mut max) } != 0 {
        return Zval::Bool(false);
    }
    let Some(capacity) = max.checked_add(READ_PADDING) else {
        return Zval::Bool(false);
    };
    if crate::mem::demand(capacity) {
        return Zval::Bool(false);
    }
    let mut bytes = Vec::<u8>::new();
    if bytes.try_reserve_exact(capacity).is_err() {
        return Zval::Bool(false);
    }

    let len = unsafe { libc::read(fd, bytes.as_mut_ptr().cast(), max) };
    let len = if len < 0 {
        let errno = io::Error::last_os_error()
            .raw_os_error()
            .unwrap_or(libc::EIO);
        let reason = crate::builtins::streams::os_error_text(errno);
        vm.notice(format!(
            "{fname}(): Read of 8192 bytes failed with errno={errno} {reason}"
        ));
        0
    } else {
        len as usize
    };
    unsafe {
        bytes.as_mut_ptr().add(len).write_bytes(0, READ_PADDING);
        bytes.set_len(len + READ_PADDING);
    }

    // Keep the file open through detection so end-relative rules and CDF
    // can read beyond the front buffer using the original descriptor.
    let result = with_error_capture(vm, fname, || unsafe {
        if file_reset(magic, 1) < 0
            || super::detectors::file_buffer(magic, fd, &stat, bytes.as_ptr().cast(), len) < 0
        {
            return std::ptr::null();
        }
        file_getbuffer(magic)
    });
    if result.is_null() {
        let error = unsafe { magic_error(magic) };
        let message = if error.is_null() {
            std::borrow::Cow::Borrowed("(null)")
        } else {
            unsafe { std::ffi::CStr::from_ptr(error) }.to_string_lossy()
        };
        let errno = unsafe { magic_errno(magic) };
        vm.warn(format!("{fname}(): Failed identify data {errno}:{message}"));
        return Zval::Bool(false);
    }
    Zval::from(unsafe { std::ffi::CStr::from_ptr(result) }.to_bytes())
}
