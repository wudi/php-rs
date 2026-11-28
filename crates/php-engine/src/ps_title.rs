//! `sapi/cli/ps_title.c`: the process title the CLI SAPI exposes through
//! `cli_set_process_title()` / `cli_get_process_title()`.
//!
//! On Darwin php-src uses PS_USE_CLOBBER_ARGV: the original argv area (which
//! the kernel also reports through `ps`) is overwritten in place, so the
//! environment must be moved out of the way first and `argv` itself replaced
//! by a deep copy for anything that still reads it.
//!
//! shortcut: only the Darwin path is implemented (PS_USE_NONE everywhere
//! else), which matches the reference build this repo is checked against;
//! add a Linux PS_USE_CLOBBER_ARGV path if a Linux reference becomes the
//! target.

#![deny(unsafe_code)]

use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicUsize, Ordering};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PsTitleStatus {
    Success,
    NotAvailable,
    NotInitialized,
    BufferNotAvailable,
    TooLong,
}

impl PsTitleStatus {
    /// `ps_title_errno`.
    pub fn message(self) -> &'static str {
        match self {
            PsTitleStatus::Success => "Success",
            PsTitleStatus::NotAvailable => "Not available on this OS",
            PsTitleStatus::NotInitialized => "Not initialized correctly",
            PsTitleStatus::BufferNotAvailable => "Buffer not contiguous",
            PsTitleStatus::TooLong => "Too long",
        }
    }
}

static AVAILABLE: AtomicBool = AtomicBool::new(false);
static PS_BUFFER: AtomicPtr<libc::c_char> = AtomicPtr::new(std::ptr::null_mut());
static PS_BUFFER_SIZE: AtomicUsize = AtomicUsize::new(0);
static PS_BUFFER_CUR_LEN: AtomicUsize = AtomicUsize::new(0);

/// `save_ps_args`: called once, before anything reads argv or environ.
#[allow(unsafe_code, reason = "capture the Darwin process argument storage")]
pub fn save_ps_args() {
    #[cfg(target_os = "macos")]
    unsafe {
        save_ps_args_darwin();
    }
}

#[cfg(target_os = "macos")]
#[allow(
    unsafe_code,
    reason = "read and relocate the Darwin argv and environment storage"
)]
unsafe fn save_ps_args_darwin() {
    unsafe extern "C" {
        fn _NSGetArgv() -> *mut *mut *mut libc::c_char;
        fn _NSGetArgc() -> *mut libc::c_int;
        static mut environ: *mut *mut libc::c_char;
    }
    let argc = unsafe { *_NSGetArgc() } as usize;
    let argv = unsafe { *_NSGetArgv() };
    if argv.is_null() || argc == 0 {
        return;
    }
    // check for a contiguous argv area, then extend it over the environ
    // strings that immediately follow it
    let mut end_of_area: *mut libc::c_char = std::ptr::null_mut();
    let mut contiguous = true;
    for i in 0..argc {
        let p = unsafe { *argv.add(i) };
        if p.is_null() {
            contiguous = false;
            break;
        }
        if i != 0 && unsafe { end_of_area.add(1) } != p {
            contiguous = false;
        }
        end_of_area = unsafe { p.add(libc::strlen(p)) };
    }
    if !contiguous {
        return;
    }
    let environ_ptr = unsafe { environ };
    let mut env_count = 0usize;
    if !environ_ptr.is_null() {
        while unsafe { *environ_ptr.add(env_count) }.is_null() == false {
            let e = unsafe { *environ_ptr.add(env_count) };
            if unsafe { end_of_area.add(1) } == e {
                end_of_area = unsafe { e.add(libc::strlen(e)) };
            }
            env_count += 1;
        }
    }
    let buffer = unsafe { *argv };
    let size = unsafe { end_of_area.offset_from(buffer) } as usize;

    // move the environment out of the area about to be clobbered
    let new_environ =
        unsafe { libc::calloc(env_count + 1, std::mem::size_of::<*mut libc::c_char>()) }
            as *mut *mut libc::c_char;
    if new_environ.is_null() {
        return;
    }
    for i in 0..env_count {
        let e = unsafe { *environ_ptr.add(i) };
        unsafe { *new_environ.add(i) = libc::strdup(e) };
    }
    unsafe { *new_environ.add(env_count) = std::ptr::null_mut() };

    // and replace argv with a deep copy, leaving the original area for the
    // title (`*_NSGetArgv() = new_argv`, ps_title.c:253)
    let new_argv = unsafe { libc::calloc(argc + 1, std::mem::size_of::<*mut libc::c_char>()) }
        as *mut *mut libc::c_char;
    if new_argv.is_null() {
        return;
    }
    for i in 0..argc {
        unsafe { *new_argv.add(i) = libc::strdup(*argv.add(i)) };
    }
    unsafe { *new_argv.add(argc) = std::ptr::null_mut() };

    unsafe {
        environ = new_environ;
        *_NSGetArgv() = new_argv;
    }
    PS_BUFFER.store(buffer, Ordering::SeqCst);
    PS_BUFFER_SIZE.store(size, Ordering::SeqCst);
    // a title longer than the area is "Too long" even before this point, so
    // the length starts at 0 and only becomes available once initialized
    PS_BUFFER_CUR_LEN.store(0, Ordering::SeqCst);
    AVAILABLE.store(size > 0, Ordering::SeqCst);
}

/// `is_ps_title_available`.
pub fn is_ps_title_available() -> bool {
    AVAILABLE.load(Ordering::SeqCst)
}

fn is_ps_title_available_full() -> PsTitleStatus {
    if !AVAILABLE.load(Ordering::SeqCst) {
        return PsTitleStatus::NotInitialized;
    }
    if PS_BUFFER.load(Ordering::SeqCst).is_null() {
        return PsTitleStatus::BufferNotAvailable;
    }
    PsTitleStatus::Success
}

/// `set_ps_title`: the length check runs first, exactly as in C.
#[allow(
    unsafe_code,
    reason = "update the process title buffer supplied by Darwin"
)]
pub fn set_ps_title(title: &[u8]) -> PsTitleStatus {
    if title.len() >= PS_BUFFER_SIZE.load(Ordering::SeqCst) {
        return PsTitleStatus::TooLong;
    }
    let rc = is_ps_title_available_full();
    if rc != PsTitleStatus::Success {
        return rc;
    }
    let buffer = PS_BUFFER.load(Ordering::SeqCst);
    unsafe {
        // include the final NUL byte, then pad the rest of the area
        std::ptr::copy_nonoverlapping(title.as_ptr() as *const libc::c_char, buffer, title.len());
        *buffer.add(title.len()) = 0;
        let size = PS_BUFFER_SIZE.load(Ordering::SeqCst);
        std::ptr::write_bytes(
            buffer.add(title.len()) as *mut u8,
            b'\0',
            size - title.len(),
        );
    }
    // PS_USE_CLOBBER_ARGV pads after the NUL too, so keep the terminator and
    // report the title without it
    PS_BUFFER_CUR_LEN.store(title.len(), Ordering::SeqCst);
    PsTitleStatus::Success
}

/// `get_ps_title`.
#[allow(
    unsafe_code,
    reason = "read the process title buffer supplied by Darwin"
)]
pub fn get_ps_title() -> Result<Vec<u8>, PsTitleStatus> {
    let rc = is_ps_title_available_full();
    if rc != PsTitleStatus::Success {
        return Err(rc);
    }
    let buffer = PS_BUFFER.load(Ordering::SeqCst);
    let len = PS_BUFFER_CUR_LEN.load(Ordering::SeqCst);
    let mut out = vec![0u8; len];
    unsafe {
        std::ptr::copy_nonoverlapping(buffer as *const u8, out.as_mut_ptr(), len);
    }
    Ok(out)
}
