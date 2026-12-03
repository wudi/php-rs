//! Plumbing shared by ext/xmlreader and ext/xmlwriter: the
//! `_xml*_get_valid_file_path` resolver and the VM pointer libxml's I/O
//! callbacks need.

use std::cell::Cell;

use super::dom::ffi;
use super::fs;
use crate::vm::Vm;

/// `MAXPATHLEN`: `tsrm_realpath_r` and `expand_filepath` reject a longer path
/// (zend_virtual_cwd.c:1018), which is what makes xmlwriter's bug48204 fail.
pub const MAXPATHLEN: usize = libc::PATH_MAX as usize;

thread_local! {
    /// The interpreter, set while a libxml call that may reach an I/O callback
    /// runs (`xml.rs` does the same per parse).
    pub(super) static CB_VM: Cell<*mut std::ffi::c_void> = const { Cell::new(std::ptr::null_mut()) };
}

/// Restores the previous pointer on drop, so a nested entry point works.
pub struct VmGuard {
    prev: *mut std::ffi::c_void,
}

impl VmGuard {
    pub fn enter(vm: &mut Vm) -> VmGuard {
        VmGuard {
            prev: CB_VM.replace(std::ptr::from_mut(vm).cast()),
        }
    }
}

impl Drop for VmGuard {
    fn drop(&mut self) {
        CB_VM.set(self.prev);
    }
}

/// The interpreter inside a libxml callback.
pub fn cb_vm() -> Option<*mut std::ffi::c_void> {
    let p = CB_VM.with(|c| c.get());
    (!p.is_null()).then_some(p)
}

/// Drops libxml's generic error output for the enclosing call: libxml 2.14+
/// reports a failed I/O callback there ("I/O error : flush error"), which the
/// reference build's libxml 2.9 never did.
pub struct Quiet;

impl Default for Quiet {
    fn default() -> Self {
        Self::new()
    }
}

impl Quiet {
    pub fn new() -> Quiet {
        unsafe { ffi::php_xmlrw_quiet_errors(1) };
        Quiet
    }
}

impl Drop for Quiet {
    fn drop(&mut self) {
        unsafe { ffi::php_xmlrw_quiet_errors(0) };
    }
}

/// The bytes libxml sees: C stops at the first NUL, so a `string` argument with
/// an embedded NUL is truncated, exactly as the C extension's `char *` is.
pub fn cbuf(b: &[u8]) -> Vec<u8> {
    let mut v = b.split(|&c| c == 0).next().unwrap_or(b"").to_vec();
    v.push(0);
    v
}

/// `_xmlreader_get_valid_file_path` / `_xmlwriter_get_valid_file_path`
/// (php_xmlreader.c:274, php_xmlwriter.c:92): the path libxml should open, or
/// `None` when it cannot be resolved. `writer` adds the writer's extra checks
/// (an empty `file:///` remainder and a stat of the file's directory).
pub fn valid_file_path(vm: &Vm, source: &[u8], writer: bool) -> Option<Vec<u8>> {
    let mut path = source;
    let mut is_file_uri = false;
    let has_scheme =
        unsafe { ffi::php_xmlrw_uri_has_scheme(cbuf(source).as_ptr() as *const std::ffi::c_char) }
            != 0;
    if has_scheme {
        // libxml only supports localhost or an empty host in a file URI
        if path.len() >= 8 && path[..8].eq_ignore_ascii_case(b"file:///") {
            if writer && path.len() == 8 {
                return None;
            }
            is_file_uri = true;
            path = &path[7..];
        } else if path.len() >= 17 && path[..17].eq_ignore_ascii_case(b"file://localhost/") {
            if writer && path.len() == 17 {
                return None;
            }
            is_file_uri = true;
            path = &path[16..];
        }
    }
    if !has_scheme || is_file_uri {
        if path.len() >= MAXPATHLEN - 1 {
            return None;
        }
        let resolved = fs::expand_filepath(vm, path, None)?;
        if resolved.len() >= MAXPATHLEN - 1 {
            return None;
        }
        if writer {
            // the file's directory must exist; the file itself may not
            let mut dir = path.to_vec();
            if fs::zend_dirname(&mut dir) > 0 && std::fs::metadata(fs::os_path(&dir)).is_err() {
                return None;
            }
        }
        Some(resolved)
    } else {
        Some(source.to_vec())
    }
}

/// `xmlUnescapeString`-style percent decoding, used on a URI that names a
/// scheme (libxml's output handler) but not on a plain path.
pub fn unescape_uri(uri: &[u8]) -> Vec<u8> {
    crate::builtins::string::url_decode(uri, false)
}

/// Does `hay` contain `needle`?
pub fn contains(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}
