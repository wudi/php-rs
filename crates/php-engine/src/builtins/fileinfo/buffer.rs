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

//! Borrowed rule input and lazily owned end-of-file storage.

#![forbid(unsafe_code)]

use std::cell::OnceCell;
use std::os::fd::BorrowedFd;

#[derive(Clone, Copy)]
pub(super) struct FileInfo<'a> {
    pub(super) fd: BorrowedFd<'a>,
    pub(super) mode: libc::mode_t,
    pub(super) size: libc::off_t,
}

pub(super) struct Buffer<'a> {
    file: Option<FileInfo<'a>>,
    front: Option<&'a [u8]>,
    // Once initialized, storage cannot move or disappear while a view borrows it.
    // Err retains the old BAD_SIZE failure state. Empty tails have no input.
    tail: OnceCell<Result<Vec<u8>, ()>>,
}

impl<'a> Buffer<'a> {
    pub(super) fn new(file: Option<FileInfo<'a>>, front: &'a [u8]) -> Self {
        Self::from_optional(file, Some(front))
    }

    fn from_optional(file: Option<FileInfo<'a>>, front: Option<&'a [u8]>) -> Self {
        Self {
            file,
            front,
            tail: OnceCell::new(),
        }
    }

    pub(super) fn mode(&self) -> libc::mode_t {
        self.file.map_or(0, |file| file.mode)
    }

    pub(super) fn descriptor(&self) -> Option<BorrowedFd<'_>> {
        self.file.map(|file| file.fd)
    }

    pub(super) fn input(&self) -> Option<&[u8]> {
        self.front
    }

    pub(super) fn debug_parts(&self) -> (*const u8, usize, usize) {
        let front = self.front.unwrap_or_default();
        let tail = match self.tail.get() {
            None => 0,
            Some(Ok(bytes)) => bytes.len(),
            Some(Err(())) => libc::c_ulong::MAX as usize,
        };
        (
            self.front.map_or(std::ptr::null(), |bytes| bytes.as_ptr()),
            front.len(),
            tail,
        )
    }

    pub(super) fn with_contents<'b>(&'b self, bytes: &'b [u8]) -> Buffer<'b> {
        Buffer::new(self.file, bytes)
    }

    fn load_tail(&self) -> Result<Vec<u8>, ()> {
        let file = self.file.ok_or(())?;
        if file.mode & libc::S_IFMT != libc::S_IFREG {
            return Err(());
        }
        let len = self.front.unwrap_or_default().len().min(file.size as usize);
        if len == 0 {
            return Ok(Vec::new());
        }
        // Replaces libc malloc, which was outside the PHP request heap.
        let _pause = crate::mem::pause();
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(len).map_err(|_| ())?;
        bytes.resize(len, 0);
        let offset = file.size - len as libc::off_t;
        if !super::buffer_native::read_tail(file.fd, offset, &mut bytes) {
            return Err(());
        }
        Ok(bytes)
    }

    pub(super) fn fill(&self) -> bool {
        self.tail.get_or_init(|| self.load_tail()).is_ok()
    }

    pub(super) fn tail_view(&self, distance: usize) -> Option<(Option<&[u8]>, usize)> {
        let bytes = self.tail.get()?.as_ref().ok()?;
        let start = bytes.len().checked_sub(distance)?;
        Some(((!bytes.is_empty()).then_some(bytes.as_slice()), start))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::{File, OpenOptions};
    use std::io::{Seek, SeekFrom, Write};
    use std::os::fd::{AsFd, AsRawFd};
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn file(bytes: &[u8]) -> File {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "php-rs-fileinfo-buffer-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&path)
            .unwrap();
        std::fs::remove_file(path).unwrap();
        file.write_all(bytes).unwrap();
        file
    }

    fn descriptor(file: &File, size: i64) -> FileInfo<'_> {
        FileInfo {
            fd: file.as_fd(),
            mode: libc::S_IFREG | 0o600,
            size,
        }
    }

    #[test]
    fn loaded_tail_retains_bytes_and_cursor_without_php_heap_charges() {
        crate::mem::calibrate();
        let file = file(b"front-tail");
        let buffer = Buffer::new(Some(descriptor(&file, 10)), b"front");
        let before = crate::mem::usage_now();
        assert!(buffer.fill());
        let (tail, start) = buffer.tail_view(3).unwrap();
        assert_eq!(tail, Some(b"-tail".as_slice()));
        assert_eq!(start, 2);
        assert_eq!(crate::mem::usage_now(), before);
        let mut writer = &file;
        assert_eq!(writer.stream_position().unwrap(), 10);
        writer.seek(SeekFrom::Start(5)).unwrap();
        writer.write_all(b"other").unwrap();
        writer.seek(SeekFrom::Start(0)).unwrap();
        assert!(buffer.fill());
        assert_eq!(buffer.tail_view(0).unwrap().0, tail);
        assert_eq!(writer.stream_position().unwrap(), 0);
        assert!(buffer.tail_view(6).is_none());
        drop(buffer);
        assert_eq!(crate::mem::usage_now(), before);
    }

    #[test]
    fn empty_tail_is_absent_while_empty_front_is_present_and_subinputs_borrow_file() {
        let file = file(b"abc");
        let empty = Buffer::new(Some(descriptor(&file, 3)), b"");
        assert_eq!(empty.input(), Some(b"".as_slice()));
        assert!(empty.fill());
        assert_eq!(empty.tail_view(0), Some((None, 0)));
        assert!(empty.tail_view(1).is_none());
        let sub = empty.with_contents(b"xy");
        assert_eq!(
            sub.descriptor().unwrap().as_raw_fd(),
            empty.descriptor().unwrap().as_raw_fd()
        );
        assert_eq!(sub.mode(), empty.mode());
        assert!(sub.fill());
        assert_eq!(sub.tail_view(1), Some((Some(b"bc".as_slice()), 1)));
        let memory = Buffer::new(None, b"abc");
        assert!(!memory.fill());
        assert!(!memory.fill());
        assert!(memory.tail_view(0).is_none());
    }

    #[test]
    fn short_read_failure_stays_failed_after_file_grows() {
        let file = file(b"abc");
        let buffer = Buffer::new(Some(descriptor(&file, 6)), b"abcdef");
        assert!(!buffer.fill());
        assert_eq!(buffer.debug_parts().2, libc::c_ulong::MAX as usize);
        let mut writer = &file;
        writer.write_all(b"def").unwrap();
        writer.seek(SeekFrom::Start(1)).unwrap();
        assert!(!buffer.fill());
        assert!(buffer.tail_view(0).is_none());
        assert_eq!(writer.stream_position().unwrap(), 1);
    }
}
