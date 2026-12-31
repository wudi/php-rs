//! Safe wrappers around the enchant-2 shim. All `unsafe` stays in this file.
//!
//! enchant, GLib and the spelling backends are process-global and not
//! thread-safe. php-rs FPM workers share one process, so every call takes
//! `LOCK` before entering the C library.
//!
//! [`Broker`] and [`Dict`] own the C handles. A dictionary holds an `Rc` to
//! its broker, so the dictionary is always freed first.

use std::cell::Cell;
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::ptr::NonNull;
use std::rc::Rc;
use std::sync::{Mutex, MutexGuard, OnceLock};

static LOCK: Mutex<()> = Mutex::new(());

fn lock() -> MutexGuard<'static, ()> {
    LOCK.lock().unwrap_or_else(|poison| poison.into_inner())
}

fn word_ptr(word: &[u8]) -> *const c_char {
    if word.is_empty() {
        c"".as_ptr()
    } else {
        word.as_ptr() as *const c_char
    }
}

#[repr(C)]
struct RawBroker {
    _opaque: [u8; 0],
}

#[repr(C)]
struct RawDict {
    _opaque: [u8; 0],
}

type DescribeCb = unsafe extern "C" fn(*const c_char, *const c_char, *const c_char, *mut c_void);
type ListCb =
    unsafe extern "C" fn(*const c_char, *const c_char, *const c_char, *const c_char, *mut c_void);

unsafe extern "C" {
    fn phprs_enchant_get_version() -> *const c_char;
    fn phprs_enchant_broker_init() -> *mut RawBroker;
    fn phprs_enchant_broker_free(broker: *mut RawBroker);
    fn phprs_enchant_broker_get_error(broker: *mut RawBroker) -> *const c_char;
    fn phprs_enchant_broker_request_dict(
        broker: *mut RawBroker,
        tag: *const c_char,
    ) -> *mut RawDict;
    fn phprs_enchant_broker_request_pwl_dict(
        broker: *mut RawBroker,
        pwl: *const c_char,
    ) -> *mut RawDict;
    fn phprs_enchant_broker_free_dict(broker: *mut RawBroker, dict: *mut RawDict);
    fn phprs_enchant_broker_dict_exists(broker: *mut RawBroker, tag: *const c_char) -> c_int;
    fn phprs_enchant_broker_set_ordering(
        broker: *mut RawBroker,
        tag: *const c_char,
        ordering: *const c_char,
    );
    fn phprs_enchant_broker_describe(broker: *mut RawBroker, cb: DescribeCb, ud: *mut c_void);
    fn phprs_enchant_broker_list_dicts(broker: *mut RawBroker, cb: ListCb, ud: *mut c_void);
    fn phprs_enchant_dict_check(dict: *mut RawDict, word: *const c_char, len: isize) -> c_int;
    fn phprs_enchant_dict_suggest(
        dict: *mut RawDict,
        word: *const c_char,
        len: isize,
        n: *mut usize,
    ) -> *mut *mut c_char;
    fn phprs_enchant_dict_free_string_list(dict: *mut RawDict, list: *mut *mut c_char);
    fn phprs_enchant_dict_add(dict: *mut RawDict, word: *const c_char, len: isize);
    fn phprs_enchant_dict_remove(dict: *mut RawDict, word: *const c_char, len: isize);
    fn phprs_enchant_dict_add_to_session(dict: *mut RawDict, word: *const c_char, len: isize);
    fn phprs_enchant_dict_remove_from_session(dict: *mut RawDict, word: *const c_char, len: isize);
    fn phprs_enchant_dict_is_added(dict: *mut RawDict, word: *const c_char, len: isize) -> c_int;
    fn phprs_enchant_dict_store_replacement(
        dict: *mut RawDict,
        mis: *const c_char,
        mis_len: isize,
        cor: *const c_char,
        cor_len: isize,
    );
    fn phprs_enchant_dict_get_error(dict: *mut RawDict) -> *const c_char;
    fn phprs_enchant_dict_describe(dict: *mut RawDict, cb: ListCb, ud: *mut c_void);
}

fn cstr_bytes(ptr: *const c_char) -> Vec<u8> {
    if ptr.is_null() {
        return Vec::new();
    }
    unsafe { CStr::from_ptr(ptr) }.to_bytes().to_vec()
}

fn opt_cstr(ptr: *const c_char) -> Option<Vec<u8>> {
    if ptr.is_null() {
        None
    } else {
        Some(cstr_bytes(ptr))
    }
}

fn cstring(bytes: &[u8]) -> Option<CString> {
    CString::new(bytes).ok()
}

pub(super) fn version() -> Vec<u8> {
    let _guard = lock();
    cstr_bytes(unsafe { phprs_enchant_get_version() })
}

pub(super) fn version_static() -> &'static [u8] {
    static VERSION: OnceLock<Vec<u8>> = OnceLock::new();
    VERSION.get_or_init(version)
}

pub(super) struct Info {
    pub lang: Vec<u8>,
    pub name: Vec<u8>,
    pub desc: Vec<u8>,
    pub file: Vec<u8>,
}

unsafe extern "C" fn collect_provider(
    name: *const c_char,
    desc: *const c_char,
    file: *const c_char,
    ud: *mut c_void,
) {
    let list = unsafe { &mut *(ud as *mut Vec<Info>) };
    list.push(Info {
        lang: Vec::new(),
        name: cstr_bytes(name),
        desc: cstr_bytes(desc),
        file: cstr_bytes(file),
    });
}

unsafe extern "C" fn collect_info(
    lang: *const c_char,
    name: *const c_char,
    desc: *const c_char,
    file: *const c_char,
    ud: *mut c_void,
) {
    let list = unsafe { &mut *(ud as *mut Vec<Info>) };
    list.push(Info {
        lang: cstr_bytes(lang),
        name: cstr_bytes(name),
        desc: cstr_bytes(desc),
        file: cstr_bytes(file),
    });
}

pub(super) struct Broker {
    ptr: NonNull<RawBroker>,
    open_dicts: Cell<i32>,
}

impl Broker {
    pub(super) fn init() -> Option<Rc<Self>> {
        let _guard = lock();
        let ptr = NonNull::new(unsafe { phprs_enchant_broker_init() })?;
        Some(Rc::new(Self {
            ptr,
            open_dicts: Cell::new(0),
        }))
    }

    pub(super) fn open_dicts(&self) -> i32 {
        self.open_dicts.get()
    }

    pub(super) fn get_error(&self) -> Option<Vec<u8>> {
        let _guard = lock();
        opt_cstr(unsafe { phprs_enchant_broker_get_error(self.ptr.as_ptr()) })
    }

    pub(super) fn request_dict(self: &Rc<Self>, tag: &[u8]) -> Option<Dict> {
        let tag = cstring(tag)?;
        let _guard = lock();
        let ptr = NonNull::new(unsafe {
            phprs_enchant_broker_request_dict(self.ptr.as_ptr(), tag.as_ptr())
        })?;
        self.open_dicts.set(self.open_dicts.get() + 1);
        Some(Dict {
            ptr,
            broker: Rc::clone(self),
        })
    }

    pub(super) fn request_pwl_dict(self: &Rc<Self>, pwl: &[u8]) -> Option<Dict> {
        let pwl = cstring(pwl)?;
        let _guard = lock();
        let ptr = NonNull::new(unsafe {
            phprs_enchant_broker_request_pwl_dict(self.ptr.as_ptr(), pwl.as_ptr())
        })?;
        self.open_dicts.set(self.open_dicts.get() + 1);
        Some(Dict {
            ptr,
            broker: Rc::clone(self),
        })
    }

    pub(super) fn dict_exists(&self, tag: &[u8]) -> bool {
        let Some(tag) = cstring(tag) else {
            return false;
        };
        let _guard = lock();
        unsafe { phprs_enchant_broker_dict_exists(self.ptr.as_ptr(), tag.as_ptr()) != 0 }
    }

    pub(super) fn set_ordering(&self, tag: &[u8], ordering: &[u8]) {
        let (Some(tag), Some(ordering)) = (cstring(tag), cstring(ordering)) else {
            return;
        };
        let _guard = lock();
        unsafe {
            phprs_enchant_broker_set_ordering(self.ptr.as_ptr(), tag.as_ptr(), ordering.as_ptr())
        }
    }

    pub(super) fn describe(&self) -> Vec<Info> {
        let mut list = Vec::new();
        let _guard = lock();
        unsafe {
            phprs_enchant_broker_describe(
                self.ptr.as_ptr(),
                collect_provider,
                &mut list as *mut _ as *mut c_void,
            );
        }
        list
    }

    pub(super) fn list_dicts(&self) -> Vec<Info> {
        let mut list = Vec::new();
        let _guard = lock();
        unsafe {
            phprs_enchant_broker_list_dicts(
                self.ptr.as_ptr(),
                collect_info,
                &mut list as *mut _ as *mut c_void,
            );
        }
        list
    }
}

impl Drop for Broker {
    fn drop(&mut self) {
        let _guard = lock();
        unsafe { phprs_enchant_broker_free(self.ptr.as_ptr()) }
    }
}

pub(super) struct Dict {
    ptr: NonNull<RawDict>,
    broker: Rc<Broker>,
}

impl Dict {
    pub(super) fn check(&self, word: &[u8]) -> i32 {
        let _guard = lock();
        unsafe { phprs_enchant_dict_check(self.ptr.as_ptr(), word_ptr(word), word.len() as isize) }
    }

    pub(super) fn suggest(&self, word: &[u8]) -> Vec<Vec<u8>> {
        let mut n = 0usize;
        let _guard = lock();
        let list = unsafe {
            phprs_enchant_dict_suggest(
                self.ptr.as_ptr(),
                word_ptr(word),
                word.len() as isize,
                &mut n,
            )
        };
        let mut out = Vec::new();
        if !list.is_null() {
            if n > 0 {
                for i in 0..n {
                    let ptr = unsafe { *list.add(i) };
                    out.push(cstr_bytes(ptr));
                }
            }
            unsafe { phprs_enchant_dict_free_string_list(self.ptr.as_ptr(), list) }
        }
        out
    }

    pub(super) fn add(&self, word: &[u8]) {
        let _guard = lock();
        unsafe { phprs_enchant_dict_add(self.ptr.as_ptr(), word_ptr(word), word.len() as isize) }
    }

    pub(super) fn remove(&self, word: &[u8]) {
        let _guard = lock();
        unsafe { phprs_enchant_dict_remove(self.ptr.as_ptr(), word_ptr(word), word.len() as isize) }
    }

    pub(super) fn add_to_session(&self, word: &[u8]) {
        let _guard = lock();
        unsafe {
            phprs_enchant_dict_add_to_session(
                self.ptr.as_ptr(),
                word_ptr(word),
                word.len() as isize,
            )
        }
    }

    pub(super) fn remove_from_session(&self, word: &[u8]) {
        let _guard = lock();
        unsafe {
            phprs_enchant_dict_remove_from_session(
                self.ptr.as_ptr(),
                word_ptr(word),
                word.len() as isize,
            )
        }
    }

    pub(super) fn is_added(&self, word: &[u8]) -> bool {
        let _guard = lock();
        unsafe {
            phprs_enchant_dict_is_added(self.ptr.as_ptr(), word_ptr(word), word.len() as isize) != 0
        }
    }

    pub(super) fn store_replacement(&self, mis: &[u8], cor: &[u8]) {
        let _guard = lock();
        unsafe {
            phprs_enchant_dict_store_replacement(
                self.ptr.as_ptr(),
                word_ptr(mis),
                mis.len() as isize,
                word_ptr(cor),
                cor.len() as isize,
            )
        }
    }

    pub(super) fn get_error(&self) -> Option<Vec<u8>> {
        let _guard = lock();
        opt_cstr(unsafe { phprs_enchant_dict_get_error(self.ptr.as_ptr()) })
    }

    pub(super) fn describe(&self) -> Info {
        let mut list = Vec::new();
        let _guard = lock();
        unsafe {
            phprs_enchant_dict_describe(
                self.ptr.as_ptr(),
                collect_info,
                &mut list as *mut _ as *mut c_void,
            );
        }
        list.pop().unwrap_or(Info {
            lang: Vec::new(),
            name: Vec::new(),
            desc: Vec::new(),
            file: Vec::new(),
        })
    }
}

impl Drop for Dict {
    fn drop(&mut self) {
        {
            let _guard = lock();
            unsafe { phprs_enchant_broker_free_dict(self.broker.ptr.as_ptr(), self.ptr.as_ptr()) }
        }
        self.broker.open_dicts.set(self.broker.open_dicts.get() - 1);
    }
}
