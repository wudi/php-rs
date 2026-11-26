//! Fileinfo request state and output buffers.

use super::output::{file_error, file_oomem};
use std::cell::RefCell;
use std::ffi::{c_char, c_int, c_void};
use std::ptr;
use std::rc::Rc;

use super::offset::Search;

const HAD_ERROR: c_int = 1;
const RAW: c_int = 0x100;

pub(super) use super::storage::SavedOutput;
use super::storage::{Continuations, Level, Output};

#[allow(non_camel_case_types)]
pub(super) struct magic_set {
    pub(super) database: *mut c_void,
    continuations: Continuations,
    output: Output,
    pub(super) offset: u32,
    pub(super) end_offset: u32,
    error: c_int,
    pub(super) flags: c_int,
    event_flags: c_int,
    pub(super) line: usize,
    pub(super) mode: libc::mode_t,
    pub(super) search: Search,
    pub(super) value: [u64; 16],
    pub(super) indirect_max: u16,
    pub(super) name_max: u16,
    pub(super) regex_max: u16,
    pub(super) bytes_max: usize,
    pub(super) encoding_max: usize,
}

#[derive(Clone)]
pub(super) struct MagicHandle(Rc<RefCell<magic_set>>);

impl MagicHandle {
    /// Only the synchronous rule engine runs inside this borrow. PHP stream,
    /// diagnostic and conversion callbacks must run before/after it.
    pub(super) fn with<R>(&self, f: impl FnOnce(&mut magic_set) -> R) -> R {
        f(&mut self.0.borrow_mut())
    }
}

pub(super) fn magic_open(flags: c_int) -> Option<MagicHandle> {
    let continuations = Continuations::new()?;
    let _pause = crate::mem::pause();
    Some(MagicHandle(Rc::new(RefCell::new(magic_set {
        database: ptr::null_mut(),
        continuations,
        output: Output::default(),
        offset: 0,
        end_offset: 0,
        error: -1,
        flags,
        event_flags: 0,
        line: 0,
        mode: 0,
        search: Search {
            start: ptr::null(),
            len: 0,
            offset: 0,
            match_len: 0,
        },
        value: [0; 16],
        indirect_max: 50,
        name_max: 100,
        regex_max: 8192,
        bytes_max: 7 * 1024 * 1024,
        encoding_max: 64 * 1024,
    }))))
}

impl Drop for magic_set {
    fn drop(&mut self) {
        // The database still owns C-shaped rule maps; migrate that graph next.
        // The root, continuations and output buffers have ordinary Rust owners.
        unsafe { super::database::clear_database(self) };
    }
}

pub(super) unsafe fn magic_getflags(ms: *mut magic_set) -> c_int {
    unsafe { ms.as_ref() }.map_or(-1, |ms| ms.flags)
}

pub(super) unsafe fn magic_setflags(ms: *mut magic_set, flags: c_int) -> c_int {
    let Some(ms) = (unsafe { ms.as_mut() }) else {
        return -1;
    };
    ms.flags = flags;
    0
}

pub(super) unsafe fn magic_error(ms: *mut magic_set) -> *const c_char {
    let Some(ms) = (unsafe { ms.as_ref() }) else {
        return c"Magic database is not open".as_ptr();
    };
    if ms.event_flags & HAD_ERROR != 0 {
        ms.output
            .bytes()
            .map_or(ptr::null(), |bytes| bytes.as_ptr().cast())
    } else {
        ptr::null()
    }
}

pub(super) unsafe fn magic_errno(ms: *mut magic_set) -> c_int {
    let Some(ms) = (unsafe { ms.as_ref() }) else {
        return libc::EINVAL;
    };
    if ms.event_flags & HAD_ERROR != 0 {
        ms.error
    } else {
        0
    }
}

pub(super) unsafe fn file_reset(ms: *mut magic_set, check_loaded: c_int) -> c_int {
    if check_loaded != 0 && unsafe { (*ms).database.is_null() } {
        unsafe { file_error!(ms, 0, c"no magic files loaded".as_ptr()) };
        return -1;
    }
    unsafe {
        (*ms).output = Output::default();
        (*ms).event_flags &= !HAD_ERROR;
        (*ms).error = -1;
    }
    0
}

pub(super) unsafe fn file_getbuffer(ms: *mut magic_set) -> *const c_char {
    let state = unsafe { &mut *ms };
    if state.event_flags & HAD_ERROR != 0 {
        return ptr::null();
    }
    if state.flags & RAW != 0 || state.output.bytes().is_none() {
        return state
            .output
            .bytes()
            .map_or(ptr::null(), |bytes| bytes.as_ptr().cast());
    }
    match state
        .output
        .printable(|byte| unsafe { libc::isprint(c_int::from(byte)) } != 0)
    {
        Ok(bytes) => bytes.as_ptr().cast(),
        Err(size) => {
            unsafe { file_oomem(ms, size) };
            ptr::null()
        }
    }
}

pub(super) unsafe fn file_check_mem(ms: *mut magic_set, level: u32) -> c_int {
    match unsafe { &mut *ms }.continuations.check(level) {
        Ok(()) => 0,
        Err(size) => {
            unsafe { file_oomem(ms, size) };
            -1
        }
    }
}

pub(super) unsafe fn level(ms: *mut magic_set, level: u32) -> *mut Level {
    unsafe { &mut *ms }.continuations.level(level)
}

pub(super) unsafe fn enter_named(ms: *mut magic_set) -> Option<(Continuations, u32)> {
    let state = unsafe { &mut *ms };
    let Some(levels) = state.continuations.copy() else {
        let errno = std::io::Error::last_os_error()
            .raw_os_error()
            .unwrap_or(libc::ENOMEM);
        unsafe { file_error!(ms, errno, c"can't allocate continuation".as_ptr()) };
        return None;
    };
    let saved = std::mem::replace(&mut state.continuations, levels);
    Some((saved, state.end_offset))
}

pub(super) unsafe fn leave_named(
    ms: *mut magic_set,
    saved: Continuations,
    offset: u32,
    end_offset: u32,
    matched: c_int,
) {
    let state = unsafe { &mut *ms };
    state.value[0] = matched as u64;
    state.continuations = saved;
    state.offset = offset;
    state.end_offset = end_offset;
}

pub(super) unsafe fn has_error(ms: *const magic_set) -> bool {
    unsafe { (*ms).event_flags & HAD_ERROR != 0 }
}

pub(super) unsafe fn clear_output(ms: *mut magic_set) {
    unsafe { &mut *ms }.output.clear();
}

pub(super) unsafe fn append_output(ms: *mut magic_set, bytes: &[u8]) -> bool {
    unsafe { &mut *ms }.output.append(bytes)
}

pub(super) unsafe fn set_error(ms: *mut magic_set, errno: c_int) {
    unsafe {
        (*ms).event_flags |= HAD_ERROR;
        (*ms).error = errno;
    }
}

pub(super) unsafe fn printed_len(ms: *mut magic_set) -> usize {
    unsafe { &*ms }.output.printed_len()
}

pub(super) unsafe fn output(ms: *mut magic_set) -> *const c_char {
    unsafe { &*ms }
        .output
        .bytes()
        .map_or(ptr::null(), |bytes| bytes.as_ptr().cast())
}

pub(super) fn output_mut(ms: &mut magic_set) -> Option<&mut [u8]> {
    ms.output.visible_mut()
}

pub(super) unsafe fn trim_separator(ms: *mut magic_set) {
    unsafe { &mut *ms }.output.trim_separator();
}

pub(super) unsafe fn push_buffer(ms: *mut magic_set) -> Option<SavedOutput> {
    let state = unsafe { &mut *ms };
    if state.event_flags & HAD_ERROR != 0 {
        return None;
    }
    Some(state.output.push(std::mem::take(&mut state.offset)))
}

pub(super) unsafe fn pop_buffer(ms: *mut magic_set, saved: SavedOutput) -> Option<Vec<u8>> {
    let state = unsafe { &mut *ms };
    if state.event_flags & HAD_ERROR != 0 {
        return None;
    }
    state.offset = saved.offset;
    state.output.pop(saved)
}
