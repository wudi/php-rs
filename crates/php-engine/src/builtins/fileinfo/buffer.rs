/*
 * Copyright (c) Christos Zoulas 2017.
 * All Rights Reserved.
 *
 * Redistribution and use in source and binary forms, with or without
 * modification, are permitted provided that the following conditions
 * are met:
 * 1. Redistributions of source code must retain the above copyright
 *    notice immediately at the beginning of the file, without modification,
 *    this list of conditions, and the following disclaimer.
 * 2. Redistributions in binary form must reproduce the above copyright
 *    notice, this list of conditions and the following disclaimer in the
 *    documentation and/or other materials provided with the distribution.
 *
 * THIS SOFTWARE IS PROVIDED BY THE AUTHOR AND CONTRIBUTORS ``AS IS'' AND
 * ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE
 * IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE
 * ARE DISCLAIMED. IN NO EVENT SHALL THE AUTHOR OR CONTRIBUTORS BE LIABLE FOR
 * ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL
 * DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS
 * OR SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION)
 * HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT
 * LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY
 * OUT OF THE USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF
 * SUCH DAMAGE.
 */

//! File buffers shared with the remaining libmagic rules.

use std::ffi::{c_int, c_void};
use std::ptr;

const BAD_SIZE: usize = libc::c_ulong::MAX as usize;

/// Layout shared with libmagic/file.h. The end-of-file buffer uses libc
/// allocation because the C evaluator also constructs and copies this type.
#[repr(C)]
pub(super) struct Buffer {
    fd: c_int,
    stat: libc::stat,
    front: *const c_void,
    front_len: usize,
    end_offset: libc::off_t,
    end: *mut c_void,
    end_len: usize,
}

impl Buffer {
    pub(super) fn mode(&self) -> libc::mode_t {
        self.stat.st_mode
    }

    pub(super) fn input_parts(&self) -> (c_int, *const u8, usize) {
        (self.fd, self.front.cast(), self.front_len)
    }

    pub(super) fn debug_parts(&self) -> (*const c_void, usize, usize) {
        (self.front, self.front_len, self.end_len)
    }

    /// # Safety
    /// Source must point to a live buffer. The returned buffer borrows the
    /// source descriptor and the bytes, which must outlive its use.
    pub(super) unsafe fn with_contents(source: *const Self, bytes: &[u8]) -> Self {
        Self::new(
            unsafe { (*source).fd },
            unsafe { ptr::addr_of!((*source).stat).read() },
            bytes.as_ptr().cast(),
            bytes.len(),
        )
    }

    /// The source must remain live while the view is used.
    pub(super) unsafe fn front_view(source: *const Self) -> Self {
        let source = unsafe { &*source };
        Self::new(
            -1,
            unsafe { std::mem::zeroed() },
            source.front,
            source.front_len,
        )
    }

    /// The source must remain live with its tail loaded while the view is used.
    pub(super) unsafe fn tail_view(source: *const Self, distance: usize) -> Option<(Self, usize)> {
        let source = unsafe { &*source };
        let start = source.end_len.checked_sub(distance)?;
        let view = Self::new(
            -1,
            unsafe { std::mem::zeroed() },
            source.end,
            source.end_len,
        );
        Some((view, start))
    }

    fn new(fd: c_int, stat: libc::stat, front: *const c_void, front_len: usize) -> Self {
        Self {
            fd,
            stat,
            front,
            front_len,
            end_offset: 0,
            end: ptr::null_mut(),
            end_len: 0,
        }
    }
}

/// # Safety
/// Buffer must point to writable storage. A non-null stat must point to
/// initialized metadata. The data must remain readable for the buffer's use.
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn buffer_init(
    buffer: *mut Buffer,
    fd: c_int,
    stat: *const libc::stat,
    data: *const c_void,
    len: usize,
) {
    let metadata = if stat.is_null() {
        let mut metadata: libc::stat = unsafe { std::mem::zeroed() };
        if fd != -1 && unsafe { libc::fstat(fd, &mut metadata) } == -1 {
            metadata = unsafe { std::mem::zeroed() };
        }
        metadata
    } else {
        unsafe { stat.read() }
    };
    unsafe { buffer.write(Buffer::new(fd, metadata, data, len)) };
}

/// # Safety
/// Buffer must point to initialized, exclusively accessible storage.
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn buffer_fini(buffer: *mut Buffer) {
    let buffer = unsafe { &mut *buffer };
    unsafe { libc::free(buffer.end) };
    buffer.end = ptr::null_mut();
    buffer.end_len = 0;
}

fn load_tail(buffer: &mut Buffer) -> bool {
    if buffer.stat.st_mode & libc::S_IFMT != libc::S_IFREG {
        return false;
    }
    let len = buffer.front_len.min(buffer.stat.st_size as usize);
    if len == 0 {
        return true;
    }
    let end = unsafe { libc::malloc(len) };
    if end.is_null() {
        return false;
    }

    buffer.end_offset = buffer.stat.st_size - len as libc::off_t;
    if unsafe { libc::lseek(buffer.fd, buffer.end_offset, libc::SEEK_SET) } == -1
        || unsafe { libc::read(buffer.fd, end, len) } != len as isize
    {
        unsafe { libc::free(end) };
        return false;
    }
    buffer.end = end;
    buffer.end_len = len;
    true
}

/// # Safety
/// Buffer must point to initialized, exclusively accessible storage.
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn buffer_fill(buffer: *mut Buffer) -> c_int {
    let buffer = unsafe { &mut *buffer };
    if buffer.end_len != 0 {
        return -c_int::from(buffer.end_len == BAD_SIZE);
    }
    if load_tail(buffer) {
        0
    } else {
        buffer.end_len = BAD_SIZE;
        -1
    }
}
