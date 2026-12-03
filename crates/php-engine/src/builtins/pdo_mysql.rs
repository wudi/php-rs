//! ext/pdo_mysql (`mysql_driver.c`, `mysql_statement.c`, `pdo_mysql.c`): the
//! PDO driver boundary implemented on Homebrew's `libmysqlclient` through
//! `third_party/pdo_mysql/mysql_shim.c`.
//!
//! The reference PHP links mysqlnd, not libmysql, so this module has to make
//! libmysql *report* what mysqlnd reports. The two behaviour differences that
//! matter for output are handled here, not in the shim:
//!
//! * **Native fetch types.** mysqlnd converts text-protocol columns to int /
//!   float when `MYSQLND_OPT_INT_AND_FLOAT_NATIVE` is on (the default; off with
//!   `PDO::ATTR_STRINGIFY_FETCHES`), using the rules in
//!   `mysqlnd_wireprotocol.c:php_mysqlnd_rowp_read_text_protocol` plus the
//!   `BIT` special case. libmysql always hands back strings, so the conversion
//!   is done in Rust from the field metadata — `row_value` below.
//! * **Binary-protocol values.** libmysql's prepared statements return the
//!   *text* form of every column when bound as `MYSQL_TYPE_STRING`, while
//!   mysqlnd decodes the binary row itself. The shim fetches columns one at a
//!   time (untruncated) and `row_value` re-types them with mysqlnd's
//!   `ps_fetch_*` rules; the two paths agree on every type except `FLOAT`,
//!   where mysqlnd round-trips through `mysql_float_to_double`
//!   (`shortcut:` libmysql's text value already matches for FLOAT, decimals
//!   included, so the shim's `pdo_mysql_shim_float_to_double` is only used when
//!   the binary protocol ever reports a FLOAT payload — see the note at
//!   `row_value`).
//!
//! Divergences that cannot be closed while linking libmysql are listed in
//! AGENTS.md: `ATTR_CLIENT_VERSION` (`mysqlnd 8.5.12` vs `9.5.0`),
//! the `_client_name` connection attribute (`mysqlnd` vs `libmysql`), and
//! `Pdo\Mysql::getWarningCount` is implemented.

#![allow(non_snake_case)]

use crate::args::Arguments as CallArgs;
use std::any::Any;
use std::cell::{Cell, RefCell};
use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_double, c_float, c_int, c_uint, c_ulong, c_void};
use std::rc::{Rc, Weak};

use super::pdo::{self, Db, PdoDriver, PdoStmt, Stmt};
use super::{BuiltinClass, this_obj};
use crate::array::{Key, ZArray};
use crate::vm::Vm;
use crate::vm::ops::to_long;
use crate::zval::{ZStr, Zval};

// ---- libmysqlclient bindings ------------------------------------------------

pub type Mysql = c_void;
pub type MysqlRes = c_void;
pub type MysqlStmt = c_void;

/// The subset of `mysql.h` this driver calls. Field and bind structs are only
/// touched through the shim: their layout differs between client libraries.
#[allow(dead_code)]
pub(crate) mod ffi {
    pub use super::{Mysql, MysqlRes, MysqlStmt};
    use super::{c_char, c_double, c_float, c_int, c_ulong, c_void};
    use std::os::raw::c_uint;

    pub const CLIENT_FOUND_ROWS: c_ulong = 2;
    pub const CLIENT_LOCAL_FILES: c_ulong = 128;
    pub const CLIENT_IGNORE_SPACE: c_ulong = 256;
    pub const CLIENT_SSL: c_ulong = 2048;
    pub const CLIENT_MULTI_STATEMENTS: c_ulong = 1 << 16;
    pub const CLIENT_MULTI_RESULTS: c_ulong = 1 << 17;

    pub const MYSQL_OPT_CONNECT_TIMEOUT: c_int = 0;
    /// `MYSQL_OPT_WRITE_TIMEOUT` is 6, `MYSQL_OPT_READ_TIMEOUT` 11.
    pub const MYSQL_OPT_READ_TIMEOUT: c_int = 11;
    pub const MYSQL_OPT_PROTOCOL: c_int = 9;
    pub const MYSQL_PROTOCOL_TCP: c_uint = 1;
    pub const MYSQL_OPT_COMPRESS: c_int = 1;
    pub const MYSQL_INIT_COMMAND: c_int = 3;
    pub const MYSQL_SET_CHARSET_NAME: c_int = 7;
    pub const MYSQL_OPT_LOCAL_INFILE: c_int = 8;
    pub const MYSQL_OPT_RECONNECT: c_int = 15;
    pub const MYSQL_OPT_SSL_KEY: c_int = 19;
    pub const MYSQL_OPT_SSL_CERT: c_int = 20;
    pub const MYSQL_OPT_SSL_CA: c_int = 21;
    pub const MYSQL_OPT_SSL_CAPATH: c_int = 22;
    pub const MYSQL_OPT_SSL_CIPHER: c_int = 23;
    pub const MYSQL_OPT_TLS_CIPHERSUITES: c_int = 40;
    pub const MYSQL_SERVER_PUBLIC_KEY: c_int = 29;
    pub const MYSQL_OPT_SSL_MODE: c_int = 35;
    pub const MYSQL_OPT_GET_SERVER_PUBLIC_KEY: c_int = 36;
    pub const SSL_MODE_DISABLED: c_uint = 1;
    pub const MYSQL_OPT_LOAD_DATA_LOCAL_DIR: c_int = 43;
    pub const MYSQL_OPT_CAN_HANDLE_EXPIRED_PASSWORDS: c_int = 31;
    /// `MYSQL_OPT_CONNECT_ATTR_ADD` (enum mysql_option position 27)
    pub const MYSQL_OPT_CONNECT_ATTR_ADD: c_int = 27;

    pub const SERVER_STATUS_IN_TRANS: c_uint = 1;
    pub const SERVER_STATUS_NO_BACKSLASH_ESCAPES: c_uint = 512;

    pub const MYSQL_NO_DATA: c_int = 100;
    pub const MYSQL_DATA_TRUNCATED: c_int = 101;

    /// `enum enum_field_types` (field_types.h).
    pub mod ty {
        pub const DECIMAL: u32 = 0;
        pub const TINY: u32 = 1;
        pub const SHORT: u32 = 2;
        pub const LONG: u32 = 3;
        pub const FLOAT: u32 = 4;
        pub const DOUBLE: u32 = 5;
        pub const NULL: u32 = 6;
        pub const TIMESTAMP: u32 = 7;
        pub const LONGLONG: u32 = 8;
        pub const INT24: u32 = 9;
        pub const DATE: u32 = 10;
        pub const TIME: u32 = 11;
        pub const DATETIME: u32 = 12;
        pub const YEAR: u32 = 13;
        pub const NEWDATE: u32 = 14;
        pub const VARCHAR: u32 = 15;
        pub const BIT: u32 = 16;
        pub const VECTOR: u32 = 242;
        pub const JSON: u32 = 245;
        pub const NEWDECIMAL: u32 = 246;
        pub const ENUM: u32 = 247;
        pub const SET: u32 = 248;
        pub const TINY_BLOB: u32 = 249;
        pub const MEDIUM_BLOB: u32 = 250;
        pub const LONG_BLOB: u32 = 251;
        pub const BLOB: u32 = 252;
        pub const VAR_STRING: u32 = 253;
        pub const STRING: u32 = 254;
        pub const GEOMETRY: u32 = 255;
    }

    /// `MYSQL_FIELD` flags (mysql_com.h).
    pub const NOT_NULL_FLAG: u32 = 1;
    pub const PRI_KEY_FLAG: u32 = 2;
    pub const UNIQUE_KEY_FLAG: u32 = 4;
    pub const MULTIPLE_KEY_FLAG: u32 = 8;
    pub const BLOB_FLAG: u32 = 16;
    pub const UNSIGNED_FLAG: u32 = 32;
    pub const ZEROFILL_FLAG: u32 = 64;

    /// `struct pdo_mysql_shim_field` (mysql_shim.h).
    #[repr(C)]
    #[derive(Clone)]
    pub struct ShimField {
        pub name: *const c_char,
        pub name_length: c_ulong,
        pub org_name: *const c_char,
        pub org_name_length: c_ulong,
        pub table: *const c_char,
        pub table_length: c_ulong,
        pub org_table: *const c_char,
        pub org_table_length: c_ulong,
        pub db: *const c_char,
        pub db_length: c_ulong,
        pub def: *const c_char,
        pub def_length: c_ulong,
        pub length: c_ulong,
        pub max_length: c_ulong,
        pub flags: c_uint,
        pub decimals: c_uint,
        pub charsetnr: c_uint,
        pub ty: c_uint,
    }

    impl ShimField {
        pub const fn empty() -> ShimField {
            ShimField {
                name: std::ptr::null(),
                name_length: 0,
                org_name: std::ptr::null(),
                org_name_length: 0,
                table: std::ptr::null(),
                table_length: 0,
                org_table: std::ptr::null(),
                org_table_length: 0,
                db: std::ptr::null(),
                db_length: 0,
                def: std::ptr::null(),
                def_length: 0,
                length: 0,
                max_length: 0,
                flags: 0,
                decimals: 0,
                charsetnr: 0,
                ty: 0,
            }
        }
    }

    /// `struct pdo_mysql_shim_param` (mysql_shim.h).
    #[repr(C)]
    pub struct ShimParam {
        pub ty: c_int,
        pub lval: i64,
        pub dval: c_double,
        pub str_: *const c_char,
        pub len: c_ulong,
    }

    /// `struct pdo_mysql_shim_conn_info` (mysql_shim.h).
    #[repr(C)]
    pub struct ShimConnInfo {
        pub server_status: c_uint,
        pub warning_count: c_uint,
        pub host_info: *const c_char,
    }

    /// `struct pdo_mysql_shim_charset` (mysql_shim.h).
    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct ShimCharset {
        pub number: c_uint,
        pub state: c_uint,
        pub csname: *const c_char,
        pub name: *const c_char,
        pub comment: *const c_char,
        pub dir: *const c_char,
        pub mbminlen: c_uint,
        pub mbmaxlen: c_uint,
    }

    /// `mysql_set_server_option`'s `enum enum_mysql_set_option`.
    pub const MYSQL_OPTION_MULTI_STATEMENTS_ON: c_int = 0;
    pub const MYSQL_OPTION_MULTI_STATEMENTS_OFF: c_int = 1;

    /// `enum enum_stmt_attr_type`.
    pub const STMT_ATTR_UPDATE_MAX_LENGTH: c_int = 0;
    pub const STMT_ATTR_CURSOR_TYPE: c_int = 1;
    pub const CURSOR_TYPE_NO_CURSOR: c_ulong = 0;
    pub const CURSOR_TYPE_READ_ONLY: c_ulong = 1;

    pub const SHIM_NULL: c_int = 0;
    pub const SHIM_LONG: c_int = 1;
    pub const SHIM_DOUBLE: c_int = 2;
    pub const SHIM_STRING: c_int = 3;

    unsafe extern "C" {
        pub fn mysql_init(m: *mut Mysql) -> *mut Mysql;
        pub fn mysql_options(m: *mut Mysql, opt: c_int, arg: *const c_void) -> c_int;
        pub fn mysql_options4(
            m: *mut Mysql,
            opt: c_int,
            k: *const c_void,
            v: *const c_void,
        ) -> c_int;
        pub fn mysql_real_connect(
            m: *mut Mysql,
            host: *const c_char,
            user: *const c_char,
            passwd: *const c_char,
            db: *const c_char,
            port: c_uint,
            unix_socket: *const c_char,
            client_flag: c_ulong,
        ) -> *mut Mysql;
        pub fn mysql_close(m: *mut Mysql);
        pub fn mysql_errno(m: *mut Mysql) -> c_uint;
        pub fn mysql_error(m: *mut Mysql) -> *const c_char;
        pub fn mysql_sqlstate(m: *mut Mysql) -> *const c_char;
        pub fn mysql_real_query(m: *mut Mysql, q: *const c_char, len: c_ulong) -> c_int;
        pub fn mysql_store_result(m: *mut Mysql) -> *mut MysqlRes;
        pub fn mysql_use_result(m: *mut Mysql) -> *mut MysqlRes;
        pub fn mysql_free_result(res: *mut MysqlRes);
        pub fn mysql_num_fields(res: *mut MysqlRes) -> c_uint;
        pub fn mysql_fetch_row(res: *mut MysqlRes) -> *mut *mut c_char;
        pub fn mysql_fetch_lengths(res: *mut MysqlRes) -> *mut c_ulong;
        pub fn mysql_more_results(m: *mut Mysql) -> c_int;
        pub fn mysql_next_result(m: *mut Mysql) -> c_int;
        pub fn mysql_affected_rows(m: *mut Mysql) -> u64;
        pub fn mysql_insert_id(m: *mut Mysql) -> u64;
        pub fn mysql_real_escape_string_quote(
            m: *mut Mysql,
            to: *mut c_char,
            from: *const c_char,
            length: c_ulong,
            quote: c_char,
        ) -> c_ulong;
        pub fn mysql_commit(m: *mut Mysql) -> c_int;
        pub fn mysql_rollback(m: *mut Mysql) -> c_int;
        pub fn mysql_autocommit(m: *mut Mysql, mode: c_int) -> c_int;
        pub fn mysql_ping(m: *mut Mysql) -> c_int;
        pub fn mysql_get_client_info() -> *const c_char;
        pub fn mysql_get_client_version() -> c_ulong;
        pub fn mysql_get_server_info(m: *mut Mysql) -> *const c_char;
        pub fn mysql_get_server_version(m: *mut Mysql) -> c_ulong;
        pub fn mysql_get_host_info(m: *mut Mysql) -> *const c_char;
        pub fn mysql_stat(m: *mut Mysql) -> *const c_char;
        pub fn mysql_dump_debug_info(m: *mut Mysql) -> c_int;
        pub fn mysql_get_proto_info(m: *mut Mysql) -> c_uint;
        pub fn mysql_ssl_set(
            m: *mut Mysql,
            key: *const c_char,
            cert: *const c_char,
            ca: *const c_char,
            capath: *const c_char,
            cipher: *const c_char,
        ) -> c_int;

        pub fn mysql_stmt_init(m: *mut Mysql) -> *mut MysqlStmt;
        pub fn mysql_stmt_prepare(s: *mut MysqlStmt, q: *const c_char, len: c_ulong) -> c_int;
        pub fn mysql_stmt_execute(s: *mut MysqlStmt) -> c_int;
        pub fn mysql_stmt_close(s: *mut MysqlStmt) -> bool;
        pub fn mysql_stmt_errno(s: *mut MysqlStmt) -> c_uint;
        pub fn mysql_stmt_error(s: *mut MysqlStmt) -> *const c_char;
        pub fn mysql_stmt_sqlstate(s: *mut MysqlStmt) -> *const c_char;
        pub fn mysql_stmt_param_count(s: *mut MysqlStmt) -> c_ulong;
        pub fn mysql_stmt_affected_rows(s: *mut MysqlStmt) -> u64;
        pub fn mysql_stmt_insert_id(s: *mut MysqlStmt) -> u64;
        pub fn mysql_stmt_store_result(s: *mut MysqlStmt) -> c_int;
        pub fn mysql_stmt_free_result(s: *mut MysqlStmt);
        pub fn mysql_stmt_num_rows(s: *mut MysqlStmt) -> u64;
        pub fn mysql_stmt_field_count(s: *mut MysqlStmt) -> c_uint;
        pub fn mysql_stmt_result_metadata(s: *mut MysqlStmt) -> *mut MysqlRes;
        pub fn pdo_mysql_shim_stmt_next_result(s: *mut MysqlStmt) -> c_int;
        // ext/mysqli's half of the client library
        pub fn mysql_info(m: *mut Mysql) -> *const c_char;
        pub fn mysql_select_db(m: *mut Mysql, db: *const c_char) -> c_int;
        pub fn mysql_change_user(
            m: *mut Mysql,
            user: *const c_char,
            passwd: *const c_char,
            db: *const c_char,
        ) -> c_int;
        pub fn mysql_kill(m: *mut Mysql, pid: c_ulong) -> c_int;
        pub fn mysql_refresh(m: *mut Mysql, options: c_uint) -> c_int;
        pub fn mysql_set_server_option(m: *mut Mysql, option: c_int) -> c_int;
        pub fn mysql_thread_id(m: *mut Mysql) -> c_ulong;
        pub fn mysql_thread_safe() -> c_uint;
        pub fn mysql_character_set_name(m: *mut Mysql) -> *const c_char;
        pub fn mysql_set_character_set(m: *mut Mysql, cs: *const c_char) -> c_int;
        pub fn mysql_field_count(m: *mut Mysql) -> c_uint;
        pub fn mysql_warning_count(m: *mut Mysql) -> c_uint;
        pub fn mysql_data_seek(res: *mut MysqlRes, offset: u64);
        pub fn mysql_num_rows(res: *mut MysqlRes) -> u64;
        pub fn mysql_field_seek(res: *mut MysqlRes, offset: c_uint) -> c_uint;
        pub fn mysql_field_tell(res: *mut MysqlRes) -> c_uint;
        pub fn mysql_stmt_bind_result(s: *mut MysqlStmt, b: *mut c_void) -> c_int;
        pub fn mysql_stmt_send_long_data(
            s: *mut MysqlStmt,
            param: c_uint,
            data: *const c_char,
            len: c_ulong,
        ) -> c_int;
        pub fn mysql_stmt_reset(s: *mut MysqlStmt) -> c_int;
        pub fn mysql_stmt_data_seek(s: *mut MysqlStmt, offset: u64);
        pub fn mysql_stmt_attr_set(s: *mut MysqlStmt, attr: c_int, val: *const c_void) -> c_int;
        pub fn mysql_stmt_attr_get(s: *mut MysqlStmt, attr: c_int, val: *mut c_void) -> c_int;
        pub fn mysql_stmt_bind_param(s: *mut MysqlStmt, b: *mut c_void) -> c_int;
        pub fn pdo_mysql_shim_stmt_more_results(s: *mut MysqlStmt) -> c_int;
        pub fn pdo_mysql_shim_stmt_drain(s: *mut MysqlStmt);

        pub fn pdo_mysql_shim_conn_info(m: *mut Mysql, out: *mut ShimConnInfo);
        pub fn pdo_mysql_shim_charset_info(m: *mut Mysql, out: *mut ShimCharset);
        pub fn pdo_mysql_shim_stmt_id(s: *mut MysqlStmt) -> c_ulong;
        pub fn pdo_mysql_shim_stmt_server_status(s: *mut MysqlStmt) -> c_uint;
        pub fn pdo_mysql_shim_stmt_warning_count(s: *mut MysqlStmt) -> c_uint;
        pub fn pdo_mysql_shim_stmt_connection(s: *mut MysqlStmt) -> *mut Mysql;
        pub fn pdo_mysql_shim_fetch_field(res: *mut MysqlRes, out: *mut ShimField) -> c_int;
        pub fn pdo_mysql_shim_field_at(res: *mut MysqlRes, i: c_ulong, out: *mut ShimField);

        pub fn pdo_mysql_shim_fields(res: *mut MysqlRes, out: *mut ShimField);
        pub fn pdo_mysql_shim_field_count(res: *mut MysqlRes) -> c_uint;
        pub fn pdo_mysql_shim_num_rows(res: *mut MysqlRes) -> u64;
        pub fn pdo_mysql_shim_server_status(m: *mut Mysql) -> c_uint;
        pub fn pdo_mysql_shim_conn_ready(m: *mut Mysql) -> c_int;
        pub fn pdo_mysql_shim_warning_count(m: *mut Mysql) -> c_uint;
        pub fn pdo_mysql_shim_proto_info(m: *mut Mysql) -> c_uint;
        pub fn pdo_mysql_shim_result_new(s: *mut MysqlStmt, n: c_uint) -> *mut c_void;
        pub fn pdo_mysql_shim_result_fetch(r: *mut c_void) -> c_int;
        pub fn pdo_mysql_shim_result_column(
            r: *mut c_void,
            i: c_uint,
            buf: *mut *const c_char,
            len: *mut c_ulong,
            is_null: *mut c_int,
        ) -> c_int;
        pub fn pdo_mysql_shim_result_free(r: *mut c_void);
        pub fn pdo_mysql_shim_stmt_execute(
            s: *mut MysqlStmt,
            params: *const ShimParam,
            n: c_uint,
            sql: *const c_char,
            sqllen: c_ulong,
        ) -> c_int;
        pub fn pdo_mysql_shim_float_to_double(f: c_float, decimals: c_int) -> c_double;
    }
}

use ffi::ty;

/// `PDO_MYSQL_ATTR_*` (ext/pdo_mysql/php_pdo_mysql_int.h), with mysqlnd's
/// member set: no MAX_BUFFER_SIZE / READ_DEFAULT_FILE / READ_DEFAULT_GROUP,
/// but SSL_VERIFY_SERVER_CERT present.
pub mod attr {
    pub const USE_BUFFERED_QUERY: i64 = 1000;
    pub const LOCAL_INFILE: i64 = 1001;
    pub const INIT_COMMAND: i64 = 1002;
    pub const COMPRESS: i64 = 1003;
    pub const FOUND_ROWS: i64 = 1004;
    pub const IGNORE_SPACE: i64 = 1005;
    pub const SSL_KEY: i64 = 1006;
    pub const SSL_CERT: i64 = 1007;
    pub const SSL_CA: i64 = 1008;
    pub const SSL_CAPATH: i64 = 1009;
    pub const SSL_CIPHER: i64 = 1010;
    pub const SERVER_PUBLIC_KEY: i64 = 1011;
    pub const MULTI_STATEMENTS: i64 = 1012;
    pub const SSL_VERIFY_SERVER_CERT: i64 = 1013;
    pub const LOCAL_INFILE_DIRECTORY: i64 = 1014;
}

/// The values `PDO::MYSQL_ATTR_*` (the 8.5 deprecated aliases) carry.
/// Registered as constants on `PDO` by `pdo::PDO_CONSTANTS`.
pub static DEPRECATED_ALIASES: &[(&str, i64)] = &[
    ("MYSQL_ATTR_USE_BUFFERED_QUERY", attr::USE_BUFFERED_QUERY),
    ("MYSQL_ATTR_LOCAL_INFILE", attr::LOCAL_INFILE),
    ("MYSQL_ATTR_INIT_COMMAND", attr::INIT_COMMAND),
    ("MYSQL_ATTR_COMPRESS", attr::COMPRESS),
    // Pdo\Mysql::ATTR_DIRECT_QUERY is PDO_ATTR_EMULATE_PREPARES
    ("MYSQL_ATTR_DIRECT_QUERY", pdo::attr::EMULATE_PREPARES),
    ("MYSQL_ATTR_FOUND_ROWS", attr::FOUND_ROWS),
    ("MYSQL_ATTR_IGNORE_SPACE", attr::IGNORE_SPACE),
    ("MYSQL_ATTR_SSL_KEY", attr::SSL_KEY),
    ("MYSQL_ATTR_SSL_CERT", attr::SSL_CERT),
    ("MYSQL_ATTR_SSL_CA", attr::SSL_CA),
    ("MYSQL_ATTR_SSL_CAPATH", attr::SSL_CAPATH),
    ("MYSQL_ATTR_SSL_CIPHER", attr::SSL_CIPHER),
    ("MYSQL_ATTR_SERVER_PUBLIC_KEY", attr::SERVER_PUBLIC_KEY),
    ("MYSQL_ATTR_MULTI_STATEMENTS", attr::MULTI_STATEMENTS),
    (
        "MYSQL_ATTR_SSL_VERIFY_SERVER_CERT",
        attr::SSL_VERIFY_SERVER_CERT,
    ),
    (
        "MYSQL_ATTR_LOCAL_INFILE_DIRECTORY",
        attr::LOCAL_INFILE_DIRECTORY,
    ),
];

// ---- shared state ------------------------------------------------------------

/// `pdo_mysql_error_info`.
#[derive(Default)]
struct ErrInfo {
    code: u32,
    msg: Vec<u8>,
    state: Vec<u8>,
}

/// `pdo_mysql_db_handle`.
pub struct MysqlDb {
    server: Cell<*mut ffi::Mysql>,
    buffered: Cell<bool>,
    emulate_prepare: Cell<bool>,
    fetch_table_names: Cell<bool>,
    local_infile: Cell<bool>,
    local_infile_directory: RefCell<Option<Vec<u8>>>,
    assume_national_character_set_strings: Cell<bool>,
    autocommit: Cell<bool>,
    /// the connection's character set name, for mysqlnd's escapers
    charset: RefCell<Vec<u8>>,
    /// libmysql never clears `mysql_errno`, while mysqlnd resets its error
    /// info per command. This holds the value last observed on a *successful*
    /// command, so a stale one is not reported as a new failure.
    stale_errno: Cell<u32>,
    /// statements whose owner went away while another statement was still
    /// reading rows; see `close_when_idle`
    deferred: RefCell<Vec<*mut ffi::MysqlStmt>>,
    err: RefCell<ErrInfo>,
    owner: RefCell<Weak<Db>>,
}

impl Drop for MysqlDb {
    fn drop(&mut self) {
        self.close_connection();
    }
}

impl MysqlDb {
    fn close_connection(&self) {
        let h = self.server.get();
        if !h.is_null() {
            // libmysql frees the connection's statement handles here. A
            // PDOStatement outliving the dbh must not touch them again.
            unsafe { ffi::mysql_close(h) };
            self.server.set(std::ptr::null_mut());
            self.deferred.borrow_mut().clear();
        }
    }

    /// mysqlnd closes one statement without disturbing the rows another
    /// statement is still reading; libmysql's `mysql_stmt_close` cancels them
    /// with error 2050, so the close waits for an idle connection.
    fn close_when_idle(&self, s: *mut ffi::MysqlStmt) {
        self.deferred.borrow_mut().push(s);
    }

    fn flush_deferred(&self) {
        let c = self.server.get();
        if c.is_null() || unsafe { ffi::pdo_mysql_shim_conn_ready(c) } == 0 {
            return;
        }
        for s in self.deferred.borrow_mut().drain(..) {
            unsafe { ffi::mysql_stmt_close(s) };
        }
    }
}

fn cstr_bytes(p: *const c_char) -> Vec<u8> {
    if p.is_null() {
        Vec::new()
    } else {
        unsafe { CStr::from_ptr(p) }.to_bytes().to_vec()
    }
}

/// A `CString` that keeps going with embedded NULs (a DSN value may contain
/// them; `mysql_real_connect` stops at the first one either way).
fn cstring(b: &[u8]) -> CString {
    match CString::new(b.to_vec()) {
        Ok(c) => c,
        Err(e) => CString::new(e.into_vec()).unwrap_or_default(),
    }
}

fn set_code(slot: &RefCell<Vec<u8>>, state: &[u8]) {
    let mut c = slot.borrow_mut();
    c.clear();
    c.extend_from_slice(state);
}

fn set_db_code(db: &Rc<Db>, state: &[u8]) {
    let mut c = db.error_code.borrow_mut();
    c.clear();
    c.extend_from_slice(state);
}

/// `_pdo_mysql_error`: record `(errcode, errmsg, sqlstate)` in the
/// statement's own `S->einfo` when there is a statement, else in the
/// connection's `H->einfo`, and clear the code on success. The two are kept
/// apart: `PDO::errorInfo()` reads `H->einfo` (because `query_stmt` is NULL by
/// then) while `PDOStatement::errorInfo()` reads `S->einfo`.
fn record_error(sh: &MysqlDb, st: Option<&Stmt>) {
    let h = sh.server.get();
    let state_ref = st.and_then(stmt_state);
    let handle = state_ref.as_ref().and_then(|s| {
        let p = s.stmt.get();
        if p.is_null() { None } else { Some(p) }
    });
    // `_pdo_mysql_error` reads the MYSQL_STMT when there is one, the MYSQL
    // otherwise — even for an emulated statement, whose *destination* is still
    // the statement's `S->einfo`.
    let (code, msg, state) = match handle {
        Some(s) => {
            let c = unsafe { ffi::mysql_stmt_errno(s) };
            if c != 0 {
                (
                    c,
                    cstr_bytes(unsafe { ffi::mysql_stmt_error(s) }),
                    cstr_bytes(unsafe { ffi::mysql_stmt_sqlstate(s) }),
                )
            } else if !h.is_null()
                && unsafe { ffi::mysql_errno(h) } != 0
                && unsafe { ffi::mysql_errno(h) } != sh.stale_errno.get()
            {
                conn_error(h)
            } else {
                (0, Vec::new(), Vec::new())
            }
        }
        None if !h.is_null() => conn_error(h),
        None => (0, Vec::new(), Vec::new()),
    };
    if code == 0 {
        match st {
            Some(s) => set_code(&s.error_code, pdo::ERR_NONE),
            None => {
                if let Some(db) = sh.owner.borrow().upgrade() {
                    set_db_code(&db, pdo::ERR_NONE);
                }
            }
        }
        return;
    }
    let msg = driver_error_text(
        code,
        msg,
        !h.is_null() && unsafe { ffi::mysql_more_results(h) } != 0,
    );
    let state = if state.is_empty() || state == b"00000" {
        b"HY000".to_vec()
    } else {
        state
    };
    let info = ErrInfo {
        code,
        msg,
        state: state.clone(),
    };
    match state_ref {
        Some(s) => *s.err.borrow_mut() = info,
        None => *sh.err.borrow_mut() = info,
    }
    match st {
        Some(s) => set_code(&s.error_code, &state),
        None => {
            if let Some(db) = sh.owner.borrow().upgrade() {
                set_db_code(&db, &state);
            }
        }
    }
}

fn conn_error(h: *mut ffi::Mysql) -> (u32, Vec<u8>, Vec<u8>) {
    (
        unsafe { ffi::mysql_errno(h) },
        cstr_bytes(unsafe { ffi::mysql_error(h) }),
        cstr_bytes(unsafe { ffi::mysql_sqlstate(h) }),
    )
}

/// `_pdo_mysql_error` rewrites two client error numbers; everything else
/// keeps the server's text. 2014 splits on whether more result sets are
/// waiting (`mysql_more_results`), which is why it needs the connection.
fn driver_error_text(code: u32, msg: Vec<u8>, more_results: bool) -> Vec<u8> {
    match code {
        2014 if more_results => b"Cannot execute queries while there are pending result sets. \
Consider unsetting the previous PDOStatement or calling PDOStatement::closeCursor()"
            .to_vec(),
        2014 => b"Cannot execute queries while other unbuffered queries are active.  \
Consider using PDOStatement::fetchAll().  Alternatively, if your code is only \
ever going to run against mysql, you may enable query buffering by setting the \
Pdo\\Mysql::ATTR_USE_BUFFERED_QUERY attribute."
            .to_vec(),
        2057 => b"A stored procedure returning result sets of different size was called. \
This is not supported by libmysql"
            .to_vec(),
        _ => msg,
    }
}

fn stmt_state(st: &Stmt) -> Option<Rc<MysqlStmtState>> {
    let d = st.driver.borrow().clone()?;
    // the state keeps a weak self-reference for the helpers that only have the
    // trait object (the same trick pdo_sqlite uses for its callbacks)
    d.as_any()
        .downcast_ref::<MysqlStmtState>()?
        .self_ref
        .borrow()
        .upgrade()
}

// ---- field metadata ----------------------------------------------------------

/// `MYSQL_FIELD` as the driver sees it, copied out of the client library.
#[derive(Clone, Default)]
pub struct Field {
    name: Vec<u8>,
    table: Vec<u8>,
    def: Option<Vec<u8>>,
    length: u64,
    flags: c_uint,
    decimals: c_uint,
    ty: c_uint,
}

#[allow(
    clippy::unnecessary_cast,
    reason = "Native C integer widths vary by target ABI"
)]
fn read_fields(res: *mut ffi::MysqlRes) -> Vec<Field> {
    let n = unsafe { ffi::pdo_mysql_shim_field_count(res) } as usize;
    let mut raw = vec![ffi::ShimField::empty(); n];
    if n > 0 {
        unsafe { ffi::pdo_mysql_shim_fields(res, raw.as_mut_ptr()) };
    }
    raw.iter()
        .map(|f| Field {
            name: bytes_n(f.name, f.name_length),
            table: bytes_n(f.table, f.table_length),
            def: if f.def.is_null() {
                None
            } else {
                Some(bytes_n(f.def, f.def_length))
            },
            length: f.length as u64,
            flags: f.flags,
            decimals: f.decimals,
            ty: f.ty,
        })
        .collect()
}

fn bytes_n(p: *const c_char, n: c_ulong) -> Vec<u8> {
    if p.is_null() {
        return Vec::new();
    }
    if n == 0 {
        return cstr_bytes(p);
    }
    unsafe { std::slice::from_raw_parts(p.cast::<u8>(), n as usize).to_vec() }
}

// ---- DSN parsing -------------------------------------------------------------

/// `php_pdo_parse_data_source` (ext/pdo/pdo.c:157): `name=value` pairs
/// separated by `;`, `;;` being a literal semicolon; the last match wins.
fn parse_data_source(source: &[u8], names: &[&str]) -> Vec<Option<Vec<u8>>> {
    let mut out: Vec<Option<Vec<u8>>> = vec![None; names.len()];
    let mut i = 0;
    let mut optstart = 0;
    while i < source.len() {
        if source[i] == 0 {
            break;
        }
        if source[i] != b'=' {
            i += 1;
            continue;
        }
        let valstart = i + 1;
        i = valstart;
        let mut semi = None;
        while i < source.len() {
            if source[i] == 0 {
                semi = Some(i);
                i += 1;
                break;
            }
            if source[i] == b';' {
                if i + 1 >= source.len() || source[i + 1] != b';' {
                    semi = Some(i);
                    i += 1;
                    break;
                }
                i += 2;
                continue;
            }
            i += 1;
        }
        let semi = semi.unwrap_or(i);
        let nlen = (valstart.saturating_sub(1)).saturating_sub(optstart);
        let name = &source[optstart..optstart + nlen];
        let mut value = source[valstart..semi].to_vec();
        // `;;` is one literal `;`
        if value.windows(2).any(|w| w == b";;") {
            let mut v = Vec::with_capacity(value.len());
            let mut k = 0;
            while k < value.len() {
                if value[k] == b';' && value.get(k + 1) == Some(&b';') {
                    v.push(b';');
                    k += 2;
                } else {
                    v.push(value[k]);
                    k += 1;
                }
            }
            value = v;
        }
        if let Some(slot) = names.iter().position(|n| n.as_bytes() == name) {
            out[slot] = Some(value);
        }
        optstart = i;
    }
    out
}

// ---- placeholder scanning and rewriting --------------------------------------

/// The mysql scanner's result: `Ok(Some(q))` is the rewritten query,
/// `Ok(None)` means the query is already in the server's native syntax, and
/// `Err(())` means an error was reported on the statement.
///
/// `pdo_mysql_scanner` (ext/pdo_mysql/mysql_sql_parser.re) differs from PDO's
/// default scanner: it also treats `#` as a comment and backticks as quoting,
/// a quoted string may contain backslash escapes, and an unterminated quote
/// or comment is not a token at all (re2c's longest match), so the single byte
/// is skipped and a `:name` after it is still a placeholder.
fn mysql_parse_params(
    vm: &mut Vm,
    st: &Stmt,
    sql: &[u8],
    native_positional: bool,
) -> Result<Option<Vec<u8>>, ()> {
    let mut placeholders: Vec<(usize, usize)> = Vec::new();
    scan_placeholders(sql, &mut placeholders);
    let has_named = placeholders.iter().any(|&(p, _)| sql[p] == b':');
    let has_positional = placeholders.iter().any(|&(p, _)| sql[p] == b'?');
    if has_named && has_positional {
        pdo::raise_impl_error(
            vm,
            &st.db,
            Some(st),
            b"HY093",
            Some("mixed named and positional parameters"),
        );
        return Err(());
    }
    let params = st.params.borrow().clone();
    let bound: Vec<&pdo::BoundParam> = params.iter().filter(|p| p.is_param).collect();
    if !native_positional && !bound.is_empty() && placeholders.len() != bound.len() {
        let all_bound = has_named
            && placeholders.len() > bound.len()
            && placeholders.iter().all(|&(p, l)| {
                let name = &sql[p..p + l];
                bound.iter().any(|b| {
                    b.name.as_deref() == Some(name)
                        || b.name
                            .as_deref()
                            .is_some_and(|n| n.len() == name.len() + 1 && n[1..] == *name)
                })
            });
        if !all_bound {
            pdo::raise_impl_error(
                vm,
                &st.db,
                Some(st),
                b"HY093",
                Some("number of bound variables does not match number of tokens"),
            );
            return Err(());
        }
    }
    if placeholders.is_empty() {
        return Ok(None);
    }
    if native_positional && !has_named {
        return Ok(None);
    }
    if native_positional {
        // rewrite `:name` to `?` and record the map `register_bound_param`
        // needs to answer a later `bindValue(':name', ...)`
        let map: Vec<(Vec<u8>, i64)> = placeholders
            .iter()
            .enumerate()
            .map(|(i, &(p, l))| (sql[p..p + l].to_vec(), i as i64))
            .collect();
        // one `borrow_mut` for both arms: a second one would panic
        let mut slot = st.bound_param_map.borrow_mut();
        match slot.as_mut() {
            Some(m) => m.extend(map),
            None => *slot = Some(map),
        }
        drop(slot);
        return Ok(Some(rewrite_to_positional(sql, &placeholders)));
    }
    let mut out = Vec::with_capacity(sql.len() + 16);
    let mut ptr = 0usize;
    for (bindno, &(pos, len)) in placeholders.iter().enumerate() {
        out.extend_from_slice(&sql[ptr..pos]);
        let name = &sql[pos..pos + len];
        let Some(p) = param_index(&params, name, bindno) else {
            pdo::raise_impl_error(
                vm,
                &st.db,
                Some(st),
                b"HY093",
                Some("parameter was not defined"),
            );
            return Err(());
        };
        let v = match &p.value {
            Zval::Ref(r) => r.get(),
            v => v.clone(),
        };
        // "assume all types are nullable": a NULL value is always sent as the
        // NULL keyword, whatever the bound type says
        let ptype = if v.is_null() {
            pdo::param::NULL
        } else {
            p.param_type & 0xff
        };
        match ptype {
            pdo::param::BOOL => out.extend_from_slice(if crate::vm::ops::truthy(&v) {
                b"1"
            } else {
                b"0"
            }),
            pdo::param::INT => {
                out.extend_from_slice(crate::vm::ops::to_long(&v).to_string().as_bytes())
            }
            pdo::param::NULL => out.extend_from_slice(b"NULL"),
            _ => {
                let s = match &v {
                    Zval::Str(s) => s.as_bytes().to_vec(),
                    Zval::Null => Vec::new(),
                    other => match vm.to_zstr(other) {
                        Some(s) => s.as_bytes().to_vec(),
                        None => return Err(()),
                    },
                };
                let Some(d) = st.db.driver() else {
                    return Err(());
                };
                let Some(q) = d.quote(vm, &s, p.param_type) else {
                    return Err(());
                };
                out.extend_from_slice(&q);
            }
        }
        ptr = pos + len;
    }
    out.extend_from_slice(&sql[ptr..]);
    Ok(Some(out))
}

/// `zend_hash_str_find_ptr(params, name)` / `zend_hash_index_find_ptr`.
fn param_index<'a>(
    params: &'a [pdo::BoundParam],
    name: &[u8],
    bindno: usize,
) -> Option<&'a pdo::BoundParam> {
    if name[0] == b':' {
        params.iter().find(|b| {
            b.name.as_deref() == Some(name)
                || b.name
                    .as_deref()
                    .is_some_and(|n| n.len() == name.len() + 1 && n[1..] == *name)
        })
    } else {
        params.iter().find(|b| b.paramno == bindno as i64)
    }
}

/// The `:name` → `?` rewrite (`pdo_parse_params`'s final branch).
fn rewrite_to_positional(sql: &[u8], placeholders: &[(usize, usize)]) -> Vec<u8> {
    let mut out = Vec::with_capacity(sql.len());
    let mut ptr = 0;
    for &(pos, len) in placeholders {
        out.extend_from_slice(&sql[ptr..pos]);
        out.push(b'?');
        ptr = pos + len;
    }
    out.extend_from_slice(&sql[ptr..]);
    out
}

/// The mysql scanner's token rules, with re2c's longest match: an unterminated
/// quote is not a string, so the byte is skipped and scanning resumes inside.
fn scan_placeholders(sql: &[u8], out: &mut Vec<(usize, usize)>) {
    let n = sql.len();
    let mut i = 0;
    while i < n {
        match sql[i] {
            b'\'' | b'"' => {
                let q = sql[i];
                let mut j = i + 1;
                let mut end = None;
                while j < n {
                    if sql[j] == b'\\' {
                        j += 2;
                        continue;
                    }
                    if sql[j] == q {
                        if j + 1 < n && sql[j + 1] == q {
                            j += 2;
                            continue;
                        }
                        end = Some(j + 1);
                        break;
                    }
                    j += 1;
                }
                i = end.unwrap_or(i + 1);
            }
            b'`' => {
                let mut j = i + 1;
                let mut end = None;
                while j < n {
                    if sql[j] == b'`' {
                        if j + 1 < n && sql[j + 1] == b'`' {
                            j += 2;
                            continue;
                        }
                        end = Some(j + 1);
                        break;
                    }
                    j += 1;
                }
                i = end.unwrap_or(i + 1);
            }
            b'/' if sql.get(i + 1) == Some(&b'*') => {
                match sql[i + 2..]
                    .windows(2)
                    .position(|w| w == b"*/")
                    .map(|p| i + 2 + p + 2)
                {
                    Some(end) => i = end,
                    None => i += 1,
                }
            }
            b'-' if sql.get(i + 1) == Some(&b'-')
                && matches!(sql.get(i + 2), Some(b' ' | b'\t' | 0x0b | 0x0c | b'\r')) =>
            {
                while i < n && sql[i] != b'\n' {
                    i += 1;
                }
            }
            b'#' => {
                while i < n && sql[i] != b'\n' {
                    i += 1;
                }
            }
            b':' => {
                let start = i;
                i += 1;
                if sql.get(i) == Some(&b':') {
                    i += 1;
                    continue;
                }
                while i < n && (sql[i].is_ascii_alphanumeric() || sql[i] == b'_') {
                    i += 1;
                }
                if i > start + 1 {
                    out.push((start, i - start));
                }
            }
            b'?' => {
                let start = i;
                while i < n && sql[i] == b'?' {
                    i += 1;
                }
                if i - start == 1 {
                    out.push((start, 1));
                }
            }
            _ => i += 1,
        }
    }
}

// ---- text/binary protocol value conversion -----------------------------------

/// The same conversion as `text_value`, for ext/mysqli, which keeps the
/// client library's `MYSQL_FIELD` and has no `Field` of its own.
pub(crate) fn text_value_pub(raw: &[u8], f: &ffi::ShimField, native: bool) -> Zval {
    text_value(raw, &field_from_shim(f), native)
}

/// The same conversion as `binary_value`, for ext/mysqli.
pub(crate) fn binary_value_pub(raw: &[u8], f: &ffi::ShimField) -> Zval {
    // mysqlnd's binary protocol ignores INT_AND_FLOAT_NATIVE for every type
    // except BIT, so the flag only has to be right for the non-native path
    binary_value(raw, &field_from_shim(f), true)
}

/// `atoll` (C), which ext/mysqli also uses for `SHOW WARNINGS`' code column.
pub(crate) fn atoi_prefix_pub(raw: &[u8]) -> i64 {
    atoi_prefix(raw)
}

#[allow(
    clippy::unnecessary_cast,
    reason = "Native C integer widths vary by target ABI"
)]
fn field_from_shim(f: &ffi::ShimField) -> Field {
    Field {
        name: bytes_n(f.name, f.name_length),
        table: bytes_n(f.table, f.table_length),
        def: if f.def.is_null() {
            None
        } else {
            Some(bytes_n(f.def, f.def_length))
        },
        length: f.length as u64,
        flags: f.flags,
        decimals: f.decimals,
        ty: f.ty,
    }
}

/// `php_mysqlnd_rowp_read_text_protocol` (mysqlnd_wireprotocol.c:1637) with
/// `as_int_or_float` on, plus the `BIT` special case it applies first. The
/// string the server sent is `raw`; `f` describes the column.
fn text_value(raw: &[u8], f: &Field, native: bool) -> Zval {
    if f.ty == ty::BIT {
        // ps_fetch_from_1_to_8_bytes over the packed bytes, then back to a
        // string when native types are off
        let v = bit_value(raw, f);
        if native {
            return v;
        }
        return match &v {
            Zval::Long(l) => Zval::Str(ZStr::new(l.to_string().into_bytes())),
            other => other.clone(),
        };
    }
    if !native {
        // `ZVAL_STRINGL_FAST`, the text protocol's string path
        return Zval::Str(ZStr::finit_fast(raw.to_vec()));
    }
    match f.ty {
        ty::TINY | ty::SHORT | ty::LONG | ty::INT24 | ty::YEAR | ty::LONGLONG => {
            if f.flags & ffi::ZEROFILL_FLAG != 0 {
                return Zval::Str(ZStr::finit_fast(raw.to_vec()));
            }
            let s = std::str::from_utf8(raw).unwrap_or("");
            match f.ty {
                ty::LONGLONG => {
                    let v: u64 = s.trim().parse().unwrap_or_else(|_| {
                        // a negative signed value does not fit u64
                        s.trim().parse::<i64>().map(|x| x as u64).unwrap_or(0)
                    });
                    let uns = f.flags & ffi::UNSIGNED_FLAG != 0;
                    if uns && v > i64::MAX as u64 {
                        Zval::Str(ZStr::from_slice(raw))
                    } else {
                        Zval::Long(v as i64)
                    }
                }
                _ => {
                    // `atoll` for the narrower widths
                    Zval::Long(atoi_prefix(raw))
                }
            }
        }
        ty::FLOAT | ty::DOUBLE => Zval::Double(crate::vm::ops::strtod_prefix(raw).0),
        _ => Zval::Str(ZStr::finit_fast(raw.to_vec())),
    }
}

/// `check_mb_utf8_sequence` (mysqlnd_charset.c:120): the length of a valid
/// UTF-8 character at the start of `b`, or `None`.
fn utf8_mb_len(b: &[u8]) -> Option<usize> {
    let c = *b.first()?;
    if c < 0x80 {
        return Some(1);
    }
    let cont = |i: usize| b.get(i).is_some_and(|&x| (x ^ 0x80) < 0x40);
    if c < 0xC2 {
        return None;
    }
    if c < 0xE0 {
        return (cont(1)).then_some(2);
    }
    if c < 0xF0 {
        if b.len() < 3 {
            return None;
        }
        let ok = cont(1) && cont(2) && (c >= 0xE1 || b[1] >= 0xA0);
        return ok.then_some(3);
    }
    if c < 0xF5 {
        if b.len() < 4 {
            return None;
        }
        let ok = cont(1)
            && cont(2)
            && cont(3)
            && (c >= 0xF1 || b[1] >= 0x90)
            && (c <= 0xF3 || b[1] <= 0x8F);
        return ok.then_some(4);
    }
    None
}

/// The charset family a connection's collation belongs to, as far as
/// mysqlnd's escapers distinguish them.
#[derive(Clone, Copy, PartialEq)]
enum Cs {
    Utf8,
    Utf8mb4,
    Gbk,
    Sjis,
    Big5,
    Euckr,
    Gb2312,
    Other,
}

fn cs_of(name: &[u8]) -> Cs {
    let n = name.to_ascii_lowercase();
    let n = n.split(|&c| c == b'_').next().unwrap_or(&n);
    match n {
        b"utf8" | b"utf8mb3" => Cs::Utf8,
        b"utf8mb4" => Cs::Utf8mb4,
        b"gbk" => Cs::Gbk,
        b"sjis" | b"cp932" => Cs::Sjis,
        b"big5" => Cs::Big5,
        b"euckr" => Cs::Euckr,
        b"gb2312" => Cs::Gb2312,
        _ => Cs::Other,
    }
}

/// `mysqlnd_mbvalid_dispatch`: the length of a valid multibyte character at
/// the start of `b`, or `None`. Only the families mysqlnd's escapers can see
/// through a `charset=` DSN are modelled; everything else reports "no
/// multibyte character", which is also what a single-byte charset does.
fn mb_valid(cs: &Cs, b: &[u8]) -> Option<usize> {
    // the callers only consult this for `c >= lowest_mb_byte`, and a
    // single-byte character counts as "not multibyte" here
    if b.first().is_none_or(|&c| c < mb_lowest(cs)) {
        return None;
    }
    match cs {
        Cs::Utf8 | Cs::Utf8mb4 => utf8_mb_len(b),
        Cs::Gbk | Cs::Gb2312 => {
            // `check_mb_gbk`: `valid_gbk_head` and `valid_gbk_tail`
            let head = *b.first()?;
            let tail = *b.get(1)?;
            (valid_gbk_head(head) && valid_gbk_tail(tail)).then_some(2)
        }
        Cs::Sjis => {
            let head = *b.first()?;
            let tail = *b.get(1)?;
            (valid_sjis_head(head) && valid_sjis_tail(tail)).then_some(2)
        }
        Cs::Big5 => {
            let head = *b.first()?;
            let tail = *b.get(1)?;
            ((0xA1..=0xF9).contains(&head)
                && ((0x40..=0x7E).contains(&tail) || (0xA1..=0xFE).contains(&tail)))
            .then_some(2)
        }
        Cs::Euckr => {
            let head = *b.first()?;
            let tail = *b.get(1)?;
            ((0x81..=0xFE).contains(&head) && (0x41..=0xFE).contains(&tail)).then_some(2)
        }
        Cs::Other => None,
    }
}

/// `mysqlnd_mbcharlen_dispatch`: the declared width of a character starting
/// with `c` (1 for a single-byte charset).
///
/// `mysqlnd_mbcharlen_utf8` takes an `unsigned int` but is handed a plain
/// `char`, which is signed here, so a lead byte arrives sign-extended
/// (`0xC3` -> `0xFFFFFFC3`) and misses every range: it returns 0, never "more
/// than one". That is why mysqlnd's escaper leaves a lone UTF-8 lead byte
/// alone while it escapes the equivalent GBK byte. Modelled by returning 1.
fn mb_charlen(cs: &Cs, c: u8) -> usize {
    match cs {
        Cs::Utf8 | Cs::Utf8mb4 => 1,
        Cs::Gbk | Cs::Gb2312 => {
            if valid_gbk_head(c) {
                2
            } else {
                1
            }
        }
        Cs::Sjis => {
            if valid_sjis_head(c) {
                2
            } else {
                1
            }
        }
        Cs::Big5 | Cs::Euckr => {
            if c >= 0x80 {
                2
            } else {
                1
            }
        }
        Cs::Other => 1,
    }
}

/// `cset->lowest_mb_byte`.
fn mb_lowest(cs: &Cs) -> u8 {
    match cs {
        Cs::Gb2312 | Cs::Big5 => 0xA1,
        Cs::Other => 0x00,
        _ => 0x80,
    }
}

fn valid_gbk_head(c: u8) -> bool {
    (0x81..=0xFE).contains(&c)
}

fn valid_gbk_tail(c: u8) -> bool {
    (0x40..=0x7E).contains(&c) || (0x80..=0xFE).contains(&c)
}

fn valid_sjis_head(c: u8) -> bool {
    (0x81..=0x9F).contains(&c) || (0xE0..=0xFC).contains(&c)
}

fn valid_sjis_tail(c: u8) -> bool {
    (0x40..=0x7E).contains(&c) || (0x80..=0xFC).contains(&c)
}

/// C `atoll` on an ASCIIZ buffer: leading whitespace, optional sign, digits.
fn atoi_prefix(raw: &[u8]) -> i64 {
    let mut i = 0;
    while i < raw.len() && matches!(raw[i], b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c) {
        i += 1;
    }
    let neg = match raw.get(i) {
        Some(b'-') => {
            i += 1;
            true
        }
        Some(b'+') => {
            i += 1;
            false
        }
        _ => false,
    };
    let mut v: i64 = 0;
    while i < raw.len() && raw[i].is_ascii_digit() {
        v = v.wrapping_mul(10).wrapping_add((raw[i] - b'0') as i64);
        i += 1;
    }
    if neg { v.wrapping_neg() } else { v }
}

/// mysqlnd's `BIT` path: the payload is a big-endian bit mask, read through
/// `bit_uintNkorr` and then narrowed exactly as `ps_fetch_from_1_to_8_bytes`
/// does (`ZVAL_LONG`, or a string when it does not fit a signed long).
fn bit_value(raw: &[u8], _f: &Field) -> Zval {
    let mut v: u64 = 0;
    for &b in raw {
        v = (v << 8) | b as u64;
    }
    // BIT is always unsigned; `ps_fetch_from_1_to_8_bytes` stringifies only a
    // value above ZEND_LONG_MAX that came from a full 8-byte read
    if raw.len() < 8 || v <= i64::MAX as u64 {
        Zval::Long(v as i64)
    } else {
        Zval::Str(ZStr::new(v.to_string().into_bytes()))
    }
}

/// mysqlnd's binary-protocol fetch (`ps_fetch_*`): the shim handed back the
/// column's text form, so the type decides. `FLOAT` differs from `DOUBLE`:
/// mysqlnd rounds the 4-byte payload through `mysql_float_to_double`.
///
/// shortcut: libmysql's own text rendering of a FLOAT column already applies
/// that rounding (it prints the float with its `decimals` and parses it back),
/// so the value here matches; `pdo_mysql_shim_float_to_double` is unused until
/// a payload arrives that libmysql did not format itself.
fn binary_value(raw: &[u8], f: &Field, native: bool) -> Zval {
    if f.ty == ty::BIT {
        // `ps_fetch_bit` runs whatever `INT_AND_FLOAT_NATIVE` says; the
        // stringify flag is applied later, in `fetch_value`
        return bit_value(raw, f);
    }
    // `ps_fetch_float`/`ps_fetch_double` decode the binary payload into a
    // double regardless of `INT_AND_FLOAT_NATIVE`, so a stringified FLOAT is
    // PHP's rendering of the double ("2.6"), not the server's text form
    // ("2.60") that libmysql would hand back for a string binding
    if matches!(f.ty, ty::FLOAT | ty::DOUBLE) {
        return Zval::Double(crate::vm::ops::strtod_prefix(raw).0);
    }
    if !native || f.flags & ffi::ZEROFILL_FLAG != 0 {
        return Zval::Str(ZStr::from_slice(raw));
    }
    match f.ty {
        ty::TINY | ty::SHORT | ty::LONG | ty::INT24 | ty::YEAR | ty::LONGLONG => {
            text_value(raw, f, true)
        }
        // `ps_fetch_string` also uses `ZVAL_STRINGL_FAST`
        _ => Zval::Str(ZStr::finit_fast(raw.to_vec())),
    }
}

// ---- connection --------------------------------------------------------------

fn opt_lval(options: Option<&ZArray>, idx: i64, def: i64) -> i64 {
    match options.and_then(|o| o.get_int(idx)) {
        Some(v) => to_long(&v.deref()),
        None => def,
    }
}

/// `pdo_attr_strval`: like `opt_bytes`, but a present-but-NULL key yields an
/// empty string rather than nothing.
fn opt_strval(options: Option<&ZArray>, idx: i64) -> Option<Vec<u8>> {
    let v = options.and_then(|o| o.get_int(idx))?;
    Some(zval_bytes(&v.deref()).unwrap_or_default())
}

fn opt_bytes(options: Option<&ZArray>, idx: i64) -> Option<Vec<u8>> {
    let v = options.and_then(|o| o.get_int(idx))?;
    if v.deref().is_null() {
        return None;
    }
    zval_bytes(&v.deref())
}

fn zval_bytes(v: &Zval) -> Option<Vec<u8>> {
    match v.deref() {
        Zval::Str(s) => Some(s.as_bytes().to_vec()),
        Zval::Long(l) => Some(l.to_string().into_bytes()),
        Zval::Double(d) => Some(crate::vm::fmt::gcvt(d, -1, 'e').into_bytes()),
        Zval::Bool(b) => Some(if b { b"1".to_vec() } else { b"0".to_vec() }),
        _ => None,
    }
}

/// `pdo_mysql_handle_factory`.
pub fn open(
    vm: &mut Vm,
    db: &Rc<Db>,
    source: &[u8],
    username: &Option<Vec<u8>>,
    password: &Option<Vec<u8>>,
    options: Option<&ZArray>,
) -> bool {
    // index order matters: it is the order the parser compares names in
    let vars = parse_data_source(
        source,
        &[
            "charset",
            "dbname",
            "host",
            "port",
            "unix_socket",
            "user",
            "password",
        ],
    );
    let mut connect_opts: c_ulong = ffi::CLIENT_MULTI_RESULTS;
    let mut init_command: Option<Vec<u8>> = None;
    if opt_lval(options, attr::MULTI_STATEMENTS, 1) != 0 {
        connect_opts |= ffi::CLIENT_MULTI_STATEMENTS;
    }
    let sh = Rc::new(MysqlDb {
        server: Cell::new(std::ptr::null_mut()),
        buffered: Cell::new(true),
        emulate_prepare: Cell::new(true),
        fetch_table_names: Cell::new(false),
        local_infile: Cell::new(false),
        local_infile_directory: RefCell::new(None),
        assume_national_character_set_strings: Cell::new(false),
        autocommit: Cell::new(true),
        charset: RefCell::new(Vec::new()),
        stale_errno: Cell::new(0),
        deferred: RefCell::new(Vec::new()),
        err: RefCell::new(ErrInfo::default()),
        owner: RefCell::new(Rc::downgrade(db)),
    });
    let h = unsafe { ffi::mysql_init(std::ptr::null_mut()) };
    if h.is_null() {
        let ex = vm.new_exception(b"PDOException", b"Failed to initialize MySQL handle", 0);
        vm.throw(ex);
        return false;
    }
    sh.server.set(h);
    // the connection exists from here on, so every early return must close it
    // mysqlnd reports a *handshake* failure with `UNKNOWN_SQLSTATE` ("HY000",
    // mysqlnd_enum_n_def.h), while libmysql passes the server's own state (an
    // access-denied error comes back as "28000"). Its init commands run after
    // the connection is up and keep the server's state.
    let fail = |vm: &mut Vm, sh: &Rc<MysqlDb>, handshake: bool| -> bool {
        record_error(sh, None);
        let (code, msg, mut state) = {
            let e = sh.err.borrow();
            (e.code, e.msg.clone(), e.state.clone())
        };
        if handshake {
            state = b"HY000".to_vec();
        }
        if code != 0 {
            pdo::throw_pdo_exception(vm, &state, code as i64, &msg);
        } else {
            let ex = vm.new_exception(b"PDOException", b"Constructor failed", 0);
            vm.throw(ex);
        }
        false
    };
    if let Some(opts) = options {
        sh.buffered
            .set(opt_lval(Some(opts), attr::USE_BUFFERED_QUERY, 1) != 0);
        sh.emulate_prepare
            .set(opt_lval(Some(opts), pdo::attr::EMULATE_PREPARES, 1) != 0);
        sh.assume_national_character_set_strings
            .set(opt_lval(Some(opts), pdo::attr::DEFAULT_STR_PARAM, 0) == 0x4000_0000);
        if opt_lval(Some(opts), attr::FOUND_ROWS, 0) != 0 {
            connect_opts |= ffi::CLIENT_FOUND_ROWS;
        }
        if opt_lval(Some(opts), attr::IGNORE_SPACE, 0) != 0 {
            connect_opts |= ffi::CLIENT_IGNORE_SPACE;
        }
        let timeout = opt_lval(Some(opts), pdo::attr::TIMEOUT, 30);
        unsafe {
            let v = timeout as c_uint;
            ffi::mysql_options(
                h,
                ffi::MYSQL_OPT_CONNECT_TIMEOUT,
                &v as *const c_uint as *const c_void,
            )
        };
        if opt_lval(Some(opts), attr::LOCAL_INFILE, 0) != 0 {
            // mysqlnd (unlike libmysql) is allowed to read files under
            // open_basedir: the check happens per FILE request instead
            sh.local_infile.set(true);
        }
        if let Some(dir) = opt_bytes(Some(opts), attr::LOCAL_INFILE_DIRECTORY)
            && super::fs::open_basedir_violation(vm, &dir).is_none()
        {
            let c = cstring(&dir);
            unsafe {
                ffi::mysql_options(
                    h,
                    ffi::MYSQL_OPT_LOAD_DATA_LOCAL_DIR,
                    c.as_ptr() as *const c_void,
                )
            };
            *sh.local_infile_directory.borrow_mut() = Some(dir);
        }
        // `pdo_attr_strval`: a NULL value still yields `""`
        init_command = opt_strval(Some(opts), attr::INIT_COMMAND);
        if opt_lval(Some(opts), attr::COMPRESS, 0) != 0 {
            unsafe { ffi::mysql_options(h, ffi::MYSQL_OPT_COMPRESS, std::ptr::null()) };
        }
        let ssl = |k: i64| opt_bytes(Some(opts), k).map(|b| cstring(&b));
        let key = ssl(attr::SSL_KEY);
        let cert = ssl(attr::SSL_CERT);
        let ca = ssl(attr::SSL_CA);
        let capath = ssl(attr::SSL_CAPATH);
        let cipher = ssl(attr::SSL_CIPHER);
        if key.is_some() || cert.is_some() || ca.is_some() || capath.is_some() || cipher.is_some() {
            let p = |o: &Option<CString>| o.as_ref().map_or(std::ptr::null(), |c| c.as_ptr());
            unsafe { ffi::mysql_ssl_set(h, p(&key), p(&cert), p(&ca), p(&capath), p(&cipher)) };
        }
        if let Some(pk) = opt_bytes(Some(opts), attr::SERVER_PUBLIC_KEY) {
            let c = cstring(&pk);
            unsafe {
                ffi::mysql_options(h, ffi::MYSQL_SERVER_PUBLIC_KEY, c.as_ptr() as *const c_void)
            };
        }
    }
    let li: c_uint = sh.local_infile.get() as c_uint;
    unsafe {
        ffi::mysql_options(
            h,
            ffi::MYSQL_OPT_LOCAL_INFILE,
            &li as *const c_uint as *const c_void,
        )
    };
    if let Some(cs) = vars[0].clone() {
        let c = cstring(&cs);
        unsafe { ffi::mysql_options(h, ffi::MYSQL_SET_CHARSET_NAME, c.as_ptr() as *const c_void) };
        *sh.charset.borrow_mut() = cs;
    } else {
        // libmysql's and mysqlnd's default both land on utf8mb4
        *sh.charset.borrow_mut() = b"utf8mb4".to_vec();
    }
    let dbname = vars[1].clone().unwrap_or_default();
    let host = vars[2].clone().unwrap_or_else(|| b"localhost".to_vec());
    let port: c_uint = vars[3]
        .clone()
        .and_then(|p| {
            std::str::from_utf8(&p)
                .ok()
                .map(|s| s.trim().parse().unwrap_or(0))
        })
        .unwrap_or(3306);
    // `localhost` means "the socket", as in libmysql
    let socket = if host == b"localhost" {
        vars[4].clone()
    } else {
        None
    };
    let user = username.clone().or_else(|| vars[5].clone());
    let pass = password.clone().or_else(|| vars[6].clone());
    let c_host = cstring(&host);
    let c_user = user.as_ref().map(|u| cstring(u));
    let c_pass = pass.as_ref().map(|p| cstring(p));
    let c_db = cstring(&dbname);
    let c_sock = socket.as_ref().map(|s| cstring(s));
    let r = unsafe {
        ffi::mysql_real_connect(
            h,
            c_host.as_ptr(),
            c_user.as_ref().map_or(std::ptr::null(), |c| c.as_ptr()),
            c_pass.as_ref().map_or(std::ptr::null(), |c| c.as_ptr()),
            c_db.as_ptr(),
            port,
            c_sock.as_ref().map_or(std::ptr::null(), |c| c.as_ptr()),
            connect_opts,
        )
    };
    if r.is_null() {
        return fail(vm, &sh, true);
    }
    // `mysqlnd_conn_data::execute_init_commands`: mysqlnd runs the command
    // itself *after* connecting, so a failure carries the server's own
    // SQLSTATE. libmysql's `MYSQL_INIT_COMMAND` reports the same error as
    // HY000, which is why this is not left to the client library.
    if let Some(cmd) = init_command {
        let rc = unsafe {
            ffi::mysql_real_query(h, cmd.as_ptr() as *const c_char, cmd.len() as c_ulong)
        };
        if rc != 0 {
            return fail(vm, &sh, false);
        }
        // drain any result sets the command produced
        loop {
            let res = unsafe { ffi::mysql_store_result(h) };
            if !res.is_null() {
                unsafe { ffi::mysql_free_result(res) };
            }
            if unsafe { ffi::mysql_next_result(h) } != 0 {
                break;
            }
        }
    }
    *db.driver.borrow_mut() = Some(Rc::new(MysqlDriver { sh: sh.clone() }) as Rc<dyn PdoDriver>);
    true
}

/// The `pdo_dbh_methods` holder. All state lives in the shared `MysqlDb`.
pub struct MysqlDriver {
    sh: Rc<MysqlDb>,
}

impl MysqlDb {
    /// `mysql_handle_doer`: run a statement, drain any extra result sets.
    fn exec(&self, _vm: &mut Vm, sql: &[u8]) -> Option<i64> {
        let h = self.server.get();
        let rc = unsafe {
            ffi::mysql_real_query(h, sql.as_ptr() as *const c_char, sql.len() as c_ulong)
        };
        if rc != 0 {
            record_error(self, None);
            return None;
        }
        let c = unsafe { ffi::mysql_affected_rows(h) };
        if c == u64::MAX {
            record_error(self, None);
            return if self.err.borrow().code != 0 {
                None
            } else {
                Some(0)
            };
        }
        while unsafe { ffi::mysql_more_results(h) } != 0 {
            if unsafe { ffi::mysql_next_result(h) } != 0 {
                record_error(self, None);
                return None;
            }
            let res = unsafe { ffi::mysql_store_result(h) };
            if !res.is_null() {
                unsafe { ffi::mysql_free_result(res) };
            }
        }
        Some(c as i64)
    }

    /// `pdo_mysql_handle_quoter`: `mysql_real_escape_string_quote` under the
    /// connection's charset, wrapped as `'...'`, `_binary'...'` for a LOB or
    /// `N'...'` for a national string.
    fn quote(&self, vm: &mut Vm, s: &[u8], typ: i64) -> Option<Vec<u8>> {
        let use_binary = typ & 0xff == pdo::param::LOB;
        let use_natl = if use_binary {
            false
        } else {
            let natl = typ & 0x4000_0000 != 0;
            let chr = typ & 0x2000_0000 != 0;
            if natl {
                true
            } else if chr {
                false
            } else {
                self.assume_national_character_set_strings.get()
            }
        };
        let prefix: &[u8] = if use_natl {
            b"N'"
        } else if use_binary {
            b"_binary'"
        } else {
            b"'"
        };
        // `mysqlnd_conn_data::escape_string` (mysqlnd_connection.c:946) picks
        // between two escapers on `SERVER_STATUS_NO_BACKSLASH_ESCAPES`, and
        // both copy a valid multibyte character verbatim instead of escaping
        // it. libmysql's `mysql_real_escape_string_quote` doubles the quote
        // only in some modes and escapes different bytes, so both branches are
        // reproduced here from mysqlnd_charset.c.
        let no_backslash = self.server_status() & ffi::SERVER_STATUS_NO_BACKSLASH_ESCAPES != 0;
        let cs = cs_of(&self.charset.borrow().clone());
        let mut out = prefix.to_vec();
        out.reserve(s.len() * 2 + 1);
        let mut i = 0;
        while i < s.len() {
            let c = s[i];
            if no_backslash {
                // `mysqlnd_cset_escape_quotes`: only `'` is special
                match mb_valid(&cs, &s[i..]) {
                    Some(n) => {
                        out.extend_from_slice(&s[i..i + n]);
                        i += n;
                    }
                    None => {
                        if c == b'\'' {
                            out.push(b'\'');
                            out.push(b'\'');
                        } else {
                            out.push(c);
                        }
                        i += 1;
                    }
                }
                continue;
            }
            // `mysqlnd_cset_escape_slashes`: a byte that only *could* start a
            // multibyte character (the validator rejected it, but the length
            // table says 2+) is escaped as well, so the output cannot be read
            // back as one character
            if let Some(n) = mb_valid(&cs, &s[i..]) {
                out.extend_from_slice(&s[i..i + n]);
                i += n;
                continue;
            }
            if c >= mb_lowest(&cs) && mb_charlen(&cs, c) > 1 {
                out.push(b'\\');
                out.push(c);
                i += 1;
                continue;
            }
            let esc = match c {
                0 => Some(b'0'),
                b'\n' => Some(b'n'),
                b'\r' => Some(b'r'),
                b'\\' | b'\'' | b'"' => Some(c),
                0x1a => Some(b'Z'),
                _ => None,
            };
            match esc {
                Some(e) => {
                    out.push(b'\\');
                    out.push(e);
                }
                None => out.push(c),
            }
            i += 1;
        }
        out.push(b'\'');
        let _ = vm;
        Some(out)
    }

    fn server_status(&self) -> c_uint {
        let h = self.server.get();
        if h.is_null() {
            0
        } else {
            unsafe { ffi::pdo_mysql_shim_server_status(h) }
        }
    }

    fn warning_count(&self) -> u32 {
        let h = self.server.get();
        if h.is_null() {
            0
        } else {
            unsafe { ffi::pdo_mysql_shim_warning_count(h) }
        }
    }
}

impl PdoDriver for MysqlDriver {
    fn request_shutdown(&self) { // No request-owned PHP callbacks.
    }

    fn driver_name(&self) -> &'static str {
        "mysql"
    }

    fn close_connection(&self) {
        self.sh.close_connection();
    }

    /// `pdo_mysql_check_liveness`: `mysql_ping` reports a connection the
    /// server closed. PHP-enabled builds would set `MYSQL_OPT_RECONNECT` (and
    /// then `mysql_ping` silently reconnects, which is why the mysqlnd-only
    /// test skips them); we leave it off, so a dead handle is detected.
    fn check_liveness(&self) -> bool {
        unsafe { ffi::mysql_ping(self.sh.server.get()) == 0 }
    }

    fn prepare(&self, _vm: &mut Vm, sql: &[u8], st: &Stmt) -> bool {
        // `mysql_handle_preparer`: an emulated statement has no MYSQL_STMT at
        // all, and the server's native placeholders are positional only
        let state = Rc::new(MysqlStmtState::new(self.sh.clone()));
        *state.self_ref.borrow_mut() = Rc::downgrade(&state);
        *st.driver.borrow_mut() = Some(state.clone() as Rc<dyn PdoStmt>);
        *state.query.borrow_mut() = sql.to_vec();
        if self.sh.emulate_prepare.get() {
            state.emulated.set(true);
            return true;
        }
        if unsafe { ffi::mysql_get_server_version(self.sh.server.get()) } < 40100 {
            state.emulated.set(true);
            return true;
        }
        let nsql = match mysql_parse_params(_vm, st, sql, true) {
            Ok(q) => q,
            Err(()) => {
                // `mysql_handle_preparer`: the parse error already reported on
                // the statement becomes the connection's, with no native code
                // of its own, so PDO::prepare() reports it a second time in
                // the bare `SQLSTATE[HY093]: ...` form
                self.sh.err.borrow_mut().code = 0;
                if let Some(db) = self.sh.owner.borrow().upgrade() {
                    let code = st.error_code.borrow().clone();
                    set_db_code(&db, &code);
                }
                return false;
            }
        };
        let h = unsafe { ffi::mysql_stmt_init(self.sh.server.get()) };
        if h.is_null() {
            record_error(&self.sh, None);
            return false;
        }
        state.stmt.set(h);
        let q = nsql.as_deref().unwrap_or(sql);
        if unsafe { ffi::mysql_stmt_prepare(h, q.as_ptr() as *const c_char, q.len() as c_ulong) }
            != 0
        {
            // 1295: the command is not supported by the prepared-statement
            // protocol, so fall back to emulation
            if unsafe { ffi::mysql_errno(self.sh.server.get()) } == 1295 {
                unsafe { ffi::mysql_stmt_close(h) };
                state.stmt.set(std::ptr::null_mut());
                state.emulated.set(true);
                return true;
            }
            // a failed prepare is a *connection* error: `mysql_handle_preparer`
            // calls `pdo_mysql_error(dbh)`, not the statement variant
            record_error(&self.sh, None);
            return false;
        }
        state
            .num_params
            .set(unsafe { ffi::mysql_stmt_param_count(h) } as usize);
        true
    }

    fn do_query(&self, vm: &mut Vm, sql: &[u8]) -> Option<i64> {
        self.sh.exec(vm, sql)
    }

    fn last_insert_id(&self, _name: Option<&[u8]>) -> Option<Vec<u8>> {
        let h = self.sh.server.get();
        if h.is_null() {
            return Some(b"0".to_vec());
        }
        Some(unsafe { ffi::mysql_insert_id(h) }.to_string().into_bytes())
    }

    fn quote(&self, vm: &mut Vm, s: &[u8], typ: i64) -> Option<Vec<u8>> {
        self.sh.quote(vm, s, typ)
    }

    fn begin(&self, vm: &mut Vm) -> bool {
        self.sh.exec(vm, b"START TRANSACTION").is_some()
    }

    fn commit(&self, vm: &mut Vm) -> bool {
        let h = self.sh.server.get();
        if unsafe { ffi::mysql_commit(h) } != 0 {
            record_error(&self.sh, None);
            let _ = vm;
            return false;
        }
        true
    }

    fn rollback(&self, vm: &mut Vm) -> bool {
        let h = self.sh.server.get();
        if unsafe { ffi::mysql_rollback(h) } != 0 {
            record_error(&self.sh, None);
            let _ = vm;
            return false;
        }
        true
    }

    fn rollback_on_close(&self) {
        let h = self.sh.server.get();
        if !h.is_null() {
            unsafe { ffi::mysql_rollback(h) };
        }
    }

    fn in_transaction(&self) -> bool {
        self.sh.server_status() & ffi::SERVER_STATUS_IN_TRANS != 0
    }

    fn get_attribute(&self, _vm: &mut Vm, attr: i64) -> Option<Zval> {
        match attr {
            // divergence: mysqlnd reports "mysqlnd <php version>", libmysql
            // its own version. The reference prints `mysqlnd 8.5.12`; see
            // PROGRESS.md. Presenting mysqlnd's string here keeps every
            // `isPDOMySQLnd()` consumer (and ATTR_CLIENT_VERSION users) on the
            // reference's path (AGENTS.md).
            pdo::attr::CLIENT_VERSION => Some(Zval::from(mysqlnd_client_info().as_slice())),
            pdo::attr::SERVER_VERSION => {
                let h = self.sh.server.get();
                if h.is_null() {
                    None
                } else {
                    Some(Zval::Str(ZStr::new(cstr_bytes(unsafe {
                        ffi::mysql_get_server_info(h)
                    }))))
                }
            }
            pdo::attr::CONNECTION_STATUS => {
                let h = self.sh.server.get();
                if h.is_null() {
                    None
                } else {
                    Some(Zval::Str(ZStr::new(cstr_bytes(unsafe {
                        ffi::mysql_get_host_info(h)
                    }))))
                }
            }
            pdo::attr::SERVER_INFO => {
                let h = self.sh.server.get();
                if h.is_null() {
                    return None;
                }
                let p = unsafe { ffi::mysql_stat(h) };
                if p.is_null() {
                    record_error(&self.sh, None);
                    None
                } else {
                    Some(Zval::Str(ZStr::new(cstr_bytes(p))))
                }
            }
            pdo::attr::AUTOCOMMIT => Some(Zval::Bool(self.sh.autocommit.get())),
            pdo::attr::DEFAULT_STR_PARAM => Some(Zval::Long(
                if self.sh.assume_national_character_set_strings.get() {
                    0x4000_0000
                } else {
                    0x2000_0000
                },
            )),
            attr::USE_BUFFERED_QUERY => Some(Zval::Bool(self.sh.buffered.get())),
            pdo::attr::EMULATE_PREPARES => Some(Zval::Bool(self.sh.emulate_prepare.get())),
            attr::LOCAL_INFILE => Some(Zval::Bool(self.sh.local_infile.get())),
            attr::LOCAL_INFILE_DIRECTORY => {
                Some(match self.sh.local_infile_directory.borrow().clone() {
                    Some(d) => Zval::Str(ZStr::new(d)),
                    None => Zval::Null,
                })
            }
            pdo::attr::FETCH_TABLE_NAMES => Some(Zval::Bool(self.sh.fetch_table_names.get())),
            // mysqlnd has no MAX_BUFFER_SIZE: `pdo_mysql_set_attribute` has no
            // case for it, so the generic "unsupported" error is what shows
            _ => None,
        }
    }

    fn set_attribute(&self, vm: &mut Vm, attr: i64, v: &Zval) -> bool {
        let bval = |vm: &mut Vm| -> Option<bool> {
            match v.deref() {
                Zval::Bool(b) => Some(b),
                Zval::Long(l) => Some(l != 0),
                other => {
                    vm.type_error(format!(
                        "Attribute value must be of type bool for selected attribute, {} given",
                        other.value_name()
                    ));
                    None
                }
            }
        };
        match attr {
            pdo::attr::AUTOCOMMIT => {
                let Some(b) = bval(vm) else { return false };
                if self.sh.autocommit.get() != b {
                    self.sh.autocommit.set(b);
                    let h = self.sh.server.get();
                    if unsafe { ffi::mysql_autocommit(h, b as c_int) } != 0 {
                        record_error(&self.sh, None);
                        return false;
                    }
                }
                true
            }
            pdo::attr::DEFAULT_STR_PARAM => {
                let l = match v.deref() {
                    Zval::Long(l) => l,
                    Zval::Bool(b) => b as i64,
                    other => {
                        vm.type_error(format!(
                            "Attribute value must be of type int for selected attribute, {} given",
                            other.value_name()
                        ));
                        return false;
                    }
                };
                self.sh
                    .assume_national_character_set_strings
                    .set(l == 0x4000_0000);
                true
            }
            attr::USE_BUFFERED_QUERY => match bval(vm) {
                Some(b) => {
                    self.sh.buffered.set(b);
                    true
                }
                None => false,
            },
            pdo::attr::EMULATE_PREPARES => match bval(vm) {
                Some(b) => {
                    self.sh.emulate_prepare.set(b);
                    true
                }
                None => false,
            },
            pdo::attr::FETCH_TABLE_NAMES => match bval(vm) {
                Some(b) => {
                    self.sh.fetch_table_names.set(b);
                    true
                }
                None => false,
            },
            attr::LOCAL_INFILE => match bval(vm) {
                Some(b) => {
                    self.sh.local_infile.set(b);
                    true
                }
                None => false,
            },
            // the pdo_mysql handler has no case for these: setting them fails
            // with the generic IM001 error, as in the reference
            _ => false,
        }
    }

    fn fetch_err(&self) -> Option<(i64, Vec<u8>)> {
        let e = self.sh.err.borrow();
        if e.code != 0 {
            Some((e.code as i64, e.msg.clone()))
        } else {
            None
        }
    }

    fn fill_error_info(&self, st: Option<&Stmt>, info: &mut ZArray) -> bool {
        // `pdo_mysql_fetch_error_func`: `S->einfo` when there is a statement,
        // else `H->einfo` — the two are kept apart
        let from_stmt = st
            .and_then(stmt_state)
            .filter(|s| s.err.borrow().code != 0)
            .map(|s| {
                let e = s.err.borrow();
                (e.code as i64, e.msg.clone())
            });
        let Some((code, msg)) = from_stmt.or_else(|| self.fetch_err()) else {
            return false;
        };
        info.push(Zval::Long(code));
        info.push(Zval::Str(ZStr::new(msg)));
        true
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// `PHP_MYSQLND_VERSION` (ext/mysqlnd/mysqlnd.h) is `"mysqlnd " PHP_VERSION`.
fn mysqlnd_client_info() -> Vec<u8> {
    format!("mysqlnd {}", crate::builtins::constants::PHP_VERSION).into_bytes()
}

// ---- statements --------------------------------------------------------------

/// `pdo_mysql_stmt`, plus the materialized current row.
pub struct MysqlStmtState {
    sh: Rc<MysqlDb>,
    stmt: Cell<*mut ffi::MysqlStmt>,
    /// `S->H->emulate_prepare` at prepare time: no MYSQL_STMT, rewritten SQL
    emulated: Cell<bool>,
    query: RefCell<Vec<u8>>,
    num_params: Cell<usize>,
    /// a `mysql_real_query`/`mysql_store_result` result (text protocol)
    result: RefCell<Option<TextResult>>,
    /// a `mysql_stmt_*` result (binary protocol)
    bind: RefCell<Option<BinResult>>,
    /// `S->fields`
    fields: RefCell<Vec<Field>>,
    /// `S->done`: every result set fully consumed
    done: Cell<bool>,
    /// the current row, already typed for PHP
    row: RefCell<Vec<Zval>>,
    row_count: Cell<i64>,
    next_rowset: Cell<bool>,
    /// `S->einfo`
    err: RefCell<ErrInfo>,
    self_ref: RefCell<Weak<MysqlStmtState>>,
}

impl MysqlStmtState {
    fn new(sh: Rc<MysqlDb>) -> MysqlStmtState {
        MysqlStmtState {
            sh,
            stmt: Cell::new(std::ptr::null_mut()),
            emulated: Cell::new(false),
            query: RefCell::new(Vec::new()),
            num_params: Cell::new(0),
            result: RefCell::new(None),
            bind: RefCell::new(None),
            fields: RefCell::new(Vec::new()),
            done: Cell::new(false),
            row: RefCell::new(Vec::new()),
            row_count: Cell::new(0),
            next_rowset: Cell::new(false),
            err: RefCell::new(ErrInfo::default()),
            self_ref: RefCell::new(Weak::new()),
        }
    }
}

impl Drop for MysqlStmtState {
    fn drop(&mut self) {
        let s = self.stmt.get();
        let c = self.sh.server.get();
        // `mysql_close` already freed this connection's statement handles.
        if c.is_null() {
            return;
        }
        // libmysql's `mysql_stmt_close` cancels the rows *another* statement
        // is still reading (mysqlnd does not), so a busy connection queues it
        if !s.is_null() && !c.is_null() && unsafe { ffi::pdo_mysql_shim_conn_ready(c) } == 0 {
            self.stmt.set(std::ptr::null_mut());
            self.sh.close_when_idle(s);
            return;
        }
        self.free_result();
        // `pdo_mysql_stmt_dtor`: an unfinished statement consumes the rest of
        // its result sets, so the *next* query on the connection is not
        // rejected with 2014. This must run *before* `mysql_stmt_close`,
        // which libmysql uses to discard the pending sets (mysqlnd leaves
        // them to the connection, and the reference therefore still sees
        // them here).
        if !self.done.get() {
            if !s.is_null() {
                // a prepared statement's extra rowsets advance on the
                // *statement*; `mysql_next_result` on the connection would
                // instead cancel them ("Row retrieval was canceled by
                // mysql_stmt_close")
                unsafe { ffi::mysql_stmt_free_result(s) };
                // only advance when a further set is pending: with none,
                // libmysql's `mysql_stmt_next_result` consumes whatever the
                // *connection* is retrieving (another statement's rows) and
                // fails with "Row retrieval was canceled by mysql_stmt_close"
                while unsafe { ffi::pdo_mysql_shim_stmt_more_results(s) } != 0
                    && unsafe { ffi::pdo_mysql_shim_stmt_next_result(s) } == 0
                {
                    unsafe { ffi::mysql_stmt_free_result(s) };
                }
            } else {
                if !c.is_null() {
                    while unsafe { ffi::mysql_more_results(c) } != 0 {
                        if unsafe { ffi::mysql_next_result(c) } != 0 {
                            break;
                        }
                        let res = unsafe { ffi::mysql_store_result(c) };
                        if !res.is_null() {
                            unsafe { ffi::mysql_free_result(res) };
                        }
                    }
                }
            }
        }
        if !s.is_null() {
            unsafe { ffi::mysql_stmt_close(s) };
            self.stmt.set(std::ptr::null_mut());
            // mysqlnd clears its error info per command; libmysql keeps
            // whatever the close left behind (2050 for a canceled row), so
            // record it as stale rather than let a later command report it
            if !c.is_null() {
                self.sh.stale_errno.set(unsafe { ffi::mysql_errno(c) });
            }
        }
        self.sh.flush_deferred();
    }
}

impl MysqlStmtState {
    /// `pdo_mysql_free_result`.
    fn free_result(&self) {
        if let Some(b) = self.bind.borrow_mut().take()
            && let Some(r) = b.result
        {
            unsafe { ffi::pdo_mysql_shim_result_free(r) };
        }
        if let Some(t) = self.result.borrow_mut().take()
            && !t.res.is_null()
        {
            unsafe { ffi::mysql_free_result(t.res) };
        }
    }

    fn bind_params(&self, vm: &mut Vm, st: &Stmt) -> bool {
        let h = self.stmt.get();
        let params = st.params.borrow().clone();
        // mysqlnd binds each value with its PHP type; EXEC_PRE runs before
        // this, which is why PDO_PARAM_LOB streams are already strings here
        let mut shim = Vec::with_capacity(params.len());
        // the payloads the bind takes pointers into; `Vec<u8>` rather than
        // `CString`, because a bound string may contain NUL bytes and the
        // shim passes a pointer plus an explicit length
        let mut owned: Vec<Vec<u8>> = Vec::with_capacity(params.len());
        for p in params.iter() {
            if !p.is_param {
                continue;
            }
            let v = match &p.value {
                Zval::Ref(r) => r.get(),
                v => v.clone(),
            };
            let (ty, lval, dval, str_) = match &v {
                Zval::Null => (ffi::SHIM_NULL, 0, 0.0, None),
                Zval::Long(l) => (ffi::SHIM_LONG, *l, 0.0, None),
                Zval::Double(d) => (ffi::SHIM_DOUBLE, 0, *d, None),
                Zval::Bool(b) => (ffi::SHIM_LONG, *b as i64, 0.0, None),
                _ => {
                    let Some(s) = vm.to_zstr(&v) else {
                        return false;
                    };
                    owned.push(s.as_bytes().to_vec());
                    (ffi::SHIM_STRING, 0, 0.0, Some(owned.len() - 1))
                }
            };
            let _ = ty;
            shim.push((ty, lval, dval, str_));
        }
        // a parameter index mysqlnd would reject
        for p in params.iter() {
            if p.is_param && (p.paramno < 0 && p.name.is_none()) {
                set_code(&st.error_code, b"HY093");
                return false;
            }
        }
        // a query with no placeholders rejects any bound parameter: the caller
        // gets `HY093` without a supplementary message, as mysqlnd's
        // `bind_one_parameter` reports an out-of-range `param_no`
        if params.iter().any(|p| p.is_param) && self.num_params.get() == 0 {
            set_code(&st.error_code, b"HY093");
            self.err.borrow_mut().code = 0;
            return false;
        }
        if shim.len() < self.num_params.get() {
            set_code(&st.error_code, b"HY093");
            return false;
        }
        // `mysqlnd_stmt_bind_one_param` rejects an index at or past the
        // statement's parameter count (CR_INVALID_PARAMETER_NO), which surfaces
        // as HY093 with no supplementary text
        if shim.len() > self.num_params.get() {
            set_code(&st.error_code, b"HY093");
            self.err.borrow_mut().code = 0;
            return false;
        }
        let raw: Vec<ffi::ShimParam> = shim
            .iter()
            .map(|&(ty, lval, dval, sidx)| ffi::ShimParam {
                ty,
                lval,
                dval,
                str_: sidx.map_or(std::ptr::null(), |i| owned[i].as_ptr() as *const c_char),
                len: sidx.map_or(0, |i| owned[i].len() as c_ulong),
            })
            .collect();
        let rc = {
            let q = self.query.borrow();
            unsafe {
                ffi::pdo_mysql_shim_stmt_execute(
                    h,
                    raw.as_ptr(),
                    raw.len() as c_uint,
                    q.as_ptr() as *const c_char,
                    q.len() as c_ulong,
                )
            }
        };
        if rc != 0 {
            record_error(&self.sh, Some(st));
            return false;
        }
        true
    }

    /// `pdo_mysql_stmt_after_execute_prepared`.
    fn after_execute(&self, st: &Stmt) -> bool {
        let h = self.stmt.get();
        let n = unsafe { ffi::mysql_stmt_field_count(h) } as usize;
        crate::builtins::pdo::set_column_count(st, n as i64);
        let meta = unsafe { ffi::mysql_stmt_result_metadata(h) };
        if meta.is_null() {
            // a rowset with no columns (INSERT/UPDATE): the previous result
            // set's description must not survive, or `columnCount()` would
            // still report it
            self.fields.borrow_mut().clear();
            crate::builtins::pdo::set_column_count(st, 0);
            let rc = unsafe { ffi::mysql_stmt_affected_rows(h) };
            if rc != u64::MAX {
                self.row_count.set(rc as i64);
                st.row_count.set(rc as i64);
            }
            return true;
        }
        *self.fields.borrow_mut() = read_fields(meta);
        crate::builtins::pdo::set_column_count(st, n as i64);
        unsafe { ffi::mysql_free_result(meta) };
        let r = unsafe { ffi::pdo_mysql_shim_result_new(h, n as c_uint) };
        if r.is_null() {
            record_error(&self.sh, Some(st));
            return false;
        }
        // `H->buffered` decides whether the whole set is read up front; the
        // shim's zero-length bindings report `MYSQL_DATA_TRUNCATED` for every
        // row and `mysql_stmt_fetch_column` reads the value, so buffering only
        // changes when the rows are pulled off the wire.
        if self.sh.buffered.get() && unsafe { ffi::mysql_stmt_store_result(h) } != 0 {
            unsafe { ffi::pdo_mysql_shim_result_free(r) };
            record_error(&self.sh, Some(st));
            return false;
        }
        // `pdo_mysql_stmt_set_row_count`
        self.set_row_count(st);
        *self.bind.borrow_mut() = Some(BinResult { result: Some(r) });
        true
    }

    /// `pdo_mysql_stmt_set_row_count`: the affected-row count, which after a
    /// buffered `mysql_stmt_store_result` is the result set's row count.
    fn set_row_count(&self, st: &Stmt) {
        let rc = unsafe { ffi::mysql_stmt_affected_rows(self.stmt.get()) };
        if rc != u64::MAX {
            self.row_count.set(rc as i64);
            st.row_count.set(rc as i64);
        }
    }

    /// `pdo_mysql_stmt_execute`'s emulated (text-protocol) path: expand the
    /// placeholders, `mysql_real_query`, then take the result set.
    fn execute_emulated(&self, vm: &mut Vm, st: &Stmt) -> bool {
        let query = self.query.borrow().clone();
        let sql = match mysql_parse_params(vm, st, &query, false) {
            Ok(Some(q)) => q,
            Ok(None) => self.query.borrow().clone(),
            Err(()) => {
                st.parse_failed.set(true);
                return false;
            }
        };
        if vm.exception.is_some() {
            return false;
        }
        *st.active_query.borrow_mut() = Some(sql.clone());
        let h = self.sh.server.get();
        let rc = unsafe {
            ffi::mysql_real_query(h, sql.as_ptr() as *const c_char, sql.len() as c_ulong)
        };
        if rc != 0 {
            record_error(&self.sh, Some(st));
            return false;
        }
        self.fill_from_result(st)
    }

    /// `pdo_mysql_fill_stmt_from_result`.
    fn fill_from_result(&self, st: &Stmt) -> bool {
        let h = self.sh.server.get();
        let rc = unsafe { ffi::mysql_affected_rows(h) };
        if rc != u64::MAX {
            // DML/DDL: the row count is all there is
            self.fields.borrow_mut().clear();
            crate::builtins::pdo::set_column_count(st, 0);
            self.row_count.set(rc as i64);
            st.row_count.set(rc as i64);
            self.next_rowset
                .set(unsafe { ffi::mysql_more_results(h) } != 0);
            return true;
        }
        let unbuffered = !self.sh.buffered.get();
        let res = if unbuffered {
            unsafe { ffi::mysql_use_result(h) }
        } else {
            unsafe { ffi::mysql_store_result(h) }
        };
        if res.is_null() {
            record_error(&self.sh, Some(st));
            return false;
        }
        let n = unsafe { ffi::pdo_mysql_shim_field_count(res) } as usize;
        let rows = unsafe { ffi::pdo_mysql_shim_num_rows(res) } as i64;
        self.row_count.set(rows);
        st.row_count.set(rows);
        *self.fields.borrow_mut() = read_fields(res);
        crate::builtins::pdo::set_column_count(st, n as i64);
        *self.result.borrow_mut() = Some(TextResult {
            res,
            unbuffered,
            nfields: n,
        });
        true
    }
}

/// A buffered/unbuffered `MYSQL_RES` row set (text protocol).
struct TextResult {
    res: *mut ffi::MysqlRes,
    unbuffered: bool,
    nfields: usize,
}

/// A prepared statement's binary-protocol row set.
struct BinResult {
    result: Option<*mut c_void>,
}

impl MysqlStmtState {
    /// `pdo_mysql_stmt_fetch` for the text protocol.
    fn fetch_text(&self, st: &Stmt) -> Option<()> {
        let guard = self.result.borrow();
        let t = guard.as_ref()?;
        let row = unsafe { ffi::mysql_fetch_row(t.res) };
        if row.is_null() {
            if t.unbuffered && unsafe { ffi::mysql_errno(self.sh.server.get()) } != 0 {
                drop(guard);
                record_error(&self.sh, Some(st));
            }
            return None;
        }
        let lengths = unsafe { ffi::mysql_fetch_lengths(t.res) };
        let native = !st.db.stringify.get();
        let fields = self.fields.borrow();
        let mut out = Vec::with_capacity(t.nfields);
        for i in 0..t.nfields {
            let p = unsafe { *row.add(i) };
            if p.is_null() {
                out.push(Zval::Null);
                continue;
            }
            let n = unsafe { *lengths.add(i) } as usize;
            let raw = unsafe { std::slice::from_raw_parts(p as *const u8, n) };
            let f = fields.get(i).cloned().unwrap_or_default();
            out.push(text_value(raw, &f, native));
        }
        drop(fields);
        drop(guard);
        *self.row.borrow_mut() = out;
        Some(())
    }

    /// `pdo_mysql_stmt_fetch` for the binary protocol.
    fn fetch_binary(&self, st: &Stmt) -> Option<()> {
        let guard = self.bind.borrow();
        let b = guard.as_ref()?;
        let r = b.result?;
        match unsafe { ffi::pdo_mysql_shim_result_fetch(r) } {
            0 => {}
            1 => {
                // the set is read out, so the connection is idle again
                self.sh.flush_deferred();
                return None;
            }
            _ => {
                drop(guard);
                record_error(&self.sh, Some(st));
                return None;
            }
        }
        let native = !st.db.stringify.get();
        let fields = self.fields.borrow();
        let n = fields.len();
        let mut out = Vec::with_capacity(n);
        for i in 0..n {
            let mut buf: *const c_char = std::ptr::null();
            let mut len: c_ulong = 0;
            let mut is_null: c_int = 0;
            if unsafe {
                ffi::pdo_mysql_shim_result_column(r, i as c_uint, &mut buf, &mut len, &mut is_null)
            } != 0
            {
                drop(fields);
                drop(guard);
                record_error(&self.sh, Some(st));
                return None;
            }
            if is_null != 0 {
                out.push(Zval::Null);
                continue;
            }
            let raw = if buf.is_null() {
                &[][..]
            } else {
                unsafe { std::slice::from_raw_parts(buf.cast::<u8>(), len as usize) }
            };
            out.push(binary_value(raw, &fields[i], native));
        }
        drop(fields);
        drop(guard);
        *self.row.borrow_mut() = out;
        Some(())
    }
}

impl PdoStmt for MysqlStmtState {
    fn execute(&self, vm: &mut Vm, st: &Stmt) -> bool {
        // `pdo_mysql_stmt_execute`: free the previous row set first
        self.free_result();
        self.sh.flush_deferred();
        self.done.set(false);
        // mysqlnd resets its error info per command; remember what libmysql is
        // still carrying so a later probe does not read it as new
        let c = self.sh.server.get();
        if !c.is_null() {
            self.sh.stale_errno.set(unsafe { ffi::mysql_errno(c) });
        }
        if self.emulated.get() {
            return self.execute_emulated(vm, st);
        }
        if self.stmt.get().is_null() {
            // a native prepare whose protocol fell back to emulation
            return self.execute_emulated(vm, st);
        }
        // `stmt->bound_params` too small for the placeholders
        let bound = st.params.borrow().iter().filter(|p| p.is_param).count();
        if bound < self.num_params.get() {
            set_code(&st.error_code, b"HY093");
            return false;
        }
        if !self.bind_params(vm, st) {
            return false;
        }
        self.after_execute(st)
    }

    fn fetch(&self, _vm: &mut Vm, st: &Stmt) -> Option<Vec<Zval>> {
        if self.done.get() {
            return None;
        }
        let ok = if self.bind.borrow().is_some() {
            self.fetch_binary(st)
        } else if self.result.borrow().is_some() {
            self.fetch_text(st)
        } else {
            None
        };
        // `S->done` is *not* set at EOF: only `cursor_closer`, a failed
        // `next_rowset` or destruction consume the remaining rowsets
        ok?;
        Some(self.row.borrow().clone())
    }

    fn describe(&self, col: usize) -> Option<ZStr> {
        let fields = self.fields.borrow();
        let f = fields.get(col)?;
        if self.sh.fetch_table_names.get() {
            let mut n = f.table.clone();
            n.push(b'.');
            n.extend_from_slice(&f.name);
            return Some(ZStr::new(n));
        }
        Some(ZStr::new(f.name.clone()))
    }

    fn describe_maxlen(&self, col: usize) -> i64 {
        // `pdo_mysql_stmt_describe`: `cols[i].maxlen = S->fields[i].length`
        self.fields
            .borrow()
            .get(col)
            .map_or(-1, |f| f.length as i64)
    }

    fn describe_precision(&self, col: usize) -> i64 {
        // `cols[i].precision = S->fields[i].decimals`
        self.fields
            .borrow()
            .get(col)
            .map_or(0, |f| f.decimals as i64)
    }

    fn column_count(&self) -> i64 {
        // `mysql_stmt_field_count` is the *pending* result set's count, which
        // `S->fields` mirrors only after the metadata has been read; an
        // INSERT/UPDATE rowset therefore reports 0 even while an earlier
        // SELECT's fields are still described
        let h = self.stmt.get();
        if h.is_null() {
            return self.fields.borrow().len() as i64;
        }
        (unsafe { ffi::mysql_stmt_field_count(h) }) as i64
    }
    fn row_count(&self) -> i64 {
        self.row_count.get()
    }

    fn close_cursor(&self) {
        self.close_cursor_checked_inner(None);
    }

    fn close_cursor_checked(&self, st: &Stmt) -> bool {
        self.close_cursor_checked_inner(Some(st))
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn owns_err(&self) -> bool {
        true
    }

    fn fetch_err(&self) -> Option<(i64, Vec<u8>)> {
        // `S->einfo`: set by the last statement-level error, which survives a
        // later connection-level one
        let e = self.err.borrow();
        if e.code != 0 {
            Some((e.code as i64, e.msg.clone()))
        } else {
            None
        }
    }

    /// `pdo_mysql_stmt_cursor_closer`: a *failed* `mysql_next_result` is
    /// reported, so the caller returns false with the statement's error.
    fn column_meta(&self, _vm: &mut Vm, st: &Stmt, col: usize) -> Option<ZArray> {
        let has_result = self.bind.borrow().is_some() || self.result.borrow().is_some();
        if !has_result || col >= self.fields.borrow().len() {
            record_error(&self.sh, Some(st));
            return None;
        }
        let f = self.fields.borrow()[col].clone();
        let mut a = ZArray::new();
        let mut flags = ZArray::new();
        if let Some(d) = &f.def {
            a.set(Key::from("mysql:def"), Zval::Str(ZStr::new(d.clone())));
        }
        if f.flags & ffi::NOT_NULL_FLAG != 0 {
            flags.push(Zval::from("not_null"));
        }
        if f.flags & ffi::PRI_KEY_FLAG != 0 {
            flags.push(Zval::from("primary_key"));
        }
        if f.flags & ffi::MULTIPLE_KEY_FLAG != 0 {
            flags.push(Zval::from("multiple_key"));
        }
        if f.flags & ffi::UNIQUE_KEY_FLAG != 0 {
            flags.push(Zval::from("unique_key"));
        }
        if f.flags & ffi::BLOB_FLAG != 0 {
            flags.push(Zval::from("blob"));
        }
        if let Some(name) = native_type_name(f.ty) {
            a.set(Key::from("native_type"), Zval::from(name));
        }
        let pdo_type = match f.ty {
            ty::BIT | ty::YEAR | ty::TINY | ty::SHORT | ty::INT24 | ty::LONG | ty::LONGLONG => {
                pdo::param::INT
            }
            _ => pdo::param::STR,
        };
        a.set(Key::from("pdo_type"), Zval::Long(pdo_type));
        a.set(Key::from("flags"), Zval::arr(flags));
        a.set(Key::from("table"), Zval::Str(ZStr::new(f.table.clone())));
        // `pdo_mysql_stmt_describe` puts the field width and scale in the
        // column description, which Zend then copies into the stock items;
        // `pdo::get_column_meta` fills those only when the driver left them
        // out, so supplying them here is what keeps `len`/`precision` right.
        a.set(Key::from("name"), Zval::Str(ZStr::new(f.name.clone())));
        a.set(Key::from("len"), Zval::Long(f.length as i64));
        a.set(Key::from("precision"), Zval::Long(f.decimals as i64));
        let _ = st;
        Some(a)
    }

    fn get_attribute(&self, _vm: &mut Vm, _attr: i64) -> Option<Zval> {
        // `mysql_stmt_methods` has no get_attr
        None
    }

    fn set_attribute(&self, _vm: &mut Vm, _attr: i64, _v: &Zval) -> bool {
        // `mysql_stmt_methods` has no set_attr
        false
    }

    /// `pdo_mysql_stmt_param_hook`'s `PDO_PARAM_EVT_EXEC_PRE` for
    /// `PDO::PARAM_LOB`: a stream becomes its whole contents, in place.
    fn exec_pre(&self, vm: &mut Vm, st: &Stmt) -> bool {
        let params = st.params.borrow().clone();
        for (index, p) in params.iter().enumerate() {
            if !p.is_param {
                continue;
            }
            let v = match &p.value {
                Zval::Ref(r) => r.get(),
                v => v.clone(),
            };
            // a NULL value takes the NULL branch before the type switch
            if v.is_null() || p.param_type & 0xff != pdo::param::LOB {
                continue;
            }
            let Zval::Resource(res) = &v else {
                continue;
            };
            let Some(mut s) = crate::resource::stream_of_resource(vm, res) else {
                pdo::raise_impl_error(
                    vm,
                    &st.db,
                    Some(st),
                    b"HY105",
                    Some("Expected a stream resource"),
                );
                return false;
            };
            let mut data = Vec::new();
            while let Some(b) = s.read_some(8192, vm) {
                if b.is_empty() {
                    break;
                }
                data.extend_from_slice(&b);
            }
            if let Zval::Ref(r) = &p.value {
                r.set(Zval::Str(ZStr::new(data)));
            } else {
                st.params.borrow_mut()[index].value = Zval::Str(ZStr::new(data));
            }
        }
        true
    }

    fn has_next_rowset(&self) -> bool {
        true
    }

    fn next_rowset(&self, _vm: &mut Vm, st: &Stmt) -> bool {
        // `pdo_mysql_stmt_next_rowset`
        self.free_result();
        let h = self.stmt.get();
        if !h.is_null() {
            unsafe { ffi::mysql_stmt_free_result(h) };
            // as above: a non-zero return is either the end of the chain or an
            // error; only an error sets the error info
            if unsafe { ffi::pdo_mysql_shim_stmt_next_result(h) } != 0 {
                if unsafe { ffi::mysql_stmt_errno(h) } != 0
                    || unsafe { ffi::mysql_errno(self.sh.server.get()) } != 0
                {
                    record_error(&self.sh, Some(st));
                }
                self.done.set(true);
                return false;
            }
            return self.after_execute(st);
        }
        let c = self.sh.server.get();
        // `mysql_next_result` returns -1 at the end of the chain and >0 on
        // error; only 0 means "another result set is ready"
        let nr = unsafe { ffi::mysql_next_result(c) };
        if nr != 0 {
            if unsafe { ffi::mysql_errno(c) } != 0 {
                record_error(&self.sh, Some(st));
            }
            self.done.set(true);
            return false;
        }
        self.fill_from_result(st)
    }
}

impl MysqlStmtState {
    fn close_cursor_checked_inner(&self, st: Option<&Stmt>) -> bool {
        self.done.set(true);
        self.free_result();
        let h = self.stmt.get();
        if !h.is_null() {
            unsafe { ffi::mysql_stmt_free_result(h) };
        }
        let c = self.sh.server.get();
        if !c.is_null() {
            while unsafe { ffi::mysql_more_results(c) } != 0 {
                if unsafe { ffi::mysql_next_result(c) } != 0 {
                    if let Some(st) = st {
                        record_error(&self.sh, Some(st));
                    }
                    return false;
                }
                let res = unsafe { ffi::mysql_store_result(c) };
                if !res.is_null() {
                    unsafe { ffi::mysql_free_result(res) };
                }
            }
        }
        self.sh.flush_deferred();
        true
    }
}

/// `type_to_name_native` (mysql_stmt.c).
fn native_type_name(t: c_uint) -> Option<&'static str> {
    Some(match t {
        ty::STRING => "STRING",
        ty::VAR_STRING => "VAR_STRING",
        ty::TINY => "TINY",
        ty::BIT => "BIT",
        ty::SHORT => "SHORT",
        ty::LONG => "LONG",
        ty::LONGLONG => "LONGLONG",
        ty::INT24 => "INT24",
        ty::FLOAT => "FLOAT",
        ty::DOUBLE => "DOUBLE",
        ty::DECIMAL => "DECIMAL",
        ty::NEWDECIMAL => "NEWDECIMAL",
        ty::GEOMETRY => "GEOMETRY",
        ty::TIMESTAMP => "TIMESTAMP",
        ty::YEAR => "YEAR",
        ty::SET => "SET",
        ty::ENUM => "ENUM",
        ty::DATE => "DATE",
        ty::NEWDATE => "NEWDATE",
        ty::VECTOR => "VECTOR",
        ty::JSON => "JSON",
        ty::TIME => "TIME",
        ty::DATETIME => "DATETIME",
        ty::TINY_BLOB => "TINY_BLOB",
        ty::MEDIUM_BLOB => "MEDIUM_BLOB",
        ty::LONG_BLOB => "LONG_BLOB",
        ty::BLOB => "BLOB",
        ty::NULL => "NULL",
        _ => return None,
    })
}

// ---- Pdo\Mysql objects -------------------------------------------------------

fn db_this(vm: &mut Vm) -> Option<(crate::object::ZObj, Rc<Db>)> {
    let o = this_obj(vm)?;
    let db = o.native::<pdo::DbObj, _>(|d| d.d.clone())?;
    Some((o, db))
}

fn mysql_handle(db: &Rc<Db>) -> Option<Rc<MysqlDb>> {
    let d = db.driver()?;
    let drv = d.as_any().downcast_ref::<MysqlDriver>()?;
    Some(drv.sh.clone())
}

/// `Pdo\Mysql::getWarningCount` (pdo_mysql.c).
fn get_warning_count(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some((o, db)) = db_this(vm) else {
        return Zval::Null;
    };
    if db.driver.borrow().is_none() {
        vm.throw_error(
            "Error",
            format!("{} object is uninitialized", o.ce().name.to_string_lossy()),
        );
        return Zval::Null;
    }
    match mysql_handle(&db) {
        Some(sh) => Zval::Long(sh.warning_count() as i64),
        None => Zval::Long(0),
    }
}

/// The `Pdo\Mysql` class registration: inherits the PDO handlers.
pub static PDO_MYSQL: BuiltinClass = BuiltinClass {
    name: "pdo\\mysql",
    methods: &[("getwarningcount", get_warning_count)],
    create: Some(pdo::create_db),
    no_new: false,
    no_clone: true,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

impl crate::object::NativeData for MysqlStmtState {
    fn trace(&self, visit: &mut dyn FnMut(&Zval)) {
        for v in self.row.borrow().iter() {
            visit(v);
        }
    }
}

impl crate::object::NativeData for MysqlDriver {
    fn trace(&self, visit: &mut dyn FnMut(&Zval)) {
        let _ = visit; // Native handles only; shared DB callbacks belong to the DB object.
    }
}
