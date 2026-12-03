//! The `libpq` surface both PostgreSQL extensions call: the `PQ*`/`lo_*`
//! declarations, the object-id and status constants, and the two error-text
//! helpers `ext/pgsql` and `ext/pdo_pgsql` share.
//!
//! The library is Homebrew's `libpq.5.dylib`, the one the reference PHP links
//! (`build.rs` sets the link search path once for both extensions).
//!
//! `builtins/pdo_pgsql.rs` still carries its own private copy of a few of
//! these declarations; it is frozen for this round and should adopt this
//! module when it is next touched.

use std::ffi::{CStr, c_char, c_int, c_uint, c_void};

pub type PGconn = c_void;
pub type PGresult = c_void;

/// `PGnotify` (libpq-fe.h).
#[repr(C)]
pub struct PgNotify {
    pub relname: *mut c_char,
    pub be_pid: c_int,
    pub extra: *mut c_char,
    pub next: *mut PgNotify,
}

unsafe extern "C" {
    pub fn PQconnectdb(conninfo: *const c_char) -> *mut PGconn;
    pub fn PQconnectStart(conninfo: *const c_char) -> *mut PGconn;
    pub fn PQconnectPoll(conn: *mut PGconn) -> c_int;
    pub fn PQstatus(conn: *const PGconn) -> c_int;
    pub fn PQerrorMessage(conn: *const PGconn) -> *mut c_char;
    pub fn PQfinish(conn: *mut PGconn);
    pub fn PQreset(conn: *mut PGconn);
    pub fn PQdb(conn: *const PGconn) -> *mut c_char;
    pub fn PQhost(conn: *const PGconn) -> *mut c_char;
    pub fn PQport(conn: *const PGconn) -> *mut c_char;
    pub fn PQoptions(conn: *const PGconn) -> *mut c_char;
    pub fn PQtty(conn: *const PGconn) -> *mut c_char;
    pub fn PQprotocolVersion(conn: *const PGconn) -> c_int;
    pub fn PQserverVersion(conn: *const PGconn) -> c_int;
    pub fn PQparameterStatus(conn: *const PGconn, param_name: *const c_char) -> *const c_char;
    pub fn PQbackendPID(conn: *const PGconn) -> c_int;
    pub fn PQtransactionStatus(conn: *const PGconn) -> c_int;
    pub fn PQsocket(conn: *const PGconn) -> c_int;
    pub fn PQsocketPoll(socket: c_int, read: c_int, write: c_int, timeout: i64) -> c_int;
    pub fn PQconsumeInput(conn: *mut PGconn) -> c_int;
    pub fn PQnotifies(conn: *mut PGconn) -> *mut PgNotify;
    pub fn PQsetnonblocking(conn: *mut PGconn, arg: c_int) -> c_int;
    pub fn PQisnonblocking(conn: *const PGconn) -> c_int;
    pub fn PQflush(conn: *mut PGconn) -> c_int;
    pub fn PQisBusy(conn: *mut PGconn) -> c_int;
    pub fn PQgetCancel(conn: *mut PGconn) -> *mut c_void;
    pub fn PQfreeCancel(cancel: *mut c_void);
    pub fn PQcancel(cancel: *mut c_void, errbuf: *mut c_char, errbufsize: c_int) -> c_int;
    pub fn PQsetNoticeProcessor(
        conn: *mut PGconn,
        proc_: Option<unsafe extern "C" fn(*mut c_void, *const c_char)>,
        arg: *mut c_void,
    ) -> Option<unsafe extern "C" fn(*mut c_void, *const c_char)>;
    pub fn PQtrace(conn: *mut PGconn, debug_port: *mut libc::FILE);
    pub fn PQuntrace(conn: *mut PGconn);
    pub fn PQsetTraceFlags(conn: *mut PGconn, flags: c_int);
    pub fn PQsetErrorVerbosity(conn: *mut PGconn, verbosity: c_int) -> c_int;
    pub fn PQsetErrorContextVisibility(conn: *mut PGconn, visibility: c_int) -> c_int;
    pub fn PQclientEncoding(conn: *const PGconn) -> c_int;
    pub fn PQsetClientEncoding(conn: *mut PGconn, encoding: *const c_char) -> c_int;
    pub fn pg_encoding_to_char(encoding: c_int) -> *const c_char;
    pub fn PQlibVersion() -> c_int;
    pub fn PQencryptPasswordConn(
        conn: *mut PGconn,
        passwd: *const c_char,
        user: *const c_char,
        algorithm: *const c_char,
    ) -> *mut c_char;
    pub fn PQchangePassword(
        conn: *mut PGconn,
        user: *const c_char,
        passwd: *const c_char,
    ) -> *mut PGresult;
    pub fn PQescapeLiteral(conn: *mut PGconn, s: *const c_char, len: usize) -> *mut c_char;
    pub fn PQescapeIdentifier(conn: *mut PGconn, s: *const c_char, len: usize) -> *mut c_char;
    pub fn PQescapeStringConn(
        conn: *mut PGconn,
        to: *mut c_char,
        from: *const c_char,
        length: usize,
        error: *mut c_int,
    ) -> usize;
    pub fn PQescapeString(to: *mut c_char, from: *const c_char, length: usize) -> usize;
    pub fn PQescapeByteaConn(
        conn: *mut PGconn,
        from: *const u8,
        from_length: usize,
        to_length: *mut usize,
    ) -> *mut u8;
    pub fn PQescapeBytea(from: *const u8, from_length: usize, to_length: *mut usize) -> *mut u8;
    pub fn PQunescapeBytea(s: *const u8, retbuflen: *mut usize) -> *mut u8;
    pub fn PQfreemem(ptr: *mut c_void);

    pub fn PQexec(conn: *mut PGconn, query: *const c_char) -> *mut PGresult;
    pub fn PQexecParams(
        conn: *mut PGconn,
        command: *const c_char,
        n_params: c_int,
        param_types: *const c_uint,
        param_values: *const *const c_char,
        param_lengths: *const c_int,
        param_formats: *const c_int,
        result_format: c_int,
    ) -> *mut PGresult;
    pub fn PQprepare(
        conn: *mut PGconn,
        stmt_name: *const c_char,
        query: *const c_char,
        n_params: c_int,
        param_types: *const c_uint,
    ) -> *mut PGresult;
    pub fn PQexecPrepared(
        conn: *mut PGconn,
        stmt_name: *const c_char,
        n_params: c_int,
        param_values: *const *const c_char,
        param_lengths: *const c_int,
        param_formats: *const c_int,
        result_format: c_int,
    ) -> *mut PGresult;
    pub fn PQsendQuery(conn: *mut PGconn, query: *const c_char) -> c_int;
    pub fn PQsendQueryParams(
        conn: *mut PGconn,
        command: *const c_char,
        n_params: c_int,
        param_types: *const c_uint,
        param_values: *const *const c_char,
        param_lengths: *const c_int,
        param_formats: *const c_int,
        result_format: c_int,
    ) -> c_int;
    pub fn PQsendPrepare(
        conn: *mut PGconn,
        stmt_name: *const c_char,
        query: *const c_char,
        n_params: c_int,
        param_types: *const c_uint,
    ) -> c_int;
    pub fn PQsendQueryPrepared(
        conn: *mut PGconn,
        stmt_name: *const c_char,
        n_params: c_int,
        param_values: *const *const c_char,
        param_lengths: *const c_int,
        param_formats: *const c_int,
        result_format: c_int,
    ) -> c_int;
    pub fn PQgetResult(conn: *mut PGconn) -> *mut PGresult;
    pub fn PQresultStatus(res: *const PGresult) -> c_int;
    pub fn PQresultErrorMessage(res: *const PGresult) -> *mut c_char;
    pub fn PQresultErrorField(res: *const PGresult, fieldcode: c_int) -> *const c_char;
    pub fn PQresultMemorySize(res: *const PGresult) -> usize;
    pub fn PQclear(res: *mut PGresult);
    pub fn PQntuples(res: *const PGresult) -> c_int;
    pub fn PQnfields(res: *const PGresult) -> c_int;
    pub fn PQfname(res: *const PGresult, field_num: c_int) -> *mut c_char;
    pub fn PQfnumber(res: *const PGresult, field_name: *const c_char) -> c_int;
    pub fn PQftype(res: *const PGresult, field_num: c_int) -> c_uint;
    pub fn PQfsize(res: *const PGresult, field_num: c_int) -> c_int;
    pub fn PQftable(res: *const PGresult, field_num: c_int) -> c_uint;
    pub fn PQgetvalue(res: *const PGresult, tup_num: c_int, field_num: c_int) -> *mut c_char;
    pub fn PQgetlength(res: *const PGresult, tup_num: c_int, field_num: c_int) -> c_int;
    pub fn PQgetisnull(res: *const PGresult, tup_num: c_int, field_num: c_int) -> c_int;
    pub fn PQcmdTuples(res: *mut PGresult) -> *mut c_char;
    pub fn PQcmdStatus(res: *mut PGresult) -> *mut c_char;
    pub fn PQoidValue(res: *const PGresult) -> c_uint;
    pub fn PQgetCopyData(conn: *mut PGconn, buffer: *mut *mut c_char, async_: c_int) -> c_int;
    pub fn PQputCopyData(conn: *mut PGconn, buffer: *const c_char, nbytes: c_int) -> c_int;
    pub fn PQputCopyEnd(conn: *mut PGconn, errormsg: *const c_char) -> c_int;
    pub fn PQputline(conn: *mut PGconn, string: *const c_char) -> c_int;
    pub fn PQendcopy(conn: *mut PGconn) -> c_int;
    pub fn PQclosePrepared(conn: *mut PGconn, stmt: *const c_char) -> *mut PGresult;
    pub fn PQsetChunkedRowsMode(conn: *mut PGconn, chunkSize: c_int) -> c_int;

    pub fn lo_creat(conn: *mut PGconn, mode: c_int) -> c_uint;
    pub fn lo_create(conn: *mut PGconn, lobjId: c_uint) -> c_uint;
    pub fn lo_open(conn: *mut PGconn, lobjId: c_uint, mode: c_int) -> c_int;
    pub fn lo_close(conn: *mut PGconn, fd: c_int) -> c_int;
    pub fn lo_read(conn: *mut PGconn, fd: c_int, buf: *mut c_char, len: usize) -> c_int;
    pub fn lo_write(conn: *mut PGconn, fd: c_int, buf: *const c_char, len: usize) -> c_int;
    pub fn lo_lseek(conn: *mut PGconn, fd: c_int, offset: c_int, whence: c_int) -> c_int;
    pub fn lo_lseek64(conn: *mut PGconn, fd: c_int, offset: i64, whence: c_int) -> i64;
    pub fn lo_tell(conn: *mut PGconn, fd: c_int) -> c_int;
    pub fn lo_tell64(conn: *mut PGconn, fd: c_int) -> i64;
    pub fn lo_truncate(conn: *mut PGconn, fd: c_int, len: usize) -> c_int;
    pub fn lo_truncate64(conn: *mut PGconn, fd: c_int, len: i64) -> c_int;
    pub fn lo_unlink(conn: *mut PGconn, lobjId: c_uint) -> c_int;
    pub fn lo_import(conn: *mut PGconn, filename: *const c_char) -> c_uint;
    pub fn lo_import_with_oid(conn: *mut PGconn, filename: *const c_char, lobjId: c_uint)
    -> c_uint;
    pub fn lo_export(conn: *mut PGconn, lobjId: c_uint, filename: *const c_char) -> c_int;
}

// ---- ConnStatusType / ExecStatusType / PQconninfoOption limits ----------------

pub const CONNECTION_OK: c_int = 0;
pub const CONNECTION_BAD: c_int = 1;

pub const PGRES_EMPTY_QUERY: c_int = 0;
pub const PGRES_COMMAND_OK: c_int = 1;
pub const PGRES_TUPLES_OK: c_int = 2;
pub const PGRES_COPY_OUT: c_int = 3;
pub const PGRES_COPY_IN: c_int = 4;
pub const PGRES_BAD_RESPONSE: c_int = 5;
pub const PGRES_NONFATAL_ERROR: c_int = 6;
pub const PGRES_FATAL_ERROR: c_int = 7;
pub const PGRES_SINGLE_TUPLE: c_int = 9;
pub const PGRES_TUPLES_CHUNK: c_int = 12;

pub const PQTRANS_IDLE: c_int = 0;
pub const PQTRANS_ACTIVE: c_int = 1;
pub const PQTRANS_INTRANS: c_int = 2;
pub const PQTRANS_INERROR: c_int = 3;

/// `PG_DIAG_*` field codes (`postgres_ext.h`).
pub const PG_DIAG_SEVERITY: c_int = b'S' as c_int;
pub const PG_DIAG_SEVERITY_NONLOCALIZED: c_int = b'V' as c_int;
pub const PG_DIAG_SQLSTATE: c_int = b'C' as c_int;
pub const PG_DIAG_MESSAGE_PRIMARY: c_int = b'M' as c_int;
pub const PG_DIAG_MESSAGE_DETAIL: c_int = b'D' as c_int;
pub const PG_DIAG_MESSAGE_HINT: c_int = b'H' as c_int;
pub const PG_DIAG_STATEMENT_POSITION: c_int = b'P' as c_int;
pub const PG_DIAG_INTERNAL_POSITION: c_int = b'p' as c_int;
pub const PG_DIAG_INTERNAL_QUERY: c_int = b'q' as c_int;
pub const PG_DIAG_CONTEXT: c_int = b'W' as c_int;
pub const PG_DIAG_SCHEMA_NAME: c_int = b's' as c_int;
pub const PG_DIAG_TABLE_NAME: c_int = b't' as c_int;
pub const PG_DIAG_COLUMN_NAME: c_int = b'c' as c_int;
pub const PG_DIAG_DATATYPE_NAME: c_int = b'd' as c_int;
pub const PG_DIAG_CONSTRAINT_NAME: c_int = b'n' as c_int;
pub const PG_DIAG_SOURCE_FILE: c_int = b'F' as c_int;
pub const PG_DIAG_SOURCE_LINE: c_int = b'L' as c_int;
pub const PG_DIAG_SOURCE_FUNCTION: c_int = b'R' as c_int;

pub const INV_WRITE: c_int = 0x0002_0000;
pub const INV_READ: c_int = 0x0004_0000;

/// The OID of the boolean/bytea/... base types `pg_convert` recognises.
pub const BOOLOID: c_uint = 16;
pub const BYTEAOID: c_uint = 17;

// ---- text helpers -------------------------------------------------------------

/// Bytes of a C string, empty for NULL (`PQerrorMessage` tolerates NULL).
pub(crate) fn cstr(p: *const c_char) -> Vec<u8> {
    if p.is_null() {
        Vec::new()
    } else {
        unsafe { CStr::from_ptr(p) }.to_bytes().to_vec()
    }
}

/// A NUL-free copy of `s` for a `*const c_char` argument. An interior NUL
/// truncates, as `ZSTR_VAL` would have the C side see.
pub fn cstring(s: &[u8]) -> std::ffi::CString {
    std::ffi::CString::new(s.split(|&b| b == 0).next().unwrap_or(&[])).unwrap_or_default()
}

/// `_php_pgsql_trim_message` / `_pdo_pgsql_trim_message`: drop the trailing
/// newline(s) libpq appends, and the lone `\n.` after them.
pub fn trim_message(msg: &[u8]) -> Vec<u8> {
    if msg.is_empty() {
        return Vec::new();
    }
    let mut i = msg.len() - 1;
    if i > 1 && (msg[i - 1] == b'\r' || msg[i - 1] == b'\n') && msg[i] == b'.' {
        i -= 1;
    }
    while i > 0 && (msg[i] == b'\r' || msg[i] == b'\n') {
        i -= 1;
    }
    msg[..=i].to_vec()
}

/// `PQerrorMessage(conn)` trimmed for a warning. A NULL connection reports "".
pub(crate) fn conn_error(conn: *mut PGconn) -> Vec<u8> {
    if conn.is_null() {
        return Vec::new();
    }
    trim_message(&cstr(unsafe { PQerrorMessage(conn) }))
}

/// `php_libpq_version` (`"%d.%d"` since PostgreSQL 10).
pub fn libpq_version_string() -> String {
    let version = unsafe { PQlibVersion() };
    let major = version / 10000;
    if major >= 10 {
        format!("{}.{}", major, version % 10000)
    } else {
        format!("{}.{}.{}", major, version / 100 % 100, version % 100)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The C helper's two trimming rules, checked against the C code's
    /// `size_t i = strlen(message)` formulation.
    #[test]
    fn trims_trailing_newlines() {
        assert_eq!(trim_message(b"ERROR: boom\n"), b"ERROR: boom");
        assert_eq!(trim_message(b"ERROR: boom\n\n"), b"ERROR: boom");
        // the trailing "\n." pair loses both bytes
        assert_eq!(trim_message(b"ERROR: boom\n."), b"ERROR: boom");
        assert_eq!(trim_message(b"ab\n\n."), b"ab");
        assert_eq!(trim_message(b""), b"");
        assert_eq!(trim_message(b"x"), b"x");
        // a message that is only terminators keeps one byte
        assert_eq!(trim_message(b"\n\n"), b"\n");
        // "\n." is too short for the first rule (i > 2 fails at len 2)
        assert_eq!(trim_message(b"\n."), b"\n.");
    }

    #[test]
    fn libpq_version_is_installed() {
        let v = libpq_version_string();
        assert!(v.starts_with("1"), "{v}");
        assert!(!v.ends_with('.'), "{v}");
    }
}
