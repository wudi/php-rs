//! Rust registrations, declarations and implementations of internal PHP APIs.

#[macro_use]
pub mod signatures;

#[macro_use]
mod ext_kit;
include!("optional.rs");

// Opt-in extensions in module enumeration order. See `optional.rs`.
optional_extensions! {
    ($)
    feature = "ext-parallel" => pub(crate) parallel [all() => DEFINITION];
    feature = "ext-pcov" => pub(crate) pcov [all() => DEFINITION];
    feature = "ext-xdebug" => pub(crate) xdebug [all() => DEFINITION];
    feature = "ext-yaml" => yaml [all() => DEFINITION];
    all(unix, feature = "ext-ev") => pub(crate) ev [all() => DEFINITION];
    feature = "ext-memcached" => pub(crate) memcached [all() => DEFINITION];
    all(not(target_os = "wasi"), feature = "ext-redis") => redis [
        feature = "ext-redis-igbinary" => IGBINARY,
        feature = "ext-redis-msgpack" => MSGPACK,
        all() => DEFINITION,
    ];
    all(not(target_os = "wasi"), feature = "ext-imap") => imap [all() => DEFINITION];
    all(not(target_os = "wasi"), any(feature = "ext-sqlsrv", feature = "ext-pdo-sqlsrv")) => pub sqlsrv [
        feature = "ext-sqlsrv" => SQLSRV_DEFINITION,
        feature = "ext-pdo-sqlsrv" => PDO_SQLSRV_DEFINITION,
    ];
    all(not(target_os = "wasi"), feature = "ext-mongodb") => pub(crate) mongodb [all() => DEFINITION];
    feature = "ext-apcu" => apcu [all() => DEFINITION];
    all(not(target_os = "wasi"), any(
        feature = "ext-zstd",
        feature = "ext-lz4",
        feature = "ext-lzf",
        feature = "ext-brotli",
    )) => pub(crate) compression [
        feature = "ext-zstd" => ZSTD,
        feature = "ext-lz4" => LZ4,
        feature = "ext-lzf" => LZF,
        feature = "ext-brotli" => BROTLI,
    ];
    feature = "ext-uuid" => uuid [all() => DEFINITION];
    feature = "ext-ds" => ds [all() => DEFINITION];
    all(not(target_os = "wasi"), feature = "ext-imagick") => imagick [all() => DEFINITION];
    all(not(target_os = "wasi"), feature = "ext-enchant") => enchant [all() => DEFINITION];
}

pub mod array;
pub mod bcmath;
mod browscap;
#[cfg(feature = "ext-bz2")]
pub mod bz2;
pub mod calendar;
mod class_declarations;
pub mod class_registry;
pub mod classes;
pub mod classobj;
pub mod constants;
pub mod context;
pub mod conv;
pub mod crypt;
pub mod csv;
#[cfg(feature = "ext-curl")]
pub mod curl;
pub mod datetime;
#[cfg(not(target_os = "wasi"))]
pub mod dba;
#[cfg(feature = "ext-libxml")]
pub mod dom;
pub mod enums;
pub mod errfuncs;
pub mod exceptions;
#[cfg(not(target_os = "wasi"))]
pub mod exec;
pub mod exif;
mod extension_metadata;
pub mod extensions;
#[cfg(not(target_os = "wasi"))]
pub mod ffi;
pub mod ini_config;
#[cfg(target_os = "wasi")]
mod ffi {
    pub const BIGGEST_ALIGNMENT: usize = align_of::<libc::max_align_t>();
}
#[cfg(not(target_os = "wasi"))]
pub mod fiber;
#[cfg(not(target_os = "wasi"))]
pub mod fileinfo;
pub mod filter;
pub mod filters;
pub mod fs;
#[cfg(not(target_os = "wasi"))]
pub mod ftp;
#[cfg(not(target_os = "wasi"))]
pub mod ftp_wrapper;
pub mod funcs;
#[cfg(feature = "ext-gd")]
pub mod gd;
#[cfg(feature = "ext-gettext")]
pub mod gettext;
pub mod gmp;
pub mod hash;
mod hash_serial;
pub mod hashext;
pub mod highlight;
pub mod html;
pub mod http;
pub mod iconv;
pub mod ini;
#[cfg(feature = "ext-intl")]
pub mod intl;
pub mod iptc;
pub mod json;
pub mod lazy;
#[cfg(feature = "ext-ldap")]
pub mod ldap;
pub(crate) mod lexbor_alloc;
#[cfg(any(feature = "ext-pgsql", feature = "ext-pdo-pgsql"))]
pub mod libpq;
pub mod locale;
#[cfg(not(target_os = "wasi"))]
pub mod mail;
pub mod math;
pub mod mb_tables;
#[cfg(feature = "ext-mbstring")]
pub mod mbregex;
pub mod mbstring;
#[cfg(any(feature = "ext-mysqli", feature = "ext-pdo-mysql"))]
pub mod mysqli;
mod native_callback_context;
#[cfg(not(target_os = "wasi"))]
pub mod netfuncs;
#[cfg(feature = "ext-odbc")]
pub mod odbc;
pub mod opcache;
#[cfg(feature = "ext-openssl")]
pub mod openssl;
#[cfg(feature = "native-openssl")]
pub mod openssl_reneg;
pub mod output;
pub mod pack;
pub mod parent_hook;
pub mod parse_error;
pub mod password;
#[cfg(not(target_os = "wasi"))]
pub mod pcntl;
#[cfg(target_os = "wasi")]
#[path = "wasi_signals.rs"]
pub(crate) mod pcntl;
pub mod pcre;
pub mod pdo;
#[cfg(feature = "ext-pdo-dblib")]
pub mod pdo_dblib;
#[cfg(any(feature = "ext-mysqli", feature = "ext-pdo-mysql"))]
pub mod pdo_mysql;
#[cfg(feature = "ext-pdo-odbc")]
pub mod pdo_odbc;
#[cfg(feature = "ext-pdo-pgsql")]
pub mod pdo_pgsql;
#[cfg(any(feature = "ext-sqlite3", feature = "ext-pdo-sqlite"))]
pub mod pdo_sqlite;
#[cfg(feature = "ext-pgsql")]
pub mod pgsql;
pub mod phar;
pub mod phonetic;
pub mod phpinfo;
#[cfg(not(target_os = "wasi"))]
pub mod posix;
pub mod random;
#[cfg(feature = "ext-readline")]
pub mod readline;
pub mod reflection;
mod registration_metadata;
pub mod scanf;
pub mod serialize;
pub mod session;
#[cfg(not(target_os = "wasi"))]
pub mod shmop;
pub mod signature;
#[cfg(feature = "ext-libxml")]
pub mod simplexml;
#[cfg(feature = "ext-snmp")]
pub mod snmp;
#[cfg(feature = "ext-soap")]
pub mod soap;
#[cfg(not(target_os = "wasi"))]
pub mod sockets;
#[cfg(not(target_os = "wasi"))]
pub mod sockext;
#[cfg(feature = "ext-sodium")]
pub mod sodium;
pub mod spl_array;
pub mod spl_directory;
pub mod spl_dllist;
pub mod spl_fixed;
pub mod spl_heap;
pub mod spl_iterators;
pub mod spl_multiple;
pub mod spl_storage;
#[cfg(any(feature = "ext-sqlite3", feature = "ext-pdo-sqlite"))]
pub mod sqlite3;
pub mod streams;
pub mod string;
#[cfg(not(target_os = "wasi"))]
pub mod sysvmsg;
#[cfg(not(target_os = "wasi"))]
pub mod sysvsem;
#[cfg(not(target_os = "wasi"))]
pub mod sysvshm;
#[cfg(any(feature = "ext-odbc", feature = "ext-pdo-odbc"))]
pub mod unixodbc;
pub(crate) mod weakmap_storage;
// The table holds the reference build's C header values, which differ by OS
// (AF_INET6, SO_*, errno, ...); see scripts/gen_stub_constants.php.
#[cfg(not(target_os = "linux"))]
pub mod stub_consts;
#[cfg(target_os = "linux")]
#[path = "stub_consts_linux.rs"]
pub mod stub_consts;
pub mod build_identity {
    include!(concat!(env!("OUT_DIR"), "/build_identity.rs"));
}
#[cfg(any(feature = "ext-pcov", feature = "ext-xdebug"))]
pub(crate) mod coverage;
pub mod declarations;
#[cfg(feature = "ext-tidy")]
pub mod tidy;
pub mod timelib_ffi;
pub mod tokenizer;
pub mod tokenizer_ids;
pub mod uri;
pub mod uri_ffi;
pub mod url_scanner;
pub mod userstream;
pub mod uuencode;
pub mod var;
#[cfg(feature = "ext-libxml")]
pub mod xml;
mod xml_decode;
#[cfg(feature = "ext-libxml")]
mod xml_name_ranges;
#[cfg(feature = "ext-libxml")]
mod xml_names;
#[cfg(feature = "ext-libxml")]
pub mod xmlreader;
#[cfg(feature = "ext-libxml")]
pub mod xmlrw;
#[cfg(feature = "ext-libxml")]
pub mod xmlwriter;
#[cfg(feature = "ext-xsl")]
pub mod xsl;
#[cfg(feature = "ext-zip")]
pub mod zip;
#[cfg(feature = "ext-zlib")]
pub mod zlib;
#[cfg(feature = "ext-zlib")]
pub mod zlib_ob;

use crate::args::Arguments as CallArgs;
use std::rc::Rc;

use crate::array::ZArray;
use crate::class::ClassEntry;
use crate::func::BuiltinFn;
use crate::object::{Extra, ZObj};
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

/// Native behavior attached to a builtin class.
pub struct BuiltinClass {
    /// lowercase class name
    pub name: &'static str,
    /// native method implementations (lowercase method names)
    pub methods: &'static [(&'static str, BuiltinFn)],
    /// allocate per-object native state
    pub create: Option<fn(&mut Vm, &Rc<ClassEntry>) -> Extra>,
    pub no_new: bool,
    pub no_clone: bool,
    /// classes implementing this interface get its hooks
    pub inherit_to_implementors: bool,
    pub on_inherit: Option<fn(&mut Vm, &Rc<ClassEntry>)>,
    /// `get_constructor` that refuses: the Error message `new X` throws
    pub ctor_error: Option<&'static str>,
}

impl BuiltinClass {
    pub const fn new(
        name: &'static str,
        methods: &'static [(&'static str, BuiltinFn)],
    ) -> BuiltinClass {
        BuiltinClass {
            name,
            methods,
            create: None,
            no_new: false,
            no_clone: false,
            inherit_to_implementors: false,
            on_inherit: None,
            ctor_error: None,
        }
    }
}

/// Per-extension mutable state.
pub struct ExtState {
    #[cfg(feature = "ext-gettext")]
    pub(crate) gettext: Box<gettext::State>,
    #[cfg(feature = "ext-readline")]
    pub(crate) readline: Box<readline::State>,
    #[cfg(feature = "ext-pcov")]
    pub(crate) pcov: Option<Box<pcov::State>>,
    #[cfg(feature = "ext-xdebug")]
    pub(crate) xdebug: Option<Box<xdebug::State>>,
    #[cfg(not(target_os = "wasi"))]
    pub(crate) ffi: Option<Box<ffi::State>>,
    pub opcache: opcache::OpcacheVmState,
    #[cfg(feature = "ext-soap")]
    pub soap_error_handler: bool,
    #[cfg(feature = "ext-soap")]
    pub soap_version: i64,
    #[cfg(feature = "ext-soap")]
    pub(crate) soap_encoding: Option<std::rc::Rc<dom::encoding::Encoding>>,
    /// arrays being encoded (php_encoding.c GC_TRY_PROTECT_RECURSION)
    #[cfg(feature = "ext-soap")]
    pub(crate) soap_array_protect: Vec<usize>,
    /// Set after SoapClient::__call / __soapCall. gh22585: the next
    /// `new SoapClient` soft tip reports page-align(CHUNK+overhead) rather
    /// than the NEW opcode's bare CHUNK.
    #[cfg(feature = "ext-soap")]
    pub(crate) soap_client_called: bool,
    /// True while SoapClient::__construct runs (nested builtins may tip OOM).
    #[cfg(feature = "ext-soap")]
    pub(crate) soap_in_client_construct: bool,
    pub json_last_error: i64,
    /// arrays/objects being encoded (GC_PROTECT_RECURSION)
    pub json_protect: Vec<usize>,
    /// JsonSerializable objects inside jsonSerialize() (GUARD JSON)
    pub json_guard: Vec<usize>,
    pub preg_last_error: i64,
    /// Original GET, POST and Cookie inputs, independent of user superglobals.
    pub(crate) filter_form_inputs: [Option<crate::array::ArrayHandle>; 3],
    /// mbstring's current internal encoding (MBSTRG(current_internal_encoding))
    pub mb_internal: Option<&'static mb_tables::Info>,
    /// mbstring's current language name (MBSTRG(language))
    pub mb_language: Option<&'static str>,
    /// MBSTRG(mb_regex_globals)
    #[cfg(feature = "ext-mbstring")]
    pub mb_regex: mbregex::RegexState,
    /// last encoding name passed to a function taking $encoding
    /// (MBSTRG(last_used_encoding_name))
    pub mb_last_encoding: Option<Vec<u8>>,
    /// mb_detect_order() list (MBSTRG(current_detect_order_list))
    pub mb_detect_order: Option<Vec<&'static mb_tables::Info>>,
    /// mb_substitute_character()
    pub mb_substitute: i64,
    /// MBSTRG(current_filter_illegal_substchar), used with long/entity modes
    pub mb_subst_char: u32,
    /// MBSTRG(illegalchars)
    pub mb_illegal_chars: i64,
    pub strtok: Option<(Vec<u8>, usize)>,
    pub clone_stack: Vec<*const crate::object::ZObject>,
    pub var_dump_depth: usize,
    /// objects being var_dump()ed (Z_PROTECT_RECURSION), shared by nested calls
    pub dump_objects: Vec<*const crate::object::ZObject>,
    pub serialize_nesting: usize,
    /// `BG(serialize_lock)`: nested (un)serialize calls get a fresh context
    pub serialize_lock: u32,
    pub ser_level: u32,
    pub ser_data: Option<Rc<std::cell::RefCell<serialize::SerState>>>,
    pub unser_level: u32,
    pub unser_data: Option<Rc<std::cell::RefCell<serialize::UnserState>>>,
    pub mt_seeded: bool,
    /// `RANDOM_G(combined_lcg)`: the two `int32_t` words behind `lcg_value()`
    pub combined_lcg: [i32; 2],
    pub combined_lcg_seeded: bool,
    /// running fibers, outermost first (`EG(active_fiber)` chain)
    pub fiber_chain: Vec<ZObj>,
    /// `EG(fiber_stack_size)`: None until a value is set; PHP's default only
    /// applies then, an explicit 0 is a (too small) size
    pub fiber_stack_size: Option<usize>,
    /// `fiber_switch_blocking`: >0 while a tick or signal handler runs,
    /// where switching fibers is refused
    pub fiber_switch_blocking: u32,
    /// the error_reporting INI value (unaffected by `@`)
    pub ini_error_reporting: Option<i64>,
    /// `BG(umask)`: applied to files and directories this VM creates
    pub umask: u32,
    /// filestat.c stat cache (BG(CurrentStatFile) and BG(CurrentLStatFile)).
    pub stat_cache: fs::StatCache,
    /// `MBSTRG(current_http_output_encoding)`, None = `pass`
    pub mb_http_output: Option<ZStr>,
    /// `MBSTRG(http_output_set)`: mbstring.http_output was set explicitly
    pub mb_http_output_set: bool,
    /// `MBSTRG(http_input_list)`: mbstring.http_input's encoding names
    pub mb_http_input: Option<Vec<ZStr>>,
    /// `MBSTRG(http_input_identify)`: last encoding mb_parse_str() detected
    pub mb_http_input_identify: Option<&'static mb_tables::Info>,
    /// `MBSTRG(encoding_translation)`
    pub mb_encoding_translation: bool,
    /// `MBSTRG(outconv_enabled)`
    pub mb_outconv_enabled: bool,
    /// `guess_timezone()`: the zone set by date_default_timezone_set() or the
    /// `date.timezone` ini entry
    pub date_timezone: Vec<u8>,
    /// `DATEG(last_errors)`: the warnings/errors the last parse reported
    pub date_last_errors: Option<ZArray>,
    /// `EG(persistent_list)` entries for the socket transports: every open
    /// handle to a persistent id is the same resource
    pub net_persistent: Vec<(String, Zval)>,
    /// `SOCKETS_G(last_error)` (ext/sockets/sockets.c)
    pub sockets_last_error: i32,
    /// `POSIX_G(last_error)` (ext/posix/posix.c)
    pub posix_last_error: i32,
    /// `PCNTL_G(...)` (ext/pcntl/pcntl.c): the signal table plus the
    /// request-scoped flags. The pending-signal ring itself is process-global
    /// in `pcntl.rs` because the C handler must reach it.
    #[cfg(not(target_os = "wasi"))]
    pub pcntl: Option<Box<pcntl::PcntlState>>,
    /// the volatile wrapper hash (`FG(stream_wrappers)`), in registration order
    pub wrappers: Vec<ZStr>,
    /// the protocols stream_wrapper_register() added, with the class each one
    /// instantiates and its `is_url` flag (`PHP_STREAM_IS_URL`)
    pub user_wrappers: Vec<(ZStr, ZStr, bool)>,
    /// `PG(in_user_include)`: set while a local user wrapper's stream_open
    /// runs inside an include, so a nested URL open is blocked
    pub in_user_include: bool,
    /// `PG(have_called_openlog)`
    pub have_called_openlog: bool,
    /// `BG(syslog_device)`: openlog()'s ident. libc keeps the pointer, so the
    /// C string must outlive the call.
    pub syslog_device: Option<std::ffi::CString>,
    /// Darwin leaves the last resolver error intact for an invalid query.
    #[cfg(target_os = "macos")]
    pub dns_last_error: Option<i32>,
    /// `BG(last_http_headers)`: the array the last http wrapper call filled
    pub last_http_headers: Option<Zval>,
    /// `BG(user_filter_map)`: the filter names stream_filter_register() added,
    /// in registration order (`stream_get_filters()` lists them last)
    pub registered_filters: Vec<ZStr>,
    pub browscap: Option<Rc<browscap::Database>>,
    /// the same entries with the class each name instantiates
    pub filter_classes: Vec<(ZStr, ZStr)>,
    /// Encoding offered in the original SAPI server variables.
    #[cfg(feature = "ext-zlib")]
    pub request_coding: i64,
    /// ZLIBG(compression_coding): the encoding ob_gzhandler picked, 0 = none
    #[cfg(feature = "ext-zlib")]
    pub compression_coding: i64,
    #[cfg(feature = "ext-tidy")]
    pub tidy_clean_output: bool,
    /// ZLIBG(output_compression) / ZLIBG(output_compression_default)
    #[cfg(feature = "ext-zlib")]
    pub output_compression: i64,
    #[cfg(feature = "ext-zlib")]
    pub output_compression_default: i64,
    /// ZLIBG(output_compression_level)
    #[cfg(feature = "ext-zlib")]
    pub output_compression_level: i64,
    /// ZLIBG(output_handler)
    #[cfg(feature = "ext-zlib")]
    pub zlib_output_handler: ZStr,
    /// ZLIBG(handler_registered)
    #[cfg(feature = "ext-zlib")]
    pub zlib_handler_registered: bool,
    /// ZLIBG(ob_gzhandler): the shared deflate context of ob_gzhandler
    #[cfg(feature = "ext-zlib")]
    pub ob_gzhandler_ctx: Option<zlib_ob::ObCtx>,
    /// BG(url_adapt_output_ex) / BG(url_adapt_session_ex)
    pub output_scanner: url_scanner::Scanner,
    pub session_scanner: url_scanner::Scanner,
    /// PS(): ext/session's globals
    pub session: session::SessionState,
    /// `EG(modified_ini_directives)`: the directives a runtime ini_set changed,
    /// with the value it had before it
    pub ini_modified_runtime: Vec<(ZStr, ZStr)>,
    /// `GMPG(random_state)`: ext/gmp's own MT19937 stream
    pub gmp_rand: Option<gmp::RandState>,
    /// OPENSSL_G(errors): the 15-entry error ring `openssl_error_string()` pops
    /// from (php_openssl_store_errors, openssl.c:355)
    #[cfg(feature = "ext-openssl")]
    pub openssl_errors: std::collections::VecDeque<u64>,
    /// INTL_G(...): ext/intl's global error, default locale and error knobs
    #[cfg(feature = "ext-intl")]
    pub intl: Option<Box<intl::IntlState>>,
    /// `PGG(...)`: ext/pgsql's request state
    #[cfg(feature = "ext-pgsql")]
    pub pgsql: Option<Box<pgsql::State>>,
    /// `ODBCG(...)`: ext/odbc's request state
    #[cfg(feature = "ext-odbc")]
    pub odbc: Option<Box<odbc::State>>,
    /// `PHAR_G(...)`: the archive cache and the two INI originals
    pub phar: phar::PharState,
    /// `LIBXML(error_list)` and the loader/context settings
    #[cfg(feature = "ext-libxml")]
    pub libxml: dom::libxml::LibxmlState,
    /// ASSERTG(callback): what assert_options(ASSERT_CALLBACK) / the
    /// assert.callback ini entry set, None = unset
    pub assert_callback: Option<Zval>,
    /// ASSERTG(active/bail/warning/exception) booleans
    pub assert_flags: [bool; 4],
    /// assert_options() runs the INI handler at INI_STAGE_ASSERT_OPTIONS,
    /// which suppresses its deprecation
    pub assert_no_deprecate: u32,
    /// ext/ldap's `BEGIN_MODULE_GLOBALS(ldap)` (ldap.c:71)
    #[cfg(feature = "ext-ldap")]
    pub ldap: Option<Box<ldap::LdapState>>,
    #[cfg(feature = "ext-snmp")]
    pub snmp: Option<Box<snmp::SnmpState>>,
    #[cfg(all(not(target_os = "wasi"), feature = "ext-sqlsrv"))]
    pub(crate) sqlsrv: Option<Box<sqlsrv::SqlsrvRequestState>>,
}

impl Default for ExtState {
    fn default() -> Self {
        ExtState {
            #[cfg(feature = "ext-gettext")]
            gettext: Box::default(),
            #[cfg(feature = "ext-readline")]
            readline: Box::default(),
            #[cfg(feature = "ext-pcov")]
            pcov: None,
            #[cfg(feature = "ext-xdebug")]
            xdebug: None,
            #[cfg(not(target_os = "wasi"))]
            ffi: None,
            opcache: opcache::OpcacheVmState::default(),
            #[cfg(feature = "ext-soap")]
            soap_error_handler: false,
            #[cfg(feature = "ext-soap")]
            soap_version: 1,
            #[cfg(feature = "ext-soap")]
            soap_encoding: None,
            #[cfg(feature = "ext-soap")]
            soap_array_protect: Vec::new(),
            #[cfg(feature = "ext-soap")]
            soap_client_called: false,
            #[cfg(feature = "ext-soap")]
            soap_in_client_construct: false,
            json_last_error: 0,
            json_protect: Vec::new(),
            json_guard: Vec::new(),
            preg_last_error: 0,
            filter_form_inputs: Default::default(),
            mb_internal: None,
            mb_language: None,
            #[cfg(feature = "ext-mbstring")]
            mb_regex: Default::default(),
            mb_last_encoding: None,
            mb_detect_order: None,
            mb_substitute: 0,
            mb_subst_char: 0,
            mb_illegal_chars: 0,
            strtok: None,
            clone_stack: Vec::new(),
            var_dump_depth: 0,
            dump_objects: Vec::new(),
            serialize_nesting: 0,
            serialize_lock: 0,
            ser_level: 0,
            ser_data: None,
            unser_level: 0,
            unser_data: None,
            mt_seeded: false,
            combined_lcg: [0; 2],
            combined_lcg_seeded: false,
            fiber_chain: Vec::new(),
            fiber_stack_size: None,
            fiber_switch_blocking: 0,
            ini_error_reporting: None,
            // the process umask php inherits (umask(2) round-trip to read it)
            #[cfg(not(target_os = "wasi"))]
            umask: {
                let old = unsafe { libc::umask(0) };
                unsafe { libc::umask(old) };
                old as u32
            },
            #[cfg(target_os = "wasi")]
            umask: 0,
            stat_cache: Default::default(),
            mb_http_output: None,
            mb_http_output_set: false,
            mb_http_input: None,
            mb_http_input_identify: None,
            mb_encoding_translation: false,
            mb_outconv_enabled: false,
            date_timezone: b"UTC".to_vec(),
            date_last_errors: None,
            net_persistent: Vec::new(),
            sockets_last_error: 0,
            posix_last_error: 0,
            #[cfg(not(target_os = "wasi"))]
            pcntl: None,
            // Populated by `ExtensionRegistry::install` (from StartupTemplate on cache hit).
            wrappers: Vec::new(),
            user_wrappers: Vec::new(),
            in_user_include: false,
            have_called_openlog: false,
            syslog_device: None,
            #[cfg(target_os = "macos")]
            dns_last_error: None,
            last_http_headers: None,
            registered_filters: Vec::new(),
            browscap: None,
            filter_classes: Vec::new(),
            #[cfg(feature = "ext-zlib")]
            request_coding: 0,
            #[cfg(feature = "ext-zlib")]
            compression_coding: 0,
            #[cfg(feature = "ext-zlib")]
            output_compression: 0,
            #[cfg(feature = "ext-tidy")]
            tidy_clean_output: false,
            #[cfg(feature = "ext-zlib")]
            output_compression_default: 0,
            #[cfg(feature = "ext-zlib")]
            output_compression_level: -1,
            #[cfg(feature = "ext-zlib")]
            zlib_output_handler: ZStr::empty(),
            #[cfg(feature = "ext-zlib")]
            zlib_handler_registered: false,
            #[cfg(feature = "ext-zlib")]
            ob_gzhandler_ctx: None,
            output_scanner: url_scanner::Scanner::default(),
            session_scanner: url_scanner::Scanner::default(),
            session: session::SessionState::default(),
            ini_modified_runtime: Vec::new(),
            gmp_rand: None,
            #[cfg(feature = "ext-openssl")]
            openssl_errors: std::collections::VecDeque::new(),
            #[cfg(feature = "ext-intl")]
            intl: None,
            #[cfg(feature = "ext-pgsql")]
            pgsql: None,
            #[cfg(feature = "ext-odbc")]
            odbc: None,
            phar: Default::default(),
            #[cfg(feature = "ext-libxml")]
            libxml: Default::default(),
            assert_callback: None,
            // active, bail, warning, exception (assert.c's ini defaults)
            assert_flags: [true, false, true, true],
            assert_no_deprecate: 0,
            #[cfg(feature = "ext-ldap")]
            ldap: None,
            #[cfg(feature = "ext-snmp")]
            snmp: None,
            #[cfg(all(not(target_os = "wasi"), feature = "ext-sqlsrv"))]
            sqlsrv: None,
        }
    }
}

impl ExtState {
    #[cfg(not(target_os = "wasi"))]
    pub(crate) fn ffi_mut(&mut self) -> &mut ffi::State {
        self.ffi.get_or_insert_with(Default::default)
    }

    #[cfg(feature = "ext-ldap")]
    pub(crate) fn ldap_mut(&mut self) -> &mut ldap::LdapState {
        self.ldap.get_or_insert_with(Default::default)
    }

    #[cfg(feature = "ext-ldap")]
    pub(crate) fn ldap_num_links(&self) -> i64 {
        self.ldap.as_ref().map_or(0, |s| s.num_links)
    }

    #[cfg(feature = "ext-snmp")]
    pub(crate) fn snmp_mut(&mut self) -> &mut snmp::SnmpState {
        self.snmp.get_or_insert_with(Default::default)
    }

    #[cfg(all(not(target_os = "wasi"), feature = "ext-sqlsrv"))]
    pub(crate) fn sqlsrv_mut(&mut self) -> &mut sqlsrv::SqlsrvRequestState {
        self.sqlsrv.get_or_insert_with(Default::default)
    }

    #[cfg(not(target_os = "wasi"))]
    pub(crate) fn pcntl_mut(&mut self) -> &mut pcntl::PcntlState {
        self.pcntl.get_or_insert_with(Default::default)
    }

    #[cfg(feature = "ext-pgsql")]
    pub(crate) fn pgsql_mut(&mut self) -> &mut pgsql::State {
        self.pgsql.get_or_insert_with(Default::default)
    }

    #[cfg(feature = "ext-pgsql")]
    pub(crate) fn pgsql_counts(&self) -> (i64, i64) {
        self.pgsql
            .as_ref()
            .map_or((0, 0), |s| (s.num_persistent, s.num_links))
    }

    #[cfg(feature = "ext-odbc")]
    pub(crate) fn odbc_mut(&mut self) -> &mut odbc::State {
        self.odbc.get_or_insert_with(Default::default)
    }

    #[cfg(feature = "ext-intl")]
    pub(crate) fn intl_mut(&mut self) -> &mut intl::IntlState {
        self.intl.get_or_insert_with(Default::default)
    }
}

/// Install the selected extensions' native handlers and VM-local declarations.
pub fn register(vm: &mut Vm) -> Result<(), extensions::RegistryError> {
    vm.extension_registry().clone().install(vm)
}

/// Builtin arguments whose runtime ZPP type differs from the registered
/// signature. `strtr` is frameless (ext/standard/string.c:3457: the 2-arg form
/// takes an array, the 3-arg form a string); `hash_equals` parses raw zvals
/// ("zz") and does its own strict check (ext/hash/hash.c:1114).
#[inline(always)]
pub fn zpp_arg_override(
    func: &crate::func::Func,
    argno: usize,
    nargs: usize,
) -> Option<crate::types::TypeDecl> {
    // runs for every argument of every builtin call: reject non-matching names
    // in O(1) before scanning the 41 override arms.
    let name = func.name.as_bytes();
    if name.len() < 3 {
        return None;
    }
    let b0 = name[0].to_ascii_lowercase();
    let b1 = name[1].to_ascii_lowercase();
    let candidate = match (b0, b1) {
        (b'_', b'_') => name.len() == 11,              // __construct
        (b'a', b'd') => name.len() == 3,               // add
        (b'c', b'o') => matches!(name.len(), 5 | 7),   // count / compare
        (b'c', b'r') => name.len() == 14,              // createinstance
        (b'd', b'i') => matches!(name.len(), 3 | 6),   // div / divmod
        (b'f', b'e') => name.len() == 12,              // fetch_object
        (b'f', b'p') => name.len() == 7,               // fputcsv
        (b'f', b'r') => name.len() == 12,              // fromcallable
        (b'g', b'e') => matches!(name.len(), 16 | 17), // get_parent_class / get_class_methods
        (b'h', b'a') => name.len() == 11,              // hash_equals
        (b'i', b'n') => matches!(name.len(), 7 | 9 | 21 | 23), // ini_set/ini_alter/intlcal_*
        (b'm', b'o') => name.len() == 3,               // mod
        (b'm', b'u') => name.len() == 3,               // mul
        (b'm', b'y') => name.len() == 19,              // mysqli_fetch_object
        (b'n', b'u') => name.len() == 13,              // number_format
        (b'o', b'f') => matches!(name.len(), 9 | 11 | 12), // offsetget/set/unset/exists
        (b'p', b'o') => matches!(name.len(), 3 | 6),   // pow / powmod
        (b'r', b'e') => name.len() == 6,               // remove
        (b's', b'e') => name.len() == 11,              // settimezone
        (b's', b'i') => name.len() == 6,               // sizeof
        (b's', b'o') => name.len() >= 10,              // sodium_*
        (b's', b't') => name.len() == 5,               // strtr
        (b's', b'u') => name.len() == 3,               // sub
        (b'x', b'm') => name.len() >= 23,              // xml_set_*_handler
        _ => false,
    };
    if !candidate {
        return None;
    }
    zpp_arg_override_slow(func, argno, nargs)
}

#[cold]
#[inline(never)]
fn zpp_arg_override_slow(
    func: &crate::func::Func,
    argno: usize,
    nargs: usize,
) -> Option<crate::types::TypeDecl> {
    use crate::types::{TypeDecl, mask};
    let name = func.name.as_bytes();
    let eq = |s: &[u8]| name.eq_ignore_ascii_case(s);
    let m = match argno {
        // the 3-arg form only takes a string here, but the null deprecation
        // still names the declared `array|string`
        2 if eq(b"strtr") && nargs == 2 => mask::ARRAY,
        2 | 3 if eq(b"strtr") => mask::STRING,
        // only its own strict check may report the type
        1 | 2 if eq(b"hash_equals") => mask::MIXED,
        // count() also accepts internal objects with a count_elements handler.
        1 if func.scope.is_none() && (eq(b"count") || eq(b"sizeof")) => mask::MIXED,
        // TokenList checks each raw variadic argument before changing the set.
        _ if (eq(b"add") || eq(b"remove"))
            && func.scope.is_some_and(|s| {
                crate::class::class_by_id(s).lcname.as_bytes() == b"dom\\tokenlist"
            }) =>
        {
            mask::MIXED
        }
        // Z_PARAM_OBJ_OR_STR_OR_NULL takes any object and casts it to string
        // afterwards; the registered IntlTimeZone|DateTimeZone|string|null would
        // reject a plain object with a TypeError instead
        1 if (eq(b"createinstance") || eq(b"settimezone"))
            && func.scope.is_some_and(|s| {
                crate::class::class_by_id(s).lcname.as_bytes() == b"intlcalendar"
            }) =>
        {
            mask::OBJECT | mask::STRING | mask::NULL
        }
        1 if eq(b"intlcal_create_instance") => mask::OBJECT | mask::STRING | mask::NULL,
        2 if eq(b"intlcal_set_time_zone") => mask::OBJECT | mask::STRING | mask::NULL,
        // Z_PARAM_OBJ_OR_CLASS_NAME (API.h:2615) rejects int/float/bool
        // with its own message ("an object or a valid class name"); the registered
        // object|string would coerce an int and report "string given"
        1 if eq(b"get_class_methods") || eq(b"get_parent_class") => mask::MIXED,
        // Z_PARAM_NUMBER (math.c:1354): an int stays an int, and the message
        // names "int|float"
        1 if eq(b"number_format") => mask::LONG | mask::DOUBLE,
        // Z_PARAM_ZVAL then its own `> IS_STRING` check (basic_functions.c:1996)
        2 if eq(b"ini_set") || eq(b"ini_alter") => mask::MIXED,
        // The XML handler setters parse "OF!"/"OS"/"Oz" and report their own
        // TypeErrors.
        2 | 3
            if eq(b"xml_set_element_handler")
                || eq(b"xml_set_character_data_handler")
                || eq(b"xml_set_processing_instruction_handler")
                || eq(b"xml_set_default_handler")
                || eq(b"xml_set_unparsed_entity_decl_handler")
                || eq(b"xml_set_notation_decl_handler")
                || eq(b"xml_set_external_entity_ref_handler")
                || eq(b"xml_set_start_namespace_decl_handler")
                || eq(b"xml_set_end_namespace_decl_handler") =>
        {
            mask::MIXED
        }
        // Z_PARAM_STR_OR_NULL (file.c:1647): null is taken silently
        6 if eq(b"fputcsv") => mask::STRING | mask::NULL,
        // SplDoublyLinkedList's offset* params are typed by docblock only
        // in php-src, so the registration leaves them untyped
        // CachingIterator's are `string` in ZPP only (spl_iterators.c: "S"):
        // the registration leaves those parameters untyped
        1 if eq(b"offsetget") || eq(b"offsetexists") || eq(b"offsetunset") || eq(b"offsetset") => {
            let scope = func
                .scope
                .map(|id| crate::class::class_by_id(id).lcname.clone());
            match scope.as_deref() {
                Some(b"spldoublylinkedlist") => {
                    if eq(b"offsetset") {
                        mask::LONG | mask::NULL
                    } else {
                        mask::LONG
                    }
                }
                Some(b"cachingiterator") => mask::STRING,
                _ => return None,
            }
        }
        // both take a plain object ("o") and check Traversable/RecursiveIterator
        // themselves; RecursiveTreeIterator hands it to RecursiveCachingIterator
        1 if eq(b"__construct") => {
            let scope = func
                .scope
                .map(|id| crate::class::class_by_id(id).lcname.clone());
            match scope.as_deref() {
                Some(b"recursiveiteratoriterator") | Some(b"recursivetreeiterator") => mask::OBJECT,
                // spl_dual_it_construct's "O" with ce_inner = RecursiveIterator
                // (the registered parameter is Iterator)
                Some(b"recursivecachingiterator") => {
                    return Some(TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from(
                            "RecursiveIterator",
                        ))],
                    });
                }
                _ => return None,
            }
        }
        // BcMath\Number methods parse `BcMath\Number|string|int` themselves
        // (BCMATH_PARAM_NUMBER_OR_STR_OR_LONG); only the null deprecation
        // needs the vm, and it must name the declared type. powmod has two
        // such parameters (powmod's scale is arg #3).
        1 | 2
            if ((argno == 1
                && matches!(
                    name,
                    b"add"
                        | b"sub"
                        | b"mul"
                        | b"div"
                        | b"mod"
                        | b"divmod"
                        | b"pow"
                        | b"powmod"
                        | b"compare"
                ))
                || (argno == 2 && name == b"powmod"))
                && func.scope.is_some_and(|s| {
                    crate::class::class_by_id(s).lcname.as_bytes() == b"bcmath\\number"
                }) =>
        {
            return Some(TypeDecl::simple(mask::MIXED));
        }
        // sodium's by-reference string params are parsed as raw zvals ("z"):
        // a wrong type reports SodiumException, not the engine's TypeError
        1 if eq(b"sodium_memzero")
            || eq(b"sodium_increment")
            || eq(b"sodium_add")
            || eq(b"sodium_crypto_generichash_update")
            || eq(b"sodium_crypto_generichash_final")
            || eq(b"sodium_crypto_secretstream_xchacha20poly1305_push")
            || eq(b"sodium_crypto_secretstream_xchacha20poly1305_pull")
            || eq(b"sodium_crypto_secretstream_xchacha20poly1305_rekey") =>
        {
            mask::MIXED
        }
        // `mysqli_fetch_object` parses "O|Ch": `C` runs `try_convert_to_string`,
        // so an object reaches the handler and raises the conversion Error
        // instead of the registered `string` TypeError
        1 if eq(b"fetch_object") => mask::STRING | mask::OBJECT,
        2 if eq(b"mysqli_fetch_object") => mask::STRING | mask::OBJECT,
        // same handler: the class argument is parsed first, so an object there
        // must fail before "h" rejects the constructor-args argument
        2 if eq(b"fetch_object") => mask::ARRAY | mask::OBJECT,
        3 if eq(b"mysqli_fetch_object") => mask::ARRAY | mask::OBJECT,
        // `Closure::fromCallable` declares a `callable` parameter, but its body runs
        // `create_closure_from_callable` itself and reports "Failed to
        // create closure from callable: ..." (closures.c:410)
        1 if eq(b"fromcallable")
            && func
                .scope
                .is_some_and(|s| crate::class::class_by_id(s).lcname.as_bytes() == b"closure") =>
        {
            mask::MIXED
        }
        _ => return None,
    };
    Some(TypeDecl::simple(m))
}

#[cfg(all(not(target_os = "wasi"), feature = "ext-redis"))]
pub(crate) fn redis_zpp_arg_override(
    vm: &crate::vm::Vm,
    func: &crate::func::Func,
    argument: usize,
) -> Option<crate::types::TypeDecl> {
    use crate::types::{TypeDecl, mask};
    let name = func.name.as_bytes();
    let scope = crate::class::class_by_id(func.scope?);
    if vm.extension_registry().class_owner(scope.lcname.as_bytes()) != Some("redis") {
        return None;
    }
    let accepted = match argument {
        4 | 5 if name.eq_ignore_ascii_case(b"xreadgroup") => mask::LONG | mask::NULL,
        2 if name.eq_ignore_ascii_case(b"xtrim") => mask::STRING,
        2 if [b"blpop".as_slice(), b"brpop", b"bzpopmin", b"bzpopmax"]
            .iter()
            .any(|command| name.eq_ignore_ascii_case(command)) =>
        {
            mask::MIXED
        }
        3 if name.eq_ignore_ascii_case(b"brpoplpush") => mask::DOUBLE,
        2 if scope.lcname.as_bytes() == b"rediscluster" && name.eq_ignore_ascii_case(b"hset") => {
            mask::MIXED
        }
        n if scope.lcname.as_bytes() == b"rediscluster"
            && (n >= 2 && name.eq_ignore_ascii_case(b"zrem")
                || n == 3
                    && (name.eq_ignore_ascii_case(b"smove")
                        || name.eq_ignore_ascii_case(b"zincrby"))) =>
        {
            mask::MIXED
        }
        1 if scope.lcname.as_bytes() == b"rediscluster"
            && name.eq_ignore_ascii_case(b"punsubscribe") =>
        {
            mask::MIXED
        }
        4 if scope.lcname.as_bytes() == b"rediscluster"
            && name.eq_ignore_ascii_case(b"zrevrangebylex") =>
        {
            mask::MIXED
        }
        _ => return None,
    };
    Some(TypeDecl::simple(accepted))
}

#[cfg(all(not(target_os = "wasi"), feature = "ext-redis"))]
pub(crate) fn redis_zpp_arity(
    vm: &crate::vm::Vm,
    func: &crate::func::Func,
) -> Option<(usize, usize)> {
    let name = func.name.as_bytes();
    let arity = if name.eq_ignore_ascii_case(b"hset") {
        (2, usize::MAX)
    } else if name.eq_ignore_ascii_case(b"zrevrangebylex") {
        (3, 5)
    } else {
        return None;
    };
    let scope = crate::class::class_by_id(func.scope?);
    (scope.lcname.as_bytes() == b"rediscluster"
        && vm.extension_registry().class_owner(scope.lcname.as_bytes()) == Some("redis"))
    .then_some(arity)
}

/// PHP's `Z_PARAM_PATH` / `Z_PARAM_PATH_STR` parameters reject a string that
/// contains a NUL byte (ext/date's five).
#[inline(always)]
pub fn zpp_path_arg(func: &crate::func::Func, argno: usize) -> bool {
    if argno != 1 && argno != 2 {
        return false;
    }
    let name = func.name.as_bytes();
    let len = name.len();
    if len < 4 {
        return false;
    }
    let b0 = name[0].to_ascii_lowercase();
    let candidate = match (argno, len, b0) {
        (1, 13, b't') => true,                 // timezone_open
        (1, 8 | 9, b'd') => true,              // dba_open, dba_popen
        (1, 11, b'_') => func.scope.is_some(), // DateTimeZone::__construct
        (2, 16, b'c') => true,                 // createfromformat
        (2, 22, b'd') => true,                 // date_parse_from_format
        (1 | 2, 14, b'b') => true,             // bindtextdomain
        (1, 4, b'f') => func.scope.is_none(),  // ftok
        _ => false,
    };
    if !candidate {
        return false;
    }
    zpp_path_arg_slow(func, argno)
}

#[cold]
#[inline(never)]
fn zpp_path_arg_slow(func: &crate::func::Func, argno: usize) -> bool {
    let name = func.name.as_bytes();
    let scoped = |lc: &[u8]| {
        func.scope
            .is_some_and(|s| crate::class::class_by_id(s).lcname.as_bytes() == lc)
    };
    match argno {
        1 if name.eq_ignore_ascii_case(b"timezone_open") => true,
        1 if matches!(name, b"dba_open" | b"dba_popen") => true,
        1 if name.eq_ignore_ascii_case(b"__construct") => scoped(b"datetimezone"),
        // createFromFormat()/date_parse_from_format() take the datetime second
        2 if name.eq_ignore_ascii_case(b"createfromformat")
            || name.eq_ignore_ascii_case(b"date_parse_from_format") =>
        {
            true
        }
        // ext/gettext's bindtextdomain parses both arguments with
        // Z_PARAM_PATH_STR(_OR_NULL) (gettext.c:169, GH-17400)
        1 | 2 if name.eq_ignore_ascii_case(b"bindtextdomain") => true,
        // ftok's filename is Z_PARAM_PATH (ext/standard/ftok.c), so a NUL
        // fails before the project-id argument is type-checked.
        1 if func.scope.is_none() && name.eq_ignore_ascii_case(b"ftok") => true,
        _ => false,
    }
}

/// Native ZPP arity overrides for declarations with `UNKNOWN` defaults.
/// PHP's arginfo carries no default value for those parameters.
/// `mt_rand()`/`rand()` take no argument at all or otherwise exactly two
/// (random.c:523 parses `PARSE_PARAMETERS_START(2, 2)` after the argc==0
/// shortcut).
#[inline(always)]
pub fn zpp_arity(func: &crate::func::Func, nargs: usize) -> Option<(usize, usize)> {
    let name = func.name.as_bytes();
    if !matches!(name.len(), 4 | 7 | 11 | 27) {
        return None;
    }
    zpp_arity_slow(func, nargs)
}

#[cold]
#[inline(never)]
fn zpp_arity_slow(func: &crate::func::Func, nargs: usize) -> Option<(usize, usize)> {
    let name = func.name.as_bytes();
    if func.scope.is_none()
        && nargs > 0
        && (name.eq_ignore_ascii_case(b"mt_rand") || name.eq_ignore_ascii_case(b"rand"))
    {
        return Some((2, 2));
    }
    // IntlGregorianCalendar's two entry points parse `lll|lll` themselves and
    // report "Too many arguments" past 6 (gregoriancalendar_methods.cpp:100)
    if (func.scope.is_none() && name.eq_ignore_ascii_case(b"intlgregcal_create_instance"))
        || (name.eq_ignore_ascii_case(b"__construct")
            && func.scope.is_some_and(|s| {
                crate::class::class_by_id(s).lcname.as_bytes() == b"intlgregoriancalendar"
            }))
    {
        return Some((0, usize::MAX));
    }
    None
}

/// Deprecations php-src raises *before* its own ZPP (`error` calls placed
/// above `PARSE_PARAMETERS`), so the notice precedes any arity error.
#[inline]
pub fn pre_zpp_deprecation(vm: &mut crate::vm::Vm, func: &crate::func::Func, num_args: usize) {
    if num_args <= 2 {
        return;
    }
    let name = func.name.as_bytes();
    if !matches!(name.len(), 3 | 11) {
        return;
    }
    let in_class = |lc: &[u8]| {
        func.scope
            .is_some_and(|s| crate::class::class_by_id(s).lcname.as_bytes() == lc)
    };
    if name.eq_ignore_ascii_case(b"set") && in_class(b"intlcalendar") {
        vm.deprecated(
            "Calling IntlCalendar::set() with more than 2 arguments is deprecated, use either IntlCalendar::setDate() or IntlCalendar::setDateTime() instead",
        );
    } else if name.eq_ignore_ascii_case(b"__construct") && in_class(b"intlgregoriancalendar") {
        vm.deprecated(
            "Calling IntlGregorianCalendar::__construct() with more than 2 arguments is deprecated, use either IntlGregorianCalendar::createFromDate() or IntlGregorianCalendar::createFromDateTime() instead",
        );
    }
}

/// An `UNKNOWN` parameter default has no arginfo `default_value`.
/// `verify_missing_args` cannot fill a named-arg gap for it.
pub fn zpp_unknown_default(param: &crate::func::ParamInfo) -> bool {
    param.default_text.as_deref() == Some("UNKNOWN")
}

/// `reflection_method_invoke` checks the abstract flag before its own ZPP.
/// Preserve that order by deferring validation to the handler.
#[inline(always)]
pub fn zpp_skipped(func: &crate::func::Func) -> bool {
    let name = func.name.as_bytes();
    if name.len() < 6 {
        return false;
    }
    let candidate = matches!(
        (
            name.len(),
            name[0].to_ascii_lowercase(),
            name[1].to_ascii_lowercase()
        ),
        (11 | 8, b'_', b'_') | (6 | 10, b'i', b'n') | (11, b'i', b'm') | (24, b's', b'e')
    );
    if !candidate {
        return false;
    }
    // DatePeriod::__construct tries three QUIET overloads, then throws its own
    // TypeError (php_date.c:5194)
    (func.name.as_bytes().eq_ignore_ascii_case(b"__construct")
        && func.scope.is_some_and(|s| {
            // ReflectionAttribute::__construct also throws before its own ZPP.
            matches!(
                crate::class::class_by_id(s).lcname.as_bytes(),
                b"dateperiod" | b"reflectionattribute"
            )
        }))
        || func.name.as_bytes().eq_ignore_ascii_case(b"invoke")
        || func.name.as_bytes().eq_ignore_ascii_case(b"invokeArgs")
        // `get_closure_invoke_method`: the synthesized `__invoke` only
        // forwards, and the closure's own RECV checks the args
        || (func.name.as_bytes().eq_ignore_ascii_case(b"__invoke")
            && func.scope.is_some_and(|s| {
                crate::class::class_by_id(s).lcname.as_bytes() == b"closure"
            }))
        // session_set_save_handler parses "O|b" / "ffffff|f!f!f!" and controls
        // which argument error it reports first.
        || (func.scope.is_none()
            && func
                .name
                .as_bytes()
                .eq_ignore_ascii_case(b"session_set_save_handler"))
        // imagefilter checks the count itself and reports WRONG_PARAM_COUNT
        // ("Wrong parameter count for imagefilter()") instead of ZPP's arity
        // message (gd.c:3637)
        || (func.scope.is_none() && func.name.as_bytes().eq_ignore_ascii_case(b"imagefilter"))
}

/// Helper: argument `i` or Null if absent.
#[inline]
pub fn arg(args: &CallArgs, i: usize) -> Zval {
    args.deref_value(i).unwrap_or(Zval::Null)
}

/// Helper: is argument `i` passed (and not a skipped optional)?
#[inline]
pub fn has_arg(args: &CallArgs, i: usize) -> bool {
    args.is_defined(i)
}

pub fn this_obj(vm: &Vm) -> Option<ZObj> {
    vm.this()
}
