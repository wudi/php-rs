//! ext/uri: `Uri\Rfc3986\Uri` (RFC 3986) and `Uri\WhatWg\Url` (WHATWG).
//!
//! Both parsers are php-src's own vendored C libraries rather than
//! reimplementations: uriparser handles RFC 3986 and lexbor handles the WHATWG
//! URL standard (including IDNA and punycode). PHP's `ext/uri` is a thin
//! wrapper over them (`php_uri.c`, `uri_parser_{rfc3986,whatwg}.c`), so this
//! module mirrors that wrapper call for call.
//!
//! The objects are immutable value objects: a `with*()` method clones the
//! parsed C URI and mutates the clone.

use std::cell::Cell;
use std::ffi::{CStr, c_void};
use std::os::raw::{c_char, c_int, c_uint};
use std::rc::Rc;

use super::uri_ffi as ffi;
use super::{BuiltinClass, arg};
use crate::array::{Key, ZArray};
use crate::class::ClassEntry;
use crate::object::{Extra, SLOT_RO_INIT, ZObj};
use crate::vm::Vm;
use crate::vm::errors::{EX_CODE, EX_MESSAGE, EX_PREVIOUS, set_ex_prop};
use crate::zval::{ZStr, Zval};

const RFC_URI: &str = "Uri\\Rfc3986\\Uri";
const WHATWG_URL: &str = "Uri\\WhatWg\\Url";
const INVALID_URI_EXCEPTION: &str = "Uri\\InvalidUriException";
const INVALID_URL_EXCEPTION: &str = "Uri\\WhatWg\\InvalidUrlException";
const URI_ERROR: &str = "Uri\\UriError";

/// `php_uri_component_read_mode`: which representation of a component to read.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Raw,
    Ascii,
    Unicode,
}

/// `php_uri_property_name`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Comp {
    Scheme,
    UserInfo,
    Username,
    Password,
    Host,
    Port,
    Path,
    Query,
    Fragment,
}

/// `uri_get_debug_properties` order.
const DEBUG_PROPS: [(&[u8], Comp); 8] = [
    (b"scheme", Comp::Scheme),
    (b"username", Comp::Username),
    (b"password", Comp::Password),
    (b"host", Comp::Host),
    (b"port", Comp::Port),
    (b"path", Comp::Path),
    (b"query", Comp::Query),
    (b"fragment", Comp::Fragment),
];

// ---- per-object state -------------------------------------------------------------------

/// Per-object state, `php_uri_object`: `parser` (the `rfc` flag) plus the
/// parsed URI, `None` before the constructor/`parse()` has run.
pub struct UriObj {
    rfc: bool,
    inner: Option<Handle>,
}

enum Handle {
    /// uriparser's `UriUriA`, plus the lazily normalized copy (`get_normalized_uri`).
    Rfc(Box<RfcUri>),
    /// A lexbor URL, allocated in the shared request state below.
    Wg(*mut ffi::LxbUrl),
}

struct RfcUri {
    raw: ffi::UriUriA,
    normalized: Option<ffi::UriUriA>,
}

impl Drop for UriObj {
    fn drop(&mut self) {
        if let Some(Handle::Wg(p)) = &self.inner {
            if !p.is_null() {
                unsafe { ffi::lxb_url_destroy(*p) };
            }
        }
    }
}

impl Drop for RfcUri {
    fn drop(&mut self) {
        unsafe {
            ffi::uri_free_uri_members_a(&mut self.raw);
            if let Some(mut n) = self.normalized.take() {
                ffi::uri_free_uri_members_a(&mut n);
            }
        }
    }
}

impl RfcUri {
    fn copy(&self) -> RfcUri {
        let mut raw: ffi::UriUriA = unsafe { std::mem::zeroed() };
        unsafe { ffi::uri_copy_uri_a(&mut raw, &self.raw) };
        RfcUri {
            raw,
            normalized: None,
        }
    }

    /// `get_normalized_uri`: normalize every component on first use.
    fn normalized(&mut self) -> &ffi::UriUriA {
        if self.normalized.is_none() {
            let mut n: ffi::UriUriA = unsafe { std::mem::zeroed() };
            unsafe {
                ffi::uri_copy_uri_a(&mut n, &self.raw);
                ffi::uri_normalize_syntax_ex_a(&mut n, ffi::URI_NORMALIZE_ALL);
            }
            self.normalized = Some(n);
        }
        self.normalized.as_ref().unwrap()
    }
}

fn uri_create(_vm: &mut Vm, ce: &Rc<ClassEntry>) -> Extra {
    Extra::Native(Box::new(UriObj {
        rfc: ce.lcname.as_bytes() == b"uri\\rfc3986\\uri",
        inner: None,
    }))
}

/// `php_uri_object_handler_clone`.
pub fn clone_data(o: &ZObj) -> Option<Extra> {
    o.native(|d: &mut UriObj| {
        let inner = match &d.inner {
            Some(Handle::Rfc(r)) => Some(Handle::Rfc(Box::new(r.copy()))),
            Some(Handle::Wg(p)) => {
                let q = unsafe { ffi::lxb_url_clone(mraw_ptr(), *p) };
                (!q.is_null()).then_some(Handle::Wg(q))
            }
            None => None,
        };
        Extra::Native(Box::new(UriObj { rfc: d.rfc, inner }))
    })
}

impl UriObj {
    fn read(&mut self, comp: Comp, mode: Mode) -> Zval {
        match &mut self.inner {
            Some(Handle::Rfc(r)) => rfc_read(r, comp, mode),
            Some(Handle::Wg(p)) => unsafe { wg_read(&**p, comp, mode) },
            None => Zval::Null,
        }
    }

    fn write(&mut self, comp: Comp, v: &Zval) -> Result<(), WriteErr> {
        match &mut self.inner {
            Some(Handle::Rfc(r)) => rfc_write(r, comp, v),
            Some(Handle::Wg(p)) => wg_write(*p, comp, v),
            None => Ok(()),
        }
    }

    fn to_string(&mut self, mode: Mode, exclude_fragment: bool) -> Option<Vec<u8>> {
        match &mut self.inner {
            Some(Handle::Rfc(r)) => rfc_to_string(r, mode, exclude_fragment),
            Some(Handle::Wg(p)) => Some(wg_to_string(*p, mode, exclude_fragment)),
            None => None,
        }
    }
}

// ---- lexbor request state ---------------------------------------------------------------

/// `lexbor_mraw_t` (24 bytes), `lxb_url_parser_t` (40) and
/// `lxb_unicode_idna_t` (72), measured with `sizeof`. They are held as aligned
/// byte blobs so this module need not restate their private fields.
#[repr(C, align(8))]
struct Aligned<const N: usize>([u8; N]);

impl<const N: usize> Aligned<N> {
    fn zeroed() -> Aligned<N> {
        Aligned([0; N])
    }
    fn as_mut_ptr<T>(&mut self) -> *mut T {
        self.0.as_mut_ptr().cast()
    }
}

/// php-src keeps the WHATWG parser state in `ZEND_TLS` globals for the whole
/// request (RINIT). The interpreter is single threaded and a process is one
/// request, so the equivalent is a leaked thread-local created on first use.
///
/// shortcut: the state is never destroyed (`POST_ZEND_DEACTIVATE` equivalent),
/// upgrade if php-rs ever serves more than one request per process.
struct LxbState {
    mraw: Aligned<24>,
    parser: Aligned<40>,
    idna: Aligned<72>,
}

thread_local! {
    static LXB: Cell<*mut LxbState> = const { Cell::new(std::ptr::null_mut()) };
}

fn lxb() -> *mut LxbState {
    LXB.with(|c| {
        let mut p = c.get();
        if p.is_null() {
            let mut st = Box::new(LxbState {
                mraw: Aligned::zeroed(),
                parser: Aligned::zeroed(),
                idna: Aligned::zeroed(),
            });
            unsafe {
                assert_eq!(
                    ffi::lexbor_mraw_init(st.mraw.as_mut_ptr::<c_void>(), 8192),
                    ffi::LXB_STATUS_OK
                );
                assert_eq!(
                    ffi::lxb_url_parser_init(
                        st.parser.as_mut_ptr::<ffi::LxbUrlParser>(),
                        st.mraw.as_mut_ptr::<c_void>(),
                    ),
                    ffi::LXB_STATUS_OK
                );
                assert_eq!(
                    ffi::lxb_unicode_idna_init(st.idna.as_mut_ptr::<c_void>()),
                    ffi::LXB_STATUS_OK
                );
            }
            p = Box::leak(st);
            c.set(p);
        }
        p
    })
}

fn mraw_ptr() -> *mut c_void {
    unsafe { (*lxb()).mraw.as_mut_ptr() }
}

fn parser_ptr() -> *mut ffi::LxbUrlParser {
    unsafe { (*lxb()).parser.as_mut_ptr() }
}

fn idna_ptr() -> *mut c_void {
    unsafe { (*lxb()).idna.as_mut_ptr() }
}

/// `serialize_to_smart_str_callback`.
unsafe extern "C" fn append_cb(data: *const u8, length: usize, ctx: *mut c_void) -> c_uint {
    if !data.is_null() && length > 0 {
        let out = unsafe { &mut *(ctx as *mut Vec<u8>) };
        out.extend_from_slice(unsafe { std::slice::from_raw_parts(data, length) });
    }
    ffi::LXB_STATUS_OK
}

// ---- helpers ----------------------------------------------------------------------------

fn bytes_of(v: &Zval) -> Vec<u8> {
    match v {
        Zval::Str(s) => s.as_bytes().to_vec(),
        _ => Vec::new(),
    }
}

fn str_zval(b: &[u8]) -> Zval {
    Zval::Str(ZStr::from_slice(b))
}

/// `ZEND_TRY_ASSIGN_REF_TMP`: write into a by-ref argument.
fn assign_ref(vm: &mut Vm, slot: &Zval, v: &Zval) -> bool {
    let Zval::Ref(r) = slot else {
        return true;
    };
    // `ZEND_TRY_ASSIGN_REF_TMP`: a reference into a typed property rejects
    // the array with a TypeError instead of writing it.
    vm.assign_to_typed_ref(r, v.clone());
    vm.exception.is_none()
}

/// The by-ref `&$errors` / `&$softErrors` argument was passed by the caller.
/// `prepare_builtin_args` always fills the stub's `null` default, so presence
/// has to be read off the zval kind rather than off the argument count.
fn want_errors(args: &[Zval], idx: usize) -> bool {
    matches!(args.get(idx), Some(Zval::Ref(_)))
}

/// `Z_CE_P(ZEND_THIS)` for a static call, `Z_OBJCE_P(ZEND_THIS)` otherwise.
fn called_class(vm: &mut Vm, fallback: &str) -> Option<Rc<ClassEntry>> {
    if let Some(c) = vm.frames.last().and_then(|f| f.called_scope.clone()) {
        return Some(c);
    }
    vm.find_class_noload(fallback.as_bytes())
}

fn readonly_object_error(vm: &mut Vm, o: &ZObj) {
    let name = o.class_name().c_str();
    vm.plain_error(format!("Cannot modify readonly object of class {name}"));
}

/// `throw_cannot_recompose_uri_to_string`.
fn cannot_recompose(vm: &mut Vm, o: &ZObj) {
    let name = o.class_name().c_str();
    vm.throw_error(URI_ERROR, format!("Cannot recompose {name} to a string"));
}

fn invalid_serialization(vm: &mut Vm, class: &str) -> Zval {
    let msg = format!("Invalid serialization data for {class} object");
    let e = vm.new_exception(b"Exception", msg.as_bytes(), 0);
    vm.throw(e);
    Zval::Null
}

/// `zend_update_property` on a declared readonly slot (first write wins).
fn set_ro_prop(o: &ZObj, name: &[u8], v: Zval) {
    let ce = o.ce().clone();
    if let Some(i) = ce.slots.iter().position(|p| p.name.as_bytes() == name) {
        o.props.borrow_mut()[i] = v;
        o.slot_flags.borrow_mut()[i] |= SLOT_RO_INIT;
    }
}

fn ro_prop_name(o: &ZObj, name: &[u8]) -> Option<String> {
    let ce = o.ce().clone();
    let i = ce.slots.iter().position(|p| p.name.as_bytes() == name)?;
    if o.props.borrow()[i].is_undef() {
        None
    } else {
        Some(format!(
            "Cannot modify readonly property {}::${}",
            ce.name.to_string_lossy(),
            String::from_utf8_lossy(name)
        ))
    }
}

// ---- RFC 3986 (uriparser) ---------------------------------------------------------------

fn text<'a>(range: &'a ffi::UriTextRangeA) -> Option<&'a [u8]> {
    if range.first.is_null() || range.after_last.is_null() {
        return None;
    }
    let len = (range.after_last as usize).wrapping_sub(range.first as usize);
    Some(unsafe { std::slice::from_raw_parts(range.first as *const u8, len) })
}

/// `port_str_to_zend_long_checked`: `strtoul` then a `ZEND_LONG_MAX` check.
fn port_to_long(b: &[u8]) -> i64 {
    if b.len() > 20 {
        return -1;
    }
    let mut v: u64 = 0;
    for &c in b {
        if !c.is_ascii_digit() {
            break;
        }
        v = v.saturating_mul(10).saturating_add(u64::from(c - b'0'));
    }
    if v > i64::MAX as u64 { -1 } else { v as i64 }
}

fn rfc_read(u: &mut RfcUri, comp: Comp, mode: Mode) -> Zval {
    // `get_uri_for_reading`: everything but RAW reads the normalized copy.
    let p: *const ffi::UriUriA = match mode {
        Mode::Raw => &u.raw,
        _ => u.normalized(),
    };
    unsafe { rfc_read_from(p, comp) }
}

unsafe fn rfc_read_from(p: *const ffi::UriUriA, comp: Comp) -> Zval {
    let u = unsafe { &*p };
    match comp {
        Comp::Scheme => text(&u.scheme).map_or(Zval::Null, str_zval),
        Comp::UserInfo => text(&u.user_info).map_or(Zval::Null, str_zval),
        Comp::Username => match text(&u.user_info) {
            None => Zval::Null,
            Some(b) => match b.iter().position(|&c| c == b':') {
                Some(i) if i > 0 => str_zval(&b[..i]),
                Some(_) => Zval::Str(ZStr::empty()),
                None if !b.is_empty() => str_zval(b),
                None => Zval::Str(ZStr::empty()),
            },
        },
        Comp::Password => match text(&u.user_info) {
            None => Zval::Null,
            Some(b) => match b.iter().position(|&c| c == b':') {
                Some(i) if b.len() - i - 1 > 0 => str_zval(&b[i + 1..]),
                _ => Zval::Str(ZStr::empty()),
            },
        },
        Comp::Host => match text(&u.host_text) {
            None => Zval::Null,
            Some(b) if !u.host_data.ip6.is_null() || !u.host_data.ip_future.first.is_null() => {
                let mut s = Vec::with_capacity(b.len() + 2);
                s.push(b'[');
                s.extend_from_slice(b);
                s.push(b']');
                Zval::Str(ZStr::new(s))
            }
            Some(b) => str_zval(b),
        },
        Comp::Port => match text(&u.port_text) {
            Some(b) if !b.is_empty() => Zval::Long(port_to_long(b)),
            _ => Zval::Null,
        },
        Comp::Path => {
            let head = u.path_head;
            if !head.is_null() {
                let mut s = Vec::new();
                if u.absolute_path != 0 || ffi::uri_has_host_a(p) != 0 {
                    s.push(b'/');
                }
                let mut p = head;
                while !p.is_null() {
                    let seg = unsafe { &(*p).text };
                    if let Some(b) = text(seg) {
                        s.extend_from_slice(b);
                    }
                    p = unsafe { (*p).next };
                    if !p.is_null() {
                        s.push(b'/');
                    }
                }
                Zval::Str(ZStr::new(s))
            } else if u.absolute_path != 0 {
                str_zval(b"/")
            } else {
                Zval::Str(ZStr::empty())
            }
        }
        Comp::Query => text(&u.query).map_or(Zval::Null, str_zval),
        Comp::Fragment => text(&u.fragment).map_or(Zval::Null, str_zval),
    }
}

/// What a failed component write raised.
enum WriteErr {
    /// Class name and message.
    Fixed(&'static str, String),
    /// WHATWG: `throw_invalid_url_exception_during_write` with this component name.
    WhatWg(&'static str),
}

type Setter = unsafe extern "C" fn(*mut ffi::UriUriA, *const c_char, *const c_char) -> c_int;

fn rfc_set(setter: Setter, uri: *mut ffi::UriUriA, buf: &[u8], is_null: bool) -> c_int {
    unsafe {
        if is_null {
            setter(uri, std::ptr::null(), std::ptr::null())
        } else {
            let first = buf.as_ptr() as *const c_char;
            // buf carries its own trailing NUL; the range excludes it
            setter(uri, first, first.add(buf.len() - 1))
        }
    }
}

fn rfc_write(u: &mut RfcUri, comp: Comp, v: &Zval) -> Result<(), WriteErr> {
    let uri: *mut ffi::UriUriA = &mut u.raw;
    let is_null = v.is_null();
    let mut buf = match comp {
        Comp::Port => match v {
            Zval::Long(l) => l.to_string().into_bytes(),
            _ => Vec::new(),
        },
        _ => bytes_of(v),
    };
    buf.push(0);

    let result = match comp {
        Comp::Scheme => rfc_set(ffi::uri_set_scheme_a, uri, &buf, is_null),
        Comp::UserInfo => rfc_set(ffi::uri_set_user_info_a, uri, &buf, is_null),
        Comp::Host => rfc_set(ffi::uri_set_host_auto_a, uri, &buf, is_null),
        Comp::Port => rfc_set(ffi::uri_set_port_text_a, uri, &buf, is_null),
        // an empty path is passed as a null range, not as ""
        Comp::Path => {
            let empty = buf.len() == 1;
            rfc_set(ffi::uri_set_path_a, uri, &buf, is_null || empty)
        }
        Comp::Query => rfc_set(ffi::uri_set_query_a, uri, &buf, is_null),
        Comp::Fragment => rfc_set(ffi::uri_set_fragment_a, uri, &buf, is_null),
        Comp::Username | Comp::Password => {
            return Err(WriteErr::Fixed(
                RFC_URI,
                format!(
                    "Cannot modify readonly property {RFC_URI}::${}",
                    if comp == Comp::Username {
                        "username"
                    } else {
                        "password"
                    }
                ),
            ));
        }
    };

    if result == ffi::URI_SUCCESS {
        return Ok(());
    }
    let (class, msg) = match (comp, result) {
        (Comp::Scheme, ffi::URI_ERROR_SYNTAX) => {
            (INVALID_URI_EXCEPTION, "The specified scheme is malformed")
        }
        (Comp::Scheme, _) => (URI_ERROR, "Failed to update the scheme"),
        (Comp::UserInfo, ffi::URI_ERROR_SETUSERINFO_HOST_NOT_SET) => (
            INVALID_URI_EXCEPTION,
            "Cannot set a userinfo without having a host",
        ),
        (Comp::UserInfo, ffi::URI_ERROR_SYNTAX) => {
            (INVALID_URI_EXCEPTION, "The specified userinfo is malformed")
        }
        (Comp::UserInfo, _) => (URI_ERROR, "Failed to update the userinfo"),
        (Comp::Host, ffi::URI_ERROR_SETHOST_PORT_SET) => (
            INVALID_URI_EXCEPTION,
            "Cannot remove the host from a URI that has a port",
        ),
        (Comp::Host, ffi::URI_ERROR_SETHOST_USERINFO_SET) => (
            INVALID_URI_EXCEPTION,
            "Cannot remove the host from a URI that has a userinfo",
        ),
        (Comp::Host, ffi::URI_ERROR_SYNTAX) => {
            (INVALID_URI_EXCEPTION, "The specified host is malformed")
        }
        (Comp::Host, _) => (URI_ERROR, "Failed to update the host"),
        (Comp::Port, ffi::URI_ERROR_SETPORT_HOST_NOT_SET) => (
            INVALID_URI_EXCEPTION,
            "Cannot set a port without having a host",
        ),
        (Comp::Port, ffi::URI_ERROR_SYNTAX) => {
            (INVALID_URI_EXCEPTION, "The specified port is malformed")
        }
        (Comp::Port, _) => (URI_ERROR, "Failed to update the port"),
        (Comp::Path, ffi::URI_ERROR_SYNTAX) => {
            (INVALID_URI_EXCEPTION, "The specified path is malformed")
        }
        (Comp::Path, _) => (URI_ERROR, "Failed to update the path"),
        (Comp::Query, ffi::URI_ERROR_SYNTAX) => {
            (INVALID_URI_EXCEPTION, "The specified query is malformed")
        }
        (Comp::Query, _) => (URI_ERROR, "Failed to update the query"),
        (Comp::Fragment, ffi::URI_ERROR_SYNTAX) => {
            (INVALID_URI_EXCEPTION, "The specified fragment is malformed")
        }
        (Comp::Fragment, _) => (URI_ERROR, "Failed to update the fragment"),
        _ => (URI_ERROR, "Failed to update the URI"),
    };
    Err(WriteErr::Fixed(class, msg.to_string()))
}

fn rfc_to_string(u: &mut RfcUri, mode: Mode, exclude_fragment: bool) -> Option<Vec<u8>> {
    let uri: *const ffi::UriUriA = match mode {
        Mode::Raw => &u.raw,
        _ => u.normalized(),
    };
    let mut required: c_int = 0;
    if unsafe { ffi::uri_to_string_chars_required_a(uri, &mut required) } != ffi::URI_SUCCESS {
        return None;
    }
    let mut buf = vec![0u8; required as usize + 1];
    let mut written: c_int = 0;
    let rc = unsafe {
        ffi::uri_to_string_a(
            buf.as_mut_ptr() as *mut c_char,
            uri,
            required + 1,
            &mut written,
        )
    };
    if rc != ffi::URI_SUCCESS {
        return None;
    }
    // charsWritten includes the terminating NUL
    buf.truncate((written - 1) as usize);
    if exclude_fragment {
        if let Some(i) = buf.iter().rposition(|&c| c == b'#') {
            buf.truncate(i);
        }
    }
    Some(buf)
}

/// `php_uri_parser_rfc3986_parse_ex`.
fn rfc_parse(
    vm: &mut Vm,
    data: &[u8],
    base: Option<*const ffi::UriUriA>,
    silent: bool,
) -> Option<RfcUri> {
    let mut buf = data.to_vec();
    buf.push(0);
    let first = buf.as_ptr() as *const c_char;
    let after_last = unsafe { first.add(data.len()) };

    let mut uri: ffi::UriUriA = unsafe { std::mem::zeroed() };
    let rc = unsafe {
        ffi::uri_parse_single_uri_ex_mm_a(
            &mut uri,
            first,
            after_last,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    if rc != ffi::URI_SUCCESS {
        if !silent {
            if rc == ffi::URI_ERROR_SYNTAX {
                vm.throw_error(INVALID_URI_EXCEPTION, "The specified URI is malformed");
            } else {
                vm.throw_error(URI_ERROR, "Failed to parse the specified URI");
            }
        }
        unsafe { ffi::uri_free_uri_members_a(&mut uri) };
        return None;
    }

    if let Some(b) = base {
        let mut tmp: ffi::UriUriA = unsafe { std::mem::zeroed() };
        let rc = unsafe { ffi::uri_add_base_uri_ex_a(&mut tmp, &uri, b, 0) };
        if rc != ffi::URI_SUCCESS {
            if !silent {
                if rc == ffi::URI_ERROR_ADDBASE_REL_BASE {
                    vm.throw_error(
                        INVALID_URI_EXCEPTION,
                        "The specified base URI must be absolute",
                    );
                } else {
                    vm.throw_error(
                        URI_ERROR,
                        "Failed to resolve the specified URI against the base URI",
                    );
                }
            }
            unsafe { ffi::uri_free_uri_members_a(&mut uri) };
            return None;
        }
        unsafe { ffi::uri_free_uri_members_a(&mut uri) };
        uri = tmp;
    }

    // make the URI independent of `buf`
    unsafe { ffi::uri_make_owner_a(&mut uri) };

    if let Some(p) = text(&uri.port_text) {
        if !p.is_empty() && port_to_long(p) == -1 {
            if !silent {
                vm.throw_error(INVALID_URI_EXCEPTION, "The port is out of range");
            }
            unsafe { ffi::uri_free_uri_members_a(&mut uri) };
            return None;
        }
    }

    Some(RfcUri {
        raw: uri,
        normalized: None,
    })
}

// ---- WHATWG (lexbor) --------------------------------------------------------------------

unsafe fn lstr(s: &ffi::LexborStr) -> &[u8] {
    if s.data.is_null() {
        &[]
    } else {
        unsafe { std::slice::from_raw_parts(s.data, s.length) }
    }
}

unsafe fn wg_read(u: &ffi::LxbUrl, comp: Comp, mode: Mode) -> Zval {
    let includes_credentials = u.username.length > 0 || u.password.length > 0;
    match comp {
        Comp::Scheme => str_zval(unsafe { lstr(&u.scheme.name) }),
        Comp::Username => {
            if includes_credentials {
                str_zval(unsafe { lstr(&u.username) })
            } else {
                Zval::Null
            }
        }
        Comp::Password => {
            if includes_credentials {
                str_zval(unsafe { lstr(&u.password) })
            } else {
                Zval::Null
            }
        }
        Comp::Host => unsafe { wg_host(u, mode) },
        Comp::Port => {
            if u.has_port {
                Zval::Long(i64::from(u.port))
            } else {
                Zval::Null
            }
        }
        Comp::Path => {
            if u.path.str_.length > 0 {
                str_zval(unsafe { lstr(&u.path.str_) })
            } else {
                Zval::Str(ZStr::empty())
            }
        }
        Comp::Query => {
            if !u.query.data.is_null() {
                str_zval(unsafe { lstr(&u.query) })
            } else {
                Zval::Null
            }
        }
        Comp::Fragment => {
            if !u.fragment.data.is_null() {
                str_zval(unsafe { lstr(&u.fragment) })
            } else {
                Zval::Null
            }
        }
        // `php_uri_parser_whatwg_userinfo_read` does not exist
        Comp::UserInfo => Zval::Null,
    }
}

unsafe fn wg_host(u: &ffi::LxbUrl, mode: Mode) -> Zval {
    let mut out: Vec<u8> = Vec::new();
    let ctx = &mut out as *mut Vec<u8> as *mut c_void;
    unsafe {
        match u.host.type_ {
            ffi::LXB_URL_HOST_TYPE_IPV4 => {
                ffi::lxb_url_serialize_host_ipv4(u.host.u.ipv4, append_cb, ctx);
                str_zval(&out)
            }
            ffi::LXB_URL_HOST_TYPE_IPV6 => {
                out.push(b'[');
                ffi::lxb_url_serialize_host_ipv6(u.host.u.ipv6.as_ptr(), append_cb, ctx);
                out.push(b']');
                str_zval(&out)
            }
            ffi::LXB_URL_HOST_TYPE_EMPTY => Zval::Str(ZStr::empty()),
            ffi::LXB_URL_HOST_TYPE_UNDEF => Zval::Null,
            _ => match mode {
                Mode::Unicode => {
                    let idna = idna_ptr();
                    ffi::lxb_url_serialize_host_unicode(idna, &u.host, append_cb, ctx);
                    ffi::lxb_unicode_idna_clean(idna);
                    str_zval(&out)
                }
                _ => str_zval(lstr(&u.host.u.domain)),
            },
        }
    }
}

fn wg_to_string(url: *mut ffi::LxbUrl, mode: Mode, exclude_fragment: bool) -> Vec<u8> {
    let mut out: Vec<u8> = Vec::new();
    let ctx = &mut out as *mut Vec<u8> as *mut c_void;
    unsafe {
        if mode == Mode::Unicode {
            let idna = idna_ptr();
            ffi::lxb_url_serialize_idna(idna, url, append_cb, ctx, exclude_fragment);
            ffi::lxb_unicode_idna_clean(idna);
        } else {
            ffi::lxb_url_serialize(url, append_cb, ctx, exclude_fragment);
        }
    }
    out
}

fn wg_write(url: *mut ffi::LxbUrl, comp: Comp, v: &Zval) -> Result<(), WriteErr> {
    // `zval_string_or_null_to_lexbor_str` / `zval_long_or_null_to_lexbor_str`:
    // null and "" both become an empty range.
    let mut buf = match comp {
        Comp::Port => match v {
            Zval::Long(l) => l.to_string().into_bytes(),
            _ => Vec::new(),
        },
        _ => bytes_of(v),
    };
    buf.push(0);
    let data = buf.as_ptr();
    let len = buf.len() - 1;

    let parser = parser_ptr();
    let status = unsafe {
        ffi::lxb_url_parser_clean(parser);
        match comp {
            Comp::Scheme => ffi::lxb_url_api_protocol_set(url, parser, data, len),
            Comp::Username => ffi::lxb_url_api_username_set(url, data, len),
            Comp::Password => ffi::lxb_url_api_password_set(url, data, len),
            Comp::Host => ffi::lxb_url_api_hostname_set(url, parser, data, len),
            Comp::Port => ffi::lxb_url_api_port_set(url, parser, data, len),
            Comp::Path => ffi::lxb_url_api_pathname_set(url, parser, data, len),
            Comp::Query => ffi::lxb_url_api_search_set(url, parser, data, len),
            Comp::Fragment => ffi::lxb_url_api_hash_set(url, parser, data, len),
            Comp::UserInfo => return Ok(()),
        }
    };
    if status == ffi::LXB_STATUS_OK {
        return Ok(());
    }
    Err(WriteErr::WhatWg(match comp {
        Comp::Scheme => "scheme",
        Comp::Username => "username",
        Comp::Password => "password",
        Comp::Host => "host",
        Comp::Port => "port",
        Comp::Path => "path",
        Comp::Query => "query string",
        Comp::Fragment => "fragment",
        Comp::UserInfo => "userinfo",
    }))
}

/// `Uri\WhatWg\UrlValidationErrorType` case name and `failure` flag per
/// `LXB_URL_ERROR_TYPE_*`, in code order.
const ERROR_TYPES: [(&str, bool); 29] = [
    ("DomainToAscii", true),
    ("DomainToUnicode", false),
    ("DomainInvalidCodePoint", true),
    ("HostInvalidCodePoint", true),
    ("Ipv4EmptyPart", false),
    ("Ipv4TooManyParts", true),
    ("Ipv4NonNumericPart", true),
    ("Ipv4NonDecimalPart", false),
    ("Ipv4OutOfRangePart", true),
    ("Ipv6Unclosed", true),
    ("Ipv6InvalidCompression", true),
    ("Ipv6TooManyPieces", true),
    ("Ipv6MultipleCompression", true),
    ("Ipv6InvalidCodePoint", true),
    ("Ipv6TooFewPieces", true),
    ("Ipv4InIpv6TooManyPieces", true),
    ("Ipv4InIpv6InvalidCodePoint", true),
    ("Ipv4InIpv6OutOfRangePart", true),
    ("Ipv4InIpv6TooFewParts", true),
    ("InvalidUrlUnit", false),
    ("SpecialSchemeMissingFollowingSolidus", false),
    ("MissingSchemeNonRelativeUrl", true),
    // php-src's own typo, kept for byte-identical output
    ("InvalidReverseSoldius", false),
    ("InvalidCredentials", false),
    ("HostMissing", true),
    ("PortOutOfRange", true),
    ("PortInvalid", true),
    ("FileInvalidWindowsDriveLetter", false),
    ("FileInvalidWindowsDriveLetterHost", false),
];

fn new_validation_error(
    vm: &mut Vm,
    context: &[u8],
    type_name: &'static str,
    failure: bool,
) -> Zval {
    let Some(ce) = vm.find_class_noload(b"uri\\whatwg\\urlvalidationerror") else {
        return Zval::Null;
    };
    let Some(tce) = vm.find_class_noload(b"uri\\whatwg\\urlvalidationerrortype") else {
        return Zval::Null;
    };
    // `fill_errors` builds the error object first, then looks the case up:
    // the object store handles it hands out depend on that order.
    let o = vm.instantiate_raw(&ce);
    let case = super::enums::enum_case(vm, &tce, &ZStr::from_slice(type_name.as_bytes()));
    let vals = [
        (b"context" as &[u8], Zval::Str(ZStr::from_slice(context))),
        (b"type", case.unwrap_or(Zval::Null)),
        (b"failure", Zval::Bool(failure)),
    ];
    for (name, v) in vals {
        if let Some(i) = ce.slots.iter().position(|p| p.name.as_bytes() == name) {
            o.props.borrow_mut()[i] = v;
            o.slot_flags.borrow_mut()[i] |= SLOT_RO_INIT;
        }
    }
    Zval::Obj(o)
}

/// `lexbor_array_obj_pop` on the parser's error log.
unsafe fn pop_log_entry(log: *mut ffi::LexborPlog) -> Option<*mut ffi::LexborPlogEntry> {
    unsafe {
        let list = &mut (*log).list;
        if list.length == 0 {
            return None;
        }
        list.length -= 1;
        let p = (list.list as *mut u8).add(list.length * list.struct_size);
        Some(p as *mut ffi::LexborPlogEntry)
    }
}

/// `fill_errors`: drain the parser's error log into a list of
/// `Uri\WhatWg\UrlValidationError`s and return the reason of the last failure.
fn fill_errors(vm: &mut Vm) -> (Zval, Option<&'static str>) {
    let log = unsafe { (*parser_ptr()).log };
    if log.is_null() || unsafe { (*log).list.length } == 0 {
        return (Zval::arr(ZArray::new()), None);
    }
    let mut arr = ZArray::new();
    let mut reason = None;
    while let Some(e) = unsafe { pop_log_entry(log) } {
        let (data, id) = unsafe { ((*e).data, (*e).id) };
        let context = unsafe { CStr::from_ptr(data as *const c_char) }.to_bytes();
        let Some(&(name, failure)) = ERROR_TYPES.get(id as usize) else {
            continue;
        };
        let v = new_validation_error(vm, context, name, failure);
        if failure {
            reason = Some(name);
        }
        arr.push(v);
    }
    (Zval::arr(arr), reason)
}

fn malformed_suffix(reason: Option<&str>) -> String {
    match reason {
        Some(r) => format!(" ({r})"),
        None => String::new(),
    }
}

/// `throw_invalid_url_exception_during_write`.
fn throw_write_error(vm: &mut Vm, component: &str) {
    let (errors, reason) = fill_errors(vm);
    let msg = format!(
        "The specified {component} is malformed{}",
        malformed_suffix(reason)
    );
    let e = vm.new_exception(INVALID_URL_EXCEPTION.as_bytes(), msg.as_bytes(), 0);
    set_ro_prop(&e, b"errors", errors);
    vm.throw(e);
}

struct WgParsed {
    url: Option<*mut ffi::LxbUrl>,
    errors: Option<Zval>,
}

/// `php_uri_parser_whatwg_parse_ex`.
fn wg_parse(
    vm: &mut Vm,
    data: &[u8],
    base: Option<*const ffi::LxbUrl>,
    silent: bool,
    errors_wanted: bool,
) -> WgParsed {
    // The C string the parser points its error entries into.
    let mut buf = data.to_vec();
    buf.push(0);
    let parser = parser_ptr();
    let url = unsafe {
        ffi::lxb_url_parser_clean(parser);
        ffi::lxb_url_parse(
            parser,
            base.unwrap_or(std::ptr::null()),
            buf.as_ptr(),
            data.len(),
        )
    };

    let mut errors = None;
    if (!url.is_null() || silent) && !errors_wanted {
        return WgParsed {
            url: (!url.is_null()).then_some(url),
            errors,
        };
    }
    let (errs, reason) = fill_errors(vm);
    if url.is_null() && !silent {
        let msg = format!("The specified URI is malformed{}", malformed_suffix(reason));
        let e = vm.new_exception(INVALID_URL_EXCEPTION.as_bytes(), msg.as_bytes(), 0);
        set_ro_prop(&e, b"errors", errs.clone());
        vm.throw(e);
    }
    if errors_wanted {
        errors = Some(errs);
    }
    WgParsed {
        url: (!url.is_null()).then_some(url),
        errors,
    }
}

// ---- shared object methods --------------------------------------------------------------

fn read_component(vm: &mut Vm, comp: Comp, mode: Mode) -> Zval {
    let Some(this) = vm.this() else {
        return Zval::Null;
    };
    this.native(|d: &mut UriObj| d.read(comp, mode))
        .unwrap_or(Zval::Null)
}

fn write_component(vm: &mut Vm, comp: Comp, v: Zval) -> Zval {
    let Some(this) = vm.this() else {
        return Zval::Null;
    };
    if this
        .native(|d: &mut UriObj| d.inner.is_none())
        .unwrap_or(true)
    {
        return Zval::Null;
    }
    // `clone_obj` first, so a failing write cannot damage `$this`
    let Some(new) = vm.clone_object(&this) else {
        return Zval::Null;
    };
    let res = new.native(|d: &mut UriObj| d.write(comp, &v));
    match res {
        Some(Ok(())) => Zval::Obj(new),
        Some(Err(WriteErr::Fixed(class, msg))) => {
            vm.throw_error(class, msg);
            Zval::Null
        }
        Some(Err(WriteErr::WhatWg(component))) => {
            throw_write_error(vm, component);
            Zval::Null
        }
        None => Zval::Null,
    }
}

fn to_string_method(vm: &mut Vm, mode: Mode) -> Zval {
    let Some(this) = vm.this() else {
        return Zval::Null;
    };
    let s = this
        .native(|d: &mut UriObj| d.to_string(mode, false))
        .flatten();
    match s {
        Some(b) => Zval::Str(ZStr::new(b)),
        None => {
            cannot_recompose(vm, &this);
            Zval::Null
        }
    }
}

fn equals_impl(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(this) = vm.this() else {
        return Zval::Null;
    };
    let that = match arg(args, 0) {
        Zval::Obj(o) => o,
        _ => return Zval::Bool(false),
    };
    let a = this.ce().clone();
    let b = that.ce().clone();
    if a.id != b.id && !a.instance_of(&b) && !b.instance_of(&a) {
        return Zval::Bool(false);
    }
    let exclude_fragment = match arg(args, 1) {
        Zval::Obj(mode) => super::enums::case_name(&mode).as_bytes() == b"ExcludeFragment",
        _ => true,
    };
    let sa = this
        .native(|d: &mut UriObj| d.to_string(Mode::Ascii, exclude_fragment))
        .flatten();
    let Some(sa) = sa else {
        cannot_recompose(vm, &this);
        return Zval::Null;
    };
    let sb = that
        .native(|d: &mut UriObj| d.to_string(Mode::Ascii, exclude_fragment))
        .flatten();
    let Some(sb) = sb else {
        cannot_recompose(vm, &that);
        return Zval::Null;
    };
    Zval::Bool(sa == sb)
}

fn serialize_method(vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    let Some(this) = vm.this() else {
        return Zval::Null;
    };
    let s = this
        .native(|d: &mut UriObj| d.to_string(Mode::Raw, false))
        .flatten();
    let Some(b) = s else {
        cannot_recompose(vm, &this);
        return Zval::Null;
    };
    let mut state = ZArray::new();
    state.set(Key::from_bytes(b"uri"), Zval::Str(ZStr::new(b)));
    Zval::arr(
        [Zval::arr(state), Zval::arr(ZArray::new())]
            .into_iter()
            .collect(),
    )
}

fn unserialize_method(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let Some(this) = vm.this() else {
        return Zval::Null;
    };
    let class = this.class_name().c_str();
    if this
        .native(|d: &mut UriObj| d.inner.is_some())
        .unwrap_or(false)
    {
        // Intentionally two exceptions for proper chaining, as in C.
        readonly_object_error(vm, &this);
        return invalid_serialization(vm, &class);
    }
    let rfc = this.native(|d: &mut UriObj| d.rfc).unwrap_or(true);
    let data = match arg(a, 0) {
        Zval::Arr(data) => data,
        _ => return invalid_serialization(vm, &class),
    };
    if data.len() != 2 {
        return invalid_serialization(vm, &class);
    }
    let Some(Zval::Arr(state)) = data.get_int(0).cloned() else {
        return invalid_serialization(vm, &class);
    };
    if state.len() != 1 {
        return invalid_serialization(vm, &class);
    }
    let Some(Zval::Str(uri)) = state.get_str(b"uri").cloned() else {
        return invalid_serialization(vm, &class);
    };
    let parsed = if rfc {
        rfc_parse(vm, uri.as_bytes(), None, true).map(|r| Handle::Rfc(Box::new(r)))
    } else {
        wg_parse(vm, uri.as_bytes(), None, true, false)
            .url
            .map(Handle::Wg)
    };
    let Some(parsed) = parsed else {
        return invalid_serialization(vm, &class);
    };
    let Some(Zval::Arr(props)) = data.get_int(1).cloned() else {
        return invalid_serialization(vm, &class);
    };
    if props.len() > 0 {
        return invalid_serialization(vm, &class);
    }
    this.native(|d: &mut UriObj| d.inner = Some(parsed));
    Zval::Null
}

fn debug_info_method(vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    let Some(this) = vm.this() else {
        return Zval::Null;
    };
    let vals = this
        .native(|d: &mut UriObj| {
            if d.inner.is_none() {
                return Vec::new();
            }
            DEBUG_PROPS
                .iter()
                .map(|&(name, comp)| (name, d.read(comp, Mode::Raw)))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let mut out = ZArray::new();
    for (name, v) in vals {
        out.set(Key::from_bytes(name), v);
    }
    Zval::arr(out)
}

// ---- Uri\Rfc3986\Uri methods ------------------------------------------------------------

fn rfc_base_ptr(z: &Zval) -> Option<*const ffi::UriUriA> {
    let Zval::Obj(o) = z else {
        return None;
    };
    o.native(|d: &mut UriObj| match &d.inner {
        Some(Handle::Rfc(r)) => &r.raw as *const ffi::UriUriA,
        _ => std::ptr::null(),
    })
    .filter(|p| !p.is_null())
}

fn rfc_finish(vm: &mut Vm, parsed: RfcUri) -> Zval {
    let Some(ce) = called_class(vm, RFC_URI) else {
        return Zval::Null;
    };
    let Some(o) = vm.instantiate(&ce) else {
        return Zval::Null;
    };
    o.native(|d: &mut UriObj| d.inner = Some(Handle::Rfc(Box::new(parsed))));
    Zval::Obj(o)
}

/// Which parser the http wrapper uses for `uri_parser_class`.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum HttpParser {
    ParseUrl,
    Rfc3986,
    WhatWg,
    Invalid,
}

/// Does the configured parser accept `path`? `php_uri_parse_to_struct` with
/// `silent` returns NULL when the parser rejects the URL.
pub(crate) fn http_parser_accepts(vm: &mut Vm, path: &[u8], parser: HttpParser) -> bool {
    match parser {
        HttpParser::ParseUrl => super::string::url_parse(path).is_some(),
        // an RFC 3986 parse must produce a scheme to count as an http URL
        HttpParser::Rfc3986 => {
            rfc_parse(vm, path, None, true).is_some_and(|u| text(&u.raw.scheme).is_some())
        }
        HttpParser::WhatWg => {
            let p = wg_parse(vm, path, None, true, false);
            let ok = p.url.is_some();
            if let Some(u) = p.url {
                // the parse handed the URL over; free it
                unsafe { ffi::lxb_url_destroy(u) };
            }
            ok
        }
        HttpParser::Invalid => false,
    }
}

fn rfc_parse_static(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let data = bytes_of(&arg(args, 0));
    let base = rfc_base_ptr(&arg(args, 1));
    let Some(parsed) = rfc_parse(vm, &data, base, true) else {
        return Zval::Null;
    };
    rfc_finish(vm, parsed)
}

fn rfc_construct(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(this) = vm.this() else {
        return Zval::Null;
    };
    if this
        .native(|d: &mut UriObj| d.inner.is_some())
        .unwrap_or(false)
    {
        readonly_object_error(vm, &this);
        return Zval::Null;
    }
    let data = bytes_of(&arg(args, 0));
    let base = rfc_base_ptr(&arg(args, 1));
    let Some(parsed) = rfc_parse(vm, &data, base, false) else {
        return Zval::Null;
    };
    this.native(|d: &mut UriObj| d.inner = Some(Handle::Rfc(Box::new(parsed))));
    Zval::Null
}

fn rfc_resolve(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(this) = vm.this() else {
        return Zval::Null;
    };
    let data = bytes_of(&arg(args, 0));
    let base = rfc_base_ptr(&Zval::Obj(this.clone()));
    let Some(parsed) = rfc_parse(vm, &data, base, false) else {
        return Zval::Null;
    };
    let ce = this.ce().clone();
    let Some(o) = vm.instantiate(&ce) else {
        return Zval::Null;
    };
    o.native(|d: &mut UriObj| d.inner = Some(Handle::Rfc(Box::new(parsed))));
    Zval::Obj(o)
}

macro_rules! readers {
    ($($f:ident => ($c:expr, $m:expr)),* $(,)?) => {
        $(
            fn $f(vm: &mut Vm, _a: &mut [Zval]) -> Zval {
                read_component(vm, $c, $m)
            }
        )*
    };
}

macro_rules! writers {
    ($($f:ident => $c:expr),* $(,)?) => {
        $(
            fn $f(vm: &mut Vm, a: &mut [Zval]) -> Zval {
                let v = arg(a, 0);
                write_component(vm, $c, v)
            }
        )*
    };
}

readers! {
    r_get_scheme => (Comp::Scheme, Mode::Ascii),
    r_get_raw_scheme => (Comp::Scheme, Mode::Raw),
    r_get_userinfo => (Comp::UserInfo, Mode::Ascii),
    r_get_raw_userinfo => (Comp::UserInfo, Mode::Raw),
    r_get_username => (Comp::Username, Mode::Ascii),
    r_get_raw_username => (Comp::Username, Mode::Raw),
    r_get_password => (Comp::Password, Mode::Ascii),
    r_get_raw_password => (Comp::Password, Mode::Raw),
    r_get_host => (Comp::Host, Mode::Ascii),
    r_get_raw_host => (Comp::Host, Mode::Raw),
    r_get_port => (Comp::Port, Mode::Raw),
    r_get_path => (Comp::Path, Mode::Ascii),
    r_get_raw_path => (Comp::Path, Mode::Raw),
    r_get_query => (Comp::Query, Mode::Ascii),
    r_get_raw_query => (Comp::Query, Mode::Raw),
    r_get_fragment => (Comp::Fragment, Mode::Ascii),
    r_get_raw_fragment => (Comp::Fragment, Mode::Raw),
    w_get_scheme => (Comp::Scheme, Mode::Ascii),
    w_get_username => (Comp::Username, Mode::Raw),
    w_get_password => (Comp::Password, Mode::Raw),
    w_get_ascii_host => (Comp::Host, Mode::Ascii),
    w_get_unicode_host => (Comp::Host, Mode::Unicode),
    w_get_port => (Comp::Port, Mode::Raw),
    w_get_path => (Comp::Path, Mode::Ascii),
    w_get_query => (Comp::Query, Mode::Ascii),
    w_get_fragment => (Comp::Fragment, Mode::Unicode),
}

writers! {
    r_with_scheme => Comp::Scheme,
    r_with_userinfo => Comp::UserInfo,
    r_with_host => Comp::Host,
    r_with_port => Comp::Port,
    r_with_path => Comp::Path,
    r_with_query => Comp::Query,
    r_with_fragment => Comp::Fragment,
    w_with_scheme => Comp::Scheme,
    w_with_username => Comp::Username,
    w_with_password => Comp::Password,
    w_with_host => Comp::Host,
    w_with_port => Comp::Port,
    w_with_path => Comp::Path,
    w_with_query => Comp::Query,
    w_with_fragment => Comp::Fragment,
}

fn wg_equals(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    equals_impl(vm, args)
}

fn wg_parse_static(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    // `php_uri_instantiate_uri` creates the result object before parsing, so
    // any validation errors built during the parse get later handles.
    let Some(ce) = called_class(vm, WHATWG_URL) else {
        return Zval::Null;
    };
    let Some(o) = vm.instantiate(&ce) else {
        return Zval::Null;
    };
    let data = bytes_of(&arg(args, 0));
    let base = wg_base_ptr(&arg(args, 1));
    let want = want_errors(args, 2);
    let r = wg_parse(vm, &data, base, true, want);
    if want {
        if let Some(e) = &r.errors {
            if !assign_ref(vm, &args[2], e) {
                return Zval::Null;
            }
        }
    }
    let Some(url) = r.url else {
        return Zval::Null;
    };
    o.native(|d: &mut UriObj| d.inner = Some(Handle::Wg(url)));
    Zval::Obj(o)
}

fn wg_construct(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(this) = vm.this() else {
        return Zval::Null;
    };
    if this
        .native(|d: &mut UriObj| d.inner.is_some())
        .unwrap_or(false)
    {
        readonly_object_error(vm, &this);
        return Zval::Null;
    }
    let data = bytes_of(&arg(args, 0));
    let base = wg_base_ptr(&arg(args, 1));
    let want = want_errors(args, 2);
    let r = wg_parse(vm, &data, base, false, want);
    if vm.exception.is_some() {
        return Zval::Null;
    }
    if want {
        if let Some(e) = &r.errors {
            if !assign_ref(vm, &args[2], e) {
                return Zval::Null;
            }
        }
    }
    if let Some(url) = r.url {
        this.native(|d: &mut UriObj| d.inner = Some(Handle::Wg(url)));
    }
    Zval::Null
}

fn wg_base_ptr(z: &Zval) -> Option<*const ffi::LxbUrl> {
    let Zval::Obj(o) = z else {
        return None;
    };
    o.native(|d: &mut UriObj| match &d.inner {
        Some(Handle::Wg(p)) => *p as *const ffi::LxbUrl,
        _ => std::ptr::null(),
    })
    .filter(|p| !p.is_null())
}

fn wg_resolve(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(this) = vm.this() else {
        return Zval::Null;
    };
    let ce = this.ce().clone();
    // object before parse, as in `php_uri_instantiate_uri`
    let Some(o) = vm.instantiate(&ce) else {
        return Zval::Null;
    };
    let data = bytes_of(&arg(args, 0));
    let base = wg_base_ptr(&Zval::Obj(this.clone()));
    let want = want_errors(args, 1);
    let r = wg_parse(vm, &data, base, false, want);
    if vm.exception.is_some() {
        return Zval::Null;
    }
    if want {
        if let Some(e) = &r.errors {
            if !assign_ref(vm, &args[1], e) {
                return Zval::Null;
            }
        }
    }
    let Some(url) = r.url else {
        return Zval::Null;
    };
    o.native(|d: &mut UriObj| d.inner = Some(Handle::Wg(url)));
    Zval::Obj(o)
}

fn w_to_ascii_string(vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    let Some(this) = vm.this() else {
        return Zval::Null;
    };
    let s = this
        .native(|d: &mut UriObj| d.to_string(Mode::Ascii, false))
        .flatten()
        .unwrap_or_default();
    Zval::Str(ZStr::new(s))
}

fn w_to_unicode_string(vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    let Some(this) = vm.this() else {
        return Zval::Null;
    };
    let s = this
        .native(|d: &mut UriObj| d.to_string(Mode::Unicode, false))
        .flatten()
        .unwrap_or_default();
    Zval::Str(ZStr::new(s))
}

// ---- exception / enum classes -----------------------------------------------------------

/// `Uri\WhatWg\InvalidUrlException::__construct`.
fn invalid_url_construct(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(this) = vm.this() else {
        return Zval::Null;
    };
    // `zend_update_exception_properties`: message if given, code if non-zero,
    // previous if given.
    let message = arg(args, 0);
    if let Zval::Str(s) = &message {
        if !s.as_bytes().is_empty() {
            set_ex_prop(&this, EX_MESSAGE, message.clone());
        }
    }
    if let Zval::Long(l) = arg(args, 2) {
        if l != 0 {
            set_ex_prop(&this, EX_CODE, Zval::Long(l));
        }
    }
    let previous = arg(args, 3);
    if matches!(previous, Zval::Obj(_)) {
        set_ex_prop(&this, EX_PREVIOUS, previous);
    }

    let errors = arg(args, 1);
    let value = match &errors {
        Zval::Arr(a) => {
            if !is_list_of_validation_errors(vm, a) {
                let name = vm
                    .find_class_noload(b"uri\\whatwg\\urlvalidationerror")
                    .map(|c| c.name.to_string_lossy())
                    .unwrap_or_else(|| "Uri\\WhatWg\\UrlValidationError".to_string());
                vm.arg_value_error(2, &format!("must be a list of {name}"));
                return Zval::Null;
            }
            Zval::Arr(a.clone())
        }
        _ => Zval::arr(ZArray::new()),
    };
    if let Some(msg) = ro_prop_name(&this, b"errors") {
        vm.plain_error(msg);
        return Zval::Null;
    }
    set_ro_prop(&this, b"errors", value);
    Zval::Null
}

/// `is_list_of_whatwg_validation_errors`.
fn is_list_of_validation_errors(vm: &mut Vm, a: &ZArray) -> bool {
    if !a.is_list() {
        return false;
    }
    let Some(ce) = vm.find_class_noload(b"uri\\whatwg\\urlvalidationerror") else {
        return false;
    };
    a.values().all(|v| match v {
        // references are not dereferenced: they could change type later
        Zval::Obj(o) => o.ce().instance_of(&ce),
        _ => false,
    })
}

/// `Uri\WhatWg\UrlValidationError::__construct`.
fn validation_error_construct(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(this) = vm.this() else {
        return Zval::Null;
    };
    for (i, name) in [b"context" as &[u8], b"type", b"failure"]
        .iter()
        .enumerate()
    {
        if let Some(msg) = ro_prop_name(&this, name) {
            vm.plain_error(msg);
            return Zval::Null;
        }
        set_ro_prop(&this, name, arg(args, i));
    }
    Zval::Null
}

// ---- registration -----------------------------------------------------------------------

pub static RFC3986_URI: BuiltinClass = BuiltinClass {
    name: "uri\\rfc3986\\uri",
    methods: &[
        ("parse", rfc_parse_static),
        ("__construct", rfc_construct),
        ("getscheme", r_get_scheme),
        ("getrawscheme", r_get_raw_scheme),
        ("getuserinfo", r_get_userinfo),
        ("getrawuserinfo", r_get_raw_userinfo),
        ("getusername", r_get_username),
        ("getrawusername", r_get_raw_username),
        ("getpassword", r_get_password),
        ("getrawpassword", r_get_raw_password),
        ("gethost", r_get_host),
        ("getrawhost", r_get_raw_host),
        ("getport", r_get_port),
        ("getpath", r_get_path),
        ("getrawpath", r_get_raw_path),
        ("getquery", r_get_query),
        ("getrawquery", r_get_raw_query),
        ("getfragment", r_get_fragment),
        ("getrawfragment", r_get_raw_fragment),
        ("withscheme", r_with_scheme),
        ("withuserinfo", r_with_userinfo),
        ("withhost", r_with_host),
        ("withport", r_with_port),
        ("withpath", r_with_path),
        ("withquery", r_with_query),
        ("withfragment", r_with_fragment),
        ("equals", equals_impl),
        ("tostring", r_to_string),
        ("torawstring", r_to_raw_string),
        ("resolve", rfc_resolve),
        ("__serialize", serialize_method),
        ("__unserialize", unserialize_method),
        ("__debuginfo", debug_info_method),
    ],
    create: Some(uri_create),
    no_new: false,
    no_clone: false,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

fn r_to_string(vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    to_string_method(vm, Mode::Ascii)
}

fn r_to_raw_string(vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    to_string_method(vm, Mode::Raw)
}

pub static WHATWG_URL_CLASS: BuiltinClass = BuiltinClass {
    name: "uri\\whatwg\\url",
    methods: &[
        ("parse", wg_parse_static),
        ("__construct", wg_construct),
        ("getscheme", w_get_scheme),
        ("getusername", w_get_username),
        ("getpassword", w_get_password),
        ("getasciihost", w_get_ascii_host),
        ("getunicodehost", w_get_unicode_host),
        ("gethost", w_get_ascii_host),
        ("getport", w_get_port),
        ("getpath", w_get_path),
        ("getquery", w_get_query),
        ("getfragment", w_get_fragment),
        ("withscheme", w_with_scheme),
        ("withusername", w_with_username),
        ("withpassword", w_with_password),
        ("withhost", w_with_host),
        ("withport", w_with_port),
        ("withpath", w_with_path),
        ("withquery", w_with_query),
        ("withfragment", w_with_fragment),
        ("equals", wg_equals),
        ("toasciistring", w_to_ascii_string),
        ("tounicodestring", w_to_unicode_string),
        ("resolve", wg_resolve),
        ("__serialize", serialize_method),
        ("__unserialize", unserialize_method),
        ("__debuginfo", debug_info_method),
    ],
    create: Some(uri_create),
    no_new: false,
    no_clone: false,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

pub static INVALID_URL_EXCEPTION_CLASS: BuiltinClass = BuiltinClass {
    name: "uri\\whatwg\\invalidurlexception",
    methods: &[("__construct", invalid_url_construct)],
    create: None,
    no_new: false,
    no_clone: false,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

pub static VALIDATION_ERROR_CLASS: BuiltinClass = BuiltinClass {
    name: "uri\\whatwg\\urlvalidationerror",
    methods: &[("__construct", validation_error_construct)],
    create: None,
    no_new: false,
    no_clone: false,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

// Owns native handles/scalars only; no collectable PHP references.
crate::native_leaf!(UriObj, UriObj { rfc: _, inner: _ });
