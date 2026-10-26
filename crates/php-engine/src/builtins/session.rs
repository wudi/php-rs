//! ext/session: the `files` and `user` save handlers, the `php`,
//! `php_binary` and `php_serialize` serializers, the cache limiters, the
//! cookie and the exported functions.
//!
//! Modelled on ext/session/session.c, mod_files.c, mod_user.c and
//! mod_user_class.c. Serialization reuses `serialize.rs` exactly as
//! `PS_SERIALIZER_ENCODE/DECODE_FUNC` call `php_var_serialize` /
//! `php_var_unserialize`.

use std::cell::RefCell;
use std::collections::HashMap;
use std::io::Write;
use std::rc::Rc;

use super::{BuiltinClass, arg, has_arg};
use crate::array::{Key, ZArray};
use crate::func::{AttrDecl, BuiltinFn};
use crate::vm::Vm;
use crate::zval::{ZRef, ZStr, Zval};

/// `PS_MAX_SID_LENGTH` (session.c:77).
const PS_MAX_SID_LENGTH: usize = 256;
/// `SESSION_FORBIDDEN_CHARS`.
const FORBIDDEN: &[u8] = b"=,;.[ \t\r\n\x0b\x0c";
/// `FILE_PREFIX` (mod_files.c).
const FILE_PREFIX: &[u8] = b"sess_";
/// `PS_BIN_MAX` (session.c): keys longer than this are skipped by php_binary.
const PS_BIN_MAX: usize = 127;
/// `hexconvtab` (session.c) — base64's `/` and `+` are unusable in URLs.
const HEXCONV: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ,-";

/// `php_session_status`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Disabled = 0,
    None = 1,
    Active = 2,
}

/// The save handler in use (`ps_module`).
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Handler {
    Files,
    User,
}

/// The serializer in use (`ps_serializer`).
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Serializer {
    /// `php_serialize`: one `php_var_serialize` of the whole `$_SESSION`.
    PhpSerialize,
    /// `php`: `key|serialized-value` per entry.
    Php,
    /// `php_binary`: one length byte, key, serialized value.
    PhpBinary,
}

/// `ps_files` (mod_files.c).
#[derive(Default)]
pub struct FilesData {
    /// the last opened key, so a regenerate reopens only when it changed
    last_key: Option<ZStr>,
    basedir: Vec<u8>,
    dirdepth: usize,
    st_size: usize,
    filemode: u32,
}

/// A registered user save handler callback (`PS(mod_user_names)`).
#[derive(Clone)]
pub struct UserCb(Zval);

impl Default for UserCb {
    fn default() -> Self {
        UserCb(Zval::Undef)
    }
}

impl UserCb {
    fn is_undef(&self) -> bool {
        matches!(self.0, Zval::Undef)
    }
}

/// `PS(mod_user_names)`.
#[derive(Default, Clone)]
pub struct UserNames {
    open: UserCb,
    close: UserCb,
    read: UserCb,
    write: UserCb,
    destroy: UserCb,
    gc: UserCb,
    create_sid: UserCb,
    validate_sid: UserCb,
    update_timestamp: UserCb,
}

/// `php_ps_globals`: everything ext/session keeps between calls.
pub struct SessionState {
    pub status: Status,
    pub id: Option<ZStr>,
    pub mod_data: Option<FilesData>,
    /// `session.save_path` / `session.name` / ... live in `vm.ini`; these are
    /// the decoded forms `PS()` reads.
    pub save_path: ZStr,
    pub session_name: ZStr,
    pub save_handler: Option<Handler>,
    pub serializer: Option<Serializer>,
    pub default_mod: Option<Handler>,
    pub auto_start: bool,
    pub gc_probability: i64,
    pub gc_divisor: i64,
    pub gc_maxlifetime: i64,
    pub lazy_write: bool,
    pub use_cookies: bool,
    pub use_only_cookies: bool,
    pub use_strict_mode: bool,
    pub use_trans_sid: bool,
    pub referer_check: ZStr,
    pub cookie_lifetime: i64,
    pub cookie_path: ZStr,
    pub cookie_domain: ZStr,
    pub cookie_secure: bool,
    pub cookie_partitioned: bool,
    pub cookie_httponly: bool,
    pub cookie_samesite: ZStr,
    pub cache_limiter: ZStr,
    pub cache_expire: i64,
    pub sid_length: i64,
    pub sid_bits_per_character: i64,
    pub in_save_handler: bool,
    pub set_handler: bool,
    pub mod_user_implemented: bool,
    pub mod_user_class_name: Option<ZStr>,
    pub mod_user_is_open: bool,
    pub mod_user_names: UserNames,
    /// `PS(session_vars)`: the encoded data read at start (lazy_write)
    pub session_vars: Option<ZStr>,
    pub send_cookie: bool,
    pub define_sid: bool,
    /// `PS(http_session_vars)`: the `$_SESSION` reference
    pub http_session_vars: Option<ZRef>,
    pub session_started_filename: Option<ZStr>,
    pub session_started_lineno: u32,
    /// has the request-startup RINIT run (so a second script does not repeat it)
    pub rinit_done: bool,
    /// has the request-shutdown RSHUTDOWN run
    pub rshutdown_done: bool,
}

impl Default for SessionState {
    fn default() -> Self {
        SessionState {
            status: Status::None,
            id: None,
            mod_data: None,
            save_path: ZStr::empty(),
            session_name: ZStr::from("PHPSESSID"),
            save_handler: None,
            serializer: None,
            default_mod: None,
            auto_start: false,
            gc_probability: 1,
            gc_divisor: 100,
            gc_maxlifetime: 1440,
            lazy_write: true,
            use_cookies: true,
            use_only_cookies: true,
            use_strict_mode: false,
            use_trans_sid: false,
            referer_check: ZStr::empty(),
            cookie_lifetime: 0,
            cookie_path: ZStr::from("/"),
            cookie_domain: ZStr::empty(),
            cookie_secure: false,
            cookie_partitioned: false,
            cookie_httponly: false,
            cookie_samesite: ZStr::empty(),
            cache_limiter: ZStr::from("nocache"),
            cache_expire: 180,
            sid_length: 32,
            sid_bits_per_character: 4,
            in_save_handler: false,
            set_handler: false,
            mod_user_implemented: false,
            mod_user_class_name: None,
            mod_user_is_open: false,
            mod_user_names: UserNames::default(),
            session_vars: None,
            send_cookie: false,
            define_sid: true,
            http_session_vars: None,
            session_started_filename: None,
            session_started_lineno: 0,
            rinit_done: false,
            rshutdown_done: false,
        }
    }
}

// =====================================================================================
// INI: every session directive reflects into the state above.
// =====================================================================================

/// `ini_default` entries for ext/session, in `php_session.h`'s registration
/// order (the order `ini_get_all()` lists them).
pub const INI_DEFAULTS: &[(&str, &str)] = &[
    ("session.save_path", ""),
    ("session.name", "PHPSESSID"),
    ("session.save_handler", "files"),
    ("session.auto_start", "0"),
    ("session.gc_probability", "1"),
    ("session.gc_divisor", "100"),
    ("session.gc_maxlifetime", "1440"),
    ("session.serialize_handler", "php"),
    ("session.cookie_lifetime", "0"),
    ("session.cookie_path", "/"),
    ("session.cookie_domain", ""),
    ("session.cookie_secure", "0"),
    ("session.cookie_partitioned", "0"),
    ("session.cookie_httponly", "0"),
    ("session.cookie_samesite", ""),
    ("session.use_cookies", "1"),
    ("session.use_only_cookies", "1"),
    ("session.use_strict_mode", "0"),
    ("session.referer_check", ""),
    ("session.cache_limiter", "nocache"),
    ("session.cache_expire", "180"),
    ("session.use_trans_sid", "0"),
    ("session.sid_length", "32"),
    ("session.sid_bits_per_character", "4"),
    ("session.lazy_write", "1"),
    ("session.upload_progress.enabled", "1"),
    ("session.upload_progress.cleanup", "1"),
    ("session.upload_progress.prefix", "upload_progress_"),
    ("session.upload_progress.name", "PHP_SESSION_UPLOAD_PROGRESS"),
    ("session.upload_progress.freq", "1%"),
    ("session.upload_progress.min_freq", "1"),
];

/// `PHP_INI_PERDIR` directives: refused at runtime (`OnUpdateBool` returns
/// false for a stage that may not change them).
pub fn is_perdir(name: &[u8]) -> bool {
    matches!(
        name,
        b"session.auto_start"
            | b"session.upload_progress.enabled"
            | b"session.upload_progress.cleanup"
            | b"session.upload_progress.prefix"
            | b"session.upload_progress.name"
            | b"session.upload_progress.freq"
            | b"session.upload_progress.min_freq"
    )
}

/// `ini_get_all()` access flags for the session directives.
pub fn ini_access(name: &[u8]) -> i64 {
    if is_perdir(name) { 2 } else { 7 }
}

/// True for every directive ext/session registers.
pub fn is_session_ini(name: &[u8]) -> bool {
    name.starts_with(b"session.")
}

fn ini_on(vm: &Vm, name: &[u8]) -> bool {
    vm.ini_on(name)
}

fn ini_str(vm: &Vm, name: &[u8]) -> ZStr {
    match vm.ini.get(name) {
        Some(v) => v.clone(),
        None => super::errfuncs::ini_default(name)
            .map(ZStr::from)
            .unwrap_or_default(),
    }
}

fn ini_long(vm: &Vm, name: &[u8]) -> i64 {
    let s = ini_str(vm, name);
    super::errfuncs::ini_atoi(s.as_bytes())
}

/// Re-read every session directive into the state, as `REGISTER_INI_ENTRIES`
/// does once the handlers have run.
pub fn sync_ini(vm: &mut Vm) {
    let save_path = ini_str(vm, b"session.save_path");
    let name = ini_str(vm, b"session.name");
    let handler = ini_str(vm, b"session.save_handler");
    let serializer = ini_str(vm, b"session.serialize_handler");
    let referer = ini_str(vm, b"session.referer_check");
    let path = ini_str(vm, b"session.cookie_path");
    let domain = ini_str(vm, b"session.cookie_domain");
    let samesite = ini_str(vm, b"session.cookie_samesite");
    let limiter = ini_str(vm, b"session.cache_limiter");
    let st = &mut vm.ext.session;
    st.save_path = save_path;
    st.session_name = name;
    st.save_handler = match handler.as_bytes() {
        b"files" => Some(Handler::Files),
        b"user" => Some(Handler::User),
        _ => None,
    };
    st.serializer = match serializer.as_bytes() {
        b"php_serialize" => Some(Serializer::PhpSerialize),
        b"php" => Some(Serializer::Php),
        b"php_binary" => Some(Serializer::PhpBinary),
        _ => None,
    };
    st.auto_start = ini_on(vm, b"session.auto_start");
    st.gc_probability = ini_long(vm, b"session.gc_probability");
    st.gc_divisor = ini_long(vm, b"session.gc_divisor");
    st.gc_maxlifetime = ini_long(vm, b"session.gc_maxlifetime");
    st.lazy_write = ini_on(vm, b"session.lazy_write");
    st.use_cookies = ini_on(vm, b"session.use_cookies");
    st.use_only_cookies = ini_on(vm, b"session.use_only_cookies");
    st.use_strict_mode = ini_on(vm, b"session.use_strict_mode");
    st.use_trans_sid = ini_on(vm, b"session.use_trans_sid");
    st.referer_check = referer;
    st.cookie_lifetime = ini_long(vm, b"session.cookie_lifetime");
    st.cookie_path = path;
    st.cookie_domain = domain;
    st.cookie_secure = ini_on(vm, b"session.cookie_secure");
    st.cookie_partitioned = ini_on(vm, b"session.cookie_partitioned");
    st.cookie_httponly = ini_on(vm, b"session.cookie_httponly");
    st.cookie_samesite = samesite;
    st.cache_limiter = limiter;
    st.cache_expire = ini_long(vm, b"session.cache_expire");
    st.sid_length = ini_long(vm, b"session.sid_length");
    st.sid_bits_per_character = ini_long(vm, b"session.sid_bits_per_character");
}
