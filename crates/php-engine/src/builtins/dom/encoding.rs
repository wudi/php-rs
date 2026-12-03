//! libxml character encoding handlers for application strings.

use super::ffi;
use std::ffi::{CString, c_int, c_void};
use std::ptr::NonNull;

pub(crate) struct Encoding(NonNull<c_void>);

struct Buffer(NonNull<ffi::xmlBuffer>);

impl Buffer {
    fn new() -> Option<Self> {
        NonNull::new(unsafe { ffi::xmlBufferCreate() }).map(Self)
    }
}

impl Drop for Buffer {
    fn drop(&mut self) {
        unsafe { ffi::xmlBufferFree(self.0.as_ptr()) }
    }
}

impl Encoding {
    pub(crate) fn find(label: &[u8]) -> Option<Self> {
        let label = CString::new(label.split(|&byte| byte == 0).next()?).ok()?;
        NonNull::new(unsafe { ffi::xmlFindCharEncodingHandler(label.as_ptr()) }).map(Self)
    }

    pub(crate) fn to_utf8(&self, bytes: &[u8]) -> Option<Vec<u8>> {
        self.convert(bytes, ffi::xmlCharEncInFunc)
    }

    pub(crate) fn encode_utf8(&self, bytes: &[u8]) -> Option<Vec<u8>> {
        self.convert(bytes, ffi::xmlCharEncOutFunc)
    }

    fn convert(
        &self,
        bytes: &[u8],
        conversion: unsafe extern "C" fn(
            *mut c_void,
            *mut ffi::xmlBuffer,
            *mut ffi::xmlBuffer,
        ) -> c_int,
    ) -> Option<Vec<u8>> {
        if bytes.is_empty() {
            return Some(Vec::new());
        }
        let length = c_int::try_from(bytes.len()).ok()?;
        let input = Buffer::new()?;
        let out = Buffer::new()?;
        // The buffers own their libxml storage. xmlBufferAdd copies the input.
        if unsafe { ffi::xmlBufferAdd(input.0.as_ptr(), bytes.as_ptr(), length) } != 0 {
            return None;
        }
        if unsafe { conversion(self.0.as_ptr(), out.0.as_ptr(), input.0.as_ptr()) } < 0 {
            return None;
        }
        // ext/soap constructs a PHP string from this NUL-terminated result.
        let result = unsafe { ffi::xmlBufferContent(out.0.as_ptr()) };
        if result.is_null() {
            return Some(Vec::new());
        }
        Some(
            unsafe { std::ffi::CStr::from_ptr(result.cast()) }
                .to_bytes()
                .to_vec(),
        )
    }
}

impl Drop for Encoding {
    fn drop(&mut self) {
        unsafe { ffi::xmlCharEncCloseFunc(self.0.as_ptr()) };
    }
}
