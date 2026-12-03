//! Native thread stack bounds used by the VM's recursion guard.

/// Returns the high address and usable size of a downward-growing stack.
#[cfg(target_os = "macos")]
#[allow(unsafe_code)] // pthread stack queries.
pub(super) fn bounds() -> Option<(usize, usize)> {
    let thread = unsafe { libc::pthread_self() };
    let top = unsafe { libc::pthread_get_stackaddr_np(thread) } as usize;
    let size = unsafe { libc::pthread_get_stacksize_np(thread) };
    (top != 0).then_some((top, if size > 0 { size } else { 8 * 1024 * 1024 }))
}

#[cfg(target_os = "linux")]
#[allow(unsafe_code)] // Linux thread identity and pthread stack queries.
pub(super) fn bounds() -> Option<(usize, usize)> {
    if unsafe { libc::c_long::from(libc::getpid()) == libc::syscall(libc::SYS_gettid) } {
        // The main thread's stack can grow. Like Zend, use the current
        // mapping to get the top and RLIMIT_STACK to get the maximum size.
        return main_thread_bounds();
    }

    let mut attributes = std::mem::MaybeUninit::uninit();
    let mut bottom = std::ptr::null_mut();
    let mut size = 0;
    // pthread_getattr_np initializes the attributes on success. Always
    // destroy initialized attributes, including if the stack query fails.
    unsafe {
        if libc::pthread_getattr_np(libc::pthread_self(), attributes.as_mut_ptr()) != 0 {
            return None;
        }
        let mut attributes = attributes.assume_init();
        let status = libc::pthread_attr_getstack(&attributes, &mut bottom, &mut size);
        libc::pthread_attr_destroy(&mut attributes);
        if status != 0 || bottom.is_null() || size == 0 {
            return None;
        }
    }
    (bottom as usize).checked_add(size).map(|top| (top, size))
}

#[cfg(target_os = "linux")]
fn main_thread_bounds() -> Option<(usize, usize)> {
    use std::io::BufRead;

    let size = stack_limit()?;
    let position = super::stack_position();
    let file = std::fs::File::open("/proc/self/maps").ok()?;
    let mut previous_end = 0;
    let mut reader = std::io::BufReader::new(file);
    let mut line = Vec::new();
    while reader.read_until(b'\n', &mut line).ok()? != 0 {
        // A mapping's pathname can contain arbitrary bytes.
        let range = line.split(|byte| byte.is_ascii_whitespace()).next()?;
        let (start, end) = std::str::from_utf8(range).ok()?.split_once('-')?;
        let start = usize::from_str_radix(start, 16).ok()?;
        let end = usize::from_str_radix(end, 16).ok()?;
        if (start..end).contains(&position) {
            return Some((end, size.min(end.checked_sub(previous_end)?)));
        }
        previous_end = end;
        line.clear();
    }
    None
}

#[cfg(target_os = "linux")]
#[allow(unsafe_code)] // The OS initializes rlimit on a successful query.
fn stack_limit() -> Option<usize> {
    let mut limit = std::mem::MaybeUninit::<libc::rlimit>::uninit();
    if unsafe { libc::getrlimit(libc::RLIMIT_STACK, limit.as_mut_ptr()) } != 0 {
        return None;
    }
    let limit = unsafe { limit.assume_init() }.rlim_cur;
    if limit == libc::RLIM_INFINITY {
        return None;
    }
    usize::try_from(limit).ok()
}

/// The Wasm linker exports the linear-memory stack layout through these
/// symbols. Their addresses are the bounds, so the symbols are never read.
#[cfg(target_os = "wasi")]
#[allow(unsafe_code)] // Linker-provided addresses describe the linear stack.
pub(super) fn bounds() -> Option<(usize, usize)> {
    unsafe extern "C" {
        static __stack_low: u8;
        static __stack_high: u8;
    }
    let low = &raw const __stack_low as usize;
    let high = &raw const __stack_high as usize;
    Some((high, high.checked_sub(low)?))
}

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "wasi")))]
pub(super) fn bounds() -> Option<(usize, usize)> {
    None
}
