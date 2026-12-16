//! Open a local include once. Its type, size and contents must all describe
//! the same file even when the path is replaced while it is being read.

use std::fs::{File, Metadata};
use std::os::fd::AsRawFd;
use std::path::Path;

use crate::builtins::streams::os_error_text;

/// `plain_wrapper.c:1225` rejects non-regular files after opening the stream.
pub(crate) fn open(path: &Path) -> Result<(File, Metadata), String> {
    let describe =
        |error: std::io::Error| os_error_text(error.raw_os_error().unwrap_or(libc::ENOENT));
    let file = File::open(path).map_err(describe)?;
    let metadata = file.metadata().map_err(describe)?;
    if !metadata.is_file() {
        // The stream's isatty probe leaves ENOTTY for directories and /dev/null.
        // SAFETY: file owns this descriptor until after the probe.
        unsafe { libc::isatty(file.as_raw_fd()) };
        let errno = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
        return Err(os_error_text(errno));
    }
    Ok((file, metadata))
}
