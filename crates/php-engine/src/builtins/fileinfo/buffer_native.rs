//! OS reads preserve libmagic's single-read and descriptor-position semantics.

#![deny(unsafe_code)]

use std::os::fd::{AsRawFd, BorrowedFd};

// Genuine OS ABI: the borrowed descriptor stays open and the writable slice
// bounds the initialized destination for the entire synchronous read.
#[allow(unsafe_code)]
pub(super) fn read_tail(fd: BorrowedFd<'_>, offset: libc::off_t, bytes: &mut [u8]) -> bool {
    unsafe {
        libc::lseek(fd.as_raw_fd(), offset, libc::SEEK_SET) != -1
            && libc::read(fd.as_raw_fd(), bytes.as_mut_ptr().cast(), bytes.len())
                == bytes.len() as isize
    }
}
