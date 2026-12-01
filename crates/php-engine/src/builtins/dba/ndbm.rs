//! The native macOS NDBM implementation supplied by libSystem.
use libc::{c_char, c_int, c_void, mode_t};
use std::ffi::CString;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::ptr::NonNull;

#[repr(C)]
struct Datum {
    data: *mut c_void,
    size: usize,
}

impl Datum {
    fn input(bytes: &[u8]) -> Self {
        Self {
            data: bytes.as_ptr().cast_mut().cast(),
            size: bytes.len(),
        }
    }

    fn copy(self) -> Option<Vec<u8>> {
        let ptr = NonNull::new(self.data.cast::<u8>())?;
        if self.size > isize::MAX as usize {
            return None;
        }
        // The library owns the result until the next DBM call.
        Some(unsafe { std::slice::from_raw_parts(ptr.as_ptr(), self.size) }.to_vec())
    }
}

unsafe extern "C" {
    fn dbm_open(path: *const c_char, flags: c_int, mode: mode_t) -> *mut c_void;
    fn dbm_close(db: *mut c_void);
    fn dbm_fetch(db: *mut c_void, key: Datum) -> Datum;
    fn dbm_store(db: *mut c_void, key: Datum, value: Datum, flag: c_int) -> c_int;
    fn dbm_delete(db: *mut c_void, key: Datum) -> c_int;
    fn dbm_firstkey(db: *mut c_void) -> Datum;
    fn dbm_nextkey(db: *mut c_void) -> Datum;
}

pub(super) struct Database(NonNull<c_void>);

impl Database {
    pub(super) fn open(path: &Path, mode: u8, permission: u32) -> io::Result<Self> {
        let path = CString::new(path.as_os_str().as_bytes())?;
        let flags = match mode {
            b'r' => libc::O_RDONLY,
            b'w' => libc::O_RDWR,
            b'c' => libc::O_RDWR | libc::O_CREAT,
            b'n' => libc::O_RDWR | libc::O_CREAT | libc::O_TRUNC,
            _ => return Err(io::ErrorKind::InvalidInput.into()),
        };
        let db = unsafe { dbm_open(path.as_ptr(), flags, permission as mode_t) };
        NonNull::new(db)
            .map(Self)
            .ok_or_else(io::Error::last_os_error)
    }

    pub(super) fn fetch(&self, key: &[u8]) -> Option<Vec<u8>> {
        unsafe { dbm_fetch(self.0.as_ptr(), Datum::input(key)) }.copy()
    }

    pub(super) fn write(&mut self, key: &[u8], value: &[u8], insert: bool) -> bool {
        let flag = if insert { 0 } else { 1 };
        unsafe {
            dbm_store(
                self.0.as_ptr(),
                Datum::input(key),
                Datum::input(value),
                flag,
            ) == 0
        }
    }

    pub(super) fn delete(&mut self, key: &[u8]) -> bool {
        unsafe { dbm_delete(self.0.as_ptr(), Datum::input(key)) == 0 }
    }

    pub(super) fn keys(&self) -> Vec<Vec<u8>> {
        let mut key = unsafe { dbm_firstkey(self.0.as_ptr()) }.copy();
        let mut keys = Vec::new();
        while let Some(value) = key {
            keys.push(value);
            key = unsafe { dbm_nextkey(self.0.as_ptr()) }.copy();
        }
        keys
    }
}

impl Drop for Database {
    fn drop(&mut self) {
        unsafe {
            dbm_close(self.0.as_ptr());
        }
    }
}
