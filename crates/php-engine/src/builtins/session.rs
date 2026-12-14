//! ext/session: the `files` and `user` save handlers, the `php`,
//! `php_binary` and `php_serialize` serializers, the cache limiters, the
//! cookie and the exported functions.
//!
//! Modelled on ext/session/session.c, mod_files.c, mod_user.c and
//! mod_user_class.c. Serialization reuses `serialize.rs` exactly as
//! `PS_SERIALIZER_ENCODE/DECODE_FUNC` call `php_var_serialize` /
//! `php_var_unserialize`.

use crate::args::Arguments as CallArgs;
use crate::array::ArrayHandle;

use super::{BuiltinClass, arg, has_arg};
use crate::array::{ArraySnapshot, Key, ZArray};
use crate::constexpr::CExpr;
use crate::func::AttrDecl;
use crate::vm::Vm;
use crate::vm::make_ref;
use crate::zval::{ZRef, ZStr, Zval};

/// `PS_MAX_SID_LENGTH` (session.c:77).
const PS_MAX_SID_LENGTH: usize = 256;
/// `SESSION_FORBIDDEN_CHARS`.
const FORBIDDEN: &[u8] = b"=,;.[ \t\r\n\x0b\x0c";
/// `SESSION_FORBIDDEN_CHARS_FOR_ERROR_MSG`: the escaped form the message prints.
const FORBIDDEN_MSG: &str = "=,;.[ \\t\\r\\n\\013\\014";
/// `FILE_PREFIX` (mod_files.c).
const FILE_PREFIX: &[u8] = b"sess_";
/// `PS_BIN_MAX` (session.c): keys longer than this are skipped by php_binary.
const PS_BIN_MAX: usize = 127;
/// `hexconvtab` (session.c) — base64's `/` and `+` are unusable in URLs.
const HEXCONV: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ,-";
/// `MAXPATHLEN` as the path-length checks of mod_files.c see it.
const MAXPATHLEN: usize = crate::platform::PATH_MAX as usize;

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
    #[cfg(feature = "ext-memcached")]
    Memcached,
    #[cfg(all(not(target_os = "wasi"), feature = "ext-redis"))]
    Redis,
    #[cfg(all(not(target_os = "wasi"), feature = "ext-redis"))]
    RedisCluster,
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
pub struct FilesData {
    /// the last opened key, so a regenerate reopens only when it changed
    #[cfg(not(target_os = "wasi"))]
    last_key: Option<ZStr>,
    basedir: Vec<u8>,
    dirdepth: usize,
    st_size: usize,
    #[cfg(not(target_os = "wasi"))]
    filemode: u32,
    fd: i32,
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
    fn get(&self) -> Option<Zval> {
        if self.is_undef() {
            None
        } else {
            Some(self.0.clone())
        }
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
    #[cfg(feature = "ext-memcached")]
    pub memcached_data: Option<super::memcached::session::MemcachedSessionData>,
    #[cfg(all(not(target_os = "wasi"), feature = "ext-redis"))]
    pub(super) redis_data: Option<super::redis::session::SessionData>,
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
    /// the prefix `php_verror` would put on a message ("PHP Startup", ...)
    pub error_prefix: Option<&'static str>,
    /// has the request-startup RINIT run (so a second script does not repeat it)
    pub rinit_done: bool,
    /// has the request-shutdown RSHUTDOWN run
    pub rshutdown_done: bool,
}

impl SessionState {
    fn has_open_handler(&self) -> bool {
        let open = self.mod_data.is_some() || self.mod_user_implemented;
        #[cfg(feature = "ext-memcached")]
        let open = open || self.memcached_data.is_some();
        #[cfg(all(not(target_os = "wasi"), feature = "ext-redis"))]
        let open = open || self.redis_data.is_some();
        open
    }
}

impl Default for SessionState {
    fn default() -> Self {
        SessionState {
            status: Status::None,
            id: None,
            mod_data: None,
            #[cfg(feature = "ext-memcached")]
            memcached_data: None,
            #[cfg(all(not(target_os = "wasi"), feature = "ext-redis"))]
            redis_data: None,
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
            error_prefix: None,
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
    ("session.trans_sid_tags", "a=href,area=href,frame=src,form="),
    ("session.trans_sid_hosts", ""),
    ("url_rewriter.tags", "form="),
    ("url_rewriter.hosts", ""),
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
    ("session.upload_progress.enabled", "0"),
    ("session.upload_progress.cleanup", "1"),
    ("session.upload_progress.prefix", "upload_progress_"),
    (
        "session.upload_progress.name",
        "PHP_SESSION_UPLOAD_PROGRESS",
    ),
    ("session.upload_progress.freq", "1%"),
    ("session.upload_progress.min_freq", "1"),
];

/// The registered position of a directive, so `-d` values run in the order
/// Zend applies them rather than the order they appear on the command line.
pub fn ini_rank(name: &str) -> Option<usize> {
    // session.trans_sid_tags/hosts are ext/standard's, registered after
    // session's own entries
    if matches!(name, "session.trans_sid_tags" | "session.trans_sid_hosts") {
        return Some(INI_DEFAULTS.len());
    }
    INI_DEFAULTS.iter().position(|(k, _)| *k == name)
}

/// The directive names above, for `ini_get_all`'s list.
pub fn ini_names() -> impl Iterator<Item = &'static str> {
    INI_DEFAULTS.iter().map(|(k, _)| *k)
}

/// The registered default of a session directive.
pub fn ini_default(name: &[u8]) -> Option<&'static str> {
    INI_DEFAULTS
        .iter()
        .find(|(k, _)| k.as_bytes() == name)
        .map(|(_, v)| *v)
}

/// `PHP_INI_PERDIR` directives: refused at runtime.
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

/// `SESSION_CHECK_ACTIVE_STATE` / `SESSION_CHECK_OUTPUT_STATE` /
/// `SESSION_CHECK_UPLOAD_PROGRESS_STATE`, shared by every session INI handler;
/// returns false when the change is refused.
fn check_states(vm: &mut Vm, startup: bool) -> bool {
    if vm.ext.session.status == Status::Active {
        already_started_error(
            vm,
            crate::vm::errors::E::WARNING,
            "Session ini settings cannot be changed when a session is active",
        );
        return false;
    }
    if !startup
        && vm
            .ini
            .get(b"session.upload_progress.enabled".as_slice())
            .is_some_and(|v| ini_bool(v.as_bytes()))
    {
        vm.plain_error(
            "Session ini settings cannot be changed at runtime when session.upload_progress.enabled is On",
        );
        return false;
    }
    if vm.headers_sent {
        headers_sent_error(
            vm,
            "Session ini settings cannot be changed after headers have already been sent",
        );
        return false;
    }
    true
}

/// `zend_ini_parse_quantity_warn`, including its diagnostic.
fn parse_quantity_warn(vm: &mut Vm, name: &str, v: &[u8]) -> i64 {
    let (n, err) = super::errfuncs::parse_quantity(v);
    if let Some(e) = err {
        let msg = format!("Invalid \"{name}\" setting. {e}");
        perr_plain(vm, crate::vm::errors::E::WARNING, &msg);
    }
    n
}

/// C `atol`: the handlers that predate `parse_quantity`.
fn atol(v: &[u8]) -> i64 {
    super::errfuncs::ini_atoi(v)
}

/// C `strtol(s, &end, 10)`: the value and whether the whole string was consumed.
fn strtol10(v: &[u8]) -> (i64, bool) {
    let s = String::from_utf8_lossy(v);
    let t = s.trim_start();
    let mut end = 0;
    let b = t.as_bytes();
    let mut i = 0;
    if i < b.len() && (b[i] == b'+' || b[i] == b'-') {
        i += 1;
    }
    while i < b.len() && b[i].is_ascii_digit() {
        i += 1;
        end = i;
    }
    if end == 0 {
        return (0, false);
    }
    (t[..end].parse().unwrap_or(0), end == b.len())
}

/// C `strtol` on a 64-bit long: leading whitespace, optional sign, then as many
/// digits as the radix allows. Trailing garbage is ignored; overflow saturates
/// and reports ERANGE.
fn strtol_c(v: &[u8], radix: i64) -> (i64, bool) {
    let start = v
        .iter()
        .position(|c| !c.is_ascii_whitespace())
        .unwrap_or(v.len());
    let b = &v[start..];
    let (neg, b) = match b.first() {
        Some(b'-') => (true, &b[1..]),
        Some(b'+') => (false, &b[1..]),
        _ => (false, b),
    };
    let mut acc: i128 = 0;
    for &c in b {
        match (c as char).to_digit(radix as u32) {
            Some(d) => acc = (acc * radix as i128 + d as i128).min(i64::MAX as i128 + 1),
            None => break,
        }
    }
    if neg {
        acc = -acc;
    }
    if acc > i64::MAX as i128 {
        (i64::MAX, true)
    } else if acc < i64::MIN as i128 {
        (i64::MIN, true)
    } else {
        (acc as i64, false)
    }
}

/// A session directive's `on_modify` handler (session.c:605-910). Returns
/// false when the handler returns FAILURE, so the caller keeps the old value.
pub fn ini_handler(vm: &mut Vm, name: &[u8], v: &[u8], startup: bool) -> bool {
    if !check_states(vm, startup) {
        return false;
    }
    // the message a handler raises is prefixed per stage; `-d`/the ini file
    // run at module startup and ini_set() at runtime
    let had_prefix = vm.ext.session.error_prefix.is_some();
    if startup && !had_prefix {
        vm.ext.session.error_prefix = Some("PHP Startup");
    }
    let ok = ini_handler_stage(vm, name, v, startup);
    if startup && !had_prefix {
        vm.ext.session.error_prefix = None;
    }
    if startup && !ok {
        // zend_register_ini_entries_ex: a rejected -d value is replaced by the
        // directive's own default
        if let Some(d) = ini_default(name) {
            vm.ini.insert(ZStr::from_slice(name), ZStr::from(d));
        }
    }
    ok
}

fn ini_handler_stage(vm: &mut Vm, name: &[u8], v: &[u8], startup: bool) -> bool {
    match name {
        b"session.save_handler" => {
            let err_type = if startup {
                crate::vm::errors::E::ERROR
            } else {
                crate::vm::errors::E::WARNING
            };
            match find_handler(vm, v) {
                // modules are not activated yet, so the name is stored and
                // RINIT disables the session instead (session.c:619)
                None if startup => {
                    vm.ext.session.default_mod = vm.ext.session.save_handler;
                    vm.ext.session.save_handler = None;
                    true
                }
                None => {
                    let msg = format!(
                        "Session save handler \"{}\" cannot be found",
                        String::from_utf8_lossy(v)
                    );
                    perr(vm, err_type, &msg);
                    false
                }
                Some(Handler::User) if !vm.ext.session.set_handler => {
                    perr(
                        vm,
                        err_type,
                        "Session save handler \"user\" cannot be set by ini_set()",
                    );
                    false
                }
                h @ Some(_) => {
                    vm.ext.session.default_mod = vm.ext.session.save_handler;
                    vm.ext.session.save_handler = h;
                    true
                }
            }
        }
        b"session.serialize_handler" => match find_serializer(v) {
            Some(s) => {
                vm.ext.session.serializer = Some(s);
                true
            }
            None if startup => {
                vm.ext.session.serializer = None;
                true
            }
            None => {
                let msg = format!(
                    "Serialization handler \"{}\" cannot be found",
                    String::from_utf8_lossy(v)
                );
                perr(vm, crate::vm::errors::E::WARNING, &msg);
                false
            }
        },
        b"session.save_path" => {
            // OnUpdateSaveDir refuses a NUL byte only at runtime (the startup
            // stage skips it)
            if vm.ext.session.error_prefix.is_none() && v.contains(&0) {
                return false;
            }
            // session.c:693: the open_basedir check is runtime-only and looks
            // at the path component after at most two ';' separators
            if !startup && !v.is_empty() {
                let mut p = v;
                if let Some(i) = v.iter().position(|&c| c == b';') {
                    p = &v[i + 1..];
                    if let Some(j) = p.iter().position(|&c| c == b';') {
                        p = &p[j + 1..];
                    }
                }
                if !p.is_empty() && crate::builtins::fs::check_open_basedir(vm, p) {
                    return false;
                }
            }
            vm.ext.session.save_path = ZStr::from_slice(v);
            true
        }
        b"session.name" => {
            let numeric = crate::vm::ops::is_numeric_str(v, false).is_some();
            if v.is_empty() || v.contains(&0) || numeric || v.iter().any(|c| FORBIDDEN.contains(c))
            {
                let msg = format!(
                    "session.name \"{}\" must not be numeric, empty, contain null bytes or any of the following characters \"{FORBIDDEN_MSG}\"",
                    String::from_utf8_lossy(v)
                );
                perr(vm, crate::vm::errors::E::WARNING, &msg);
                return false;
            }
            vm.ext.session.session_name = ZStr::from_slice(v);
            true
        }
        b"session.cookie_lifetime" => {
            let n = atol(v);
            if n < 0 {
                perr(
                    vm,
                    crate::vm::errors::E::WARNING,
                    "CookieLifetime cannot be negative",
                );
                return false;
            }
            if n > i64::MAX - i32::MAX as i64 - 1 {
                return true;
            }
            let q = parse_quantity_warn(vm, "session.cookie_lifetime", v);
            if q < 0 {
                return false;
            }
            vm.ext.session.cookie_lifetime = q;
            true
        }
        b"session.gc_maxlifetime" | b"session.cache_expire" => {
            let q = parse_quantity_warn(vm, &String::from_utf8_lossy(name), v);
            if name == b"session.gc_maxlifetime" {
                vm.ext.session.gc_maxlifetime = q;
            } else {
                vm.ext.session.cache_expire = q;
            }
            true
        }
        b"session.cookie_path" => {
            vm.ext.session.cookie_path = ZStr::from_slice(v);
            true
        }
        b"session.cookie_domain" => {
            vm.ext.session.cookie_domain = ZStr::from_slice(v);
            true
        }
        b"session.cookie_samesite" => {
            vm.ext.session.cookie_samesite = ZStr::from_slice(v);
            true
        }
        b"session.cache_limiter" => {
            vm.ext.session.cache_limiter = ZStr::from_slice(v);
            true
        }
        b"session.cookie_secure" => {
            vm.ext.session.cookie_secure = ini_bool(v);
            true
        }
        b"session.cookie_partitioned" => {
            vm.ext.session.cookie_partitioned = ini_bool(v);
            true
        }
        b"session.cookie_httponly" => {
            vm.ext.session.cookie_httponly = ini_bool(v);
            true
        }
        b"session.use_cookies" => {
            vm.ext.session.use_cookies = ini_bool(v);
            true
        }
        b"session.lazy_write" => {
            vm.ext.session.lazy_write = ini_bool(v);
            true
        }
        b"session.use_strict_mode" => {
            vm.ext.session.use_strict_mode = ini_bool(v);
            true
        }
        b"session.use_only_cookies" => {
            let b = ini_bool(v);
            vm.ext.session.use_only_cookies = b;
            if !b {
                perr(
                    vm,
                    crate::vm::errors::E::DEPRECATED,
                    "Disabling session.use_only_cookies INI setting is deprecated",
                );
            }
            true
        }
        b"session.use_trans_sid" => {
            let b = ini_bool(v);
            vm.ext.session.use_trans_sid = b;
            if b {
                perr(
                    vm,
                    crate::vm::errors::E::DEPRECATED,
                    "Enabling session.use_trans_sid INI setting is deprecated",
                );
            }
            true
        }
        b"session.referer_check" => {
            if !v.is_empty() {
                perr(
                    vm,
                    crate::vm::errors::E::DEPRECATED,
                    "Usage of session.referer_check INI setting is deprecated",
                );
            }
            vm.ext.session.referer_check = ZStr::from_slice(v);
            true
        }
        b"session.sid_length" => {
            let (val, whole) = strtol10(v);
            if val != 32 {
                perr(
                    vm,
                    crate::vm::errors::E::DEPRECATED,
                    "session.sid_length INI setting is deprecated",
                );
            }
            if whole && (22..=PS_MAX_SID_LENGTH as i64).contains(&val) {
                vm.ext.session.sid_length = val;
                return true;
            }
            perr(
                vm,
                crate::vm::errors::E::WARNING,
                "session.configuration \"session.sid_length\" must be between 22 and 256",
            );
            false
        }
        b"session.sid_bits_per_character" => {
            let (val, whole) = strtol10(v);
            if val != 4 {
                perr(
                    vm,
                    crate::vm::errors::E::DEPRECATED,
                    "session.sid_bits_per_character INI setting is deprecated",
                );
            }
            if whole && (4..=6).contains(&val) {
                vm.ext.session.sid_bits_per_character = val;
                return true;
            }
            perr(
                vm,
                crate::vm::errors::E::WARNING,
                "session.configuration \"session.sid_bits_per_character\" must be between 4 and 6",
            );
            false
        }
        b"session.gc_probability" => {
            let q = parse_quantity_warn(vm, "session.gc_probability", v);
            if q < 0 {
                perr(
                    vm,
                    crate::vm::errors::E::WARNING,
                    "session.gc_probability must be greater than or equal to 0",
                );
                return false;
            }
            vm.ext.session.gc_probability = q;
            true
        }
        b"session.gc_divisor" => {
            let q = parse_quantity_warn(vm, "session.gc_divisor", v);
            if q <= 0 {
                perr(
                    vm,
                    crate::vm::errors::E::WARNING,
                    "session.gc_divisor must be greater than 0",
                );
                return false;
            }
            vm.ext.session.gc_divisor = q;
            true
        }
        b"session.upload_progress.freq" => {
            let n = atol(v);
            if n < 0 {
                perr(
                    vm,
                    crate::vm::errors::E::WARNING,
                    "session.upload_progress.freq must be greater than or equal to 0",
                );
                return false;
            }
            if v.last() == Some(&b'%') && n > 100 {
                perr(
                    vm,
                    crate::vm::errors::E::WARNING,
                    "session.upload_progress.freq must be less than or equal to 100%",
                );
                return false;
            }
            true
        }
        b"session.upload_progress.min_freq" => {
            let s = String::from_utf8_lossy(v);
            if s.trim().parse::<f64>().is_err() && !s.trim().is_empty() {
                // OnUpdateReal never fails
            }
            true
        }
        _ => true,
    }
}

/// `zend_ini_parse_bool`.
fn ini_bool(v: &[u8]) -> bool {
    !matches!(v, b"" | b"0" | b"off" | b"Off" | b"false" | b"no" | b"none")
}

fn ini_str(vm: &Vm, name: &[u8]) -> ZStr {
    match vm.ini.get(name) {
        Some(v) => v.clone(),
        None => ini_default(name).map(ZStr::from).unwrap_or_default(),
    }
}

fn ini_long(vm: &Vm, name: &[u8]) -> i64 {
    let s = ini_str(vm, name);
    super::errfuncs::ini_atoi(s.as_bytes())
}

/// `_php_find_ps_module`: case-insensitive.
fn find_handler(vm: &Vm, name: &[u8]) -> Option<Handler> {
    #[cfg(all(not(target_os = "wasi"), feature = "ext-redis"))]
    if vm.extension_registry().find(b"redis").is_some() {
        if name.eq_ignore_ascii_case(b"redis") {
            return Some(Handler::Redis);
        }
        if name.eq_ignore_ascii_case(b"rediscluster") {
            return Some(Handler::RedisCluster);
        }
    }
    if name.eq_ignore_ascii_case(b"files") {
        Some(Handler::Files)
    } else if name.eq_ignore_ascii_case(b"user") {
        Some(Handler::User)
    } else {
        #[cfg(feature = "ext-memcached")]
        if name.eq_ignore_ascii_case(b"memcached")
            && vm.extension_registry().find(b"memcached").is_some()
        {
            return Some(Handler::Memcached);
        }
        let _ = vm;
        None
    }
}

/// `_php_find_ps_serializer`: case-insensitive.
fn find_serializer(name: &[u8]) -> Option<Serializer> {
    if name.eq_ignore_ascii_case(b"php_serialize") {
        Some(Serializer::PhpSerialize)
    } else if name.eq_ignore_ascii_case(b"php") {
        Some(Serializer::Php)
    } else if name.eq_ignore_ascii_case(b"php_binary") {
        Some(Serializer::PhpBinary)
    } else {
        None
    }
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
    let auto_start = vm.ini_on(b"session.auto_start");
    let gc_probability = ini_long(vm, b"session.gc_probability");
    let gc_divisor = ini_long(vm, b"session.gc_divisor");
    let gc_maxlifetime = ini_long(vm, b"session.gc_maxlifetime");
    let lazy_write = vm.ini_on(b"session.lazy_write");
    let use_cookies = vm.ini_on(b"session.use_cookies");
    let use_only_cookies = vm.ini_on(b"session.use_only_cookies");
    let use_strict_mode = vm.ini_on(b"session.use_strict_mode");
    let use_trans_sid = vm.ini_on(b"session.use_trans_sid");
    let cookie_lifetime = ini_long(vm, b"session.cookie_lifetime");
    let cookie_secure = vm.ini_on(b"session.cookie_secure");
    let cookie_partitioned = vm.ini_on(b"session.cookie_partitioned");
    let cookie_httponly = vm.ini_on(b"session.cookie_httponly");
    let cache_expire = ini_long(vm, b"session.cache_expire");
    let sid_length = ini_long(vm, b"session.sid_length");
    let sid_bits = ini_long(vm, b"session.sid_bits_per_character");
    let found_handler = find_handler(vm, handler.as_bytes());
    let st = &mut vm.ext.session;
    st.save_path = save_path;
    st.session_name = name;
    st.save_handler = found_handler;
    st.serializer = find_serializer(serializer.as_bytes());
    st.auto_start = auto_start;
    st.gc_probability = gc_probability;
    st.gc_divisor = gc_divisor;
    st.gc_maxlifetime = gc_maxlifetime;
    st.lazy_write = lazy_write;
    st.use_cookies = use_cookies;
    st.use_only_cookies = use_only_cookies;
    st.use_strict_mode = use_strict_mode;
    st.use_trans_sid = use_trans_sid;
    st.referer_check = referer;
    st.cookie_lifetime = cookie_lifetime;
    st.cookie_path = path;
    st.cookie_domain = domain;
    st.cookie_secure = cookie_secure;
    st.cookie_partitioned = cookie_partitioned;
    st.cookie_httponly = cookie_httponly;
    st.cookie_samesite = samesite;
    st.cache_limiter = limiter;
    st.cache_expire = cache_expire;
    st.sid_length = sid_length;
    st.sid_bits_per_character = sid_bits;
}

// =====================================================================================
// Diagnostics: php_verror's prefix depends on the phase the message is raised in.
// =====================================================================================

/// `php_error_docref(NULL, ...)`: "PHP Startup: " at module startup, the
/// active function while running, "PHP Request Shutdown: " afterwards.
fn perr(vm: &mut Vm, level: i64, msg: &str) {
    match vm.ext.session.error_prefix {
        Some(p) => {
            // main.c:1453/1466: module startup may also be logged while it is
            // displayed, request startup is only logged
            let module_startup = p == "PHP Startup" || p == "PHP Shutdown";
            let dse = vm.ini_on(b"display_startup_errors");
            let display = vm.ini_on(b"display_errors") && dse;
            let log = vm.ini_on(b"log_errors")
                || (module_startup && (!dse || !vm.ini_on(b"display_errors")));
            let full = format!("{p}: {msg}");
            if vm.error_reporting & level != 0 {
                if display {
                    // a fatal from an ini handler during module startup is
                    // E_DONT_BAIL: the script still runs (main.c:1544)
                    if p == "PHP Startup" && level & crate::vm::errors::E::FATAL != 0 {
                        vm.error_at_bytes_dont_bail(
                            level,
                            full.as_bytes(),
                            ZStr::from("Unknown"),
                            0,
                        );
                    } else {
                        vm.error_at_bytes(level, full.as_bytes(), ZStr::from("Unknown"), 0);
                    }
                }
                if log {
                    log_unknown(vm, level, &full);
                }
            }
        }
        None => {
            let f = vm.current_function_name();
            vm.error(level, format!("{f}(): {msg}"));
        }
    }
}

/// `php_log_err` half of `php_error_cb` for a message at "Unknown" line 0.
fn log_unknown(vm: &mut Vm, level: i64, msg: &str) {
    // main.c:1474: the logged line carries the fatal's backtrace too
    let trace = if level & crate::vm::errors::E::FATAL != 0 && vm.fatal_traces() {
        format!("\nStack trace:\n{}", vm.backtrace_string())
    } else {
        String::new()
    };
    let line = format!(
        "PHP {}:  {msg} in Unknown on line 0{trace}",
        crate::vm::errors::error_type_str(level)
    );
    vm.log_err(line.as_bytes());
}

/// `zend_error`/`php_error`: no docref, so no function-name prefix at all.
fn perr_plain(vm: &mut Vm, level: i64, msg: &str) {
    match vm.ext.session.error_prefix {
        Some(_) => vm.error_at(level, msg, ZStr::empty(), 0),
        None => vm.error(level, msg),
    }
}

fn warn_str(vm: &mut Vm, msg: &str) {
    perr(vm, crate::vm::errors::E::WARNING, msg)
}

// =====================================================================================
// The `$_SESSION` array (track_init / php_get_session_var / ...)
// =====================================================================================

/// `IF_SESSION_VARS()`: the reference exists and holds an array.
fn session_vars(vm: &Vm) -> Option<Zval> {
    let r = vm.ext.session.http_session_vars.as_ref()?;
    let v = r.get();
    matches!(v, Zval::Arr(_)).then_some(v)
}

pub(crate) fn get_session_var(vm: &Vm, key: &[u8]) -> Option<Zval> {
    let Zval::Arr(a) = session_vars(vm)? else {
        return None;
    };
    a.query_str(key, Zval::clone)
}

/// `php_set_session_var`: update the entry of the shared `$_SESSION` array.
pub(crate) fn set_session_var(vm: &mut Vm, name: &[u8], val: Zval) {
    let Some(r) = vm.ext.session.http_session_vars.clone() else {
        return;
    };
    let mut v = r.get();
    if let Zval::Arr(a) = &mut v {
        ArrayHandle::make_mut(a).set(Key::Str(ZStr::from_slice(name)), val);
        r.set(v);
    }
}

/// `php_session_track_init`: destroy any existing `$_SESSION` and install a
/// fresh array behind a reference.
fn track_init(vm: &mut Vm) {
    vm.var_unset(0, b"_SESSION");
    vm.ext.session.http_session_vars = None;
    drop(vm.var_replace(0, b"_SESSION", Zval::new_arr()));
    let r = vm.var_update(0, b"_SESSION", make_ref);
    vm.ext.session.http_session_vars = Some(r);
}

// =====================================================================================
// Serializers
// =====================================================================================

/// `PS_ENCODE_LOOP`: walks a *copy* of `$_SESSION`, warns about integer keys
/// and re-reads each value by name.
fn encode_loop(vm: &mut Vm, buf: &mut Vec<u8>, mut f: impl FnMut(&mut Vm, &mut Vec<u8>, &ZStr)) {
    let Some(Zval::Arr(a)) = session_vars(vm) else {
        return;
    };
    let entries: ArraySnapshot<(Key, Zval)> = a.map_entries_owned(|k, v| (k.clone(), v.clone()));
    for (k, _) in entries {
        let key = match k {
            Key::Str(s) => s,
            Key::Int(n) => {
                warn_str(vm, &format!("Skipping numeric key {n}"));
                continue;
            }
        };
        if let Some(v) = get_session_var(vm, key.as_bytes()) {
            f(vm, buf, &key);
            let _ = &v;
        }
    }
}

fn php_serialize_encode(vm: &mut Vm) -> Option<ZStr> {
    let v = session_vars(vm)?;
    Some(crate::builtins::serialize::serialize_seq(vm, |vm, buf| {
        crate::builtins::serialize::ser_value(vm, buf, &v);
    }))
}

fn php_encode(vm: &mut Vm) -> Option<ZStr> {
    session_vars(vm)?;
    let mut fail = false;
    let out = crate::builtins::serialize::serialize_seq(vm, |vm, buf| {
        encode_loop(vm, buf, |vm, buf, key| {
            if fail {
                return;
            }
            buf.extend_from_slice(key.as_bytes());
            if key.as_bytes().contains(&b'|') {
                warn_str(
                    vm,
                    &format!(
                        "Failed to write session data. Data contains invalid key \"{}\"",
                        key.to_string_lossy()
                    ),
                );
                fail = true;
                return;
            }
            buf.push(b'|');
            if let Some(v) = get_session_var(vm, key.as_bytes()) {
                crate::builtins::serialize::ser_value(vm, buf, &v);
            }
        });
    });
    // `smart_str_0` leaves an untouched buffer NULL, which the caller treats
    // as an encode failure (session_encode() returns false)
    if fail || out.is_empty() {
        return None;
    }
    Some(out)
}

fn php_binary_encode(vm: &mut Vm) -> Option<ZStr> {
    session_vars(vm)?;
    let out = crate::builtins::serialize::serialize_seq(vm, |vm, buf| {
        encode_loop(vm, buf, |vm, buf, key| {
            if key.as_bytes().len() > PS_BIN_MAX {
                return;
            }
            buf.push(key.as_bytes().len() as u8);
            buf.extend_from_slice(key.as_bytes());
            if let Some(v) = get_session_var(vm, key.as_bytes()) {
                crate::builtins::serialize::ser_value(vm, buf, &v);
            }
        });
    });
    if out.is_empty() {
        return None;
    }
    Some(out)
}

/// `php_session_encode` returns NULL (the caller writes an empty string).
fn session_encode(vm: &mut Vm) -> Option<ZStr> {
    if session_vars(vm).is_none() {
        warn_str(vm, "Cannot encode non-existent session");
        return None;
    }
    match vm.ext.session.serializer? {
        Serializer::PhpSerialize => php_serialize_encode(vm),
        Serializer::Php => php_encode(vm),
        Serializer::PhpBinary => php_binary_encode(vm),
    }
}

/// The `php_serialize` decoder replaces `$_SESSION` with the decoded value.
fn php_serialize_decode(vm: &mut Vm, data: &[u8]) -> bool {
    let mut u = crate::builtins::serialize::SeqUnser::new(vm, data);
    let v = u.value(vm);
    let ok = v.is_some();
    u.finish(vm);
    let v = match v {
        None | Some(Zval::Null) => Zval::new_arr(),
        Some(v) => v,
    };
    if let Some(r) = vm.ext.session.http_session_vars.clone() {
        r.set(v);
    } else {
        track_init(vm);
        if let Some(r) = vm.ext.session.http_session_vars.clone() {
            r.set(v);
        }
    }
    ok || data.is_empty()
}

/// `php`: `name|value` pairs sharing one var_hash.
fn php_decode(vm: &mut Vm, data: &[u8]) -> bool {
    let n = data.len();
    let mut p = 0usize;
    let mut u = crate::builtins::serialize::SeqUnser::new(vm, data);
    let mut ok = true;
    while p < n {
        let Some(bar) = data[p..].iter().position(|&c| c == b'|') else {
            ok = false;
            break;
        };
        let name = data[p..p + bar].to_vec();
        let q = p + bar + 1;
        u.set_pos(q);
        // Zend stores the raw value, so a top-level R: keeps its reference
        match u.value_raw(vm) {
            Some(v) => {
                set_session_var(vm, &name, v);
                let next = u.pos();
                if next <= q || next > n {
                    ok = false;
                    break;
                }
                p = next;
            }
            None => {
                ok = false;
                break;
            }
        }
    }
    if ok {
        normalize_vars(vm, &u);
    }
    u.finish(vm);
    ok
}

/// `php_binary`: length byte, name, value.
fn php_binary_decode(vm: &mut Vm, data: &[u8]) -> bool {
    let n = data.len();
    let mut p = 0usize;
    let mut u = crate::builtins::serialize::SeqUnser::new(vm, data);
    let mut ok = true;
    while p < n {
        let namelen = (data[p] & 0x7f) as usize;
        if namelen > PS_BIN_MAX || p + namelen >= n {
            ok = false;
            break;
        }
        let name = data[p + 1..p + 1 + namelen].to_vec();
        let q = p + namelen + 1;
        u.set_pos(q);
        // Zend stores the raw value, so a top-level R: keeps its reference
        match u.value_raw(vm) {
            Some(v) => {
                set_session_var(vm, &name, v);
                let next = u.pos();
                if next <= q || next > n {
                    ok = false;
                    break;
                }
                p = next;
            }
            None => {
                ok = false;
                break;
            }
        }
    }
    if ok {
        normalize_vars(vm, &u);
    }
    u.finish(vm);
    ok
}

/// `php_session_normalize_vars`: resolve the decoder's own cells across the
/// whole `$_SESSION`, once every value is in, so a later `R:` can still turn an
/// earlier variable into a real reference.
fn normalize_vars(vm: &mut Vm, u: &crate::builtins::serialize::SeqUnser) {
    let Some(r) = vm.ext.session.http_session_vars.clone() else {
        return;
    };
    let mut v = r.get();
    u.fix_now(&mut v);
    r.set(v);
}

/// `php_session_cancel_decode`: drop the half-decoded session.
fn cancel_decode(vm: &mut Vm) {
    session_destroy(vm);
    track_init(vm);
    warn_decode_failed(vm);
}

/// Warning from `php_session_cancel_decode` / the `zend_catch` arm of
/// `php_session_decode` (session.c:290–309). After a bailout Zend clears
/// `EG(current_execute_data)`, so `php_error_docref(NULL, …)` prints
/// `Unknown:` (no `()`), at `Unknown` line 0 — independent of
/// `fatal_error_backtraces`. Lift `bailout` briefly so the printer runs.
fn warn_decode_failed(vm: &mut Vm) {
    let text = "Failed to decode session object. Session has been destroyed";
    if !vm.bailout {
        warn_str(vm, text);
        return;
    }
    let saved = std::mem::replace(&mut vm.bailout, false);
    match &vm.ext.session.error_prefix {
        Some(_) => perr(vm, crate::vm::errors::E::WARNING, text),
        None => vm.error_at_bytes(
            crate::vm::errors::E::WARNING,
            format!("Unknown: {text}").as_bytes(),
            ZStr::from("Unknown"),
            0,
        ),
    }
    vm.bailout |= saved;
}

/// `php_session_decode`; a failure destroys the session (`cancel_decode`).
fn session_decode(vm: &mut Vm, data: &[u8]) -> bool {
    let ok = match vm.ext.session.serializer {
        Some(Serializer::PhpSerialize) => php_serialize_decode(vm, data),
        Some(Serializer::Php) => php_decode(vm, data),
        Some(Serializer::PhpBinary) => php_binary_decode(vm, data),
        None => true,
    };
    if !ok {
        cancel_decode(vm);
        return false;
    }
    // `zend_catch` around the serializer (session.c:298): a bailout while the
    // data is decoded still cancels the session and reports the warning while
    // unwinding — same `Unknown:` docref as `php_session_cancel_decode`.
    if vm.bailout && vm.ext.session.status == Status::Active {
        session_destroy(vm);
        track_init(vm);
        warn_decode_failed(vm);
    }
    true
}

// =====================================================================================
// Session id
// =====================================================================================

/// `bin_to_readable` (session.c).
fn bin_to_readable(input: &[u8], outlen: usize, nbits: u8) -> Vec<u8> {
    let mut out = Vec::with_capacity(outlen);
    let mask = (1u16 << nbits) - 1;
    let mut w: u16 = 0;
    let mut have: u32 = 0;
    let mut p = 0;
    for _ in 0..outlen {
        if have < nbits as u32 {
            if p < input.len() {
                w |= (input[p] as u16) << have;
                p += 1;
                have += 8;
            } else {
                break;
            }
        }
        out.push(HEXCONV[(w & mask) as usize]);
        w >>= nbits;
        have -= nbits as u32;
    }
    out
}

/// `php_session_create_id`: a real CSPRNG, `sid_length` bytes in,
/// `sid_length` readable characters out.
fn create_id(vm: &mut Vm) -> Option<ZStr> {
    let len = vm.ext.session.sid_length.clamp(0, PS_MAX_SID_LENGTH as i64) as usize;
    let bits = vm.ext.session.sid_bits_per_character.clamp(1, 6) as u8;
    let mut rbuf = vec![0u8; len];
    crate::builtins::random::cspng(&mut rbuf);
    Some(ZStr::new(bin_to_readable(&rbuf, len, bits)))
}

/// `php_session_valid_key`.
fn valid_key(key: &[u8]) -> bool {
    if key.is_empty() || key.len() > PS_MAX_SID_LENGTH {
        return false;
    }
    key.iter()
        .all(|&c| c.is_ascii_alphanumeric() || c == b',' || c == b'-' || c == 0 && false)
        && !key.contains(&0)
}

/// `php_session_gc`; returns the number of deleted records, -1 if unknown.
fn session_gc_run(vm: &mut Vm, immediate: bool) -> i64 {
    let mut collect = immediate;
    let st = &vm.ext.session;
    if st.has_open_handler() {
        if !collect && st.gc_probability > 0 && st.gc_divisor > 0 {
            // a dedicated draw, so the mt_rand sequence is untouched
            let mut b = [0u8; 8];
            crate::builtins::random::cspng(&mut b);
            // unsigned: a signed remainder can be negative and always collect
            let draw = (u64::from_le_bytes(b) % st.gc_divisor as u64) as i64;
            collect = draw < st.gc_probability;
        }
        if collect {
            return handler_gc(vm, vm.ext.session.gc_maxlifetime);
        }
    }
    -1
}

// =====================================================================================
// Cookie + cache limiter
// =====================================================================================

/// `sapi_add_header_ex(..., replace, ...)`; FAILURE aborts the caller.
fn add_header(vm: &mut Vm, line: &[u8], replace: bool) -> bool {
    let saved = std::mem::replace(&mut vm.sapi_header_replace, replace);
    let ok = vm.header_op(line);
    vm.sapi_header_replace = saved;
    ok
}

/// `php_session_headers_already_sent_error`.
fn headers_sent_error(vm: &mut Vm, msg: &str) {
    let full = match &vm.output_start {
        Some((f, l)) => format!("{msg} (sent from {} on line {l})", f.to_string_lossy()),
        None => msg.to_string(),
    };
    warn_str(vm, &full);
}

/// `php_session_session_already_started_error`.
fn already_started_error(vm: &mut Vm, level: i64, msg: &str) {
    let st = &vm.ext.session;
    let full = if let Some(f) = &st.session_started_filename {
        format!(
            "{msg} (started from {} on line {})",
            f.to_string_lossy(),
            st.session_started_lineno
        )
    } else if st.auto_start {
        format!("{msg} (session started automatically)")
    } else {
        msg.to_string()
    };
    perr(vm, level, &full);
}

/// `php_session_remove_cookie`.
fn remove_cookie(vm: &mut Vm) {
    // shortcut: Zend deletes only cookies of this session name
    // (SAPI_HEADER_DELETE_PREFIX); the CLI drops header lines anyway
    vm.header_remove_named(b"Set-Cookie");
}

/// `php_session_send_cookie`.
fn send_cookie(vm: &mut Vm) -> bool {
    if vm.headers_sent {
        headers_sent_error(
            vm,
            "Session cookie cannot be sent after headers have already been sent",
        );
        return false;
    }
    let st = &vm.ext.session;
    if st.cookie_partitioned && !st.cookie_secure {
        warn_str(
            vm,
            "Partitioned session cookie cannot be used without also configuring it as secure",
        );
        return false;
    }
    let id = st.id.clone().unwrap_or_default();
    let mut line = b"Set-Cookie: ".to_vec();
    line.extend_from_slice(st.session_name.as_bytes());
    line.push(b'=');
    line.extend_from_slice(&crate::builtins::string::url_encode(id.as_bytes(), false));
    let lifetime = st.cookie_lifetime;
    if lifetime > 0 {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        let t = now + lifetime;
        if t > 0 {
            line.extend_from_slice(b"; expires=");
            line.extend_from_slice(&crate::builtins::datetime::format_gmt(
                b"D, d M Y H:i:s \\G\\M\\T",
                t,
            ));
            line.extend_from_slice(b"; Max-Age=");
            line.extend_from_slice(lifetime.to_string().as_bytes());
        }
    }
    if !st.cookie_path.is_empty() {
        line.extend_from_slice(b"; path=");
        line.extend_from_slice(st.cookie_path.as_bytes());
    }
    if !st.cookie_domain.is_empty() {
        line.extend_from_slice(b"; domain=");
        line.extend_from_slice(st.cookie_domain.as_bytes());
    }
    if st.cookie_secure {
        line.extend_from_slice(b"; secure");
    }
    if st.cookie_partitioned {
        line.extend_from_slice(b"; Partitioned");
    }
    if st.cookie_httponly {
        line.extend_from_slice(b"; HttpOnly");
    }
    if !st.cookie_samesite.is_empty() {
        line.extend_from_slice(b"; SameSite=");
        line.extend_from_slice(st.cookie_samesite.as_bytes());
    }
    remove_cookie(vm);
    add_header(vm, &line, false)
}

/// `last_modified()`: the served script's mtime.
fn last_modified(vm: &mut Vm) {
    let path = vm.main_file.to_vec();
    if path.is_empty() {
        return;
    }
    let Ok(meta) = std::fs::metadata(std::str::from_utf8(&path).unwrap_or("")) else {
        return;
    };
    let Ok(mtime) = meta.modified() else {
        return;
    };
    let secs = mtime
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let mut line = b"Last-Modified: ".to_vec();
    line.extend_from_slice(&crate::builtins::datetime::format_gmt(
        b"D, d M Y H:i:s \\G\\M\\T",
        secs,
    ));
    add_header(vm, &line, true);
}

/// `php_session_cache_limiter`.
fn cache_limiter(vm: &mut Vm) -> i32 {
    if vm.ext.session.cache_limiter.is_empty() {
        return 0;
    }
    if vm.ext.session.status != Status::Active {
        return -1;
    }
    if vm.headers_sent {
        session_abort(vm);
        headers_sent_error(
            vm,
            "Session cache limiter cannot be sent after headers have already been sent",
        );
        return -2;
    }
    let name = vm
        .ext
        .session
        .cache_limiter
        .to_string_lossy()
        .to_ascii_lowercase();
    let expire = vm.ext.session.cache_expire;
    match name.as_str() {
        "public" => {
            let now = crate::builtins::datetime::now_secs() + expire * 60;
            let mut line = b"Expires: ".to_vec();
            line.extend_from_slice(&crate::builtins::datetime::format_gmt(
                b"D, d M Y H:i:s \\G\\M\\T",
                now,
            ));
            add_header(vm, &line, true);
            add_header(
                vm,
                format!("Cache-Control: public, max-age={}", expire * 60).as_bytes(),
                true,
            );
            last_modified(vm);
        }
        "private_no_expire" => {
            add_header(
                vm,
                format!("Cache-Control: private, max-age={}", expire * 60).as_bytes(),
                true,
            );
            last_modified(vm);
        }
        "private" => {
            add_header(vm, b"Expires: Thu, 19 Nov 1981 08:52:00 GMT", true);
            add_header(
                vm,
                format!("Cache-Control: private, max-age={}", expire * 60).as_bytes(),
                true,
            );
            last_modified(vm);
        }
        "nocache" => {
            add_header(vm, b"Expires: Thu, 19 Nov 1981 08:52:00 GMT", true);
            add_header(
                vm,
                b"Cache-Control: no-store, no-cache, must-revalidate",
                true,
            );
            add_header(vm, b"Pragma: no-cache", true);
        }
        _ => return -1,
    }
    0
}

// =====================================================================================
// The `files` save handler (mod_files.c)
// =====================================================================================

fn strerror(errno: i32) -> String {
    unsafe {
        let p = libc::strerror(errno);
        if p.is_null() {
            String::new()
        } else {
            std::ffi::CStr::from_ptr(p).to_string_lossy().into_owned()
        }
    }
}

/// `ps_files_path_create`: `basedir/[d/[...]]sess_<key>`.
fn path_create(data: &FilesData, key: &[u8]) -> Option<Vec<u8>> {
    if key.len() <= data.dirdepth {
        return None;
    }
    if MAXPATHLEN < data.basedir.len() + 2 * data.dirdepth + key.len() + 5 + FILE_PREFIX.len() {
        return None;
    }
    let mut buf = data.basedir.clone();
    buf.push(b'/');
    for &digit in &key[..data.dirdepth] {
        buf.push(digit);
        buf.push(b'/');
    }
    buf.extend_from_slice(FILE_PREFIX);
    buf.extend_from_slice(key);
    Some(buf)
}

fn files_close(data: &mut FilesData) {
    if data.fd != -1 {
        unsafe { libc::close(data.fd) };
        data.fd = -1;
    }
}

/// `ps_files_open`.
#[cfg(target_os = "wasi")]
fn files_open_fd(vm: &mut Vm, _: &[u8]) {
    warn_str(vm, "File-backed sessions require advisory locking");
}

#[cfg(not(target_os = "wasi"))]
fn files_open_fd(vm: &mut Vm, key: &[u8]) {
    let reopen = match &vm.ext.session.mod_data {
        Some(d) => d.fd < 0 || d.last_key.as_ref().is_none_or(|k| k.as_bytes() != key),
        None => true,
    };
    if !reopen {
        return;
    }
    let Some(d) = vm.ext.session.mod_data.as_mut() else {
        return;
    };
    d.last_key = None;
    files_close(d);
    if !valid_key(key) {
        warn_str(
            vm,
            "Session ID is too long or contains illegal characters. Only the A-Z, a-z, 0-9, \"-\", and \",\" characters are allowed",
        );
        return;
    }
    let Some(path) = path_create(d, key) else {
        warn_str(
            vm,
            &format!(
                "Failed to create session data file path. Too short session ID, invalid save_path or path length exceeds {MAXPATHLEN} characters"
            ),
        );
        return;
    };
    d.last_key = Some(ZStr::from_slice(key));
    let mut cpath = path.clone();
    cpath.push(0);
    let fd = unsafe {
        libc::open(
            cpath.as_ptr() as *const libc::c_char,
            libc::O_CREAT | libc::O_RDWR | libc::O_NOFOLLOW,
            d.filemode as libc::c_uint,
        )
    };
    if fd != -1 {
        let mut sb: libc::stat = unsafe { std::mem::zeroed() };
        let uid = unsafe { libc::getuid() };
        let euid = unsafe { libc::geteuid() };
        if unsafe { libc::fstat(fd, &mut sb) } != 0
            || (sb.st_uid != 0 && sb.st_uid != uid && sb.st_uid != euid && uid != 0)
        {
            unsafe { libc::close(fd) };
            warn_str(vm, "Session data file is not created by your uid");
            return;
        }
        loop {
            if unsafe { libc::flock(fd, libc::LOCK_EX) } != -1 {
                break;
            }
            if std::io::Error::last_os_error().raw_os_error() != Some(libc::EINTR) {
                break;
            }
        }
        if let Some(d) = vm.ext.session.mod_data.as_mut() {
            d.fd = fd;
        }
    } else {
        let errno = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
        let msg = format!(
            "open({}, O_RDWR) failed: {} ({errno})",
            String::from_utf8_lossy(&path),
            strerror(errno)
        );
        warn_str(vm, &msg);
    }
}

fn files_write(vm: &mut Vm, key: &[u8], val: &[u8]) -> bool {
    files_open_fd(vm, key);
    let Some(d) = vm.ext.session.mod_data.as_mut() else {
        return false;
    };
    let fd = d.fd;
    if fd < 0 {
        return false;
    }
    let n = unsafe { libc::pwrite(fd, val.as_ptr() as *const libc::c_void, val.len(), 0) };
    if n != val.len() as isize {
        if n == -1 {
            let errno = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
            let msg = format!("Write failed: {} ({errno})", strerror(errno));
            warn_str(vm, &msg);
        } else {
            warn_str(vm, "Write wrote less bytes than requested");
        }
        return false;
    }
    if val.len() < d.st_size {
        unsafe { libc::ftruncate(fd, val.len() as libc::off_t) };
    }
    d.st_size = val.len();
    true
}

fn files_read(vm: &mut Vm, key: &[u8]) -> Option<ZStr> {
    files_open_fd(vm, key);
    let d = vm.ext.session.mod_data.as_mut()?;
    let fd = d.fd;
    if fd < 0 {
        return None;
    }
    let mut sb: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstat(fd, &mut sb) } != 0 {
        return None;
    }
    d.st_size = sb.st_size as usize;
    if sb.st_size == 0 {
        return Some(ZStr::empty());
    }
    let mut buf = vec![0u8; sb.st_size as usize];
    let n = unsafe { libc::pread(fd, buf.as_mut_ptr() as *mut libc::c_void, buf.len(), 0) };
    if n != sb.st_size as isize {
        if n == -1 {
            let errno = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
            let msg = format!("Read failed: {} ({errno})", strerror(errno));
            warn_str(vm, &msg);
        } else {
            warn_str(vm, "Read returned less bytes than requested");
        }
        return None;
    }
    Some(ZStr::new(buf))
}

#[cfg(target_os = "wasi")]
fn files_update_timestamp(_: &mut Vm, _: &[u8], _: &[u8]) -> bool {
    false
}

#[cfg(not(target_os = "wasi"))]
fn files_update_timestamp(vm: &mut Vm, key: &[u8], val: &[u8]) -> bool {
    let Some(d) = vm.ext.session.mod_data.as_ref() else {
        return false;
    };
    let Some(path) = path_create(d, key) else {
        return false;
    };
    let mut cpath = path.clone();
    cpath.push(0);
    let ret = unsafe { libc::utime(cpath.as_ptr() as *const libc::c_char, std::ptr::null()) };
    if ret == -1 {
        // a new session id: create the data file
        return files_write(vm, key, val);
    }
    true
}

fn files_destroy(vm: &mut Vm, key: &[u8]) -> bool {
    let Some(d) = vm.ext.session.mod_data.as_mut() else {
        return false;
    };
    let Some(path) = path_create(d, key) else {
        return false;
    };
    if d.fd != -1 {
        files_close(d);
        let mut cpath = path.clone();
        cpath.push(0);
        if unsafe { libc::unlink(cpath.as_ptr() as *const libc::c_char) } == -1 {
            // the regenerated session may not have been written yet
            let exists =
                unsafe { libc::access(cpath.as_ptr() as *const libc::c_char, libc::F_OK) } == 0;
            if exists {
                return false;
            }
        }
    }
    true
}

fn files_cleanup_dir(vm: &mut Vm, dirname: &[u8], maxlifetime: i64) -> i64 {
    let dir = match std::fs::read_dir(std::str::from_utf8(dirname).unwrap_or("")) {
        Ok(d) => d,
        Err(e) => {
            let errno = e.raw_os_error().unwrap_or(0);
            let msg = format!(
                "ps_files_cleanup_dir: opendir({}) failed: {} ({errno})",
                String::from_utf8_lossy(dirname),
                strerror(errno)
            );
            perr_plain(vm, crate::vm::errors::E::NOTICE, &msg);
            return -1;
        }
    };
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let mut nrdels = 0;
    for entry in dir.flatten() {
        let name = entry.file_name();
        let name = name.as_encoded_bytes();
        if !name.starts_with(FILE_PREFIX) {
            continue;
        }
        let Ok(meta) = entry.metadata() else { continue };
        let mtime = meta
            .modified()
            .ok()
            .and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        if now - mtime > maxlifetime {
            let _ = std::fs::remove_file(entry.path());
            nrdels += 1;
        }
    }
    nrdels
}

fn files_gc(vm: &mut Vm, maxlifetime: i64) -> i64 {
    let Some(d) = vm.ext.session.mod_data.as_ref() else {
        return -1;
    };
    if d.dirdepth == 0 {
        let basedir = d.basedir.clone();
        files_cleanup_dir(vm, &basedir, maxlifetime)
    } else {
        -1
    }
}

fn files_key_exists(vm: &Vm, key: &[u8]) -> bool {
    let Some(d) = vm.ext.session.mod_data.as_ref() else {
        return false;
    };
    let Some(path) = path_create(d, key) else {
        return false;
    };
    std::str::from_utf8(&path)
        .ok()
        .and_then(|p| std::fs::metadata(p).ok())
        .is_some()
}

fn files_open(vm: &mut Vm, save_path: &[u8], _name: &[u8]) -> bool {
    let mut save_path = save_path.to_vec();
    if save_path.is_empty() {
        save_path = temp_dir(vm).into_bytes();
        // mod_files.c:378: an empty save_path resolves to the temporary
        // directory, which the handler itself has to clear with open_basedir
        if crate::builtins::fs::check_open_basedir(vm, &save_path) {
            return false;
        }
    }
    // `N;MODE;/path` (the path itself may contain ';')
    let mut parts: Vec<Vec<u8>> = Vec::new();
    let mut last = 0;
    let mut argc = 0;
    let mut i = 0;
    while i < save_path.len() && argc < 2 {
        if save_path[i] == b';' {
            parts.push(save_path[last..i].to_vec());
            last = i + 1;
            argc += 1;
        }
        i += 1;
    }
    parts.push(save_path[last..].to_vec());
    let mut dirdepth = 0usize;
    #[cfg(not(target_os = "wasi"))]
    let mut filemode = 0o600u32;
    if parts.len() > 1 {
        // ZEND_STRTOL: a partial parse is accepted, only ERANGE fails
        let (v, erange) = strtol_c(&parts[0], 10);
        if erange {
            perr_plain(
                vm,
                crate::vm::errors::E::WARNING,
                "The first parameter in session.save_path is invalid",
            );
            return false;
        }
        dirdepth = v as usize;
    }
    if parts.len() > 2 {
        let (v, erange) = strtol_c(&parts[1], 8);
        if erange || !(0..=0o7777).contains(&v) {
            perr_plain(
                vm,
                crate::vm::errors::E::WARNING,
                "The second parameter in session.save_path is invalid",
            );
            return false;
        }
        #[cfg(not(target_os = "wasi"))]
        {
            filemode = v as u32;
        }
    }
    let basedir = parts.last().cloned().unwrap_or_default();
    // PS_OPEN_FUNC(files) closes the previous module data first; leaving the
    // fd open keeps its flock, so the next read would block forever
    if let Some(d) = vm.ext.session.mod_data.as_mut() {
        files_close(d);
    }
    vm.ext.session.mod_data = Some(FilesData {
        #[cfg(not(target_os = "wasi"))]
        last_key: None,
        basedir,
        dirdepth,
        st_size: 0,
        #[cfg(not(target_os = "wasi"))]
        filemode,
        fd: -1,
    });
    true
}

fn temp_dir(vm: &Vm) -> String {
    if let Some(d) = vm.ini.get(b"sys_temp_dir".as_slice())
        && !d.is_empty()
    {
        return d.to_string_lossy();
    }
    std::env::temp_dir()
        .to_string_lossy()
        .trim_end_matches('/')
        .to_string()
}

// =====================================================================================
// The `user` save handler (mod_user.c)
// =====================================================================================

/// `ps_call_handler`: the recursion guard and the UNDEF-on-failure result.
fn call_handler(vm: &mut Vm, cb: &Zval, args: Vec<Zval>) -> Option<Zval> {
    if vm.ext.session.in_save_handler {
        vm.ext.session.in_save_handler = false;
        warn_str(vm, "Cannot call session save handler in a recursive manner");
        return None;
    }
    if vm.exception.is_some() {
        // zend_call_function refuses to run while an exception is pending, so
        // a handler after a failed one does nothing (mod_user.c:35)
        return None;
    }
    vm.ext.session.in_save_handler = true;
    let r = vm.call_value(cb, args);
    if vm.main_finished && vm.ext.session.rshutdown_done && vm.exception.is_some() {
        // at request shutdown EG(current_execute_data) is NULL, so a throw
        // reports the fatal and bails out of ps_call_handler before it clears
        // the flag (zend_exceptions.c:217); the close then warns about recursion
        vm.uncaught_exception();
        vm.bailout = true;
        return None;
    }
    vm.ext.session.in_save_handler = false;
    match r {
        Some(Zval::Undef) | None => None,
        Some(v) => Some(v),
    }
}

/// `verify_bool_return_type_userland_calls`.
fn verify_bool(vm: &mut Vm, value: Option<&Zval>) -> bool {
    let Some(v) = value else {
        return false;
    };
    match v {
        Zval::Bool(true) => true,
        Zval::Bool(false) => false,
        Zval::Long(-1) | Zval::Long(0) => {
            if vm.exception.is_none() {
                let msg = format!(
                    "Session callback must have a return value of type bool, {} returned",
                    v.value_name()
                );
                perr(vm, crate::vm::errors::E::DEPRECATED, &msg);
            }
            matches!(v, Zval::Long(0))
        }
        _ => {
            if vm.exception.is_none() {
                let msg = format!(
                    "Session callback must have a return value of type bool, {} returned",
                    v.value_name()
                );
                vm.type_error(msg);
            }
            false
        }
    }
}

fn user_open(vm: &mut Vm, save_path: &[u8], name: &[u8]) -> bool {
    let Some(cb) = vm.ext.session.mod_user_names.open.get() else {
        return false;
    };
    let r = call_handler(
        vm,
        &cb,
        vec![
            Zval::Str(ZStr::from_slice(save_path)),
            Zval::Str(ZStr::from_slice(name)),
        ],
    );
    vm.ext.session.mod_user_implemented = true;
    verify_bool(vm, r.as_ref())
}

fn user_close(vm: &mut Vm) -> bool {
    if !vm.ext.session.mod_user_implemented {
        return true;
    }
    let Some(cb) = vm.ext.session.mod_user_names.close.get() else {
        return false;
    };
    let r = call_handler(vm, &cb, Vec::new());
    vm.ext.session.mod_user_implemented = false;
    verify_bool(vm, r.as_ref())
}

fn user_read(vm: &mut Vm, key: &[u8]) -> Option<ZStr> {
    let cb = vm.ext.session.mod_user_names.read.get()?;
    let r = call_handler(vm, &cb, vec![Zval::Str(ZStr::from_slice(key))]);
    match r {
        Some(Zval::Str(s)) => Some(s),
        _ => None,
    }
}

fn user_write(vm: &mut Vm, key: &[u8], val: &[u8]) -> bool {
    let Some(cb) = vm.ext.session.mod_user_names.write.get() else {
        return false;
    };
    let r = call_handler(
        vm,
        &cb,
        vec![
            Zval::Str(ZStr::from_slice(key)),
            Zval::Str(ZStr::from_slice(val)),
        ],
    );
    verify_bool(vm, r.as_ref())
}

fn user_destroy(vm: &mut Vm, key: &[u8]) -> bool {
    let Some(cb) = vm.ext.session.mod_user_names.destroy.get() else {
        return false;
    };
    let r = call_handler(vm, &cb, vec![Zval::Str(ZStr::from_slice(key))]);
    verify_bool(vm, r.as_ref())
}

fn user_gc(vm: &mut Vm, maxlifetime: i64) -> i64 {
    let Some(cb) = vm.ext.session.mod_user_names.gc.get() else {
        return -1;
    };
    let r = call_handler(vm, &cb, vec![Zval::Long(maxlifetime)]);
    match r {
        Some(Zval::Long(n)) => n,
        Some(Zval::Bool(true)) => 1,
        _ => -1,
    }
}

fn user_create_sid(vm: &mut Vm) -> Option<ZStr> {
    if let Some(cb) = vm.ext.session.mod_user_names.create_sid.get() {
        let r = call_handler(vm, &cb, Vec::new());
        match r {
            Some(Zval::Str(s)) => return Some(s),
            Some(_) => {
                if vm.exception.is_none() {
                    vm.throw_error("Error", "Session id must be a string");
                }
                return None;
            }
            None => {
                if vm.exception.is_none() {
                    vm.throw_error("Error", "No session id returned by function");
                }
                return None;
            }
        }
    }
    create_id(vm)
}

fn user_validate_sid(vm: &mut Vm, key: &[u8]) -> bool {
    if let Some(cb) = vm.ext.session.mod_user_names.validate_sid.get() {
        let r = call_handler(vm, &cb, vec![Zval::Str(ZStr::from_slice(key))]);
        return verify_bool(vm, r.as_ref());
    }
    true // php_session_validate_sid: any id exists
}

fn user_update_timestamp(vm: &mut Vm, key: &[u8], val: &[u8]) -> bool {
    let cb = vm
        .ext
        .session
        .mod_user_names
        .update_timestamp
        .get()
        .or_else(|| vm.ext.session.mod_user_names.write.get());
    let Some(cb) = cb else {
        return false;
    };
    let r = call_handler(
        vm,
        &cb,
        vec![
            Zval::Str(ZStr::from_slice(key)),
            Zval::Str(ZStr::from_slice(val)),
        ],
    );
    verify_bool(vm, r.as_ref())
}

/// The `s_validate_sid` slot: `files` always has one, `user` only when the
/// userland handler defined validateId (session.c:2427).
fn has_validate_sid(vm: &Vm) -> bool {
    match vm.ext.session.save_handler {
        Some(Handler::Files) => true,
        #[cfg(feature = "ext-memcached")]
        Some(Handler::Memcached) => true,
        #[cfg(all(not(target_os = "wasi"), feature = "ext-redis"))]
        Some(Handler::Redis | Handler::RedisCluster) => true,
        Some(Handler::User) => !vm.ext.session.mod_user_names.validate_sid.is_undef(),
        None => false,
    }
}

/// The `s_update_timestamp` slot: only `user` overrides the dummy.
fn has_update_timestamp(vm: &Vm) -> bool {
    match vm.ext.session.save_handler {
        #[cfg(feature = "ext-memcached")]
        Some(Handler::Memcached) => true,
        #[cfg(all(not(target_os = "wasi"), feature = "ext-redis"))]
        Some(Handler::Redis | Handler::RedisCluster) => true,
        Some(Handler::User) => !vm.ext.session.mod_user_names.update_timestamp.is_undef(),
        _ => false,
    }
}

// =====================================================================================
// `ps_module` dispatch
// =====================================================================================

fn handler_name(vm: &Vm) -> &'static str {
    save_handler_name(vm.ext.session.save_handler)
}

fn save_handler_name(handler: Option<Handler>) -> &'static str {
    match handler {
        Some(Handler::Files) => "files",
        Some(Handler::User) => "user",
        #[cfg(feature = "ext-memcached")]
        Some(Handler::Memcached) => "memcached",
        #[cfg(all(not(target_os = "wasi"), feature = "ext-redis"))]
        Some(Handler::Redis) => "redis",
        #[cfg(all(not(target_os = "wasi"), feature = "ext-redis"))]
        Some(Handler::RedisCluster) => "rediscluster",
        None => "",
    }
}

fn handler_open(vm: &mut Vm) -> bool {
    let save_path = vm.ext.session.save_path.to_vec();
    let name = vm.ext.session.session_name.to_vec();
    match vm.ext.session.save_handler {
        Some(Handler::Files) => files_open(vm, &save_path, &name),
        Some(Handler::User) => user_open(vm, &save_path, &name),
        #[cfg(feature = "ext-memcached")]
        Some(Handler::Memcached) => super::memcached::session::open(vm, &save_path, &name),
        #[cfg(all(not(target_os = "wasi"), feature = "ext-redis"))]
        Some(Handler::Redis | Handler::RedisCluster) => {
            let clustered = vm.ext.session.save_handler == Some(Handler::RedisCluster);
            vm.ext.session.redis_data = super::redis::session::open(vm, &save_path, clustered);
            vm.ext.session.redis_data.is_some()
        }
        None => false,
    }
}

fn handler_close(vm: &mut Vm) {
    match vm.ext.session.save_handler {
        Some(Handler::Files) => {
            if let Some(d) = vm.ext.session.mod_data.as_mut() {
                files_close(d);
            }
            vm.ext.session.mod_data = None;
        }
        Some(Handler::User) => {
            user_close(vm);
        }
        #[cfg(feature = "ext-memcached")]
        Some(Handler::Memcached) => {
            super::memcached::session::close(vm);
        }
        #[cfg(all(not(target_os = "wasi"), feature = "ext-redis"))]
        Some(Handler::Redis | Handler::RedisCluster) => super::redis::session::close(vm),
        None => {}
    }
}

fn handler_read(vm: &mut Vm, key: &[u8]) -> Option<ZStr> {
    match vm.ext.session.save_handler {
        Some(Handler::Files) => files_read(vm, key),
        Some(Handler::User) => user_read(vm, key),
        #[cfg(feature = "ext-memcached")]
        Some(Handler::Memcached) => super::memcached::session::read(vm, key),
        #[cfg(all(not(target_os = "wasi"), feature = "ext-redis"))]
        Some(Handler::Redis | Handler::RedisCluster) => super::redis::session::read(vm, key),
        None => None,
    }
}

fn handler_write(vm: &mut Vm, key: &[u8], val: &[u8]) -> bool {
    match vm.ext.session.save_handler {
        Some(Handler::Files) => files_write(vm, key, val),
        Some(Handler::User) => user_write(vm, key, val),
        #[cfg(feature = "ext-memcached")]
        Some(Handler::Memcached) => super::memcached::session::write(vm, key, val),
        #[cfg(all(not(target_os = "wasi"), feature = "ext-redis"))]
        Some(Handler::Redis | Handler::RedisCluster) => super::redis::session::write(vm, key, val),
        None => false,
    }
}

fn handler_destroy(vm: &mut Vm, key: &[u8]) -> bool {
    match vm.ext.session.save_handler {
        Some(Handler::Files) => files_destroy(vm, key),
        Some(Handler::User) => user_destroy(vm, key),
        #[cfg(feature = "ext-memcached")]
        Some(Handler::Memcached) => super::memcached::session::destroy(vm, key),
        #[cfg(all(not(target_os = "wasi"), feature = "ext-redis"))]
        Some(Handler::Redis | Handler::RedisCluster) => super::redis::session::destroy(vm, key),
        None => false,
    }
}

fn handler_gc(vm: &mut Vm, maxlifetime: i64) -> i64 {
    match vm.ext.session.save_handler {
        Some(Handler::Files) => files_gc(vm, maxlifetime),
        Some(Handler::User) => user_gc(vm, maxlifetime),
        #[cfg(feature = "ext-memcached")]
        Some(Handler::Memcached) => super::memcached::session::gc(vm, maxlifetime),
        #[cfg(all(not(target_os = "wasi"), feature = "ext-redis"))]
        Some(Handler::Redis | Handler::RedisCluster) => 0,
        None => -1,
    }
}

fn handler_create_sid(vm: &mut Vm) -> Option<ZStr> {
    match vm.ext.session.save_handler {
        Some(Handler::Files) => files_create_sid(vm),
        Some(Handler::User) => user_create_sid(vm),
        #[cfg(feature = "ext-memcached")]
        Some(Handler::Memcached) => create_id(vm),
        #[cfg(all(not(target_os = "wasi"), feature = "ext-redis"))]
        Some(Handler::Redis | Handler::RedisCluster) => create_id(vm),
        None => create_id(vm),
    }
}

fn handler_validate_sid(vm: &mut Vm, key: &[u8]) -> bool {
    match vm.ext.session.save_handler {
        Some(Handler::Files) => files_key_exists(vm, key),
        Some(Handler::User) => user_validate_sid(vm, key),
        #[cfg(feature = "ext-memcached")]
        Some(Handler::Memcached) => super::memcached::session::validate_sid(vm, key),
        #[cfg(all(not(target_os = "wasi"), feature = "ext-redis"))]
        Some(Handler::Redis | Handler::RedisCluster) => super::redis::session::exists(vm, key),
        None => true,
    }
}

fn handler_update_timestamp(vm: &mut Vm, key: &[u8], val: &[u8]) -> bool {
    match vm.ext.session.save_handler {
        Some(Handler::Files) => files_update_timestamp(vm, key, val),
        Some(Handler::User) => user_update_timestamp(vm, key, val),
        #[cfg(feature = "ext-memcached")]
        Some(Handler::Memcached) => super::memcached::session::update_timestamp(vm, key, val),
        #[cfg(all(not(target_os = "wasi"), feature = "ext-redis"))]
        Some(Handler::Redis | Handler::RedisCluster) => super::redis::session::touch(vm, key),
        None => true,
    }
}

/// `PS_CREATE_SID_FUNC(files)`: three tries, checking for collisions.
fn files_create_sid(vm: &mut Vm) -> Option<ZStr> {
    let mut maxfail = 3;
    loop {
        let Some(sid) = create_id(vm) else {
            maxfail -= 1;
            if maxfail < 0 {
                return None;
            }
            continue;
        };
        if files_key_exists(vm, sid.as_bytes()) {
            maxfail -= 1;
            if maxfail < 0 {
                return None;
            }
            continue;
        }
        return Some(sid);
    }
}

// =====================================================================================
// The start / flush / destroy / reset state machine (session.c)
// =====================================================================================

/// `php_session_reset_id`: cookie, `SID` constant and trans-sid.
fn reset_id(vm: &mut Vm) -> bool {
    let Some(id) = vm.ext.session.id.clone() else {
        warn_str(vm, "Cannot set session ID - session ID is not initialized");
        return false;
    };
    if vm.ext.session.use_cookies && vm.ext.session.send_cookie && !send_cookie(vm) {
        return false;
    }
    if vm.ext.session.use_cookies && vm.ext.session.send_cookie {
        vm.ext.session.send_cookie = false;
    }
    let value = if vm.ext.session.define_sid {
        let mut v = vm.ext.session.session_name.to_vec();
        v.push(b'=');
        v.extend_from_slice(id.as_bytes());
        v
    } else {
        Vec::new()
    };
    define_sid(vm, value);
    // session.c:1660 (APPLY_TRANS_SID): with no session cookie in $_COOKIE the
    // id is rewritten into URLs and forms through the session URL-Rewriter
    if vm.ext.session.use_trans_sid && !vm.ext.session.use_only_cookies {
        let has_cookie = if vm.ext.session.use_cookies {
            let name = vm.ext.session.session_name.clone();
            matches!(vm.var_get(0, b"_COOKIE"),
                Some(Zval::Arr(a)) if a.get_str(name.as_bytes()).is_some())
        } else {
            false
        };
        if !has_cookie {
            let name = vm.ext.session.session_name.clone();
            crate::builtins::url_scanner::reset_vars(vm, true);
            crate::builtins::url_scanner::add_var(vm, name.as_bytes(), id.as_bytes(), true);
        }
    }
    true
}

/// `php_session_initialize`.
fn initialize(vm: &mut Vm) -> bool {
    vm.ext.session.status = Status::Active;
    if vm.ext.session.save_handler.is_none() {
        vm.ext.session.status = Status::Disabled;
        warn_str(
            vm,
            "No storage module chosen - failed to initialize session",
        );
        return false;
    }
    if !handler_open(vm) {
        session_abort(vm);
        if vm.exception.is_none() {
            let msg = format!(
                "Failed to initialize storage module: {} (path: {})",
                handler_name(vm),
                vm.ext.session.save_path.to_string_lossy()
            );
            warn_str(vm, &msg);
        }
        return false;
    }
    let need_new = vm.ext.session.id.as_ref().is_none_or(|i| i.is_empty());
    if need_new {
        vm.ext.session.id = None;
        let sid = handler_create_sid(vm);
        let Some(sid) = sid else {
            session_abort(vm);
            if vm.exception.is_none() {
                let msg = format!(
                    "Failed to create session ID: {} (path: {})",
                    handler_name(vm),
                    vm.ext.session.save_path.to_string_lossy()
                );
                vm.throw_error("Error", msg);
            }
            return false;
        };
        vm.ext.session.id = Some(sid);
        if vm.ext.session.use_cookies {
            vm.ext.session.send_cookie = true;
        }
    } else if vm.ext.session.use_strict_mode {
        let id = vm.ext.session.id.clone().unwrap_or_default();
        if !handler_validate_sid(vm, id.as_bytes()) {
            vm.ext.session.id = None;
            let Some(sid) = handler_create_sid(vm) else {
                session_abort(vm);
                if vm.exception.is_none() {
                    let msg = format!(
                        "Failed to create session ID: {} (path: {})",
                        handler_name(vm),
                        vm.ext.session.save_path.to_string_lossy()
                    );
                    vm.throw_error("Error", msg);
                }
                return false;
            };
            vm.ext.session.id = Some(sid);
            if vm.ext.session.use_cookies {
                vm.ext.session.send_cookie = true;
            }
        }
    }
    if !reset_id(vm) {
        // php_session_initialize's caller resets to NONE and drops the id
        session_abort(vm);
        return false;
    }
    track_init(vm);
    let id = vm.ext.session.id.clone().unwrap_or_default();
    let Some(val) = handler_read(vm, id.as_bytes()) else {
        session_abort(vm);
        if vm.exception.is_none() {
            let msg = format!(
                "Failed to read session data: {} (path: {})",
                handler_name(vm),
                vm.ext.session.save_path.to_string_lossy()
            );
            warn_str(vm, &msg);
        }
        return false;
    };
    session_gc_run(vm, false);
    vm.ext.session.session_vars = None;
    if vm.ext.session.lazy_write {
        vm.ext.session.session_vars = Some(val.clone());
    }
    session_decode(vm, val.as_bytes());
    let (file, line) = vm.current_location();
    vm.ext.session.session_started_filename = Some(file);
    vm.ext.session.session_started_lineno = line;
    true
}

/// `php_session_save_current_state`.
fn save_current_state(vm: &mut Vm, write: bool) {
    let mut ret = false;
    if write && session_vars(vm).is_some() {
        let mut handler_function_name = "write";
        if vm.ext.session.has_open_handler() {
            let id = vm.ext.session.id.clone().unwrap_or_default();
            // a NULL encode (empty buffer) writes "" directly: it never
            // compares equal for lazy_write (session.c:547)
            match session_encode(vm) {
                Some(val)
                    if vm.ext.session.lazy_write
                        && vm.ext.session.session_vars.as_ref() == Some(&val)
                        && has_update_timestamp(vm) =>
                {
                    handler_function_name = if vm.ext.session.mod_user_class_name.is_some() {
                        "updateTimestamp"
                    } else {
                        "update_timestamp"
                    };
                    ret = handler_update_timestamp(vm, id.as_bytes(), val.as_bytes());
                }
                Some(val) => ret = handler_write(vm, id.as_bytes(), val.as_bytes()),
                None => ret = handler_write(vm, id.as_bytes(), b""),
            }
        }
        if vm.bailout {
            // a fatal error in the handler longjmps out of the C function,
            // past the write-failure warning and the close
            return;
        }
        // a die()/exit in the handler bails out of the C function, so no
        // warning is reached
        if !ret && vm.exception.is_none() && !vm.exiting && !vm.bailout {
            let save_path = vm.ext.session.save_path.to_string_lossy();
            let msg = if vm.ext.session.mod_user_class_name.is_none()
                && !vm.ext.session.mod_user_implemented
            {
                format!(
                    "Failed to write session data ({}). Please verify that the current setting of session.save_path is correct ({save_path})",
                    handler_name(vm)
                )
            } else if let Some(class) = &vm.ext.session.mod_user_class_name {
                format!(
                    "Failed to write session data using user defined save handler. (session.save_path: {save_path}, handler: {}::{handler_function_name})",
                    class.to_string_lossy()
                )
            } else {
                format!(
                    "Failed to write session data using user defined save handler. (session.save_path: {save_path}, handler: {handler_function_name})"
                )
            };
            warn_str(vm, &msg);
        }
    }
    if vm.ext.session.has_open_handler() {
        handler_close(vm);
    }
}

/// `php_session_flush`.
fn session_flush(vm: &mut Vm, write: bool) -> bool {
    if vm.ext.session.status == Status::Active {
        save_current_state(vm, write);
        vm.ext.session.status = Status::None;
        return true;
    }
    false
}

/// `php_session_abort`.
fn session_abort(vm: &mut Vm) -> bool {
    if vm.ext.session.status == Status::Active {
        if vm.ext.session.has_open_handler() {
            handler_close(vm);
        }
        vm.ext.session.status = Status::None;
        return true;
    }
    false
}

/// `php_rshutdown_session_globals`.
fn rshutdown_globals(vm: &mut Vm) {
    vm.ext.session.http_session_vars = None;
    if vm.ext.session.has_open_handler() {
        handler_close(vm);
    }
    vm.ext.session.id = None;
    vm.ext.session.session_vars = None;
    vm.ext.session.mod_user_class_name = None;
    vm.ext.session.session_started_filename = None;
    vm.ext.session.session_started_lineno = 0;
    vm.ext.session.status = Status::None;
}

/// `php_rinit_session_globals`.
fn rinit_globals(vm: &mut Vm) {
    vm.ext.session.id = None;
    vm.ext.session.status = Status::None;
    vm.ext.session.in_save_handler = false;
    vm.ext.session.set_handler = false;
    vm.ext.session.mod_data = None;
    vm.ext.session.mod_user_is_open = false;
    vm.ext.session.define_sid = true;
    vm.ext.session.session_vars = None;
    vm.ext.session.http_session_vars = None;
}

/// `php_session_destroy`.
fn session_destroy(vm: &mut Vm) -> bool {
    if vm.ext.session.status != Status::Active {
        warn_str(vm, "Trying to destroy uninitialized session");
        return false;
    }
    let mut retval = true;
    if let Some(id) = vm.ext.session.id.clone()
        && !handler_destroy(vm, id.as_bytes())
    {
        retval = false;
        if vm.exception.is_none() {
            warn_str(vm, "Session object destruction failed");
        }
    }
    rshutdown_globals(vm);
    rinit_globals(vm);
    retval
}

/// `php_session_reset`.
fn session_reset(vm: &mut Vm) -> bool {
    vm.ext.session.status == Status::Active && initialize(vm)
}

/// `PHP_FUNCTION(session_start)` minus the argument parsing.
fn session_start_run(vm: &mut Vm) -> bool {
    match vm.ext.session.status {
        Status::Active => {
            already_started_error(
                vm,
                crate::vm::errors::E::NOTICE,
                "Ignoring session_start() because a session is already active",
            );
            return false;
        }
        Status::Disabled => {
            let name = ini_str(vm, b"session.save_handler");
            if vm.ext.session.save_handler.is_none() {
                vm.ext.session.save_handler = find_handler(vm, name.as_bytes());
                if vm.ext.session.save_handler.is_none() {
                    let msg = format!(
                        "Cannot find session save handler \"{}\" - session startup failed",
                        name.to_string_lossy()
                    );
                    warn_str(vm, &msg);
                    return false;
                }
            }
            let ser = ini_str(vm, b"session.serialize_handler");
            if vm.ext.session.serializer.is_none() {
                vm.ext.session.serializer = find_serializer(ser.as_bytes());
                if vm.ext.session.serializer.is_none() {
                    let msg = format!(
                        "Cannot find session serialization handler \"{}\" - session startup failed",
                        ser.to_string_lossy()
                    );
                    warn_str(vm, &msg);
                    return false;
                }
            }
            vm.ext.session.status = Status::None;
        }
        _ => {}
    }
    vm.ext.session.define_sid = !vm.ext.session.use_only_cookies;
    vm.ext.session.send_cookie = vm.ext.session.use_cookies || vm.ext.session.use_only_cookies;

    if vm.ext.session.id.is_none() {
        try_find_id_in_cookies(vm);
        if !vm.ext.session.use_only_cookies {
            try_find_id_in_global(vm, b"_GET");
            try_find_id_in_global(vm, b"_POST");
            if referer_invalid(vm) {
                vm.ext.session.id = None;
            }
        }
    }
    if let Some(id) = vm.ext.session.id.clone()
        && id.as_bytes().iter().any(|c| {
            matches!(
                c,
                b'\r' | b'\n' | b'\t' | b' ' | b'<' | b'>' | b'\'' | b'"' | b'\\'
            )
        })
    {
        vm.ext.session.id = None;
    }
    if !initialize(vm) || cache_limiter(vm) == -2 {
        vm.ext.session.status = Status::None;
        vm.ext.session.id = None;
        return false;
    }
    vm.ext.session.send_cookie = false;
    true
}

fn proposed_id(vm: &mut Vm, v: &Zval) {
    let v = v.deref();
    match v {
        Zval::Str(s) => {
            vm.ext.session.id = Some(s);
            vm.ext.session.send_cookie = false;
        }
        _ => {
            vm.ext.session.id = None;
            vm.ext.session.send_cookie = true;
        }
    }
}

fn try_find_id_in_cookies(vm: &mut Vm) {
    if !vm.ext.session.use_cookies || vm.ext.session.id.is_some() {
        return;
    }
    let name = vm.ext.session.session_name.clone();
    let Some(Zval::Arr(a)) = vm.var_get(0, b"_COOKIE") else {
        return;
    };
    if let Some(v) = a.query_str(name.as_bytes(), Zval::clone) {
        proposed_id(vm, &v);
        vm.ext.session.send_cookie = false;
        vm.ext.session.define_sid = false;
    }
}

fn try_find_id_in_global(vm: &mut Vm, global: &[u8]) {
    if vm.ext.session.id.is_some() {
        return;
    }
    let name = vm.ext.session.session_name.clone();
    let Some(Zval::Arr(a)) = vm.var_get(0, global) else {
        return;
    };
    if let Some(v) = a.query_str(name.as_bytes(), Zval::clone) {
        proposed_id(vm, &v);
    }
}

/// `should_invalidate_session_for_external_referer`.
fn referer_invalid(vm: &mut Vm) -> bool {
    let check = vm.ext.session.referer_check.clone();
    if vm.ext.session.id.is_none() || check.is_empty() {
        return false;
    }
    let Some(Zval::Arr(server)) = vm.var_get(0, b"_SERVER") else {
        return false;
    };
    let Some(r) = server.get_str(b"HTTP_REFERER") else {
        return false;
    };
    let Zval::Str(r) = r.deref() else {
        return false;
    };
    if r.is_empty() {
        return false;
    }
    !r.as_bytes()
        .windows(check.as_bytes().len())
        .any(|w| w == check.as_bytes())
}

/// `REGISTER_STRINGL_CONSTANT("SID", ..., CONST_DEPRECATED)`.
fn define_sid(vm: &mut Vm, value: Vec<u8>) {
    let attrs = vec![AttrDecl {
        name: ZStr::from("Deprecated"),
        args: vec![
            (
                Some(ZStr::from("since")),
                CExpr::Lit(Zval::Str(ZStr::from("8.4"))),
            ),
            (
                Some(ZStr::from("message")),
                CExpr::Lit(Zval::Str(ZStr::from(
                    "as GET/POST sessions were deprecated",
                ))),
            ),
        ],
        line: 0,
        strict_types: false,
        validation_error: None,
    }];
    // an existing SID (a user `define`) is retyped in place and keeps its own
    // attributes (session.c:1624)
    if let Some(c) = vm.constants.get_mut(b"SID".as_slice()) {
        c.value = Zval::Str(ZStr::from(value));
        return;
    }
    vm.define_constant_ex(ZStr::from("SID"), Zval::Str(ZStr::from(value)), true, attrs);
}

// =====================================================================================
// Request hooks (RINIT / RSHUTDOWN)
// =====================================================================================

/// `PHP_RINIT_FUNCTION(session)`: resolve the handler and, with
/// `session.auto_start`, start the session.
pub fn rinit(vm: &mut Vm) {
    if vm.ext.session.rinit_done {
        return;
    }
    vm.ext.session.rinit_done = true;
    vm.ext.session.error_prefix = Some("PHP Request Startup");
    sync_ini(vm);
    rinit_globals(vm);
    let handler = ini_str(vm, b"session.save_handler");
    vm.ext.session.save_handler = find_handler(vm, handler.as_bytes());
    if vm.ext.session.serializer.is_none() {
        let ser = ini_str(vm, b"session.serialize_handler");
        vm.ext.session.serializer = find_serializer(ser.as_bytes());
    }
    if vm.ext.session.save_handler.is_none() || vm.ext.session.serializer.is_none() {
        vm.ext.session.status = Status::Disabled;
        vm.ext.session.error_prefix = None;
        return;
    }
    if vm.ext.session.auto_start {
        session_start_run(vm);
        // no op_array runs during RINIT, so zend_get_executed_filename_ex()
        // is NULL and the "started from" location is not recorded
        vm.ext.session.session_started_filename = None;
        vm.ext.session.session_started_lineno = 0;
    }
    vm.ext.session.error_prefix = None;
}

/// `PHP_RSHUTDOWN_FUNCTION(session)`: write the session out.
pub fn rshutdown(vm: &mut Vm) {
    if vm.ext.session.rshutdown_done {
        return;
    }
    vm.ext.session.rshutdown_done = true;
    vm.ext.session.error_prefix = Some("PHP Request Shutdown");
    if vm.ext.session.status == Status::Active {
        session_flush(vm, true);
        // the zend_try around the flush catches a handler's fatal error
        // (session.c:2916), so shutdown continues and the close below runs
        vm.bailout = false;
    }
    rshutdown_globals(vm);
    vm.ext.session.mod_user_names = UserNames::default();
    vm.ext.session.error_prefix = None;
}

// =====================================================================================
// Userspace functions
// =====================================================================================

fn arg_str(vm: &mut Vm, args: &CallArgs, i: usize) -> Option<ZStr> {
    if !has_arg(args, i) {
        return None;
    }
    let v = arg(args, i);
    if v.is_null() {
        return None;
    }
    vm.to_zstr(&v)
}

/// `Z_PARAM_PATH`: ZPP rejects embedded nulls before the function runs.
fn path_arg(vm: &mut Vm, args: &CallArgs, i: usize) -> Option<ZStr> {
    let s = arg_str(vm, args, i)?;
    if s.as_bytes().contains(&0) {
        vm.arg_value_error(i + 1, "must not contain any null bytes");
        return None;
    }
    Some(s)
}

/// `php_can_change_session_setting`.
fn can_change(vm: &mut Vm, setting: &str, check_cookies: bool) -> bool {
    if vm.ext.session.status == Status::Active {
        let msg = format!("Session {setting} cannot be changed when a session is active");
        already_started_error(vm, crate::vm::errors::E::WARNING, &msg);
        return false;
    }
    if vm.headers_sent && (!check_cookies || vm.ext.session.use_cookies) {
        let msg =
            format!("Session {setting} cannot be changed after headers have already been sent");
        headers_sent_error(vm, &msg);
        return false;
    }
    true
}

/// `zend_alter_ini_entry(name, ..., PHP_INI_USER, PHP_INI_STAGE_RUNTIME)`.
fn alter_ini(vm: &mut Vm, name: &str, value: &[u8]) -> bool {
    let mut a = CallArgs::from([Zval::from(name), Zval::Str(ZStr::from_slice(value))]);
    !matches!(
        super::errfuncs::ini_set_impl(vm, &mut a, false),
        Zval::Bool(false)
    )
}

fn session_name(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let name = path_arg(vm, args, 0);
    if name.is_some() && !can_change(vm, "name", false) {
        return Zval::Bool(false);
    }
    let cur = vm.ext.session.session_name.clone();
    if let Some(n) = name {
        alter_ini(vm, "session.name", n.as_bytes());
    }
    Zval::Str(cur)
}

fn session_module_name(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let name = arg_str(vm, args, 0);
    if name.is_some() && !can_change(vm, "save handler module", false) {
        return Zval::Bool(false);
    }
    let cur = Zval::Str(ZStr::from(handler_name(vm)));
    let Some(n) = name else { return cur };
    if n.as_bytes().eq_ignore_ascii_case(b"user") {
        vm.arg_value_error(1, "cannot be \"user\"");
        return Zval::Null;
    }
    if find_handler(vm, n.as_bytes()).is_none() {
        let msg = format!(
            "Session handler module \"{}\" cannot be found",
            n.to_string_lossy()
        );
        warn_str(vm, &msg);
        return Zval::Bool(false);
    }
    if vm.ext.session.has_open_handler() {
        handler_close(vm);
    }
    vm.ext.session.mod_data = None;
    alter_ini(vm, "session.save_handler", n.as_bytes());
    cur
}

fn session_save_path(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let name = path_arg(vm, args, 0);
    if name.is_some() && !can_change(vm, "save path", false) {
        return Zval::Bool(false);
    }
    let cur = Zval::Str(vm.ext.session.save_path.clone());
    if let Some(n) = name {
        alter_ini(vm, "session.save_path", n.as_bytes());
    }
    cur
}

fn session_id(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let name = arg_str(vm, args, 0);
    if name.is_some() && !can_change(vm, "ID", true) {
        return Zval::Bool(false);
    }
    let cur = match &vm.ext.session.id {
        Some(id) => {
            // keep the C strlen() truncation at a NUL byte
            let b = id.as_bytes();
            let n = b.iter().position(|&c| c == 0).unwrap_or(b.len());
            Zval::Str(ZStr::from_slice(&b[..n]))
        }
        None => Zval::empty_str(),
    };
    if let Some(n) = name {
        vm.ext.session.id = Some(n);
    }
    cur
}

fn session_create_id(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let prefix = path_arg(vm, args, 0).unwrap_or_default();
    if vm.exception.is_some() {
        return Zval::Null;
    }
    let mut id = Vec::new();
    if !prefix.is_empty() {
        if prefix.as_bytes().len() > PS_MAX_SID_LENGTH {
            vm.arg_value_error(
                1,
                &format!("cannot be longer than {PS_MAX_SID_LENGTH} characters"),
            );
            return Zval::Null;
        }
        if !valid_key(prefix.as_bytes()) {
            warn_str(
                vm,
                "Prefix cannot contain special characters. Only the A-Z, a-z, 0-9, \"-\", and \",\" characters are allowed",
            );
            return Zval::Bool(false);
        }
        id.extend_from_slice(prefix.as_bytes());
    }
    let mut new_id = None;
    if !vm.ext.session.in_save_handler && vm.ext.session.status == Status::Active {
        let mut limit = 3;
        // a collision retries at most three times; running out leaves no id
        while limit > 0 {
            limit -= 1;
            let Some(candidate) = handler_create_sid(vm) else {
                break;
            };
            if !has_validate_sid(vm) || !handler_validate_sid(vm, candidate.as_bytes()) {
                new_id = Some(candidate);
                break;
            }
        }
    } else {
        new_id = create_id(vm);
    }
    match new_id {
        Some(new_id) => {
            id.extend_from_slice(new_id.as_bytes());
            Zval::Str(ZStr::from(id))
        }
        None => {
            if vm.exception.is_some() {
                return Zval::Null;
            }
            warn_str(vm, "Failed to create new ID");
            Zval::Bool(false)
        }
    }
}

fn session_regenerate_id(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let del = matches!(arg(args, 0), Zval::Bool(true));
    if vm.ext.session.status != Status::Active {
        already_started_error(
            vm,
            crate::vm::errors::E::WARNING,
            "Session ID cannot be regenerated when there is no active session",
        );
        return Zval::Bool(false);
    }
    if vm.headers_sent {
        headers_sent_error(
            vm,
            "Session ID cannot be regenerated after headers have already been sent",
        );
        return Zval::Bool(false);
    }
    let id = vm.ext.session.id.clone().unwrap_or_default();
    if del {
        if !handler_destroy(vm, id.as_bytes()) {
            handler_close(vm);
            vm.ext.session.status = Status::None;
            if vm.exception.is_none() {
                let msg = format!(
                    "Session object destruction failed. ID: {} (path: {})",
                    handler_name(vm),
                    vm.ext.session.save_path.to_string_lossy()
                );
                warn_str(vm, &msg);
            }
            return Zval::Bool(false);
        }
    } else {
        let data = session_encode(vm).unwrap_or_default();
        if !handler_write(vm, id.as_bytes(), data.as_bytes()) {
            handler_close(vm);
            vm.ext.session.status = Status::None;
            let msg = format!(
                "Session write failed. ID: {} (path: {})",
                handler_name(vm),
                vm.ext.session.save_path.to_string_lossy()
            );
            warn_str(vm, &msg);
            return Zval::Bool(false);
        }
    }
    handler_close(vm);
    if vm.ext.session.status != Status::Active {
        warn_str(
            vm,
            "Session ID cannot be regenerated because the save handler closed the session",
        );
        return Zval::Bool(false);
    }
    vm.ext.session.session_vars = None;
    vm.ext.session.id = None;
    if !handler_open(vm) {
        vm.ext.session.status = Status::None;
        if vm.exception.is_none() {
            let msg = format!(
                "Failed to open session: {} (path: {})",
                handler_name(vm),
                vm.ext.session.save_path.to_string_lossy()
            );
            vm.throw_error("Error", msg);
        }
        return Zval::Null;
    }
    let Some(new_id) = handler_create_sid(vm) else {
        vm.ext.session.status = Status::None;
        if vm.exception.is_none() {
            let msg = format!(
                "Failed to create new session ID: {} (path: {})",
                handler_name(vm),
                vm.ext.session.save_path.to_string_lossy()
            );
            vm.throw_error("Error", msg);
        }
        return Zval::Null;
    };
    vm.ext.session.id = Some(new_id.clone());
    if vm.ext.session.use_strict_mode && has_validate_sid(vm) {
        let mut limit = 3;
        let mut cur = new_id;
        while limit > 0 && handler_validate_sid(vm, cur.as_bytes()) {
            limit -= 1;
            let Some(next) = handler_create_sid(vm) else {
                handler_close(vm);
                vm.ext.session.status = Status::None;
                if vm.exception.is_none() {
                    let msg = format!(
                        "Failed to create session ID by collision: {} (path: {})",
                        handler_name(vm),
                        vm.ext.session.save_path.to_string_lossy()
                    );
                    vm.throw_error("Error", msg);
                }
                return Zval::Null;
            };
            cur = next;
            vm.ext.session.id = Some(cur.clone());
        }
    }
    let id = vm.ext.session.id.clone().unwrap_or_default();
    if handler_read(vm, id.as_bytes()).is_none() {
        handler_close(vm);
        vm.ext.session.status = Status::None;
        if vm.exception.is_none() {
            let msg = format!(
                "Failed to create(read) session ID: {} (path: {})",
                handler_name(vm),
                vm.ext.session.save_path.to_string_lossy()
            );
            vm.throw_error("Error", msg);
        }
        return Zval::Null;
    }
    if vm.ext.session.use_cookies {
        vm.ext.session.send_cookie = true;
    }
    Zval::Bool(reset_id(vm))
}

fn session_decode_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let data = vm.zval_to_bytes_silent(&arg(args, 0));
    if vm.ext.session.status != Status::Active {
        warn_str(
            vm,
            "Session data cannot be decoded when there is no active session",
        );
        return Zval::Bool(false);
    }
    Zval::Bool(session_decode(vm, &data))
}

fn session_encode_fn(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    match session_encode(vm) {
        Some(s) => Zval::Str(s),
        None => Zval::Bool(false),
    }
}

fn session_destroy_fn(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    Zval::Bool(session_destroy(vm))
}

fn session_unset(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    if vm.ext.session.status != Status::Active {
        return Zval::Bool(false);
    }
    if let Some(r) = vm.ext.session.http_session_vars.clone() {
        let mut v = r.get();
        if let Zval::Arr(a) = &mut v {
            *a = ArrayHandle::new(ZArray::new());
            r.set(v);
        }
    }
    Zval::Bool(true)
}

fn session_gc_fn(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    if vm.ext.session.status != Status::Active {
        warn_str(
            vm,
            "Session cannot be garbage collected when there is no active session",
        );
        return Zval::Bool(false);
    }
    let n = session_gc_run(vm, true);
    if n < 0 {
        Zval::Bool(false)
    } else {
        Zval::Long(n)
    }
}

fn session_write_close(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    if vm.ext.session.status != Status::Active {
        return Zval::Bool(false);
    }
    session_flush(vm, true);
    Zval::Bool(true)
}

fn session_abort_fn(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    if vm.ext.session.status != Status::Active {
        return Zval::Bool(false);
    }
    session_abort(vm);
    Zval::Bool(true)
}

fn session_reset_fn(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    if vm.ext.session.status != Status::Active {
        return Zval::Bool(false);
    }
    session_reset(vm);
    Zval::Bool(true)
}

fn session_status_fn(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    Zval::Long(vm.ext.session.status as i64)
}

fn session_register_shutdown_fn(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    register_write_close(vm);
    Zval::Null
}

/// `session_shutdown`: flush the session before the user's later shutdown
/// functions lose the handler. A duplicate `session_write_close` entry is the
/// replacement.
fn register_write_close(vm: &mut Vm) {
    if vm
        .shutdown_functions
        .iter()
        .any(|(c, _)| c.func.name.as_bytes() == b"session_write_close")
    {
        return;
    }
    let cb = Zval::from("session_write_close");
    let fi = vm.caller_frame_idx();
    if let Some(call) = vm.callable_to_call(fi, &cb, false) {
        vm.shutdown_functions
            .push((call, crate::value_buffer::ValueBuffer::new()));
    }
}

fn session_cache_limiter(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let limiter = arg_str(vm, args, 0);
    if limiter.is_some() {
        if vm.ext.session.status == Status::Active {
            already_started_error(
                vm,
                crate::vm::errors::E::WARNING,
                "Session cache limiter cannot be changed when a session is active",
            );
            return Zval::Bool(false);
        }
        if vm.headers_sent {
            headers_sent_error(
                vm,
                "Session cache limiter cannot be changed after headers have already been sent",
            );
            return Zval::Bool(false);
        }
    }
    let cur = Zval::Str(vm.ext.session.cache_limiter.clone());
    if let Some(l) = limiter {
        alter_ini(vm, "session.cache_limiter", l.as_bytes());
    }
    cur
}

fn session_cache_expire(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let given = has_arg(args, 0) && !arg(args, 0).is_null();
    if given {
        if vm.ext.session.status == Status::Active {
            already_started_error(
                vm,
                crate::vm::errors::E::WARNING,
                "Session cache expiration cannot be changed when a session is active",
            );
            return Zval::Long(vm.ext.session.cache_expire);
        }
        if vm.headers_sent {
            headers_sent_error(
                vm,
                "Session cache expiration cannot be changed after headers have already been sent",
            );
            return Zval::Bool(false);
        }
    }
    let cur = vm.ext.session.cache_expire;
    if given {
        let v = crate::vm::ops::to_long(&arg(args, 0));
        alter_ini(vm, "session.cache_expire", v.to_string().as_bytes());
    }
    Zval::Long(cur)
}

fn session_get_cookie_params(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let st = &vm.ext.session;
    let mut a = ZArray::new();
    a.set(Key::from_bytes(b"lifetime"), Zval::Long(st.cookie_lifetime));
    a.set(Key::from_bytes(b"path"), Zval::Str(st.cookie_path.clone()));
    a.set(
        Key::from_bytes(b"domain"),
        Zval::Str(st.cookie_domain.clone()),
    );
    a.set(Key::from_bytes(b"secure"), Zval::Bool(st.cookie_secure));
    a.set(
        Key::from_bytes(b"partitioned"),
        Zval::Bool(st.cookie_partitioned),
    );
    a.set(Key::from_bytes(b"httponly"), Zval::Bool(st.cookie_httponly));
    a.set(
        Key::from_bytes(b"samesite"),
        Zval::Str(st.cookie_samesite.clone()),
    );
    Zval::arr(a)
}

fn session_set_cookie_params(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let first = arg(args, 0);
    if !vm.ext.session.use_cookies {
        warn_str(
            vm,
            "Session cookies cannot be used when session.use_cookies is disabled",
        );
        return Zval::Bool(false);
    }
    if vm.ext.session.status == Status::Active {
        already_started_error(
            vm,
            crate::vm::errors::E::WARNING,
            "Session cookie parameters cannot be changed when a session is active",
        );
        return Zval::Bool(false);
    }
    if vm.headers_sent {
        headers_sent_error(
            vm,
            "Session cookie parameters cannot be changed after headers have already been sent",
        );
        return Zval::Bool(false);
    }
    let mut lifetime: Option<Vec<u8>> = None;
    let mut path: Option<Vec<u8>> = None;
    let mut domain: Option<Vec<u8>> = None;
    let mut secure: Option<bool> = None;
    let mut partitioned: Option<bool> = None;
    let mut httponly: Option<bool> = None;
    let mut samesite: Option<Vec<u8>> = None;
    match first {
        Zval::Arr(ht) => {
            for (i, which) in [
                (1usize, "path"),
                (2, "domain"),
                (3, "secure"),
                (4, "httponly"),
            ] {
                if has_arg(args, i) && !arg(args, i).is_null() {
                    vm.arg_value_error(
                        i + 1,
                        "must be null when argument #1 ($lifetime_or_options) is an array",
                    );
                    let _ = which;
                    return Zval::Null;
                }
            }
            let mut found = 0;
            for (k, v) in ht.iter() {
                let Key::Str(key) = &*k else {
                    warn_str(
                        vm,
                        "Argument #1 ($lifetime_or_options) cannot contain numeric keys",
                    );
                    continue;
                };
                let lower = key.to_ascii_lowercase();
                let v = v.deref();
                match lower.as_bytes() {
                    b"lifetime" => {
                        lifetime = vm.to_zstr(&v).map(|s| s.to_vec());
                        found += 1;
                    }
                    b"path" => {
                        path = vm.to_zstr(&v).map(|s| s.to_vec());
                        found += 1;
                    }
                    b"domain" => {
                        domain = vm.to_zstr(&v).map(|s| s.to_vec());
                        found += 1;
                    }
                    b"secure" => {
                        secure = Some(zval_is_true(&v));
                        found += 1;
                    }
                    b"partitioned" => {
                        partitioned = Some(zval_is_true(&v));
                        found += 1;
                    }
                    b"httponly" => {
                        httponly = Some(zval_is_true(&v));
                        found += 1;
                    }
                    b"samesite" => {
                        samesite = vm.to_zstr(&v).map(|s| s.to_vec());
                        found += 1;
                    }
                    _ => {
                        let msg = format!(
                            "Argument #1 ($lifetime_or_options) contains an unrecognized key \"{}\"",
                            key.to_string_lossy()
                        );
                        warn_str(vm, &msg);
                    }
                }
            }
            if found == 0 {
                vm.arg_value_error(1, "must contain at least 1 valid key");
                return Zval::Null;
            }
        }
        v => {
            let n = crate::vm::ops::to_long(&v);
            lifetime = Some(n.to_string().into_bytes());
            // positional form: Z_PARAM_STR_OR_NULL path/domain, then bools
            path = arg_str(vm, args, 1).map(|s| s.to_vec());
            domain = arg_str(vm, args, 2).map(|s| s.to_vec());
            for (slot, i) in [(&mut secure, 3usize), (&mut httponly, 4)] {
                if has_arg(args, i) && !arg(args, i).is_null() {
                    *slot = Some(zval_is_true(&arg(args, i)));
                }
            }
        }
    }
    if let Some(v) = lifetime
        && !alter_ini(vm, "session.cookie_lifetime", &v)
    {
        return Zval::Bool(false);
    }
    if let Some(v) = path
        && !alter_ini(vm, "session.cookie_path", &v)
    {
        return Zval::Bool(false);
    }
    if let Some(v) = domain
        && !alter_ini(vm, "session.cookie_domain", &v)
    {
        return Zval::Bool(false);
    }
    for (name, val) in [
        ("session.cookie_secure", secure),
        ("session.cookie_partitioned", partitioned),
        ("session.cookie_httponly", httponly),
    ] {
        if let Some(b) = val
            && !alter_ini(vm, name, if b { b"1" } else { b"0" })
        {
            return Zval::Bool(false);
        }
    }
    if let Some(v) = samesite
        && !alter_ini(vm, "session.cookie_samesite", &v)
    {
        return Zval::Bool(false);
    }
    Zval::Bool(true)
}

fn zval_is_true(v: &Zval) -> bool {
    match v {
        Zval::Bool(b) => *b,
        Zval::Null | Zval::Undef => false,
        Zval::Long(n) => *n != 0,
        Zval::Double(d) => *d != 0.0,
        Zval::Str(s) => !matches!(s.as_bytes(), b"" | b"0"),
        _ => true,
    }
}

fn session_start(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    if vm.ext.session.status == Status::Active {
        already_started_error(
            vm,
            crate::vm::errors::E::NOTICE,
            "Ignoring session_start() because a session is already active",
        );
        return Zval::Bool(true);
    }
    if vm.ext.session.use_cookies && vm.headers_sent {
        headers_sent_error(
            vm,
            "Session cannot be started after headers have already been sent",
        );
        return Zval::Bool(false);
    }
    let mut read_and_close = false;
    if let Zval::Arr(opts) = arg(args, 0) {
        let entries: ArraySnapshot<(Key, Zval)> =
            opts.map_entries_owned(|k, v| (k.clone(), v.clone()));
        for (k, value) in entries {
            let Key::Str(idx) = k else {
                vm.arg_value_error(1, "must be of type array with keys as string");
                return Zval::Null;
            };
            let value = value.deref();
            match &value {
                Zval::Str(_) | Zval::Bool(_) | Zval::Long(_) => {
                    if idx.as_bytes() == b"read_and_close" {
                        let tmp = match &value {
                            Zval::Str(s) => {
                                match crate::vm::ops::is_numeric_str(s.as_bytes(), false) {
                                    Some(_) => crate::vm::ops::to_long(&value),
                                    None => {
                                        let msg = format!(
                                            "session_start(): Option \"{}\" value must be of type compatible with int, \"{}\" given",
                                            idx.to_string_lossy(),
                                            s.to_string_lossy()
                                        );
                                        vm.type_error(msg);
                                        return Zval::Null;
                                    }
                                }
                            }
                            other => crate::vm::ops::to_long(other),
                        };
                        read_and_close = tmp > 0;
                    } else {
                        let val = vm.to_zstr(&value).unwrap_or_default();
                        let ini_name = format!("session.{}", idx.to_string_lossy());
                        if !alter_ini(vm, &ini_name, val.as_bytes()) {
                            let msg =
                                format!("Setting option \"{}\" failed", idx.to_string_lossy());
                            warn_str(vm, &msg);
                        }
                    }
                }
                _ => {
                    let msg = format!(
                        "session_start(): Option \"{}\" must be of type string|int|bool, {} given",
                        idx.to_string_lossy(),
                        value.value_name()
                    );
                    vm.type_error(msg);
                    return Zval::Null;
                }
            }
        }
    }
    if !session_start_run(vm) {
        if let Some(r) = vm.ext.session.http_session_vars.clone() {
            let mut v = r.get();
            if let Zval::Arr(a) = &mut v {
                *a = ArrayHandle::new(ZArray::new());
                r.set(v);
            }
        }
        return Zval::Bool(false);
    }
    if read_and_close {
        session_flush(vm, false);
    }
    Zval::Bool(true)
}

/// `can_session_handler_be_changed`.
fn can_change_handler(vm: &mut Vm) -> bool {
    if vm.ext.session.status == Status::Active {
        already_started_error(
            vm,
            crate::vm::errors::E::WARNING,
            "Session save handler cannot be changed when a session is active",
        );
        return false;
    }
    if vm.headers_sent {
        headers_sent_error(
            vm,
            "Session save handler cannot be changed after headers have already been sent",
        );
        return false;
    }
    true
}

/// `set_user_save_handler_ini`: `PS(set_handler)` lets "user" through.
fn set_user_handler(vm: &mut Vm) {
    vm.ext.session.set_handler = true;
    alter_ini(vm, "session.save_handler", b"user");
    vm.ext.session.set_handler = false;
}

fn session_set_save_handler(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let nargs = args.iter().take_while(|v| !v.is_undef()).count();
    if nargs <= 2 {
        // the OOP form: an object implementing SessionHandlerInterface
        let obj = arg(args, 0);
        let Zval::Obj(o) = &obj else {
            vm.arg_type_error(
                1,
                &format!(
                    "must be of type SessionHandlerInterface, {} given",
                    obj.value_name()
                ),
            );
            return Zval::Null;
        };
        // ZPP's `O` also demands SessionHandlerInterface
        let iface = vm
            .find_class_noload(b"SessionHandlerInterface")
            .unwrap_or_else(|| o.ce().clone());
        if !o.ce().instance_of(&iface) {
            vm.arg_type_error(
                1,
                &format!(
                    "must be of type SessionHandlerInterface, {} given",
                    o.class_name().to_string_lossy()
                ),
            );
            return Zval::Null;
        }
        let register_shutdown = !matches!(arg(args, 1), Zval::Bool(false));
        if !can_change_handler(vm) {
            return Zval::Bool(false);
        }
        vm.ext.session.mod_user_class_name =
            Some(o.class_name().c_str().as_bytes().to_vec().into());
        // Zend stores each handler as the callable array [obj, "method"]
        let objv = Zval::Obj(o.clone());
        let method = |m: &str| {
            UserCb(Zval::arr(ZArray::from_list(vec![
                objv.clone(),
                Zval::from(m),
            ])))
        };
        let mut names = UserNames {
            open: method("open"),
            close: method("close"),
            read: method("read"),
            write: method("write"),
            destroy: method("destroy"),
            gc: method("gc"),
            ..UserNames::default()
        };
        let has = |name: &[u8]| o.ce().methods.contains_key(name);
        if has(b"create_sid") {
            names.create_sid = method("create_sid");
        }
        if has(b"validateid") {
            names.validate_sid = method("validateid");
        }
        if has(b"updatetimestamp") {
            names.update_timestamp = method("updatetimestamp");
        }
        vm.ext.session.mod_user_names = names;
        if register_shutdown {
            register_write_close(vm);
        }
        if vm.ext.session.status != Status::Active
            && vm.ext.session.save_handler != Some(Handler::User)
        {
            set_user_handler(vm);
        }
        return Zval::Bool(true);
    }
    perr(
        vm,
        crate::vm::errors::E::DEPRECATED,
        "Providing individual callbacks instead of an object implementing SessionHandlerInterface is deprecated",
    );
    if vm.exception.is_some() {
        return Zval::Null;
    }
    // ZPP's "ffffff|f!f!f!": all six mandatory callables are validated before
    // any of the call runs, and the count check comes first
    if nargs < 6 {
        vm.throw_error(
            "ArgumentCountError",
            format!("session_set_save_handler() expects at least 6 arguments, {nargs} given"),
        );
        return Zval::Null;
    }
    for i in 0..6 {
        let cb = arg(args, i);
        if !vm.is_callable(&cb, None) {
            vm.exception = None;
            super::funcs::callback_type_error(vm, &cb, i + 1, false);
            return Zval::Null;
        }
    }
    for i in 6..nargs {
        let cb = arg(args, i);
        // the trailing three are nullable
        if !cb.is_null() && !vm.is_callable(&cb, None) {
            vm.exception = None;
            super::funcs::callback_type_error(vm, &cb, i + 1, true);
            return Zval::Null;
        }
    }
    if !can_change_handler(vm) {
        return Zval::Bool(false);
    }
    vm.ext.session.mod_user_class_name = None;
    if vm.ext.session.save_handler != Some(Handler::User) {
        set_user_handler(vm);
    }
    // only the mandatory six are replaced: an omitted optional keeps the
    // handler installed by an earlier call (session.c:2283)
    let names = &mut vm.ext.session.mod_user_names;
    for (slot, i) in [
        (&mut names.open, 0usize),
        (&mut names.close, 1),
        (&mut names.read, 2),
        (&mut names.write, 3),
        (&mut names.destroy, 4),
        (&mut names.gc, 5),
    ] {
        *slot = UserCb(arg(args, i));
    }
    for (slot, i) in [
        (&mut names.create_sid, 6usize),
        (&mut names.validate_sid, 7),
        (&mut names.update_timestamp, 8),
    ] {
        if has_arg(args, i) && !arg(args, i).is_null() {
            *slot = UserCb(arg(args, i));
        }
    }
    Zval::Bool(true)
}

// =====================================================================================
// The `SessionHandler` base class (mod_user_class.c)
// =====================================================================================

/// `PS_SANITY_CHECK`.
fn sanity(vm: &mut Vm) -> bool {
    if vm.ext.session.status != Status::Active {
        vm.throw_error("Error", "Session is not active");
        return false;
    }
    if vm.ext.session.default_mod.is_none() {
        vm.throw_error("Error", "Cannot call default session handler");
        return false;
    }
    true
}

/// `PS_SANITY_CHECK_IS_OPEN`.
fn sanity_open(vm: &mut Vm) -> bool {
    if !sanity(vm) {
        return false;
    }
    if !vm.ext.session.mod_user_is_open {
        warn_str(vm, "Parent session handler is not open");
        return false;
    }
    true
}

/// Run a default-module operation with the module temporarily switched in.
fn with_default_mod<T>(vm: &mut Vm, f: impl FnOnce(&mut Vm) -> T) -> T {
    let saved = vm.ext.session.save_handler;
    vm.ext.session.save_handler = vm.ext.session.default_mod;
    let r = f(vm);
    vm.ext.session.save_handler = saved;
    r
}

fn sh_open(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let path = vm.zval_to_bytes_silent(&arg(args, 0));
    let name = vm.zval_to_bytes_silent(&arg(args, 1));
    if !sanity(vm) {
        return Zval::Null;
    }
    let saved_path = std::mem::replace(&mut vm.ext.session.save_path, ZStr::from_slice(&path));
    let saved_name = std::mem::replace(&mut vm.ext.session.session_name, ZStr::from_slice(&name));
    let ok = with_default_mod(vm, |vm| {
        vm.ext.session.save_handler != Some(Handler::User) && handler_open(vm)
    });
    vm.ext.session.save_path = saved_path;
    vm.ext.session.session_name = saved_name;
    if ok {
        vm.ext.session.mod_user_is_open = true;
    }
    Zval::Bool(ok)
}

fn sh_close(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    if !sanity_open(vm) {
        // PS_SANITY_CHECK_IS_OPEN returns false; an exception makes it moot
        return Zval::Bool(false);
    }
    vm.ext.session.mod_user_is_open = false;
    Zval::Bool(with_default_mod(vm, |vm| {
        !vm.ext.session.save_handler.is_none() && {
            if vm.ext.session.save_handler != Some(Handler::User) {
                handler_close(vm);
            }
            true
        }
    }))
}

fn sh_read(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let key = vm.zval_to_bytes_silent(&arg(args, 0));
    if !sanity_open(vm) {
        // PS_SANITY_CHECK_IS_OPEN returns false; an exception makes it moot
        return Zval::Bool(false);
    }
    match with_default_mod(vm, |vm| match vm.ext.session.save_handler {
        Some(Handler::Files) => files_read(vm, &key),
        #[cfg(feature = "ext-memcached")]
        Some(Handler::Memcached) => super::memcached::session::read(vm, &key),
        #[cfg(all(not(target_os = "wasi"), feature = "ext-redis"))]
        Some(Handler::Redis | Handler::RedisCluster) => handler_read(vm, &key),
        _ => None,
    }) {
        Some(s) => Zval::Str(s),
        None => Zval::Bool(false),
    }
}

fn sh_write(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let key = vm.zval_to_bytes_silent(&arg(args, 0));
    let val = vm.zval_to_bytes_silent(&arg(args, 1));
    if !sanity_open(vm) {
        // PS_SANITY_CHECK_IS_OPEN returns false; an exception makes it moot
        return Zval::Bool(false);
    }
    Zval::Bool(with_default_mod(vm, |vm| {
        match vm.ext.session.save_handler {
            Some(Handler::Files) => files_write(vm, &key, &val),
            #[cfg(feature = "ext-memcached")]
            Some(Handler::Memcached) => super::memcached::session::write(vm, &key, &val),
            #[cfg(all(not(target_os = "wasi"), feature = "ext-redis"))]
            Some(Handler::Redis | Handler::RedisCluster) => handler_write(vm, &key, &val),
            _ => false,
        }
    }))
}

fn sh_destroy(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let key = vm.zval_to_bytes_silent(&arg(args, 0));
    if !sanity_open(vm) {
        // PS_SANITY_CHECK_IS_OPEN returns false; an exception makes it moot
        return Zval::Bool(false);
    }
    Zval::Bool(with_default_mod(vm, |vm| {
        match vm.ext.session.save_handler {
            Some(Handler::Files) => files_destroy(vm, &key),
            #[cfg(feature = "ext-memcached")]
            Some(Handler::Memcached) => super::memcached::session::destroy(vm, &key),
            #[cfg(all(not(target_os = "wasi"), feature = "ext-redis"))]
            Some(Handler::Redis | Handler::RedisCluster) => handler_destroy(vm, &key),
            _ => false,
        }
    }))
}

fn sh_gc(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let max = crate::vm::ops::to_long(&arg(args, 0));
    if !sanity_open(vm) {
        // PS_SANITY_CHECK_IS_OPEN returns false; an exception makes it moot
        return Zval::Bool(false);
    }
    let n = with_default_mod(vm, |vm| match vm.ext.session.save_handler {
        Some(Handler::Files) => files_gc(vm, max),
        #[cfg(feature = "ext-memcached")]
        Some(Handler::Memcached) => super::memcached::session::gc(vm, max),
        #[cfg(all(not(target_os = "wasi"), feature = "ext-redis"))]
        Some(Handler::Redis | Handler::RedisCluster) => handler_gc(vm, max),
        _ => -1,
    });
    if n < 0 {
        Zval::Bool(false)
    } else {
        Zval::Long(n)
    }
}

fn sh_create_sid(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    if !sanity(vm) {
        return Zval::Null;
    }
    match with_default_mod(vm, |vm| match vm.ext.session.save_handler {
        Some(Handler::Files) => files_create_sid(vm),
        #[cfg(feature = "ext-memcached")]
        Some(Handler::Memcached) => create_id(vm),
        #[cfg(all(not(target_os = "wasi"), feature = "ext-redis"))]
        Some(Handler::Redis | Handler::RedisCluster) => handler_create_sid(vm),
        _ => None,
    }) {
        Some(id) => Zval::Str(id),
        None => {
            if vm.exception.is_none() {
                let msg = format!(
                    "Failed to create session ID: {}",
                    save_handler_name(vm.ext.session.default_mod)
                );
                vm.throw_error("Error", msg);
            }
            Zval::Null
        }
    }
}

pub static SESSION_HANDLER: BuiltinClass = BuiltinClass::new(
    // the registry is keyed by lowercase class name
    "sessionhandler",
    &[
        ("open", sh_open),
        ("close", sh_close),
        ("read", sh_read),
        ("write", sh_write),
        ("destroy", sh_destroy),
        ("gc", sh_gc),
        ("create_sid", sh_create_sid),
    ],
);

// =====================================================================================
// Registration
// =====================================================================================

pub fn register(vm: &mut Vm) {
    sync_ini(vm);
}

pub static FUNCS: &[crate::builtins::signatures::Function] = &[
    php_function!("session", session_name(php_param!(name: (null|string) = php_default!(null))) -> (false|string)),
    php_function!("session", session_module_name(
        php_param!(module: (null|string) = php_default!(null))
    ) -> (false|string)),
    php_function!("session", session_save_path(php_param!(path: (null|string) = php_default!(null))) -> (false|string)),
    php_function!("session", session_id(php_param!(id: (null|string) = php_default!(null))) -> (false|string)),
    php_function!("session", session_create_id(
        php_param!(prefix: string = ("''", crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"")))))
    ) -> (false|string)),
    php_function!("session", session_regenerate_id(php_param!(delete_old_session: bool = php_default!(false))) -> bool),
    php_function!("session", "session_decode" => session_decode_fn(php_param!(data: string)) -> bool),
    php_function!("session", "session_encode" => session_encode_fn() -> (false|string)),
    php_function!("session", "session_destroy" => session_destroy_fn() -> bool),
    php_function!("session", session_unset() -> bool),
    php_function!("session", "session_gc" => session_gc_fn() -> (false|int)),
    php_function!("session", session_get_cookie_params() -> array),
    php_function!("session", session_write_close() -> bool),
    php_function!("session", "session_commit" => session_write_close() -> bool),
    php_function!("session", "session_abort" => session_abort_fn() -> bool),
    php_function!("session", "session_reset" => session_reset_fn() -> bool),
    php_function!("session", "session_status" => session_status_fn() -> int),
    php_function!("session", "session_register_shutdown" => session_register_shutdown_fn() -> void),
    php_function!("session", session_set_save_handler(
        php_param!(open: none),
        php_param!(close: none = ("UNKNOWN", crate::constexpr::CExpr::Const { name: crate::zval::ZStr::from_slice(b"UNKNOWN"), fallback: None, line: 3 })),
        php_param!(read: callable = ("UNKNOWN", crate::constexpr::CExpr::Const { name: crate::zval::ZStr::from_slice(b"UNKNOWN"), fallback: None, line: 4 })),
        php_param!(write: callable = ("UNKNOWN", crate::constexpr::CExpr::Const { name: crate::zval::ZStr::from_slice(b"UNKNOWN"), fallback: None, line: 5 })),
        php_param!(destroy: callable = ("UNKNOWN", crate::constexpr::CExpr::Const { name: crate::zval::ZStr::from_slice(b"UNKNOWN"), fallback: None, line: 6 })),
        php_param!(gc: callable = ("UNKNOWN", crate::constexpr::CExpr::Const { name: crate::zval::ZStr::from_slice(b"UNKNOWN"), fallback: None, line: 7 })),
        php_param!(create_sid: (null|callable) = php_default!(null)),
        php_param!(validate_sid: (null|callable) = php_default!(null)),
        php_param!(update_timestamp: (null|callable) = php_default!(null))
    ) -> bool; line_end: 11),
    php_function!("session", session_cache_limiter(
        php_param!(value: (null|string) = php_default!(null))
    ) -> (false|string)),
    php_function!("session", session_cache_expire(php_param!(value: (null|int) = php_default!(null))) -> (false|int)),
    php_function!("session", session_set_cookie_params(
        php_param!(lifetime_or_options: (int|array)),
        php_param!(path: (null|string) = php_default!(null)),
        php_param!(domain: (null|string) = php_default!(null)),
        php_param!(secure: (bool|null) = php_default!(null)),
        php_param!(httponly: (bool|null) = php_default!(null))
    ) -> bool),
    php_function!("session", session_start(
        php_param!(options: array = ("[]", crate::constexpr::CExpr::Lit(crate::builtins::signatures::empty_array_default())))
    ) -> bool),
];
