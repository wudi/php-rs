//! Owned PCRE2 handles and foreign match spans at the actual C ABI boundary.
#![deny(unsafe_code)]
use pcre2_sys::*;
use std::ptr::{self, NonNull};

pub(super) struct Pattern(NonNull<pcre2_code_8>);
impl Pattern {
    #[allow(unsafe_code)]
    pub(super) fn compile(bytes: &[u8], options: u32) -> Option<Self> {
        let mut error = 0;
        let mut offset = 0;
        NonNull::new(unsafe {
            pcre2_compile_8(
                bytes.as_ptr(),
                bytes.len(),
                options,
                &mut error,
                &mut offset,
                ptr::null_mut(),
            )
        })
        .map(Self)
    }

    // PCRE2 owns both handles and the ovector. A positive match provides at least
    // the whole-match start/end pair, valid until MatchData's C destructor runs.
    #[allow(unsafe_code)]
    pub(super) fn find(&self, input: &[u8]) -> Result<Option<(usize, usize)>, ()> {
        let data = NonNull::new(unsafe {
            pcre2_match_data_create_from_pattern_8(self.0.as_ptr(), ptr::null_mut())
        })
        .map(MatchData)
        .ok_or(())?;
        let status = unsafe {
            pcre2_match_8(
                self.0.as_ptr(),
                input.as_ptr(),
                input.len(),
                0,
                0,
                data.0.as_ptr(),
                ptr::null_mut(),
            )
        };
        match status {
            PCRE2_ERROR_NOMATCH => Ok(None),
            1.. => {
                let span = unsafe { pcre2_get_ovector_pointer_8(data.0.as_ptr()) };
                let start = unsafe { span.read() };
                let end = unsafe { span.add(1).read() };
                if start > end || end > input.len() {
                    return Err(());
                }
                Ok(Some((start, end - start)))
            }
            _ => Err(()),
        }
    }
}
impl Drop for Pattern {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        unsafe { pcre2_code_free_8(self.0.as_ptr()) };
    }
}
struct MatchData(NonNull<pcre2_match_data_8>);
impl Drop for MatchData {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        unsafe { pcre2_match_data_free_8(self.0.as_ptr()) };
    }
}
