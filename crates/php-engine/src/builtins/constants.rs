//! Predefined constants and define()/defined()/constant().

use crate::args::Arguments as CallArgs;
use crate::array::ArrayHandle;
use std::rc::Rc;

use super::{arg, has_arg};
use crate::array::ZArray;
use crate::class::ClassEntry;
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

pub const PHP_VERSION: &str = "8.5.14-dev";
pub const PHP_VERSION_ID: i64 = 80514;

/// `PHP_OS` / `PHP_OS_FAMILY` (uname -s, as PHP_OS is built from it).
const OS_NAME: &str = if cfg!(target_os = "macos") {
    "Darwin"
} else if cfg!(target_os = "linux") {
    "Linux"
} else if cfg!(target_os = "wasi") {
    "WASI"
} else if cfg!(windows) {
    "Windows NT"
} else {
    "Unknown"
};
const OS_FAMILY: &str = if cfg!(target_os = "macos") {
    "Darwin"
} else if cfg!(target_os = "linux") {
    "Linux"
} else if cfg!(target_os = "wasi") {
    "WASI"
} else if cfg!(windows) {
    "Windows"
} else {
    "Unknown"
};

/// `PHP_BINARY`: the running executable, as `php -n` reports it.
fn php_binary() -> &'static str {
    use std::sync::OnceLock;
    static BIN: OnceLock<String> = OnceLock::new();
    BIN.get_or_init(|| {
        std::env::current_exe()
            .ok()
            .and_then(|p| p.canonicalize().ok())
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|| "/usr/bin/php".into())
    })
}

fn def(vm: &mut Vm, name: &str, v: Zval) {
    if !vm.extension_registry().constant_available(name.as_bytes()) {
        return;
    }
    vm.define_constant(ZStr::from(name), v, true);
}

pub fn register(vm: &mut Vm) {
    let ints: &[(&str, i64)] = &[
        ("PHP_MAJOR_VERSION", 8),
        ("PHP_MINOR_VERSION", 5),
        ("PHP_RELEASE_VERSION", 14),
        ("PHP_VERSION_ID", PHP_VERSION_ID),
        ("PHP_INT_MAX", i64::MAX),
        ("PHP_INT_MIN", i64::MIN),
        ("PHP_INT_SIZE", 8),
        ("PHP_FLOAT_DIG", 15),
        ("PHP_MAXPATHLEN", crate::platform::PATH_MAX as i64),
        ("PHP_FD_SETSIZE", 1024),
        ("E_ERROR", 1),
        ("E_WARNING", 2),
        ("E_PARSE", 4),
        ("E_NOTICE", 8),
        ("E_CORE_ERROR", 16),
        ("E_CORE_WARNING", 32),
        ("E_COMPILE_ERROR", 64),
        ("E_COMPILE_WARNING", 128),
        ("E_USER_ERROR", 256),
        ("E_USER_WARNING", 512),
        ("E_USER_NOTICE", 1024),
        ("E_RECOVERABLE_ERROR", 4096),
        ("E_DEPRECATED", 8192),
        ("E_USER_DEPRECATED", 16384),
        ("E_ALL", 30719),
        ("E_STRICT", 2048),
        ("SORT_ASC", 4),
        ("SORT_DESC", 3),
        ("SORT_REGULAR", 0),
        ("SORT_NUMERIC", 1),
        ("SORT_STRING", 2),
        ("SORT_LOCALE_STRING", 5),
        ("SORT_NATURAL", 6),
        ("SORT_FLAG_CASE", 8),
        ("COUNT_NORMAL", 0),
        ("COUNT_RECURSIVE", 1),
        ("CASE_LOWER", 0),
        ("CASE_UPPER", 1),
        ("ARRAY_FILTER_USE_BOTH", 1),
        ("ARRAY_FILTER_USE_KEY", 2),
        ("EXTR_OVERWRITE", 0),
        ("EXTR_SKIP", 1),
        ("EXTR_PREFIX_SAME", 2),
        ("EXTR_PREFIX_ALL", 3),
        ("EXTR_PREFIX_INVALID", 4),
        ("EXTR_PREFIX_IF_EXISTS", 5),
        ("EXTR_IF_EXISTS", 6),
        ("EXTR_REFS", 256),
        ("STR_PAD_LEFT", 0),
        ("STR_PAD_RIGHT", 1),
        ("STR_PAD_BOTH", 2),
        ("PHP_ROUND_HALF_UP", 1),
        ("PHP_ROUND_HALF_DOWN", 2),
        ("PHP_ROUND_HALF_EVEN", 3),
        ("PHP_ROUND_HALF_ODD", 4),
        ("MT_RAND_MT19937", 0),
        ("MT_RAND_PHP", 1),
        ("ENT_COMPAT", 2),
        ("ENT_QUOTES", 3),
        ("ENT_NOQUOTES", 0),
        ("ENT_IGNORE", 4),
        ("ENT_SUBSTITUTE", 8),
        ("ENT_DISALLOWED", 128),
        ("ENT_HTML401", 0),
        ("ENT_XML1", 16),
        ("ENT_XHTML", 32),
        ("ENT_HTML5", 48),
        ("HTML_SPECIALCHARS", 0),
        ("HTML_ENTITIES", 1),
        ("SEEK_SET", 0),
        ("SEEK_CUR", 1),
        ("SEEK_END", 2),
        ("LOCK_SH", 1),
        ("LOCK_EX", 2),
        ("LOCK_UN", 3),
        ("LOCK_NB", 4),
        ("FILE_USE_INCLUDE_PATH", 1),
        ("FILE_IGNORE_NEW_LINES", 2),
        ("FILE_SKIP_EMPTY_LINES", 4),
        ("FILE_APPEND", 8),
        ("FILE_NO_DEFAULT_CONTEXT", 16),
        ("DEBUG_BACKTRACE_PROVIDE_OBJECT", 1),
        ("DEBUG_BACKTRACE_IGNORE_ARGS", 2),
        ("PHP_OUTPUT_HANDLER_START", 1),
        ("PHP_OUTPUT_HANDLER_WRITE", 0),
        ("PHP_OUTPUT_HANDLER_FLUSH", 4),
        ("PHP_OUTPUT_HANDLER_CLEAN", 2),
        ("PHP_OUTPUT_HANDLER_FINAL", 8),
        ("PHP_OUTPUT_HANDLER_CONT", 0),
        ("PHP_OUTPUT_HANDLER_END", 8),
        ("PHP_OUTPUT_HANDLER_CLEANABLE", 16),
        ("PHP_OUTPUT_HANDLER_FLUSHABLE", 32),
        ("PHP_OUTPUT_HANDLER_REMOVABLE", 64),
        ("PHP_OUTPUT_HANDLER_STDFLAGS", 112),
        ("PHP_OUTPUT_HANDLER_STARTED", 4096),
        ("PHP_OUTPUT_HANDLER_DISABLED", 8192),
        ("PHP_OUTPUT_HANDLER_PROCESSED", 16384),
        ("PHP_OUTPUT_HANDLER_STDFLAGS", 112),
        ("PHP_OUTPUT_HANDLER_STARTED", 4096),
        ("PHP_OUTPUT_HANDLER_DISABLED", 8192),
        ("PHP_OUTPUT_HANDLER_PROCESSED", 16384),
        ("CONNECTION_ABORTED", 1),
        ("CONNECTION_NORMAL", 0),
        ("CONNECTION_TIMEOUT", 2),
        ("INI_USER", 1),
        ("INI_PERDIR", 2),
        ("INI_SYSTEM", 4),
        ("INI_ALL", 7),
        ("PHP_FLOAT_DIG", 15),
        ("UPLOAD_ERR_OK", 0),
        ("MB_CASE_UPPER", 0),
        ("MB_CASE_LOWER", 1),
        ("MB_CASE_TITLE", 2),
        ("MB_CASE_FOLD", 3),
        ("MB_CASE_UPPER_SIMPLE", 4),
        ("MB_CASE_LOWER_SIMPLE", 5),
        ("MB_CASE_TITLE_SIMPLE", 6),
        ("MB_CASE_FOLD_SIMPLE", 7),
        ("PREG_PATTERN_ORDER", 1),
        ("PREG_SET_ORDER", 2),
        ("PREG_OFFSET_CAPTURE", 256),
        ("PREG_UNMATCHED_AS_NULL", 512),
        ("PREG_SPLIT_NO_EMPTY", 1),
        ("PREG_SPLIT_DELIM_CAPTURE", 2),
        ("PREG_SPLIT_OFFSET_CAPTURE", 4),
        ("PREG_GREP_INVERT", 1),
        ("PREG_NO_ERROR", 0),
        ("PREG_INTERNAL_ERROR", 1),
        ("PREG_BACKTRACK_LIMIT_ERROR", 2),
        ("PREG_RECURSION_LIMIT_ERROR", 3),
        ("PREG_BAD_UTF8_ERROR", 4),
        ("PREG_BAD_UTF8_OFFSET_ERROR", 5),
        ("PREG_JIT_STACKLIMIT_ERROR", 6),
        ("JSON_HEX_TAG", 1),
        ("JSON_HEX_AMP", 2),
        ("JSON_HEX_APOS", 4),
        ("JSON_HEX_QUOT", 8),
        ("JSON_FORCE_OBJECT", 16),
        ("JSON_NUMERIC_CHECK", 32),
        ("JSON_UNESCAPED_SLASHES", 64),
        ("JSON_PRETTY_PRINT", 128),
        ("JSON_UNESCAPED_UNICODE", 256),
        ("JSON_PARTIAL_OUTPUT_ON_ERROR", 512),
        ("JSON_PRESERVE_ZERO_FRACTION", 1024),
        ("JSON_UNESCAPED_LINE_TERMINATORS", 2048),
        ("JSON_OBJECT_AS_ARRAY", 1),
        ("JSON_BIGINT_AS_STRING", 2),
        ("JSON_INVALID_UTF8_IGNORE", 1048576),
        ("JSON_INVALID_UTF8_SUBSTITUTE", 2097152),
        ("JSON_THROW_ON_ERROR", 4194304),
        ("JSON_ERROR_NONE", 0),
        ("JSON_ERROR_DEPTH", 1),
        ("JSON_ERROR_STATE_MISMATCH", 2),
        ("JSON_ERROR_CTRL_CHAR", 3),
        ("JSON_ERROR_SYNTAX", 4),
        ("JSON_ERROR_UTF8", 5),
        ("JSON_ERROR_RECURSION", 6),
        ("JSON_ERROR_INF_OR_NAN", 7),
        ("JSON_ERROR_UNSUPPORTED_TYPE", 8),
        ("JSON_ERROR_INVALID_PROPERTY_NAME", 9),
        ("JSON_ERROR_UTF16", 10),
        ("JSON_ERROR_NON_BACKED_ENUM", 11),
        ("PHP_QUERY_RFC1738", 1),
        ("PHP_QUERY_RFC3986", 2),
        ("PHP_URL_SCHEME", 0),
        ("PHP_URL_HOST", 1),
        ("PHP_URL_PORT", 2),
        ("PHP_URL_USER", 3),
        ("PHP_URL_PASS", 4),
        ("PHP_URL_PATH", 5),
        ("PHP_URL_QUERY", 6),
        ("PHP_URL_FRAGMENT", 7),
        ("HASH_HMAC", 1),
        ("PATHINFO_DIRNAME", 1),
        ("PATHINFO_BASENAME", 2),
        ("PATHINFO_EXTENSION", 4),
        ("PATHINFO_FILENAME", 8),
        ("PATHINFO_ALL", 15),
        ("CRYPT_SALT_LENGTH", 123),
        ("CRYPT_STD_DES", 1),
        ("CRYPT_EXT_DES", 1),
        ("CRYPT_MD5", 1),
        ("CRYPT_BLOWFISH", 1),
        ("CRYPT_SHA256", 1),
        ("CRYPT_SHA512", 1),
        ("CREDITS_ALL", 4294967295),
        ("LC_CTYPE", libc::LC_CTYPE as i64),
        ("LC_NUMERIC", libc::LC_NUMERIC as i64),
        ("LC_TIME", libc::LC_TIME as i64),
        ("LC_COLLATE", libc::LC_COLLATE as i64),
        ("LC_MONETARY", libc::LC_MONETARY as i64),
        ("LC_MESSAGES", libc::LC_MESSAGES as i64),
        ("LC_ALL", libc::LC_ALL as i64),
        ("SCANDIR_SORT_ASCENDING", 0),
        ("SCANDIR_SORT_DESCENDING", 1),
        ("SCANDIR_SORT_NONE", 2),
        // stream transports (main/streams/streams.c, ext/openssl/openssl.c)
        ("STREAM_NOTIFY_RESOLVE", 1),
        ("STREAM_NOTIFY_CONNECT", 2),
        ("STREAM_NOTIFY_AUTH_REQUIRED", 3),
        ("STREAM_NOTIFY_MIME_TYPE_IS", 4),
        ("STREAM_NOTIFY_FILE_SIZE_IS", 5),
        ("STREAM_NOTIFY_REDIRECTED", 6),
        ("STREAM_NOTIFY_PROGRESS", 7),
        ("STREAM_NOTIFY_COMPLETED", 8),
        ("STREAM_NOTIFY_FAILURE", 9),
        ("STREAM_NOTIFY_AUTH_RESULT", 10),
        ("STREAM_NOTIFY_SEVERITY_INFO", 0),
        ("STREAM_NOTIFY_SEVERITY_WARN", 1),
        ("STREAM_NOTIFY_SEVERITY_ERR", 2),
        ("STREAM_FILTER_READ", 1),
        ("STREAM_FILTER_WRITE", 2),
        ("STREAM_FILTER_ALL", 3),
        ("STREAM_CLIENT_PERSISTENT", 1),
        ("STREAM_CLIENT_ASYNC_CONNECT", 2),
        ("STREAM_CLIENT_CONNECT", 4),
        ("STREAM_CRYPTO_METHOD_ANY_CLIENT", 127),
        ("STREAM_CRYPTO_METHOD_SSLv2_CLIENT", 3),
        ("STREAM_CRYPTO_METHOD_SSLv3_CLIENT", 5),
        ("STREAM_CRYPTO_METHOD_SSLv23_CLIENT", 57),
        ("STREAM_CRYPTO_METHOD_TLS_CLIENT", 121),
        ("STREAM_CRYPTO_METHOD_TLSv1_0_CLIENT", 9),
        ("STREAM_CRYPTO_METHOD_TLSv1_1_CLIENT", 17),
        ("STREAM_CRYPTO_METHOD_TLSv1_2_CLIENT", 33),
        ("STREAM_CRYPTO_METHOD_TLSv1_3_CLIENT", 65),
        ("STREAM_CRYPTO_METHOD_ANY_SERVER", 126),
        ("STREAM_CRYPTO_METHOD_SSLv2_SERVER", 2),
        ("STREAM_CRYPTO_METHOD_SSLv3_SERVER", 4),
        ("STREAM_CRYPTO_METHOD_SSLv23_SERVER", 120),
        ("STREAM_CRYPTO_METHOD_TLS_SERVER", 120),
        ("STREAM_CRYPTO_METHOD_TLSv1_0_SERVER", 8),
        ("STREAM_CRYPTO_METHOD_TLSv1_1_SERVER", 16),
        ("STREAM_CRYPTO_METHOD_TLSv1_2_SERVER", 32),
        ("STREAM_CRYPTO_METHOD_TLSv1_3_SERVER", 64),
        ("STREAM_CRYPTO_PROTO_SSLv3", 4),
        ("STREAM_CRYPTO_PROTO_TLSv1_0", 8),
        ("STREAM_CRYPTO_PROTO_TLSv1_1", 16),
        ("STREAM_CRYPTO_PROTO_TLSv1_2", 32),
        ("STREAM_CRYPTO_PROTO_TLSv1_3", 64),
        ("STREAM_SHUT_RD", 0),
        ("STREAM_SHUT_WR", 1),
        ("STREAM_SHUT_RDWR", 2),
        ("STREAM_PF_INET", 2),
        // STREAM_PF_INET6 comes from the platform constant table (30 on macOS,
        // 10 on Linux)
        ("STREAM_PF_UNIX", 1),
        ("STREAM_IPPROTO_IP", 0),
        ("STREAM_IPPROTO_TCP", 6),
        ("STREAM_IPPROTO_UDP", 17),
        ("STREAM_IPPROTO_ICMP", 1),
        ("STREAM_IPPROTO_RAW", 255),
        ("STREAM_SOCK_STREAM", 1),
        ("STREAM_SOCK_DGRAM", 2),
        ("STREAM_SOCK_RAW", 3),
        ("STREAM_SOCK_SEQPACKET", 5),
        ("STREAM_SOCK_RDM", 4),
        ("STREAM_PEEK", 2),
        ("STREAM_OOB", 1),
        ("STREAM_SERVER_BIND", 4),
        ("STREAM_SERVER_LISTEN", 8),
        ("STREAM_USE_PATH", 1),
        ("STREAM_IGNORE_URL", 2),
        ("STREAM_REPORT_ERRORS", 8),
        ("STREAM_MUST_SEEK", 16),
        ("STREAM_URL_STAT_LINK", 1),
        ("STREAM_URL_STAT_QUIET", 2),
        ("STREAM_MKDIR_RECURSIVE", 1),
        ("STREAM_IS_URL", 1),
        ("STREAM_OPTION_BLOCKING", 1),
        ("STREAM_OPTION_READ_TIMEOUT", 4),
        ("STREAM_OPTION_READ_BUFFER", 2),
        ("STREAM_OPTION_WRITE_BUFFER", 3),
        ("STREAM_BUFFER_NONE", 0),
        ("STREAM_BUFFER_LINE", 1),
        ("STREAM_BUFFER_FULL", 2),
        ("STREAM_CAST_AS_STREAM", 0),
        ("STREAM_CAST_FOR_SELECT", 3),
        ("STREAM_META_TOUCH", 1),
        ("STREAM_META_OWNER", 3),
        ("STREAM_META_OWNER_NAME", 2),
        ("STREAM_META_GROUP", 5),
        ("STREAM_META_GROUP_NAME", 4),
        ("STREAM_META_ACCESS", 6),
    ];
    for (n, v) in ints {
        def(vm, n, Zval::Long(*v));
    }
    let floats: &[(&str, f64)] = &[
        ("PHP_FLOAT_EPSILON", f64::EPSILON),
        ("PHP_FLOAT_MAX", f64::MAX),
        ("PHP_FLOAT_MIN", f64::MIN_POSITIVE),
        ("M_PI", std::f64::consts::PI),
        ("M_E", std::f64::consts::E),
        ("M_LOG2E", std::f64::consts::LOG2_E),
        ("M_LOG10E", std::f64::consts::LOG10_E),
        ("M_LN2", std::f64::consts::LN_2),
        ("M_LN10", std::f64::consts::LN_10),
        ("M_PI_2", std::f64::consts::FRAC_PI_2),
        ("M_PI_4", std::f64::consts::FRAC_PI_4),
        ("M_1_PI", std::f64::consts::FRAC_1_PI),
        ("M_2_PI", std::f64::consts::FRAC_2_PI),
        ("M_SQRTPI", 1.772_453_850_905_516),
        ("M_2_SQRTPI", std::f64::consts::FRAC_2_SQRT_PI),
        ("M_SQRT2", std::f64::consts::SQRT_2),
        ("M_SQRT3", 1.732_050_807_568_877_2),
        ("M_SQRT1_2", std::f64::consts::FRAC_1_SQRT_2),
        ("M_LNPI", 1.144_729_885_849_400_2),
        ("M_EULER", f64::from_bits(0x3fe2_788c_fc6f_b619)),
        ("INF", f64::INFINITY),
        ("NAN", f64::NAN),
    ];
    for (n, v) in floats {
        def(vm, n, Zval::Double(*v));
    }
    let strs: &[(&str, &str)] = &[
        ("PHP_VERSION", PHP_VERSION),
        ("PHP_EXTRA_VERSION", "-dev"),
        ("PHP_OS", OS_NAME),
        ("PHP_OS_FAMILY", OS_FAMILY),
        ("PHP_EOL", "\n"),
        ("DIRECTORY_SEPARATOR", "/"),
        ("PATH_SEPARATOR", ":"),
        ("PHP_SHLIB_SUFFIX", "so"),
        ("PHP_SAPI", vm.sapi_name),
        ("PHP_BINARY", php_binary()),
        ("DEFAULT_INCLUDE_PATH", ".:"),
    ];
    for (n, v) in strs {
        def(vm, n, Zval::from(*v));
    }
    for (n, v) in super::build_identity::STRINGS {
        def(vm, n, Zval::from(*v));
    }
    def(
        vm,
        "PCRE_JIT_SUPPORT",
        Zval::Bool(!cfg!(target_os = "wasi")),
    );
    def(vm, "ICONV_MIME_DECODE_STRICT", Zval::Long(1));
    def(vm, "ICONV_MIME_DECODE_CONTINUE_ON_ERROR", Zval::Long(2));
    // php_cli.c:935 / php_cli_server.c:php_cli_server_startup: whether
    // cli_set_process_title() can work at all on this build
    def(
        vm,
        "PHP_CLI_PROCESS_TITLE",
        Zval::Bool(crate::ps_title::is_ps_title_available()),
    );
    // ext/dba/dba.c registers these only when built with LMDB; the macOS
    // reference build has no LMDB backend.
    #[cfg(not(target_os = "macos"))]
    {
        def(vm, "DBA_LMDB_USE_SUB_DIR", Zval::Long(0));
        def(vm, "DBA_LMDB_NO_SUB_DIR", Zval::Long(16384));
    }
    register_reference_constants(vm);
}

/// Register global constants from the generated reference table. Values such
/// as paths, versions and the running binary were registered above.
fn register_reference_constants(vm: &mut Vm) {
    use super::stub_consts::{ConstVal, GLOBAL_CONSTANTS};
    for (name, v) in GLOBAL_CONSTANTS {
        // the cli-server SAPI registers its own PHP_SAPI
        if *name == "PHP_SAPI" && vm.sapi_name == "cli-server" {
            continue;
        }
        #[cfg(feature = "ext-libxml")]
        if name.starts_with("LIBXML_")
            && let Some(value) = super::xml::version_constant(name)
        {
            def(vm, name, value);
            continue;
        }
        let z = match *v {
            ConstVal::Int(i) => Zval::Long(i),
            ConstVal::Float(f) => Zval::Double(f),
            // PHP queries the linked library for the string. The two numeric
            // components are header constants from the reference build.
            // Substitute in place to preserve reflection order.
            ConstVal::Str(_) if *name == "PCRE_VERSION" => Zval::from(super::pcre::pcre_version()),
            #[cfg(all(target_os = "linux", target_env = "gnu"))]
            ConstVal::Str(_) if *name == "ICONV_VERSION" => {
                // PHP's get_iconv_version reports the active glibc. Its
                // LC_CTYPE tables also supply our transliteration rules.
                // SAFETY: glibc returns a static NUL-terminated version string.
                let version = unsafe { std::ffi::CStr::from_ptr(libc::gnu_get_libc_version()) };
                Zval::from(version.to_bytes())
            }
            ConstVal::Str(s) => Zval::from(s),
            ConstVal::Bool(b) => Zval::Bool(b),
            ConstVal::Null => Zval::Null,
        };
        def(vm, name, z);
    }
}

/// Constants computed on demand.
pub fn lazy_constant(vm: &mut Vm, name: &[u8]) -> Option<Zval> {
    if name.eq_ignore_ascii_case(b"__COMPILER_HALT_OFFSET__") {
        let (file, _) = vm.current_location();
        return vm.halt_offsets.get(&file).map(|o| Zval::Long(*o as i64));
    }
    // `get_special_const`: true/false/null resolve case-insensitively
    // even though only `TRUE`/`FALSE`/`NULL` are registered
    match name.len() {
        4 if name.eq_ignore_ascii_case(b"true") => Some(Zval::Bool(true)),
        4 if name.eq_ignore_ascii_case(b"null") => Some(Zval::Null),
        5 if name.eq_ignore_ascii_case(b"false") => Some(Zval::Bool(false)),
        _ => None,
    }
}

fn define(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let name = match arg(a, 0) {
        Zval::Str(s) => s,
        v => vm.to_zstr(&v).unwrap_or_default(),
    };
    let v = arg(a, 1);
    if has_arg(a, 2) && crate::vm::ops::truthy(&arg(a, 2)) {
        vm.warn("define(): Argument #3 ($case_insensitive) is ignored since declaration of case-insensitive constants is no longer supported");
    }
    if let Some(p) = crate::vm::calls::find_double_colon(&name) {
        let _ = p;
        vm.value_error("define(): Argument #1 ($constant_name) cannot be a class constant");
        return Zval::Null;
    }
    if let Zval::Obj(_) = v {
        // objects are allowed since 8.1
    }
    if vm.lookup_constant(&name, true).is_some()
        || name.eq_ignore_ascii_case(b"__COMPILER_HALT_OFFSET__")
    {
        let mut m = b"Constant ".to_vec();
        m.extend_from_slice(&name);
        m.extend_from_slice(b" already defined, this will be an error in PHP 9");
        let (f, l) = vm.current_location();
        vm.error_at_bytes(crate::vm::E::WARNING, &m, f, l);
        return Zval::Bool(false);
    }
    // `copy_constant_array`: a runtime array is copied with every reference
    // removed, and a cycle is a ValueError
    let v = if let Zval::Arr(a) = &v {
        let a = a.clone();
        match copy_constant_array(vm, &a, &mut Vec::new()) {
            Some(c) => c,
            None => return Zval::Null,
        }
    } else {
        v
    };
    vm.define_constant(name, v, false);
    Zval::Bool(true)
}

/// `validate_constant_array_argument` + `copy_constant_array`.
fn copy_constant_array(
    vm: &mut Vm,
    src: &ArrayHandle,
    stack: &mut Vec<*const ZArray>,
) -> Option<Zval> {
    let p = ArrayHandle::as_ptr(src);
    if stack.iter().any(|q| std::ptr::eq(*q, p)) {
        vm.arg_value_error(2, "cannot be a recursive array");
        return None;
    }
    stack.push(p);
    let mut out = ZArray::new();
    for (k, val) in src.iter() {
        let val = val.deref();
        let copied = match &val {
            Zval::Arr(a) => copy_constant_array(vm, a, stack)?,
            other => other.clone(),
        };
        out.set(k.clone(), copied);
    }
    stack.pop();
    Some(Zval::Arr(ArrayHandle::new(out)))
}

/// `self` / `parent` / `static` in `defined()` and `constant()`
/// (`get_class_constant_ex`). `None` is "not a class" (error already
/// thrown when `silent` is false).
fn fetch_const_class(vm: &mut Vm, name: &[u8], silent: bool) -> Option<Rc<ClassEntry>> {
    let lc = name.to_ascii_lowercase();
    let fi = vm.caller_frame_idx();
    let missing = |vm: &mut Vm, msg: &[u8]| {
        if !silent {
            vm.throw_error_bytes("Error", msg);
        }
        None
    };
    match lc.as_slice() {
        b"self" => vm
            .scope_of(fi)
            .or_else(|| missing(vm, b"Cannot access \"self\" when no class scope is active")),
        b"parent" => match vm.scope_of(fi) {
            None => missing(
                vm,
                b"Cannot access \"parent\" when no class scope is active",
            ),
            Some(s) => s.parent.clone().or_else(|| {
                missing(
                    vm,
                    b"Cannot access \"parent\" when current class scope has no parent",
                )
            }),
        },
        b"static" => called_scope(vm).or_else(|| {
            missing(
                vm,
                b"Cannot access \"static\" when no class scope is active",
            )
        }),
        _ => {
            if silent {
                vm.find_class(name)
            } else {
                vm.lookup_class_or_error(name)
            }
        }
    }
}

/// `get_called_scope`: the late-bound class, skipping unscoped builtins.
fn called_scope(vm: &Vm) -> Option<Rc<ClassEntry>> {
    for f in vm.frames.iter().rev() {
        if let Some(o) = &f.this {
            return Some(o.ce().clone());
        }
        if let Some(c) = &f.called_scope {
            return Some(c.clone());
        }
        if f.is_user() || f.scope.is_some() {
            return None;
        }
    }
    None
}

fn defined(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let name = vm.zval_to_bytes_silent(&arg(a, 0));
    if let Some(p) = crate::vm::calls::find_double_colon(&name) {
        let Some(ce) = fetch_const_class(vm, &name[..p], true) else {
            return Zval::Bool(false);
        };
        let Some(c) = ce.consts.get(&name[p + 2..]).cloned() else {
            return Zval::Bool(false);
        };
        // `get_constant_ex` with FETCH_CLASS_SILENT: inaccessible
        // constants are reported as undefined, not an error
        // a trait constant is never fetched directly, even silently
        // (`defined('T::C')` is false)
        if ce.flags & crate::class::cflags::TRAIT != 0 {
            return Zval::Bool(false);
        }
        if c.flags & (crate::func::acc::PRIVATE | crate::func::acc::PROTECTED) != 0 {
            let fi = vm.caller_frame_idx();
            let scope = vm.scope_of(fi);
            let ok = if scope.as_ref().map(|s| s.id) == Some(c.ce) {
                true
            } else if c.flags & crate::func::acc::PRIVATE != 0 {
                false
            } else {
                crate::vm::objects::check_protected(
                    &crate::class::class_by_id(c.ce),
                    scope.as_ref(),
                )
            };
            if !ok {
                return Zval::Bool(false);
            }
        }
        // `defined()` still evaluates an AST constant (`get_constant_ex`),
        // so a cycle throws. The silent flag only suppresses the deprecation.
        if c.value.borrow().is_undef() && c.expr.is_some() {
            let fi = vm.caller_frame_idx();
            let scope = vm.scope_of(fi);
            let _ = vm.class_constant_named(
                &ce,
                &name[p + 2..],
                scope.as_ref(),
                true,
                &name[..p],
                true,
            );
            if vm.exception.is_some() {
                return Zval::Bool(false);
            }
        }
        return Zval::Bool(true);
    }
    Zval::Bool(vm.lookup_constant(&name, true).is_some())
}

fn constant(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let name = vm.zval_to_bytes_silent(&arg(a, 0));
    if let Some(p) = crate::vm::calls::find_double_colon(&name) {
        let Some(ce) = fetch_const_class(vm, &name[..p], false) else {
            return Zval::Null;
        };
        let fi = vm.caller_frame_idx();
        let scope = vm.scope_of(fi);
        // `constant()` is `get_class_constant_ex`: the fetched constant is
        // marked, and the error spells the class as it was written.
        return vm
            .class_constant_named(&ce, &name[p + 2..], scope.as_ref(), false, &name[..p], true)
            .unwrap_or(Zval::Null);
    }
    match vm.lookup_constant(&name, false) {
        Some(v) => v,
        None => {
            let mut m = b"Undefined constant \"".to_vec();
            m.extend_from_slice(&name);
            m.push(b'"');
            vm.throw_error_bytes("Error", &m);
            Zval::Null
        }
    }
}

fn get_defined_constants(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let categorize = has_arg(a, 0) && crate::vm::ops::truthy(&arg(a, 0));
    let mut all = crate::array::ZArray::new();
    let mut user = crate::array::ZArray::new();
    // constant.module_number: an internal constant belongs to the module
    // recorded in its registration metadata. Enumerate categories in
    // registration order, starting with Core.
    let mut modules: Vec<(&'static str, crate::array::ZArray)> =
        vec![("Core", crate::array::ZArray::new())];
    for k in vm
        .builtin_constants
        .order
        .iter()
        .chain(vm.constant_order.iter())
    {
        if let Some(c) = vm.get_constant_entry(k) {
            // the hashtable key lowercases a namespaced name; the arrays
            // report `constant.name`, which keeps its spelling
            all.set(crate::array::Key::Str(c.name.clone()), c.value.clone());
            if !c.internal {
                user.set(crate::array::Key::Str(c.name.clone()), c.value.clone());
                continue;
            }
            // ext/session registers SID when enabled.
            let module = if k.as_bytes() == b"SID"
                && vm
                    .extension_registry()
                    .registered_constant_owner(k.as_bytes())
                    .is_none()
            {
                "session"
            } else {
                vm.extension_registry()
                    .constant_owner(k.as_bytes())
                    .unwrap_or("Core")
            };
            match modules.iter_mut().find(|(m, _)| *m == module) {
                Some((_, arr)) => {
                    arr.set(crate::array::Key::Str(c.name.clone()), c.value.clone());
                }
                None => {
                    let mut arr = crate::array::ZArray::new();
                    arr.set(crate::array::Key::Str(c.name.clone()), c.value.clone());
                    modules.push((module, arr));
                }
            }
        }
    }
    if categorize {
        let mut out = crate::array::ZArray::new();
        // a module with no constants is left out (hash_copy over the
        // module registry skips an empty table)
        for (m, arr) in modules {
            if m != "Core" && arr.is_empty() {
                continue;
            }
            out.set(crate::array::Key::from(m), Zval::arr(arr));
        }
        if !user.is_empty() {
            out.set(crate::array::Key::from("user"), Zval::arr(user));
        }
        return Zval::arr(out);
    }
    Zval::arr(all)
}

pub static FUNCS: &[crate::builtins::signatures::Function] = &[
    php_function!("Core", define(
        php_param!(constant_name: string),
        php_param!(value: mixed),
        php_param!(case_insensitive: bool = php_default!(false))
    ) -> bool),
    php_function!("Core", defined(php_param!(constant_name: string)) -> bool),
    php_function!("standard", constant(php_param!(name: string)) -> mixed),
    php_function!("Core", get_defined_constants(php_param!(categorize: bool = php_default!(false))) -> array),
];
