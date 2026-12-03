//! Native descriptor query for the output layer.

#![deny(unsafe_code)]

/// fcntl accepts descriptor integers, including closed ones, and accesses no
/// Rust-owned memory. Keep this genuine OS ABI call outside the safe output layer.
#[allow(unsafe_code)] // Sole exception: the native F_GETFD query for stdout.
pub(super) fn stdout_is_closed() -> bool {
    (unsafe { libc::fcntl(1, libc::F_GETFD) }) == -1
}

/// A CLI server client that reset (`SO_LINGER` 0) reports `POLLERR`/`POLLHUP`,
/// or a zero-length peek. The header send then leaves `headers_sent` clear.
#[allow(unsafe_code)] // poll/recv on the server's client descriptor only.
#[cfg(not(target_os = "wasi"))]
pub(super) fn client_reset(fd: std::os::fd::RawFd) -> bool {
    let mut pfd = libc::pollfd {
        fd,
        events: libc::POLLIN | libc::POLLERR | libc::POLLHUP,
        revents: 0,
    };
    let rc = unsafe { libc::poll(&mut pfd, 1, 0) };
    if rc <= 0 {
        return false;
    }
    if pfd.revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL) != 0 {
        return true;
    }
    if pfd.revents & libc::POLLIN != 0 {
        let mut byte = [0u8; 1];
        let n = unsafe {
            libc::recv(
                fd,
                byte.as_mut_ptr().cast(),
                1,
                libc::MSG_PEEK | libc::MSG_DONTWAIT,
            )
        };
        return n == 0;
    }
    false
}
