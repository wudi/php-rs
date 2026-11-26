//! Local path handling for Fileinfo.

#![forbid(unsafe_code)]

use std::fs::File;
use std::os::fd::AsFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use super::{Detection, MagicHandle, file_reset, with_error_capture};
use crate::{Vm, zval::Zval};

// NUL plus one union VALUETYPE for magic rules that read near the end.
const READ_PADDING: usize = 129;

pub(super) fn classify(vm: &mut Vm, magic: &MagicHandle, path: &[u8], fname: &str) -> Zval {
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

    let Ok(metadata) = file.metadata() else {
        return Zval::Bool(false);
    };
    let mode = metadata.mode() as libc::mode_t;
    let size = metadata.size() as libc::off_t;
    if mode & libc::S_IFMT == libc::S_IFDIR {
        return Zval::from("directory");
    }

    let max = magic.with(|state| state.bytes_max);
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

    let len = match super::buffer_native::read_prefix(file.as_fd(), &mut bytes, max) {
        Ok(len) => len,
        Err(error) => {
            let errno = error.raw_os_error().unwrap_or(libc::EIO);
            let reason = crate::builtins::streams::os_error_text(errno);
            vm.notice(format!(
                "{fname}(): Read of 8192 bytes failed with errno={errno} {reason}"
            ));
            0
        }
    };
    bytes.resize(len + READ_PADDING, 0);

    // Keep the file open through detection so end-relative rules and CDF
    // can read beyond the front buffer using the original descriptor.
    let result = with_error_capture(vm, fname, || {
        magic.with(|state| {
            let success = file_reset(state, 1) >= 0
                && super::detectors::file_buffer(
                    state,
                    Some(super::buffer::FileInfo {
                        fd: file.as_fd(),
                        mode,
                        size,
                    }),
                    &bytes[..len],
                ) >= 0;
            Detection::capture(state, success)
        })
    });
    result.into_zval(vm, fname, true)
}
