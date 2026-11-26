//! Native descriptor query for the output layer.

#![deny(unsafe_code)]

/// fcntl accepts descriptor integers, including closed ones, and accesses no
/// Rust-owned memory. Keep this genuine OS ABI call outside the safe output layer.
#[allow(unsafe_code)] // Sole exception: the native F_GETFD query for stdout.
pub(super) fn stdout_is_closed() -> bool {
    (unsafe { libc::fcntl(1, libc::F_GETFD) }) == -1
}
