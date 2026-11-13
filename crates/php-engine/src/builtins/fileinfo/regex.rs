//! Fileinfo's byte-oriented regular expressions.

use std::ptr::{self, NonNull};

use pcre2_sys::{
    PCRE2_CASELESS, PCRE2_ERROR_NOMATCH, PCRE2_MULTILINE, pcre2_code_8, pcre2_code_free_8,
    pcre2_compile_8, pcre2_get_ovector_pointer_8, pcre2_match_8, pcre2_match_data_8,
    pcre2_match_data_create_from_pattern_8, pcre2_match_data_free_8,
};

struct Pattern(NonNull<pcre2_code_8>);

impl Pattern {
    fn compile(pattern: &[u8], options: u32) -> Option<Self> {
        // Match libmagic's conversion to a delimited PHP pattern. The C
        // bridge passed these escapes through to the underlying compiler.
        let mut escaped = Vec::with_capacity(pattern.len() * 4);
        for &byte in pattern {
            match byte {
                b'~' => escaped.extend_from_slice(b"\\~"),
                0 => escaped.extend_from_slice(br"\x00"),
                _ => escaped.push(byte),
            }
        }
        let mut error = 0;
        let mut offset = 0;
        NonNull::new(unsafe {
            pcre2_compile_8(
                escaped.as_ptr(),
                escaped.len(),
                options,
                &mut error,
                &mut offset,
                ptr::null_mut(),
            )
        })
        .map(Self)
    }
}

impl Drop for Pattern {
    fn drop(&mut self) {
        unsafe { pcre2_code_free_8(self.0.as_ptr()) };
    }
}

struct MatchData(NonNull<pcre2_match_data_8>);

impl Drop for MatchData {
    fn drop(&mut self) {
        unsafe { pcre2_match_data_free_8(self.0.as_ptr()) };
    }
}

pub(super) fn find(
    pattern: &[u8],
    input: &[u8],
    caseless: bool,
) -> Result<Option<(usize, usize)>, ()> {
    let options = PCRE2_MULTILINE | if caseless { PCRE2_CASELESS } else { 0 };
    let pattern = Pattern::compile(pattern, options).ok_or(())?;
    let data = NonNull::new(unsafe {
        pcre2_match_data_create_from_pattern_8(pattern.0.as_ptr(), ptr::null_mut())
    })
    .map(MatchData)
    .ok_or(())?;
    let status = unsafe {
        pcre2_match_8(
            pattern.0.as_ptr(),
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
            Ok(Some((start, end.saturating_sub(start))))
        }
        _ => Err(()),
    }
}

pub(super) fn validate(pattern: &[u8]) -> bool {
    Pattern::compile(pattern, 0).is_some()
}
