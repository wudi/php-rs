//! Fileinfo request state and output buffers.

use super::output::{file_error, file_oomem};
use std::ffi::{CStr, c_char, c_int, c_void};
use std::mem::size_of;
use std::ptr;

use super::offset::Search;

const HAD_ERROR: c_int = 1;
const RAW: c_int = 0x100;

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct Level {
    pub(super) offset: i32,
    pub(super) matched: c_int,
    pub(super) last_match: c_int,
}

#[repr(C)]
pub(super) struct Continuations {
    len: usize,
    pub(super) levels: *mut Level,
}

#[repr(C)]
struct Output {
    buffer: *mut c_char,
    len: usize,
    printable: *mut c_char,
}

#[allow(non_camel_case_types)]
#[repr(C)]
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

pub(super) fn magic_open(flags: c_int) -> *mut magic_set {
    let ms = unsafe { libc::calloc(1, size_of::<magic_set>()) }.cast::<magic_set>();
    if ms.is_null() {
        return ms;
    }
    let len = 10;
    let levels = unsafe { libc::calloc(len, size_of::<Level>()) }.cast::<Level>();
    if levels.is_null() {
        unsafe { libc::free(ms.cast()) };
        return ptr::null_mut();
    }
    unsafe {
        (*ms).continuations = Continuations { len, levels };
        (*ms).error = -1;
        (*ms).flags = flags;
        (*ms).indirect_max = 50;
        (*ms).name_max = 100;
        (*ms).regex_max = 8192;
        (*ms).bytes_max = 7 * 1024 * 1024;
        (*ms).encoding_max = 64 * 1024;
    }
    ms
}

pub(super) unsafe fn magic_close(ms: *mut magic_set) {
    if !ms.is_null() {
        unsafe {
            super::database::clear_database(ms);
            libc::free((*ms).output.printable.cast());
            libc::free((*ms).output.buffer.cast());
            libc::free((*ms).continuations.levels.cast());
            libc::free(ms.cast());
        }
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
        ms.output.buffer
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
        libc::free((*ms).output.buffer.cast());
        libc::free((*ms).output.printable.cast());
        (*ms).output = Output {
            buffer: ptr::null_mut(),
            len: 0,
            printable: ptr::null_mut(),
        };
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
    if state.flags & RAW != 0 || state.output.buffer.is_null() {
        return state.output.buffer;
    }
    let bytes = unsafe { CStr::from_ptr(state.output.buffer) }.to_bytes();
    let Some(size) = bytes.len().checked_mul(4).and_then(|n| n.checked_add(1)) else {
        unsafe { file_oomem(ms, bytes.len()) };
        return ptr::null();
    };
    let printable = unsafe { libc::realloc(state.output.printable.cast(), size) }.cast::<u8>();
    if printable.is_null() {
        unsafe { file_oomem(ms, size) };
        return ptr::null();
    }
    state.output.printable = printable.cast();
    let mut cursor = printable;
    for &byte in bytes {
        if unsafe { libc::isprint(c_int::from(byte)) } != 0 {
            unsafe { cursor.write(byte) };
            cursor = unsafe { cursor.add(1) };
        } else {
            let escaped = [
                b'\\',
                b'0' + (byte >> 6),
                b'0' + ((byte >> 3) & 7),
                b'0' + (byte & 7),
            ];
            unsafe { ptr::copy_nonoverlapping(escaped.as_ptr(), cursor, escaped.len()) };
            cursor = unsafe { cursor.add(escaped.len()) };
        }
    }
    unsafe { cursor.write(0) };
    printable.cast()
}

pub(super) unsafe fn file_check_mem(ms: *mut magic_set, level: u32) -> c_int {
    let level = level as usize;
    let continuations = unsafe { &mut (*ms).continuations };
    if level >= continuations.len {
        let len = level + 20;
        let size = len * size_of::<Level>();
        let levels = unsafe { libc::realloc(continuations.levels.cast(), size) }.cast::<Level>();
        if levels.is_null() {
            unsafe { file_oomem(ms, size) };
            return -1;
        }
        unsafe {
            levels
                .add(continuations.len)
                .write_bytes(0, len - continuations.len)
        };
        *continuations = Continuations { len, levels };
    }
    let current = unsafe { &mut *continuations.levels.add(level) };
    current.matched = 0;
    current.last_match = 0;
    0
}

pub(super) unsafe fn level(ms: *mut magic_set, level: u32) -> *mut Level {
    unsafe { (*ms).continuations.levels.add(level as usize) }
}

pub(super) unsafe fn enter_named(ms: *mut magic_set) -> Option<(Continuations, u32)> {
    let state = unsafe { &mut *ms };
    let len = state.continuations.len;
    let levels = unsafe { libc::malloc(len * size_of::<Level>()) }.cast::<Level>();
    if levels.is_null() {
        let errno = std::io::Error::last_os_error()
            .raw_os_error()
            .unwrap_or(libc::ENOMEM);
        unsafe { file_error!(ms, errno, c"can't allocate continuation".as_ptr()) };
        return None;
    }
    unsafe { ptr::copy_nonoverlapping(state.continuations.levels, levels, len) };
    let saved = std::mem::replace(&mut state.continuations, Continuations { len, levels });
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
    unsafe { libc::free(state.continuations.levels.cast()) };
    state.continuations = saved;
    state.offset = offset;
    state.end_offset = end_offset;
}

pub(super) unsafe fn has_error(ms: *const magic_set) -> bool {
    unsafe { (*ms).event_flags & HAD_ERROR != 0 }
}

pub(super) unsafe fn clear_output(ms: *mut magic_set) {
    let output = unsafe { &mut (*ms).output };
    unsafe { libc::free(output.buffer.cast()) };
    output.buffer = ptr::null_mut();
    output.len = 0;
}

pub(super) unsafe fn append_output(ms: *mut magic_set, bytes: &[u8]) -> bool {
    let output = unsafe { &mut (*ms).output };
    // The first printf retained its reported length, even with an embedded
    // NUL. Subsequent appends used "%s%s" and therefore stopped at each NUL.
    let (prefix, bytes) = if output.buffer.is_null() {
        (0, bytes)
    } else {
        (
            unsafe { CStr::from_ptr(output.buffer) }.to_bytes().len(),
            bytes.split(|&byte| byte == 0).next().unwrap_or_default(),
        )
    };
    let len = prefix + bytes.len();
    let buffer = unsafe { libc::realloc(output.buffer.cast(), len + 1) }.cast::<u8>();
    if buffer.is_null() {
        return false;
    }
    unsafe {
        ptr::copy_nonoverlapping(bytes.as_ptr(), buffer.add(prefix), bytes.len());
        buffer.add(len).write(0);
    }
    output.buffer = buffer.cast();
    output.len = len;
    true
}

pub(super) unsafe fn set_error(ms: *mut magic_set, errno: c_int) {
    unsafe {
        (*ms).event_flags |= HAD_ERROR;
        (*ms).error = errno;
    }
}

pub(super) unsafe fn printed_len(ms: *mut magic_set) -> usize {
    unsafe { (*ms).output.len }
}

pub(super) unsafe fn output(ms: *mut magic_set) -> *mut c_char {
    unsafe { (*ms).output.buffer }
}

pub(super) unsafe fn trim_separator(ms: *mut magic_set) {
    let buffer = unsafe { output(ms) };
    if !buffer.is_null() {
        let bytes = unsafe { CStr::from_ptr(buffer) }.to_bytes();
        if bytes.len() > 3 && bytes.ends_with(b"\n- ") {
            unsafe { buffer.add(bytes.len() - 3).write(0) };
        }
    }
}

pub(super) struct SavedOutput {
    buffer: *mut c_char,
    len: usize,
    offset: u32,
}

pub(super) unsafe fn push_buffer(ms: *mut magic_set) -> Option<SavedOutput> {
    let state = unsafe { &mut *ms };
    if state.event_flags & HAD_ERROR != 0 {
        return None;
    }
    Some(SavedOutput {
        buffer: std::mem::replace(&mut state.output.buffer, ptr::null_mut()),
        len: std::mem::take(&mut state.output.len),
        offset: std::mem::take(&mut state.offset),
    })
}

pub(super) unsafe fn pop_buffer(ms: *mut magic_set, saved: SavedOutput) -> *mut c_char {
    let state = unsafe { &mut *ms };
    if state.event_flags & HAD_ERROR != 0 {
        unsafe { libc::free(saved.buffer.cast()) };
        return ptr::null_mut();
    }
    state.output.len = saved.len;
    state.offset = saved.offset;
    std::mem::replace(&mut state.output.buffer, saved.buffer)
}
