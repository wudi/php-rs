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

// A single OS read initializes exactly the returned byte count in spare storage.
// Only that foreign initialization proof needs set_len; Rust padding is added safely
// by the caller. Preserve short reads/EINTR without zeroing an unread 7 MiB region.
#[allow(unsafe_code)]
pub(super) fn read_prefix(
    fd: BorrowedFd<'_>,
    bytes: &mut Vec<u8>,
    limit: usize,
) -> std::io::Result<usize> {
    assert!(bytes.is_empty());
    let spare = bytes.spare_capacity_mut();
    assert!(limit <= spare.len());
    let count = unsafe { libc::read(fd.as_raw_fd(), spare.as_mut_ptr().cast(), limit) };
    if count < 0 {
        return Err(std::io::Error::last_os_error());
    }
    let count = count as usize;
    assert!(count <= limit, "OS read returned more bytes than requested");
    // SAFETY: successful read initialized these bytes, and the checked count fits
    // the uniquely borrowed allocation. No Rust elements or padding are fabricated.
    unsafe {
        bytes.set_len(count);
    }
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::os::fd::AsFd;
    #[test]
    fn prefix_read_keeps_short_read_semantics_and_padding_stays_in_capacity() {
        let (reader, mut writer) = std::os::unix::net::UnixStream::pair().unwrap();
        reader
            .set_read_timeout(Some(std::time::Duration::from_secs(1)))
            .unwrap();
        writer.write_all(b"HEAD").unwrap();
        // The writer stays open: reading to EOF here would block until timeout.
        let mut bytes = Vec::with_capacity(4096 + 129);
        let allocation = bytes.as_ptr();
        assert_eq!(read_prefix(reader.as_fd(), &mut bytes, 4096).unwrap(), 4);
        assert_eq!(bytes, b"HEAD");
        bytes.resize(4 + 129, 0);
        assert_eq!(bytes.as_ptr(), allocation);
        assert!(bytes[4..].iter().all(|&b| b == 0));
    }
}
