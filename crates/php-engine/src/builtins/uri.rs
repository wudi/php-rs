//! ext/uri: `Uri\Rfc3986\Uri` (RFC 3986) and `Uri\WhatWg\Url` (WHATWG).
//!
//! RFC 3986 uses fluent-uri for syntax and Rust component handling to preserve
//! PHP's raw and normalized representations. WHATWG URLs use lexbor.

use crate::args::Arguments as CallArgs;
use std::cell::Cell;
use std::ffi::{CStr, c_void};
use std::os::raw::{c_char, c_uint};

use fluent_uri::UriRef;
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
    /// Owned RFC 3986 components with lazy normalization.
    Rfc(Box<RfcUri>),
    /// A lexbor URL, allocated in the shared request state below.
    Wg(*mut ffi::LxbUrl),
}

struct RfcUri {
    raw: RfcParts,
    normalized: Option<RfcParts>,
}

impl Drop for UriObj {
    fn drop(&mut self) {
        if let Some(Handle::Wg(p)) = &self.inner
            && !p.is_null()
        {
            unsafe { ffi::lxb_url_destroy(*p) };
        }
    }
}

impl RfcUri {
    fn copy(&self) -> Self {
        Self {
            raw: self.raw.clone(),
            normalized: None,
        }
    }

    fn parts(&mut self, mode: Mode) -> &RfcParts {
        match mode {
            Mode::Raw => &self.raw,
            _ => self.normalized.get_or_insert_with(|| self.raw.normalized()),
        }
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

    fn serialize(&mut self, mode: Mode, exclude_fragment: bool) -> Option<Vec<u8>> {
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

/// php-src keeps the WHATWG parser state in `TLS` globals for the whole
/// request (RINIT). The interpreter is single threaded and a process is one
/// request, so the equivalent is a leaked thread-local created on first use.
///
/// shortcut: the state is never destroyed (`post-deactivation` equivalent),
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

/// `TRY_ASSIGN_REF_TMP`: write into a by-ref argument.
fn assign_ref(vm: &mut Vm, slot: &Zval, v: &Zval) -> bool {
    let Zval::Ref(r) = slot else {
        return true;
    };
    // `TRY_ASSIGN_REF_TMP`: a reference into a typed property rejects
    // the array with a TypeError instead of writing it.
    vm.assign_to_typed_ref(r, v.clone());
    vm.exception.is_none()
}

/// The by-ref `&$errors` / `&$softErrors` argument was passed by the caller.
/// `prepare_builtin_args` always fills the declared `null` default, so presence
/// has to be read off the zval kind rather than off the argument count.
fn want_errors(args: &CallArgs, idx: usize) -> bool {
    matches!(args.get(idx).as_deref(), Some(Zval::Ref(_)))
}

/// `Z_CE_P(THIS)` for a static call, `Z_OBJCE_P(THIS)` otherwise.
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

/// `update_property` on a declared readonly slot (first write wins).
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

// ---- RFC 3986 ----------------------------------------------------------------------------

struct SegmentCharge(usize);

impl SegmentCharge {
    fn for_path(path: &str) -> Self {
        // uriparser allocates one UriPathSegmentA (32 bytes on 64-bit) per path segment.
        let segments = path.as_bytes().iter().filter(|&&b| b == b'/').count();
        let bytes = segments.saturating_mul(32);
        if bytes > 0 {
            crate::mem::note_alloc(bytes);
        }
        Self(bytes)
    }
}

impl Clone for SegmentCharge {
    fn clone(&self) -> Self {
        if self.0 > 0 {
            crate::mem::note_alloc(self.0);
        }
        Self(self.0)
    }
}

impl Drop for SegmentCharge {
    fn drop(&mut self) {
        if self.0 > 0 {
            crate::mem::note_free(self.0);
        }
    }
}

#[derive(Clone)]
struct RfcParts {
    scheme: Option<String>,
    userinfo: Option<String>,
    host: Option<String>,
    port: Option<String>,
    path: String,
    query: Option<String>,
    fragment: Option<String>,
    charge: SegmentCharge,
}

impl RfcParts {
    fn from_parsed(uri: &UriRef<&str>) -> Self {
        let authority = uri.authority();
        let path = uri.path().as_str().to_owned();
        let charge = SegmentCharge::for_path(&path);
        Self {
            scheme: uri.scheme().map(|s| s.as_str().to_owned()),
            userinfo: authority
                .and_then(|a| a.userinfo())
                .map(|s| s.as_str().to_owned()),
            host: authority.map(|a| a.host().to_owned()),
            port: authority
                .and_then(|a| a.port())
                .map(|s| s.as_str().to_owned()),
            path,
            query: uri.query().map(|s| s.as_str().to_owned()),
            fragment: uri.fragment().map(|s| s.as_str().to_owned()),
            charge,
        }
    }

    fn parse(input: &str) -> Option<Self> {
        let uri = UriRef::parse(input).ok()?;
        Some(Self::from_parsed(&uri))
    }

    fn render(&self, exclude_fragment: bool, expand_ip: bool) -> String {
        use std::fmt::Write;
        let mut output = String::new();
        if let Some(scheme) = &self.scheme {
            output.push_str(scheme);
            output.push(':');
        }
        if let Some(host) = &self.host {
            output.push_str("//");
            if let Some(userinfo) = &self.userinfo {
                output.push_str(userinfo);
                output.push('@');
            }
            let ip = expand_ip
                .then(|| {
                    host.strip_prefix('[')?
                        .strip_suffix(']')?
                        .parse::<std::net::Ipv6Addr>()
                        .ok()
                })
                .flatten();
            if let Some(ip) = ip {
                output.push('[');
                for (i, segment) in ip.segments().into_iter().enumerate() {
                    if i != 0 {
                        output.push(':');
                    }
                    let _ = write!(output, "{segment:04x}");
                }
                output.push(']');
            } else {
                output.push_str(host);
            }
            if let Some(port) = &self.port {
                output.push(':');
                output.push_str(port);
            }
        }
        output.push_str(&self.path);
        if let Some(query) = &self.query {
            output.push('?');
            output.push_str(query);
        }
        if !exclude_fragment && let Some(fragment) = &self.fragment {
            output.push('#');
            output.push_str(fragment);
        }
        output
    }

    fn normalized(&self) -> Self {
        let mut normalized = self.clone();
        if crate::mem::overflow_pending() {
            return normalized;
        }
        if let Some(scheme) = &mut normalized.scheme {
            scheme.make_ascii_lowercase();
        }
        if let Some(host) = &mut normalized.host {
            *host = normalize_percent(host, true);
        }
        if let Some(port) = &mut normalized.port
            && !port.is_empty()
        {
            let trimmed = port.trim_start_matches('0');
            *port = if trimmed.is_empty() { "0" } else { trimmed }.to_owned();
        }
        for component in [
            &mut normalized.userinfo,
            &mut normalized.query,
            &mut normalized.fragment,
        ]
        .into_iter()
        .flatten()
        {
            *component = normalize_percent(component, false);
        }
        let path = normalize_percent(&self.path, false);
        normalized.path = clean_path(&path, self.host.is_some(), self.scheme.is_none());
        normalized.charge = SegmentCharge::for_path(&normalized.path);
        normalized
    }

    fn resolve(mut self, base: &Self) -> Self {
        if self.scheme.is_none() {
            self.scheme.clone_from(&base.scheme);
            if self.host.is_none() {
                self.host.clone_from(&base.host);
                self.userinfo.clone_from(&base.userinfo);
                self.port.clone_from(&base.port);
                if self.path.is_empty() {
                    self.path.clone_from(&base.path);
                    if self.query.is_none() {
                        self.query.clone_from(&base.query);
                    }
                    return self;
                }
                if !self.path.starts_with('/') {
                    let prefix = base
                        .path
                        .rfind('/')
                        .map(|i| &base.path[..=i])
                        .unwrap_or(if base.host.is_some() { "/" } else { "" });
                    self.path.insert_str(0, prefix);
                }
            }
        }
        self.path = clean_path(&self.path, self.host.is_some(), false);
        if self.host.is_none() && self.path.starts_with("//") {
            self.path.insert_str(0, "/.");
        }
        self
    }
}

fn normalize_percent(input: &str, lowercase: bool) -> String {
    let mut normalized = String::with_capacity(input.len());
    let mut input = input.bytes();
    while let Some(byte) = input.next() {
        if byte == b'%' {
            // Components have already passed fluent-uri validation.
            let high = input.next().unwrap();
            let low = input.next().unwrap();
            let decoded = ((high as char).to_digit(16).unwrap() * 16
                + (low as char).to_digit(16).unwrap()) as u8;
            if !decoded.is_ascii_alphanumeric() && !b"-._~".contains(&decoded) {
                normalized.extend([
                    '%',
                    high.to_ascii_uppercase() as char,
                    low.to_ascii_uppercase() as char,
                ]);
                continue;
            }
            normalized.push(if lowercase {
                decoded.to_ascii_lowercase()
            } else {
                decoded
            } as char);
        } else {
            normalized.push(if lowercase {
                byte.to_ascii_lowercase()
            } else {
                byte
            } as char);
        }
    }
    normalized
}

fn clean_path(path: &str, authority: bool, relative: bool) -> String {
    if path.is_empty() {
        return String::new();
    }
    let (absolute, inner) = match path.strip_prefix('/') {
        Some(inner) => (true, inner),
        None => (false, path),
    };
    let mut segments = inner.split('/').peekable();
    let mut result = Vec::new();
    while let Some(segment) = segments.next() {
        match segment {
            "." if result.is_empty()
                && segments.peek().is_some_and(|s| {
                    (!authority && s.is_empty())
                        || (relative && (!absolute || authority) && s.contains(':'))
                }) =>
            {
                result.push(segment)
            }
            "." => {
                if segments.peek().is_none() && (!result.is_empty() || authority) {
                    result.push("");
                }
            }
            ".." if relative
                && (!absolute || authority)
                && (result.is_empty() || result.last() == Some(&"..")) =>
            {
                result.push(segment)
            }
            ".." => {
                result.pop();
                if segments.peek().is_none() && (!result.is_empty() || authority) {
                    result.push("");
                }
            }
            _ => result.push(segment),
        }
    }
    let mut path = result.join("/");
    if absolute {
        path.insert(0, '/');
    }
    path
}

/// `port_str_to_long_checked`.
fn port_to_long(port: &str) -> i64 {
    let significant = port.trim_start_matches('0');
    if significant.is_empty() {
        0
    } else {
        significant.parse().unwrap_or(-1)
    }
}

fn rfc_read(uri: &mut RfcUri, comp: Comp, mode: Mode) -> Zval {
    let parts = uri.parts(mode);
    let value = match comp {
        Comp::Scheme => parts.scheme.as_deref(),
        Comp::UserInfo => parts.userinfo.as_deref(),
        Comp::Username => parts
            .userinfo
            .as_deref()
            .map(|s| s.split_once(':').map_or(s, |(user, _)| user)),
        Comp::Password => parts
            .userinfo
            .as_deref()
            .map(|s| s.split_once(':').map_or("", |(_, password)| password)),
        Comp::Host => parts.host.as_deref(),
        Comp::Port => {
            return parts
                .port
                .as_deref()
                .filter(|s| !s.is_empty())
                .map_or(Zval::Null, |s| Zval::Long(port_to_long(s)));
        }
        Comp::Path => Some(parts.path.as_str()),
        Comp::Query => parts.query.as_deref(),
        Comp::Fragment => parts.fragment.as_deref(),
    };
    value.map_or(Zval::Null, |s| str_zval(s.as_bytes()))
}

/// What a failed component write raised.
enum WriteErr {
    Fixed(&'static str, String),
    WhatWg(&'static str),
}

fn invalid_component(message: &str) -> WriteErr {
    WriteErr::Fixed(INVALID_URI_EXCEPTION, message.to_owned())
}

fn rfc_write(uri: &mut RfcUri, comp: Comp, value: &Zval) -> Result<(), WriteErr> {
    let bytes = bytes_of(value);
    let malformed = || {
        invalid_component(match comp {
            Comp::Scheme => "The specified scheme is malformed",
            Comp::UserInfo => "The specified userinfo is malformed",
            Comp::Host => "The specified host is malformed",
            Comp::Port => "The specified port is malformed",
            Comp::Path => "The specified path is malformed",
            Comp::Query => "The specified query is malformed",
            Comp::Fragment => "The specified fragment is malformed",
            _ => unreachable!(),
        })
    };
    let input = if value.is_null() {
        None
    } else if let Zval::Long(port) = value {
        Some(port.to_string())
    } else {
        Some(
            std::str::from_utf8(&bytes)
                .map_err(|_| malformed())?
                .to_owned(),
        )
    };
    let parts = &mut uri.raw;
    match comp {
        Comp::Scheme => {
            if let Some(scheme) = &input
                && fluent_uri::component::Scheme::new(scheme).is_none()
            {
                return Err(malformed());
            }
            parts.scheme = input;
        }
        Comp::UserInfo => {
            if parts.host.is_none() && input.is_some() {
                return Err(invalid_component(
                    "Cannot set a userinfo without having a host",
                ));
            }
            parts.userinfo = input;
        }
        Comp::Host => {
            if input.is_none() {
                if parts.userinfo.is_some() {
                    return Err(invalid_component(
                        "Cannot remove the host from a URI that has a userinfo",
                    ));
                }
                if parts.port.is_some() {
                    return Err(invalid_component(
                        "Cannot remove the host from a URI that has a port",
                    ));
                }
            } else if parts.host.is_none() && parts.path == "/" {
                // The slash of a hostless root lives in the absolute-path
                // flag. Adding an authority clears that flag.
                parts.path.clear();
            } else if !parts.path.is_empty() && !parts.path.starts_with('/') {
                parts.path.insert(0, '/');
            }
            parts.host = input;
        }
        Comp::Port => {
            if parts.host.is_none() && input.is_some() {
                return Err(invalid_component("Cannot set a port without having a host"));
            }
            parts.port = input;
        }
        Comp::Path => {
            let path = input.unwrap_or_default();
            if parts.host.is_some() && !path.is_empty() && !path.starts_with('/') {
                return Err(malformed());
            }
            parts.path = path;
            parts.charge = SegmentCharge::for_path(&parts.path);
        }
        Comp::Query => parts.query = input,
        Comp::Fragment => parts.fragment = input,
        Comp::Username | Comp::Password => {
            let name = if comp == Comp::Username {
                "username"
            } else {
                "password"
            };
            return Err(WriteErr::Fixed(
                RFC_URI,
                format!("Cannot modify readonly property {RFC_URI}::${name}"),
            ));
        }
    }
    if parts.host.is_none() {
        if parts.path.starts_with("//") {
            parts.path.insert_str(0, "/.");
        } else if parts.scheme.is_none()
            && parts
                .path
                .split('/')
                .next()
                .is_some_and(|s| s.contains(':'))
        {
            parts.path.insert_str(0, "./");
        }
    }

    // Validate both the result and the component boundaries. For example, a
    // query containing '#' would otherwise silently write a fragment.
    let parsed = RfcParts::parse(&parts.render(false, false)).ok_or_else(malformed)?;
    if parsed.scheme != parts.scheme
        || parsed.userinfo != parts.userinfo
        || parsed.host != parts.host
        || parsed.port != parts.port
        || parsed.path != parts.path
        || parsed.query != parts.query
        || parsed.fragment != parts.fragment
    {
        return Err(malformed());
    }
    uri.normalized = None;
    Ok(())
}

fn rfc_to_string(uri: &mut RfcUri, mode: Mode, exclude_fragment: bool) -> Option<Vec<u8>> {
    Some(uri.parts(mode).render(exclude_fragment, true).into_bytes())
}

fn rfc_parse(vm: &mut Vm, data: &[u8], base: Option<&RfcParts>, silent: bool) -> Option<RfcUri> {
    let Some(mut raw) = std::str::from_utf8(data).ok().and_then(RfcParts::parse) else {
        if !silent {
            vm.throw_error(INVALID_URI_EXCEPTION, "The specified URI is malformed");
        }
        return None;
    };
    if let Some(base) = base {
        if base.scheme.is_none() {
            if !silent {
                vm.throw_error(
                    INVALID_URI_EXCEPTION,
                    "The specified base URI must be absolute",
                );
            }
            return None;
        }
        raw = raw.resolve(base);
    }
    if raw
        .port
        .as_deref()
        .is_some_and(|p| !p.is_empty() && port_to_long(p) == -1)
    {
        if !silent {
            vm.throw_error(INVALID_URI_EXCEPTION, "The port is out of range");
        }
        return None;
    }
    Some(RfcUri {
        raw,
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
        // The reference parses IPv4 parts in a terminated host buffer.
        // Newer Lexbor logs positions in the original URL, including its tail.
        let context = if matches!(
            name,
            "Ipv4TooManyParts" | "Ipv4NonNumericPart" | "Ipv4OutOfRangePart"
        ) {
            context
                .split(|b| matches!(b, b':' | b'/' | b'?' | b'#' | b'\\'))
                .next()
                .unwrap_or_default()
        } else {
            context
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
        .native(|d: &mut UriObj| d.serialize(mode, false))
        .flatten();
    match s {
        Some(b) => Zval::Str(ZStr::new(b)),
        None => {
            cannot_recompose(vm, &this);
            Zval::Null
        }
    }
}

fn equals_impl(vm: &mut Vm, args: &mut CallArgs) -> Zval {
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
        .native(|d: &mut UriObj| d.serialize(Mode::Ascii, exclude_fragment))
        .flatten();
    let Some(sa) = sa else {
        cannot_recompose(vm, &this);
        return Zval::Null;
    };
    let sb = that
        .native(|d: &mut UriObj| d.serialize(Mode::Ascii, exclude_fragment))
        .flatten();
    let Some(sb) = sb else {
        cannot_recompose(vm, &that);
        return Zval::Null;
    };
    Zval::Bool(sa == sb)
}

fn serialize_method(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some(this) = vm.this() else {
        return Zval::Null;
    };
    let s = this
        .native(|d: &mut UriObj| d.serialize(Mode::Raw, false))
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

fn unserialize_method(vm: &mut Vm, a: &mut CallArgs) -> Zval {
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
    let Some(Zval::Arr(state)) = data.query_int(0, Zval::clone) else {
        return invalid_serialization(vm, &class);
    };
    if state.len() != 1 {
        return invalid_serialization(vm, &class);
    }
    let Some(Zval::Str(uri)) = state.query_str(b"uri", Zval::clone) else {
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
    let Some(Zval::Arr(props)) = data.query_int(1, Zval::clone) else {
        return invalid_serialization(vm, &class);
    };
    if !props.is_empty() {
        return invalid_serialization(vm, &class);
    }
    this.native(|d: &mut UriObj| d.inner = Some(parsed));
    Zval::Null
}

fn debug_info_method(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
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

fn rfc_base(z: &Zval) -> Option<RfcParts> {
    let Zval::Obj(object) = z else {
        return None;
    };
    object
        .native(|data: &mut UriObj| match &data.inner {
            Some(Handle::Rfc(uri)) => Some(uri.raw.clone()),
            _ => None,
        })
        .flatten()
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
#[cfg(not(target_os = "wasi"))]
pub(crate) enum HttpParser {
    ParseUrl,
    Rfc3986,
    WhatWg,
    Invalid,
}

/// Does the configured parser accept `path`? `php_uri_parse_to_struct` with
/// `silent` returns NULL when the parser rejects the URL.
#[cfg(not(target_os = "wasi"))]
pub(crate) fn http_parser_accepts(vm: &mut Vm, path: &[u8], parser: HttpParser) -> bool {
    match parser {
        HttpParser::ParseUrl => super::string::url_parse(path).is_some(),
        // an RFC 3986 parse must produce a scheme to count as an http URL
        HttpParser::Rfc3986 => {
            rfc_parse(vm, path, None, true).is_some_and(|u| u.raw.scheme.is_some())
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

fn rfc_parse_static(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let data = bytes_of(&arg(args, 0));
    let base = rfc_base(&arg(args, 1));
    let Some(parsed) = rfc_parse(vm, &data, base.as_ref(), true) else {
        return Zval::Null;
    };
    rfc_finish(vm, parsed)
}

fn rfc_construct(vm: &mut Vm, args: &mut CallArgs) -> Zval {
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
    let base = rfc_base(&arg(args, 1));
    let Some(parsed) = rfc_parse(vm, &data, base.as_ref(), false) else {
        return Zval::Null;
    };
    this.native(|d: &mut UriObj| d.inner = Some(Handle::Rfc(Box::new(parsed))));
    Zval::Null
}

fn rfc_resolve(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(this) = vm.this() else {
        return Zval::Null;
    };
    let data = bytes_of(&arg(args, 0));
    let base = rfc_base(&Zval::Obj(this.clone()));
    let Some(parsed) = rfc_parse(vm, &data, base.as_ref(), false) else {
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
            fn $f(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
                read_component(vm, $c, $m)
            }
        )*
    };
}

macro_rules! writers {
    ($($f:ident => $c:expr),* $(,)?) => {
        $(
            fn $f(vm: &mut Vm, a: &mut CallArgs) -> Zval {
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

fn wg_equals(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    equals_impl(vm, args)
}

fn wg_parse_static(vm: &mut Vm, args: &mut CallArgs) -> Zval {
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
    if want
        && let Some(e) = &r.errors
        && !assign_ref(vm, &args.at(2), e)
    {
        return Zval::Null;
    }
    let Some(url) = r.url else {
        return Zval::Null;
    };
    o.native(|d: &mut UriObj| d.inner = Some(Handle::Wg(url)));
    Zval::Obj(o)
}

fn wg_construct(vm: &mut Vm, args: &mut CallArgs) -> Zval {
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
    if want
        && let Some(e) = &r.errors
        && !assign_ref(vm, &args.at(2), e)
    {
        return Zval::Null;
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

fn wg_resolve(vm: &mut Vm, args: &mut CallArgs) -> Zval {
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
    if want
        && let Some(e) = &r.errors
        && !assign_ref(vm, &args.at(1), e)
    {
        return Zval::Null;
    }
    let Some(url) = r.url else {
        return Zval::Null;
    };
    o.native(|d: &mut UriObj| d.inner = Some(Handle::Wg(url)));
    Zval::Obj(o)
}

fn w_to_ascii_string(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some(this) = vm.this() else {
        return Zval::Null;
    };
    let s = this
        .native(|d: &mut UriObj| d.serialize(Mode::Ascii, false))
        .flatten()
        .unwrap_or_default();
    Zval::Str(ZStr::new(s))
}

fn w_to_unicode_string(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some(this) = vm.this() else {
        return Zval::Null;
    };
    let s = this
        .native(|d: &mut UriObj| d.serialize(Mode::Unicode, false))
        .flatten()
        .unwrap_or_default();
    Zval::Str(ZStr::new(s))
}

// ---- exception / enum classes -----------------------------------------------------------

/// `Uri\WhatWg\InvalidUrlException::__construct`.
fn invalid_url_construct(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(this) = vm.this() else {
        return Zval::Null;
    };
    // `update_exception_properties`: message if given, code if non-zero,
    // previous if given.
    let message = arg(args, 0);
    if let Zval::Str(s) = &message
        && !s.as_bytes().is_empty()
    {
        set_ex_prop(&this, EX_MESSAGE, message.clone());
    }
    if let Zval::Long(l) = arg(args, 2)
        && l != 0
    {
        set_ex_prop(&this, EX_CODE, Zval::Long(l));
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
    a.values().all(|v| match &*v {
        // references are not dereferenced: they could change type later
        Zval::Obj(o) => o.ce().instance_of(&ce),
        _ => false,
    })
}

/// `Uri\WhatWg\UrlValidationError::__construct`.
fn validation_error_construct(vm: &mut Vm, args: &mut CallArgs) -> Zval {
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

fn r_to_string(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    to_string_method(vm, Mode::Ascii)
}

fn r_to_raw_string(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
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
