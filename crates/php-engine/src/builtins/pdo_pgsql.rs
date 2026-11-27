//! ext/pdo_pgsql (`pgsql_driver.c`, `pgsql_statement.c`, `pdo_pgsql.c`): the
//! PDO driver boundary over the same `libpq.5.dylib` the reference PHP links
//! (`build.rs` points the linker at Homebrew's copy).
//!
//! PDO's C side normally owns the placeholder machinery (`pdo_parse_params`)
//! and the driver method dispatch; here the scan/rewrite (`build_plan`) lives
//! in this module, because the pgsql scanner (dollar quoting, `??` escapes,
//! `E''` strings) is driver-specific behaviour.

use crate::args::Arguments as CallArgs;
use std::any::Any;
use std::cell::{Cell, RefCell};
use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_int, c_uint, c_void};
use std::rc::{Rc, Weak};

use super::pdo::{self, BoundParam, Db, PdoDriver, PdoStmt, Stmt};
use super::{arg, has_arg, this_obj};
use crate::array::{Key, ZArray};
use crate::vm::Vm;
use crate::vm::ops::to_long;
use crate::zval::{ZStr, Zval};

// ---- libpq ------------------------------------------------------------------

pub type PGconn = c_void;
pub type PGresult = c_void;

#[repr(C)]
struct PgNotify {
    relname: *mut c_char,
    be_pid: c_int,
    extra: *mut c_char,
    next: *mut PgNotify,
}

unsafe extern "C" {
    fn PQconnectdb(conninfo: *const c_char) -> *mut PGconn;
    fn PQstatus(conn: *const PGconn) -> c_int;
    fn PQerrorMessage(conn: *const PGconn) -> *mut c_char;
    fn PQfinish(conn: *mut PGconn);
    fn PQexec(conn: *mut PGconn, query: *const c_char) -> *mut PGresult;
    fn PQexecParams(
        conn: *mut PGconn,
        command: *const c_char,
        n_params: c_int,
        param_types: *const c_uint,
        param_values: *const *const c_char,
        param_lengths: *const c_int,
        param_formats: *const c_int,
        result_format: c_int,
    ) -> *mut PGresult;
    fn PQprepare(
        conn: *mut PGconn,
        stmt_name: *const c_char,
        query: *const c_char,
        n_params: c_int,
        param_types: *const c_uint,
    ) -> *mut PGresult;
    fn PQexecPrepared(
        conn: *mut PGconn,
        stmt_name: *const c_char,
        n_params: c_int,
        param_values: *const *const c_char,
        param_lengths: *const c_int,
        param_formats: *const c_int,
        result_format: c_int,
    ) -> *mut PGresult;
    fn PQsendQuery(conn: *mut PGconn, query: *const c_char) -> c_int;
    fn PQsendQueryParams(
        conn: *mut PGconn,
        command: *const c_char,
        n_params: c_int,
        param_types: *const c_uint,
        param_values: *const *const c_char,
        param_lengths: *const c_int,
        param_formats: *const c_int,
        result_format: c_int,
    ) -> c_int;
    fn PQsendQueryPrepared(
        conn: *mut PGconn,
        stmt_name: *const c_char,
        n_params: c_int,
        param_values: *const *const c_char,
        param_lengths: *const c_int,
        param_formats: *const c_int,
        result_format: c_int,
    ) -> c_int;
    fn PQsetSingleRowMode(conn: *mut PGconn) -> c_int;
    fn PQgetResult(conn: *mut PGconn) -> *mut PGresult;
    fn PQresultStatus(res: *const PGresult) -> c_int;
    fn PQresultErrorField(res: *const PGresult, fieldcode: c_int) -> *const c_char;
    fn PQclear(res: *mut PGresult);
    fn PQntuples(res: *const PGresult) -> c_int;
    fn PQnfields(res: *const PGresult) -> c_int;
    fn PQfname(res: *const PGresult, field_num: c_int) -> *mut c_char;
    fn PQftype(res: *const PGresult, field_num: c_int) -> c_uint;
    fn PQfsize(res: *const PGresult, field_num: c_int) -> c_int;
    fn PQfmod(res: *const PGresult, field_num: c_int) -> c_int;
    fn PQftable(res: *const PGresult, field_num: c_int) -> c_uint;
    fn PQgetvalue(res: *const PGresult, tup_num: c_int, field_num: c_int) -> *mut c_char;
    fn PQgetlength(res: *const PGresult, tup_num: c_int, field_num: c_int) -> c_int;
    fn PQgetisnull(res: *const PGresult, tup_num: c_int, field_num: c_int) -> c_int;
    fn PQcmdTuples(res: *mut PGresult) -> *mut c_char;
    fn PQparameterStatus(conn: *const PGconn, param_name: *const c_char) -> *const c_char;
    fn PQbackendPID(conn: *const PGconn) -> c_int;
    fn PQtransactionStatus(conn: *const PGconn) -> c_int;
    fn PQsetNoticeProcessor(
        conn: *mut PGconn,
        proc_: Option<unsafe extern "C" fn(*mut c_void, *const c_char)>,
        arg: *mut c_void,
    ) -> Option<unsafe extern "C" fn(*mut c_void, *const c_char)>;
    fn PQconsumeInput(conn: *mut PGconn) -> c_int;
    fn PQnotifies(conn: *mut PGconn) -> *mut PgNotify;
    fn PQsocket(conn: *const PGconn) -> c_int;
    fn PQescapeIdentifier(conn: *mut PGconn, s: *const c_char, len: usize) -> *mut c_char;
    fn PQescapeStringConn(
        conn: *mut PGconn,
        to: *mut c_char,
        from: *const c_char,
        length: usize,
        error: *mut c_int,
    ) -> usize;
    fn PQescapeByteaConn(
        conn: *mut PGconn,
        from: *const u8,
        from_length: usize,
        to_length: *mut usize,
    ) -> *mut u8;
    fn PQunescapeBytea(str: *const u8, retbuflen: *mut usize) -> *mut u8;
    fn PQfreemem(ptr: *mut c_void);
    fn PQlibVersion() -> c_int;
    fn PQresultMemorySize(res: *const PGresult) -> usize;
    fn PQclosePrepared(conn: *mut PGconn, stmt: *const c_char) -> *mut PGresult;
    fn PQclosePortal(conn: *mut PGconn, portal: *const c_char) -> *mut PGresult;
    fn PQgetCopyData(conn: *mut PGconn, buffer: *mut *mut c_char, async_: c_int) -> c_int;
    fn PQputCopyData(conn: *mut PGconn, buffer: *const c_char, nbytes: c_int) -> c_int;
    fn PQputCopyEnd(conn: *mut PGconn, errormsg: *const c_char) -> c_int;
    fn lo_creat(conn: *mut PGconn, mode: c_int) -> c_uint;
    fn lo_open(conn: *mut PGconn, lobjId: c_uint, mode: c_int) -> c_int;
    fn lo_close(conn: *mut PGconn, fd: c_int) -> c_int;
    fn lo_read(conn: *mut PGconn, fd: c_int, buf: *mut c_char, len: usize) -> c_int;
    fn lo_write(conn: *mut PGconn, fd: c_int, buf: *const c_char, len: usize) -> c_int;
    fn lo_lseek64(conn: *mut PGconn, fd: c_int, offset: i64, whence: c_int) -> i64;
    fn lo_unlink(conn: *mut PGconn, lobjId: c_uint) -> c_int;
}

const CONNECTION_OK: c_int = 0;
const CONNECTION_STARTED: c_int = 2;
const CONNECTION_MADE: c_int = 3;
const CONNECTION_AWAITING_RESPONSE: c_int = 4;
const CONNECTION_AUTH_OK: c_int = 5;
const CONNECTION_SETENV: c_int = 6;
const CONNECTION_SSL_STARTUP: c_int = 7;
const CONNECTION_CONSUME: c_int = 10;
const CONNECTION_GSS_STARTUP: c_int = 11;
const CONNECTION_CHECK_TARGET: c_int = 12;
const CONNECTION_CHECK_STANDBY: c_int = 13;

const PGRES_COMMAND_OK: c_int = 1;
const PGRES_TUPLES_OK: c_int = 2;
const PGRES_COPY_OUT: c_int = 3;
const PGRES_COPY_IN: c_int = 4;
const PGRES_FATAL_ERROR: c_int = 7;
const PGRES_COPY_BOTH: c_int = 8;
const PGRES_SINGLE_TUPLE: c_int = 9;

const PQTRANS_IDLE: c_int = 0;

/// `PG_DIAG_SQLSTATE` (postgres_ext.h).
const PG_DIAG_SQLSTATE: c_int = b'C' as c_int;

const INV_WRITE: c_int = 0x0002_0000;
const INV_READ: c_int = 0x0004_0000;

const BOOLOID: c_uint = 16;
const BYTEAOID: c_uint = 17;
const INT8OID: c_uint = 20;
const INT2OID: c_uint = 21;
const INT4OID: c_uint = 23;
const TEXTOID: c_uint = 25;
const OIDOID: c_uint = 26;
const FLOAT4OID: c_uint = 700;
const FLOAT8OID: c_uint = 701;
const VARCHAROID: c_uint = 1043;
const DATEOID: c_uint = 1082;
const TIMESTAMPOID: c_uint = 1114;

/// `PDO_PGSQL_ATTR_*` (php_pdo_pgsql_int.h).
pub mod attr {
    pub const DISABLE_PREPARES: i64 = 1000;
    pub const RESULT_MEMORY_SIZE: i64 = 1001;
}

/// A connection (the driver's shared state, `pdo_pgsql_db_handle`).
pub struct PgsqlDb {
    conn: Cell<*mut PGconn>,
    /// `pdo_pgsql_error_info`: (native errcode, message)
    err: RefCell<(i64, Vec<u8>)>,
    emulate_prepares: Cell<bool>,
    disable_prepares: Cell<bool>,
    default_fetching_laziness: Cell<bool>,
    notice_callback: RefCell<Option<Zval>>,
    owner: RefCell<Weak<Db>>,
    self_ref: RefCell<Weak<PgsqlDb>>,
    stmt_counter: Cell<u32>,
    /// `H->running_stmt`: the statement whose unbuffered stream is in flight.
    /// A raw pointer as in C: `PgsqlStmt::drop` always clears its own entry,
    /// so a non-null value only ever names a live statement.
    running_stmt: Cell<*const PgsqlStmt>,
    /// resource ids of the open large-object streams
    lob_streams: RefCell<Vec<i64>>,
}

impl Drop for PgsqlDb {
    fn drop(&mut self) {
        self.close_connection();
    }
}

impl PgsqlDb {
    fn close_connection(&self) {
        self.notice_callback.borrow_mut().take();
        let h = self.conn.get();
        if !h.is_null() {
            unsafe { PQfinish(h) };
            self.conn.set(std::ptr::null_mut());
        }
    }
}

/// `pdo_pgsql_stmt`.
struct PgsqlStmt {
    db: Rc<PgsqlDb>,
    self_ref: RefCell<Weak<PgsqlStmt>>,
    result: Cell<*mut PGresult>,
    /// `pdo_pgsql_column.pgsql_type` per column
    cols: RefCell<Vec<c_uint>>,
    stmt_name: RefCell<Option<CString>>,
    /// `S->query`: the SQL sent to the server (placeholders rewritten)
    query: Vec<u8>,
    cursor_name: Option<CString>,
    is_prepared: Cell<bool>,
    is_cursor_declared: Cell<bool>,
    is_unbuffered: Cell<bool>,
    is_running_unbuffered: Cell<bool>,
    current_row: Cell<i32>,
    row_count: Cell<i64>,
    column_count: Cell<i64>,
    /// the placeholder scan/rewrite plan for `query_string`
    plan: Plan,
    /// `supports_placeholders == PDO_PLACEHOLDER_NONE`
    emulated: bool,
}

impl Drop for PgsqlStmt {
    fn drop(&mut self) {
        finish(self, FIN_DISCARD | FIN_CLOSE);
        if let Some(cursor) = &self.cursor_name {
            if self.is_cursor_declared.get() {
                let h = self.db.conn.get();
                if !h.is_null() {
                    try_cmd(h, cursor, b"34000");
                }
            }
        }
    }
}

const FIN_DISCARD: u32 = 0x1;
const FIN_CLOSE: u32 = 0x2;

fn close_prepared(conn: *mut PGconn, name: &CString) {
    let res = unsafe { PQclosePrepared(conn, name.as_ptr()) };
    if !res.is_null() {
        unsafe { PQclear(res) };
    }
}

/// `pdo_pgsql_try_cmd`: `CLOSE <cursor>`, tolerating `ok_sqlstate`
/// (34000 = invalid_cursor_name) and not aborting the caller's transaction.
fn try_cmd(conn: *mut PGconn, name: &CString, ok_sqlstate: &[u8]) {
    let status = unsafe { PQtransactionStatus(conn) };
    let close = format!("CLOSE {}", name.to_string_lossy());
    let q = match status {
        // PQTRANS_ACTIVE / PQTRANS_INERROR: leave the transaction alone
        1 | 3 => return,
        PQTRANS_IDLE => close,
        _ => format!(
            "SAVEPOINT pdo_pgsql_savepoint; {close}; RELEASE SAVEPOINT pdo_pgsql_savepoint;"
        ),
    };
    let cq = CString::new(q).unwrap_or_default();
    let res = unsafe { PQexec(conn, cq.as_ptr()) };
    if res.is_null() {
        return;
    }
    let ok = unsafe { PQresultStatus(res) } == PGRES_COMMAND_OK;
    let state = sqlstate_of(res);
    unsafe { PQclear(res) };
    if !ok && status != PQTRANS_IDLE {
        let rb =
            c"ROLLBACK TO SAVEPOINT pdo_pgsql_savepoint; RELEASE SAVEPOINT pdo_pgsql_savepoint";
        let r = unsafe { PQexec(conn, rb.as_ptr()) };
        if !r.is_null() {
            unsafe { PQclear(r) };
        }
    }
    let _ = (state, ok_sqlstate);
}

/// `pgsql_stmt_finish`.
fn finish(s: &PgsqlStmt, mode: u32) {
    let h = s.db.conn.get();
    let res = s.result.get();
    if !res.is_null() {
        unsafe { PQclear(res) };
        s.result.set(std::ptr::null_mut());
    }
    // `PQfinish` freed the connection and its result sets already.
    if h.is_null() {
        s.db.running_stmt.set(std::ptr::null());
        return;
    }
    if s.running_self() {
        if s.is_running_unbuffered.get() {
            // libpq keeps handing out results until PQgetResult returns NULL,
            // and only a COPY can be ended from the client side.
            loop {
                let r = unsafe { PQgetResult(h) };
                if r.is_null() {
                    break;
                }
                let status = unsafe { PQresultStatus(r) };
                unsafe { PQclear(r) };
                if status == PGRES_COPY_IN || status == PGRES_COPY_BOTH {
                    let err = if status == PGRES_COPY_IN {
                        c"COPY terminated by PDO".as_ptr()
                    } else {
                        std::ptr::null()
                    };
                    if unsafe { PQputCopyEnd(h, err) } < 0 {
                        break;
                    }
                }
                if status == PGRES_COPY_OUT || status == PGRES_COPY_BOTH {
                    loop {
                        let mut buf: *mut c_char = std::ptr::null_mut();
                        let n = unsafe { PQgetCopyData(h, &mut buf, 0) };
                        if n > 0 {
                            unsafe { PQfreemem(buf as *mut c_void) };
                            continue;
                        }
                        if n < -1 {
                            break;
                        }
                        break;
                    }
                }
            }
            s.is_running_unbuffered.set(false);
        }
        // the connection must never keep pointing at a dropped statement
        s.db.running_stmt.set(std::ptr::null());
    }
    if s.stmt_name.borrow().is_some() && s.is_prepared.get() && mode & FIN_CLOSE != 0 {
        // libpq is single-flight: a CLOSE sent while another statement's
        // unbuffered stream is in progress would consume one of its rows.
        let busy = !s.db.running_stmt.get().is_null() && !s.running_self();
        if !busy {
            if let Some(name) = &*s.stmt_name.borrow() {
                close_prepared(h, name);
            }
        }
        // either way the statement is gone from our side
        s.is_prepared.set(false);
    }
}

// ---- helpers -----------------------------------------------------------------

fn cstr(p: *const c_char) -> Vec<u8> {
    if p.is_null() {
        Vec::new()
    } else {
        unsafe { CStr::from_ptr(p) }.to_bytes().to_vec()
    }
}

/// `_pdo_pgsql_trim_message`.
fn trim_message(msg: &[u8]) -> Vec<u8> {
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

fn conn_error(h: *mut PGconn) -> Vec<u8> {
    if h.is_null() {
        return Vec::new();
    }
    trim_message(&cstr(unsafe { PQerrorMessage(h) }))
}

fn sqlstate_of(res: *const PGresult) -> Option<Vec<u8>> {
    if res.is_null() {
        return None;
    }
    let p = unsafe { PQresultErrorField(res, PG_DIAG_SQLSTATE) };
    if p.is_null() {
        return None;
    }
    Some(cstr(p))
}

fn set_sqlstate(slot: &RefCell<Vec<u8>>, code: &[u8]) {
    let mut c = slot.borrow_mut();
    c.clear();
    // `strcpy` into `char[6]`: anything longer is "general error"
    if code.len() >= 6 {
        c.extend_from_slice(b"HY000");
    } else {
        c.extend_from_slice(code);
    }
}

/// `_pdo_pgsql_error`: record the driver error info and the SQLSTATE.
fn record_error(
    sh: &PgsqlDb,
    st: Option<&Stmt>,
    errcode: i64,
    sqlstate: Option<&[u8]>,
    msg: Option<&[u8]>,
) {
    let text = match msg {
        Some(m) => m.to_vec(),
        None => conn_error(sh.conn.get()),
    };
    *sh.err.borrow_mut() = (errcode, text);
    let state: &[u8] = sqlstate.unwrap_or(b"HY000");
    match st {
        Some(s) => set_sqlstate(&s.error_code, state),
        None => {
            if let Some(db) = sh.owner.borrow().upgrade() {
                set_sqlstate(&db.error_code, state);
            }
        }
    }
}

/// `_pdo_pgsql_error` from a result, using the result's SQLSTATE.
fn record_result_error(sh: &PgsqlDb, st: Option<&Stmt>, res: *const PGresult) {
    let state = sqlstate_of(res);
    record_error(sh, st, PGRES_FATAL_ERROR as i64, state.as_deref(), None);
}

fn report(sh: &PgsqlDb, vm: &mut Vm) {
    if let Some(db) = sh.owner.borrow().upgrade() {
        pdo::handle_error(vm, &db, None);
    }
}

/// `PDO_HANDLE_STMT_ERR` for a statement-level failure.
fn report_stmt(sh: &PgsqlDb, vm: &mut Vm, st: &Stmt) {
    if let Some(db) = sh.owner.borrow().upgrade() {
        pdo::handle_error_stmt(vm, &db, st);
    }
}

// ---- placeholder scanning (ext/pdo_pgsql/pgsql_sql_parser.re) -----------------

#[derive(Clone, Copy, PartialEq)]
enum Tok {
    Text,
    Bind,
    BindPos,
    EscapedQuestion,
    CustomQuote,
}

#[derive(Clone)]
struct Placeholder {
    /// byte offset in the original query
    pos: usize,
    len: usize,
    /// the placeholder as written (`?` or `:name`)
    text: Vec<u8>,
    /// index into the `$N` argument list; -1 for an escaped `??`
    bindno: i64,
}

fn is_dolq_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b >= 0x80 || b == b'_'
}

fn is_dolq_cont(b: u8) -> bool {
    is_dolq_start(b) || b.is_ascii_digit()
}

/// One scanner step: `(token, start, end)`.
fn scan_at(q: &[u8], i: usize) -> (Tok, usize, usize) {
    let n = q.len();
    let b = q[i];
    // E'...' with backslash escapes
    if (b == b'e' || b == b'E') && i + 1 < n && q[i + 1] == b'\'' {
        let mut j = i + 2;
        while j < n {
            match q[j] {
                b'\\' => j += 2,
                b'\'' => {
                    if j + 1 < n && q[j + 1] == b'\'' {
                        j += 2;
                    } else {
                        return (Tok::Text, i, j + 1);
                    }
                }
                _ => j += 1,
            }
        }
        return (Tok::Text, i, n);
    }
    if b == b'"' || b == b'\'' {
        let mut j = i + 1;
        while j < n {
            if q[j] == b {
                if j + 1 < n && q[j + 1] == b {
                    j += 2;
                } else {
                    return (Tok::Text, i, j + 1);
                }
            } else {
                j += 1;
            }
        }
        return (Tok::Text, i, n);
    }
    if b == b'-' && i + 1 < n && q[i + 1] == b'-' {
        let mut j = i;
        while j < n && q[j] != b'\n' {
            j += 1;
        }
        return (Tok::Text, i, j);
    }
    if b == b'/' && i + 1 < n && q[i + 1] == b'*' {
        let mut j = i + 2;
        while j + 1 < n {
            if q[j] == b'*' && q[j + 1] == b'/' {
                return (Tok::Text, i, j + 2);
            }
            j += 1;
        }
        return (Tok::Text, i, n);
    }
    if b == b'$' {
        let mut j = i + 1;
        if j < n && q[j] == b'$' {
            return (Tok::CustomQuote, i, j + 1);
        }
        if j < n && is_dolq_start(q[j]) {
            while j < n && is_dolq_cont(q[j]) {
                j += 1;
            }
            if j < n && q[j] == b'$' {
                return (Tok::CustomQuote, i, j + 1);
            }
        }
    }
    if b == b':' {
        if i + 1 < n && q[i + 1] == b':' {
            let mut j = i;
            while j < n && q[j] == b':' {
                j += 1;
            }
            return (Tok::Text, i, j);
        }
        if i + 1 < n && (q[i + 1].is_ascii_alphanumeric() || q[i + 1] == b'_') {
            let mut j = i + 1;
            while j < n && (q[j].is_ascii_alphanumeric() || q[j] == b'_') {
                j += 1;
            }
            return (Tok::Bind, i, j);
        }
        return (Tok::Text, i, i + 1);
    }
    if b == b'?' {
        if i + 1 < n && q[i + 1] == b'?' {
            return (Tok::EscapedQuestion, i, i + 2);
        }
        return (Tok::BindPos, i, i + 1);
    }
    (Tok::Text, i, i + 1)
}

/// The rewrite plan for one prepared statement (`pdo_parse_params`).
#[derive(Default)]
struct Plan {
    /// what `PQprepare`/`PQexecParams` sends (native mode: `$N`)
    query: Vec<u8>,
    placeholders: Vec<Placeholder>,
    /// `:name` -> 0-based argument index (`stmt->bound_param_map`)
    by_name: Vec<(Vec<u8>, i64)>,
    /// placeholder ordinal -> argument index
    by_index: Vec<i64>,
    /// `stmt->bound_param_map` exists
    has_map: bool,
    /// number of distinct `$N` arguments
    nargs: usize,
    /// `PDO_PLACEHOLDER_NAMED | PDO_PLACEHOLDER_POSITIONAL`
    mixed: bool,
    /// `pdo_parse_params` returned -1
    failed: bool,
}

/// Phase 1 of `pdo_parse_params` (scan for placeholders) plus the `$N`
/// rewrite for the native modes.
fn build_plan(vm: &mut Vm, sql: &[u8], st: &Stmt, native: bool) -> Plan {
    let n = sql.len();
    let mut named = false;
    let mut positional = false;
    let mut placeholders: Vec<Placeholder> = Vec::new();
    let mut custom: Option<(usize, usize)> = None;
    let mut bindno = 0i64;
    let mut i = 0;
    while i < n {
        let (tok, start, end) = scan_at(sql, i);
        if end <= i {
            i += 1;
            continue;
        }
        i = end;
        if custom.is_some() {
            if tok == Tok::CustomQuote {
                if let Some((pos, len)) = custom {
                    if len == end - start && sql[pos..pos + len] == sql[start..end] {
                        custom = None;
                    }
                }
            } else if tok == Tok::EscapedQuestion {
                vm.deprecated(format!(
                    "{}(): Escaping question marks inside dollar quoted strings is not required anymore and is deprecated",
                    vm.current_function_name()
                ));
                placeholders.push(Placeholder {
                    pos: start,
                    len: end - start,
                    text: sql[start..end].to_vec(),
                    bindno: -1,
                });
            }
            continue;
        }
        if tok == Tok::CustomQuote {
            custom = Some((start, end - start));
            continue;
        }
        if tok != Tok::Bind && tok != Tok::BindPos && tok != Tok::EscapedQuestion {
            continue;
        }
        // `:name` right after an alphanumeric is text ("foo:bar")
        if tok == Tok::Bind && start > 0 && sql[start - 1].is_ascii_alphanumeric() {
            continue;
        }
        if tok == Tok::Bind {
            named = true;
        } else if tok == Tok::BindPos {
            positional = true;
        }
        let escaped = tok == Tok::EscapedQuestion;
        placeholders.push(Placeholder {
            pos: start,
            len: end - start,
            text: sql[start..end].to_vec(),
            bindno: if escaped { -1 } else { bindno },
        });
        if !escaped {
            bindno += 1;
        }
    }
    let mut plan = Plan {
        query: sql.to_vec(),
        placeholders,
        mixed: named && positional,
        ..Default::default()
    };
    if plan.mixed {
        // pdo_parse_params reports this from prepare(), not execute()
        let Some(sh) = sh_of(vm) else {
            plan.failed = true;
            return plan;
        };
        record_error(
            &sh,
            Some(st),
            0,
            Some(b"HY093"),
            Some(b"mixed named and positional parameters"),
        );
        report_stmt(&sh, vm, st);
        plan.failed = true;
        return plan;
    }
    if plan.placeholders.iter().any(|p| p.bindno < 0) {
        plan.query = rewrite_escaped(sql, &plan.placeholders);
    }
    if !native {
        return plan;
    }
    if !plan.placeholders.iter().any(|p| p.bindno >= 0) {
        if plan.placeholders.iter().any(|p| p.bindno < 0) {
            // only escaped `??` in a native query: the rewrite still replaces
            // them with a single `?` (pdo_parse_params' `escapes` path)
            plan.query = rewrite_escaped(sql, &plan.placeholders);
        }
        return plan;
    }
    // `:name` -> `$N`: the same name keeps its number; `?` takes the next one
    plan.has_map = true;
    let mut next = 0i64;
    for p in plan.placeholders.iter_mut() {
        if p.bindno < 0 {
            continue;
        }
        let idx = if p.text == b"?" {
            next += 1;
            next - 1
        } else {
            match plan.by_name.iter().find(|(name, _)| *name == p.text) {
                Some((_, i)) => *i,
                None => {
                    next += 1;
                    plan.by_name.push((p.text.clone(), next - 1));
                    next - 1
                }
            }
        };
        plan.by_index.push(idx);
        plan.nargs = plan.nargs.max(idx as usize + 1);
        p.bindno = idx;
    }
    let mut out = Vec::with_capacity(sql.len() + 8);
    let mut prev = 0usize;
    for p in &plan.placeholders {
        out.extend_from_slice(&sql[prev..p.pos]);
        prev = p.pos + p.len;
        if p.bindno >= 0 {
            out.extend_from_slice(format!("${}", p.bindno + 1).as_bytes());
        } else {
            out.push(b'?');
        }
    }
    out.extend_from_slice(&sql[prev..]);
    plan.query = out;
    plan
}

/// Collapse escaped `??` to a single `?`, leaving everything else alone.
fn rewrite_escaped(sql: &[u8], placeholders: &[Placeholder]) -> Vec<u8> {
    let mut out = Vec::with_capacity(sql.len());
    let mut prev = 0usize;
    for p in placeholders.iter().filter(|p| p.bindno < 0) {
        out.extend_from_slice(&sql[prev..p.pos]);
        out.push(b'?');
        prev = p.pos + p.len;
    }
    out.extend_from_slice(&sql[prev..]);
    out
}

fn sh_of(vm: &mut Vm) -> Option<Rc<PgsqlDb>> {
    let o = this_obj(vm)?;
    let db = o.native::<pdo::DbObj, _>(|d| d.d.clone())?;
    let d = db.driver()?;
    let sh = d.as_any().downcast_ref::<PgsqlDb>()?;
    sh.self_ref.borrow().upgrade()
}

// ---- PDO connection ----------------------------------------------------------

/// `_pdo_pgsql_escape_credentials`: `addcslashes(str, "\\'")`.
fn escape_credentials(s: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len() + 4);
    for &b in s {
        if b == b'\\' || b == b'\'' {
            out.push(b'\\');
        }
        out.push(b);
    }
    out
}

fn long_option(vm: &mut Vm, options: Option<&ZArray>, idx: i64, def: i64) -> Option<i64> {
    match options.and_then(|o| o.get_int(idx)) {
        Some(v) => match v.deref() {
            Zval::Long(l) => Some(l),
            Zval::Bool(b) => Some(b as i64),
            Zval::Str(s) => {
                if crate::vm::ops::is_numeric_str(s.as_bytes(), false).is_some() {
                    Some(to_long(&v.deref()))
                } else {
                    vm.type_error(format!(
                        "Attribute value must be of type int for selected attribute, {} given",
                        v.deref().value_name()
                    ));
                    None
                }
            }
            other => {
                vm.type_error(format!(
                    "Attribute value must be of type int for selected attribute, {} given",
                    other.value_name()
                ));
                None
            }
        },
        None => Some(def),
    }
}

fn bool_option(vm: &mut Vm, options: Option<&ZArray>, idx: i64, def: bool) -> Option<bool> {
    match options.and_then(|o| o.get_int(idx)) {
        Some(v) => bool_attr(vm, &v),
        None => Some(def),
    }
}

fn bool_attr(vm: &mut Vm, v: &Zval) -> Option<bool> {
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
}

/// `pdo_pgsql_handle_factory`.
pub fn open(
    vm: &mut Vm,
    db: &Rc<Db>,
    data_source: &[u8],
    username: &Option<Vec<u8>>,
    password: &Option<Vec<u8>>,
    options: Option<&ZArray>,
) -> bool {
    // PostgreSQL wants space-separated parameters, PDO's DSN uses semicolons
    let mut source: Vec<u8> = data_source
        .iter()
        .map(|&b| if b == b';' { b' ' } else { b })
        .collect();
    let Some(timeout) = long_option(vm, options, pdo::attr::TIMEOUT, 30) else {
        return false;
    };
    let has = |s: &[u8], needle: &[u8]| s.windows(needle.len()).any(|w| w == needle);
    // the DSN's own user=/password= win over the constructor arguments
    let user = if has(&source, b"user=") {
        None
    } else {
        username.as_deref().map(escape_credentials)
    };
    let pass = if has(&source, b"password=") {
        None
    } else {
        password.as_deref().map(escape_credentials)
    };
    source.extend_from_slice(format!(" connect_timeout={timeout}").as_bytes());
    if let Some(u) = &user {
        source.extend_from_slice(b" user='");
        source.extend_from_slice(u);
        source.push(b'\'');
    }
    if let Some(p) = &pass {
        source.extend_from_slice(b" password='");
        source.extend_from_slice(p);
        source.push(b'\'');
    }
    let sh = Rc::new(PgsqlDb {
        conn: Cell::new(std::ptr::null_mut()),
        err: RefCell::new((0, Vec::new())),
        emulate_prepares: Cell::new(false),
        disable_prepares: Cell::new(false),
        default_fetching_laziness: Cell::new(false),
        notice_callback: RefCell::new(None),
        owner: RefCell::new(Rc::downgrade(db)),
        self_ref: RefCell::new(Weak::new()),
        stmt_counter: Cell::new(0),
        running_stmt: Cell::new(std::ptr::null()),
        lob_streams: RefCell::new(Vec::new()),
    });
    *sh.self_ref.borrow_mut() = Rc::downgrade(&sh);
    let cs = CString::new(source).unwrap_or_default();
    let conn = unsafe { PQconnectdb(cs.as_ptr()) };
    sh.conn.set(conn);
    unsafe {
        PQsetNoticeProcessor(
            conn,
            Some(notice_cb),
            Rc::as_ptr(&sh) as *mut PgsqlDb as *mut c_void,
        )
    };
    if conn.is_null() || unsafe { PQstatus(conn) } != CONNECTION_OK {
        let msg = conn_error(conn);
        pdo::throw_pdo_exception(vm, b"08006", PGRES_FATAL_ERROR as i64, &msg);
        if !conn.is_null() {
            unsafe { PQfinish(conn) };
            sh.conn.set(std::ptr::null_mut());
        }
        return false;
    }
    *db.driver.borrow_mut() = Some(Rc::new(PgsqlDriver { sh: sh.clone() }) as Rc<dyn PdoDriver>);
    true
}

/// `_pdo_pgsql_notice`: hand the server's notice text to the user callback.
unsafe extern "C" fn notice_cb(arg: *mut c_void, message: *const c_char) {
    if arg.is_null() || message.is_null() {
        return;
    }
    let sh = unsafe { &*(arg as *const PgsqlDb) };
    let cb = sh.notice_callback.borrow().clone();
    let Some(cb) = cb else { return };
    let text = cstr(message);
    with_vm(|vm| {
        vm.call_value(&cb, vec![Zval::Str(ZStr::new(text))]);
    });
}

// ---- VM access for libpq callbacks -------------------------------------------

thread_local! {
    pub(super) static CB_VM: Cell<*mut c_void> = const { Cell::new(std::ptr::null_mut()) };
}

struct VmGuard {
    prev: *mut c_void,
}

impl Drop for VmGuard {
    fn drop(&mut self) {
        CB_VM.with(|c| c.set(self.prev));
    }
}

fn enter(vm: &mut Vm) -> VmGuard {
    let prev = CB_VM.with(|c| c.replace(std::ptr::from_mut(vm).cast()));
    VmGuard { prev }
}

fn with_vm<R>(f: impl FnOnce(&mut Vm) -> R) -> Option<R> {
    let p = CB_VM.with(|c| c.get());
    if p.is_null() {
        return None;
    }
    Some(f(unsafe { &mut *p.cast::<Vm<'_>>() }))
}

/// The `pdo_dbh_methods` holder; all state lives in the shared `PgsqlDb`.
pub struct PgsqlDriver {
    sh: Rc<PgsqlDb>,
}

impl PgsqlDriver {
    fn conn(&self) -> *mut PGconn {
        self.sh.conn.get()
    }

    fn exec(&self, sql: &[u8]) -> *mut PGresult {
        let cs = CString::new(sql).unwrap_or_default();
        unsafe { PQexec(self.conn(), cs.as_ptr()) }
    }

    /// `pdo_pgsql_transaction_cmd`.
    fn transaction_cmd(&self, vm: &mut Vm, cmd: &[u8]) -> bool {
        let res = self.exec(cmd);
        let ok = !res.is_null() && unsafe { PQresultStatus(res) } == PGRES_COMMAND_OK;
        if !ok {
            record_result_error(&self.sh, None, res);
        }
        if !res.is_null() {
            unsafe { PQclear(res) };
        }
        if !ok {
            report(&self.sh, vm);
        }
        ok
    }

    /// `pdo_pgsql_close_lob_streams`.
    fn close_lob_streams(&self, vm: &mut Vm) {
        let ids: Vec<i64> = std::mem::take(&mut *self.sh.lob_streams.borrow_mut());
        close_lob_ids(vm, &ids);
    }
}

fn close_lob_ids(vm: &mut Vm, ids: &[i64]) {
    for id in ids {
        let Some(r) = vm
            .resources
            .iter()
            .filter_map(|w| w.upgrade())
            .find(|r| r.id == *id)
        else {
            continue;
        };
        if matches!(*r.kind.borrow(), crate::resource::ResourceKind::Stream(_)) {
            crate::builtins::streams::close_stream(vm, &r, false);
        }
    }
}

impl PdoDriver for PgsqlDriver {
    fn request_shutdown(&self) {
        self.sh.notice_callback.borrow_mut().take();
    }

    fn driver_name(&self) -> &'static str {
        "pgsql"
    }

    fn close_connection(&self) {
        self.sh.close_connection();
    }

    fn prepare(&self, vm: &mut Vm, sql: &[u8], st: &Stmt) -> bool {
        let _g = enter(vm);
        let opts = st.driver_options.borrow().clone();
        let options = opts.as_ref();
        let Some(cursor_attr) = long_option(vm, options, pdo::attr::CURSOR, 0) else {
            return false;
        };
        let scrollable = cursor_attr == 1;
        // options override the connection's settings for this statement only
        let emulate = match options.and_then(|o| o.get_int(pdo::attr::EMULATE_PREPARES)) {
            Some(_) => match bool_option(vm, options, pdo::attr::EMULATE_PREPARES, false) {
                Some(b) => b,
                None => return false,
            },
            None => self.sh.emulate_prepares.get(),
        };
        let disable = match options.and_then(|o| o.get_int(attr::DISABLE_PREPARES)) {
            Some(_) => match bool_option(vm, options, attr::DISABLE_PREPARES, false) {
                Some(b) => b,
                None => return false,
            },
            None => self.sh.disable_prepares.get(),
        };
        let mut is_unbuffered = match options.and_then(|o| o.get_int(pdo::attr::PREFETCH)) {
            Some(v) => !crate::vm::ops::truthy(&v.deref()),
            None => self.sh.default_fetching_laziness.get(),
        };
        let mut cursor_name = None;
        let emulated;
        let execute_only;
        if scrollable {
            // a scrollable cursor always goes through DECLARE/FETCH
            is_unbuffered = false;
            self.sh.stmt_counter.set(self.sh.stmt_counter.get() + 1);
            cursor_name = Some(
                CString::new(format!("pdo_crsr_{:08x}", self.sh.stmt_counter.get()))
                    .unwrap_or_default(),
            );
            emulated = true;
            execute_only = false;
        } else {
            emulated = emulate;
            execute_only = disable;
        }
        let plan = build_plan(vm, sql, st, !emulated);
        if plan.failed {
            // pdo_parse_params failed: the driver copies the stmt code to the dbh
            let code = st.error_code.borrow().clone();
            if let Some(db) = self.sh.owner.borrow().upgrade() {
                set_sqlstate(&db.error_code, &code);
            }
            return false;
        }
        let stmt_name = if !emulated && !execute_only {
            self.sh.stmt_counter.set(self.sh.stmt_counter.get() + 1);
            Some(
                CString::new(format!("pdo_stmt_{:08x}", self.sh.stmt_counter.get()))
                    .unwrap_or_default(),
            )
        } else {
            None
        };
        let s = Rc::new(PgsqlStmt {
            db: self.sh.clone(),
            self_ref: RefCell::new(Weak::new()),
            result: Cell::new(std::ptr::null_mut()),
            cols: RefCell::new(Vec::new()),
            stmt_name: RefCell::new(stmt_name),
            query: plan.query.clone(),
            cursor_name,
            is_prepared: Cell::new(false),
            is_cursor_declared: Cell::new(false),
            is_unbuffered: Cell::new(is_unbuffered),
            is_running_unbuffered: Cell::new(false),
            current_row: Cell::new(0),
            row_count: Cell::new(0),
            column_count: Cell::new(0),
            plan,
            emulated,
        });
        *s.self_ref.borrow_mut() = Rc::downgrade(&s);
        *st.driver.borrow_mut() = Some(s as Rc<dyn PdoStmt>);
        true
    }

    fn do_query(&self, vm: &mut Vm, sql: &[u8]) -> Option<i64> {
        let _g = enter(vm);
        let in_trans = self.in_transaction();
        let res = self.exec(sql);
        if res.is_null() {
            record_error(&self.sh, None, PGRES_FATAL_ERROR as i64, None, None);
            return None;
        }
        let qs = unsafe { PQresultStatus(res) };
        if qs != PGRES_COMMAND_OK && qs != PGRES_TUPLES_OK {
            record_result_error(&self.sh, None, res);
            unsafe { PQclear(res) };
            return None;
        }
        let ret = if qs == PGRES_COMMAND_OK {
            atol(&cstr(unsafe { PQcmdTuples(res) }))
        } else {
            0
        };
        unsafe { PQclear(res) };
        if in_trans && !self.in_transaction() {
            self.close_lob_streams(vm);
        }
        Some(ret)
    }

    fn last_insert_id(&self, name: Option<&[u8]>) -> Option<Vec<u8>> {
        let h = self.conn();
        let res = match name {
            None => {
                let q = c"SELECT LASTVAL()";
                unsafe { PQexec(h, q.as_ptr()) }
            }
            Some(n) => {
                let q = c"SELECT CURRVAL($1)";
                let v = CString::new(n).unwrap_or_default();
                let vals = [v.as_ptr()];
                unsafe {
                    PQexecParams(
                        h,
                        q.as_ptr(),
                        1,
                        std::ptr::null(),
                        vals.as_ptr(),
                        std::ptr::null(),
                        std::ptr::null(),
                        0,
                    )
                }
            }
        };
        let status = if res.is_null() {
            PGRES_FATAL_ERROR
        } else {
            unsafe { PQresultStatus(res) }
        };
        let out = if status == PGRES_TUPLES_OK {
            let len = unsafe { PQgetlength(res, 0, 0) } as usize;
            let p = unsafe { PQgetvalue(res, 0, 0) };
            if p.is_null() {
                None
            } else {
                Some(unsafe { std::slice::from_raw_parts(p as *const u8, len) }.to_vec())
            }
        } else {
            record_result_error(&self.sh, None, res);
            None
        };
        if !res.is_null() {
            unsafe { PQclear(res) };
        }
        out
    }

    fn quote(&self, vm: &mut Vm, s: &[u8], typ: i64) -> Option<Vec<u8>> {
        let _g = enter(vm);
        quote_with(self.conn(), s, typ)
    }

    fn begin(&self, vm: &mut Vm) -> bool {
        let _g = enter(vm);
        self.transaction_cmd(vm, b"BEGIN")
    }

    fn commit(&self, vm: &mut Vm) -> bool {
        let _g = enter(vm);
        let ret = self.transaction_cmd(vm, b"COMMIT");
        // a failed commit (deferred constraint) already ran a ROLLBACK
        if ret {
            self.close_lob_streams(vm);
        }
        ret
    }

    fn rollback(&self, vm: &mut Vm) -> bool {
        let _g = enter(vm);
        let ret = self.transaction_cmd(vm, b"ROLLBACK");
        if ret {
            self.close_lob_streams(vm);
        }
        ret
    }

    fn in_transaction(&self) -> bool {
        let h = self.conn();
        !h.is_null() && unsafe { PQtransactionStatus(h) } > PQTRANS_IDLE
    }

    fn get_attribute(&self, _vm: &mut Vm, attr: i64) -> Option<Zval> {
        let h = self.conn();
        match attr {
            pdo::attr::EMULATE_PREPARES => Some(Zval::Bool(self.sh.emulate_prepares.get())),
            attr::DISABLE_PREPARES => Some(Zval::Bool(self.sh.disable_prepares.get())),
            pdo::attr::CLIENT_VERSION => Some(Zval::Str(ZStr::new(libpq_version()))),
            pdo::attr::SERVER_VERSION => {
                Some(Zval::Str(ZStr::new(param_status(h, "server_version"))))
            }
            pdo::attr::CONNECTION_STATUS => {
                Some(Zval::Str(ZStr::new(connection_status(h).to_vec())))
            }
            pdo::attr::SERVER_INFO => {
                let info = format!(
                    "PID: {}; Client Encoding: {}; Is Superuser: {}; Session Authorization: {}; Date Style: {}",
                    unsafe { PQbackendPID(h) },
                    String::from_utf8_lossy(&param_status(h, "client_encoding")),
                    String::from_utf8_lossy(&param_status(h, "is_superuser")),
                    String::from_utf8_lossy(&param_status(h, "session_authorization")),
                    String::from_utf8_lossy(&param_status(h, "DateStyle")),
                );
                Some(Zval::Str(ZStr::new(info.into_bytes())))
            }
            _ => None,
        }
    }

    fn set_attribute(&self, vm: &mut Vm, attr: i64, v: &Zval) -> bool {
        match attr {
            pdo::attr::EMULATE_PREPARES => match bool_attr(vm, v) {
                Some(b) => {
                    self.sh.emulate_prepares.set(b);
                    true
                }
                None => false,
            },
            attr::DISABLE_PREPARES => match bool_attr(vm, v) {
                Some(b) => {
                    self.sh.disable_prepares.set(b);
                    true
                }
                None => false,
            },
            pdo::attr::PREFETCH => match bool_attr(vm, v) {
                Some(b) => {
                    self.sh.default_fetching_laziness.set(!b);
                    true
                }
                None => false,
            },
            _ => false,
        }
    }

    fn fetch_err(&self) -> Option<(i64, Vec<u8>)> {
        let e = self.sh.err.borrow();
        if e.0 != 0 || !e.1.is_empty() {
            Some((e.0, e.1.clone()))
        } else {
            None
        }
    }

    /// `pdo_pgsql_fetch_error_func`: the native error code and the message.
    fn fill_error_info(&self, _st: Option<&Stmt>, info: &mut ZArray) -> bool {
        let e = self.sh.err.borrow();
        if e.0 != 0 || !e.1.is_empty() {
            info.push(Zval::Long(e.0));
            info.push(Zval::Str(ZStr::new(e.1.clone())));
            true
        } else {
            false
        }
    }

    fn as_any(&self) -> &dyn Any {
        &*self.sh
    }
}

/// `pgsql_handle_quoter`.
fn quote_with(conn: *mut PGconn, s: &[u8], typ: i64) -> Option<Vec<u8>> {
    if typ & 0xff == pdo::param::LOB {
        let mut len = 0usize;
        let esc = unsafe { PQescapeByteaConn(conn, s.as_ptr(), s.len(), &mut len) };
        if esc.is_null() {
            return None;
        }
        // the escaped length counts the trailing NUL byte
        let body = unsafe { std::slice::from_raw_parts(esc, len.saturating_sub(1)) }.to_vec();
        unsafe { PQfreemem(esc as *mut c_void) };
        let mut out = Vec::with_capacity(body.len() + 2);
        out.push(b'\'');
        out.extend_from_slice(&body);
        out.push(b'\'');
        return Some(out);
    }
    let mut buf = vec![0u8; s.len() * 2 + 1];
    let mut err = 0;
    let n = unsafe {
        PQescapeStringConn(
            conn,
            buf.as_mut_ptr() as *mut c_char,
            s.as_ptr() as *const c_char,
            s.len(),
            &mut err,
        )
    };
    if err != 0 {
        // GHSA-hrwm-9436-5mv3: an escaping failure is an error, not a quote
        return None;
    }
    let mut out = Vec::with_capacity(n + 2);
    out.push(b'\'');
    out.extend_from_slice(&buf[..n]);
    out.push(b'\'');
    Some(out)
}

fn libpq_version() -> Vec<u8> {
    let version = unsafe { PQlibVersion() };
    let major = version / 10000;
    if major >= 10 {
        format!("{}.{}", major, version % 10000).into_bytes()
    } else {
        format!("{}.{}.{}", major, version / 100 % 100, version % 100).into_bytes()
    }
}

fn param_status(h: *mut PGconn, name: &str) -> Vec<u8> {
    if h.is_null() {
        return Vec::new();
    }
    let c = CString::new(name).unwrap_or_default();
    let p = unsafe { PQparameterStatus(h, c.as_ptr()) };
    if p.is_null() { Vec::new() } else { cstr(p) }
}

fn connection_status(h: *mut PGconn) -> &'static [u8] {
    if h.is_null() {
        return b"Bad connection.";
    }
    match unsafe { PQstatus(h) } {
        CONNECTION_STARTED => b"Waiting for connection to be made.",
        CONNECTION_MADE | CONNECTION_OK => b"Connection OK; waiting to send.",
        CONNECTION_AWAITING_RESPONSE => b"Waiting for a response from the server.",
        CONNECTION_AUTH_OK => b"Received authentication; waiting for backend start-up to finish.",
        CONNECTION_SETENV => b"Negotiating environment-driven parameter settings.",
        CONNECTION_SSL_STARTUP => b"Negotiating SSL encryption.",
        CONNECTION_CONSUME => b"Flushing send queue/consuming extra data.",
        CONNECTION_GSS_STARTUP => b"Negotiating GSSAPI.",
        CONNECTION_CHECK_TARGET => b"Connection OK; checking target server properties.",
        CONNECTION_CHECK_STANDBY => b"Connection OK; checking if server in standby.",
        _ => b"Bad connection.",
    }
}

/// `ZEND_ATOL` (strtoll: leading space, sign, then digits).
fn atol(s: &[u8]) -> i64 {
    let mut i = 0;
    while i < s.len() && matches!(s[i], b' ' | b'\t' | b'\n' | b'\r') {
        i += 1;
    }
    let mut neg = false;
    if i < s.len() && (s[i] == b'+' || s[i] == b'-') {
        neg = s[i] == b'-';
        i += 1;
    }
    let mut v: i64 = 0;
    while i < s.len() && s[i].is_ascii_digit() {
        v = v.saturating_mul(10).saturating_add((s[i] - b'0') as i64);
        i += 1;
    }
    if neg { -v } else { v }
}

// ---- PDOStatement -------------------------------------------------------------

/// The parameters handed to libpq, with the bytes their pointers reference.
struct Binds {
    /// NUL-terminated value bytes: a bound LOB OID is binary (interior NUL
    /// bytes and all), so this cannot be a `CString`, but libpq may still
    /// read text values with `strlen` when the length is not passed.
    values: Vec<Option<Vec<u8>>>,
    lengths: Vec<c_int>,
    formats: Vec<c_int>,
    types: Vec<c_uint>,
}

impl Binds {
    /// Store `bytes` as parameter `i`'s value (NUL-terminated, length explicit).
    fn set(&mut self, i: usize, bytes: Vec<u8>) {
        let len = bytes.len() as c_int;
        let mut buf = bytes;
        buf.push(0);
        self.values[i] = Some(buf);
        self.lengths[i] = len;
    }

    fn value_ptrs(&self) -> Vec<*const c_char> {
        self.values
            .iter()
            .map(|v| {
                v.as_ref()
                    .map_or(std::ptr::null(), |b| b.as_ptr() as *const c_char)
            })
            .collect()
    }
}

/// `get_col`: convert one column value.
fn column_value(vm: &mut Vm, res: *mut PGresult, row: c_int, col: c_int, oid: c_uint) -> Zval {
    if unsafe { PQgetisnull(res, row, col) } != 0 {
        return Zval::Null;
    }
    let p = unsafe { PQgetvalue(res, row, col) };
    let len = unsafe { PQgetlength(res, row, col) } as usize;
    let bytes = unsafe { std::slice::from_raw_parts(p as *const u8, len) };
    match oid {
        BOOLOID => Zval::Bool(bytes.first() == Some(&b't')),
        INT2OID | INT4OID | INT8OID => Zval::Long(atol(bytes)),
        FLOAT4OID | FLOAT8OID => Zval::Double(float_value(bytes)),
        OIDOID => Zval::Long(atol(bytes)),
        BYTEAOID => {
            let mut out_len = 0usize;
            let un = unsafe { PQunescapeBytea(bytes.as_ptr(), &mut out_len) };
            if un.is_null() {
                return Zval::Null;
            }
            let data = unsafe { std::slice::from_raw_parts(un, out_len) }.to_vec();
            unsafe { PQfreemem(un as *mut c_void) };
            memory_stream(vm, data)
        }
        _ => Zval::Str(ZStr::new(bytes.to_vec())),
    }
}

fn float_value(b: &[u8]) -> f64 {
    if b.starts_with(b"Infinity") {
        f64::INFINITY
    } else if b.starts_with(b"-Infinity") {
        f64::NEG_INFINITY
    } else if b.starts_with(b"NaN") {
        f64::NAN
    } else {
        String::from_utf8_lossy(b)
            .trim()
            .parse::<f64>()
            .unwrap_or(0.0)
    }
}

/// `php_stream_memory_open(TEMP_STREAM_READONLY, str)`.
fn memory_stream(vm: &mut Vm, data: Vec<u8>) -> Zval {
    let o = super::streams::Opened::new(
        crate::resource::StreamData::Memory {
            buf: data,
            pos: 0,
            smax: usize::MAX,
            spill: None,
        },
        None,
        "MEMORY",
        b"rb",
    );
    // php_stream_memory_open(TEMP_STREAM_READONLY, str): writes fail with the
    // usual "not writable" notice, reads come from the buffer
    let st = o.into_stream(vm, b"", true, false, "PDO");
    crate::resource::make_resource(vm, crate::resource::ResourceKind::Stream(st))
}

impl PgsqlStmt {
    fn running_self(&self) -> bool {
        std::ptr::eq(self.db.running_stmt.get(), self as *const PgsqlStmt)
    }

    fn mark_running(&self) {
        self.db.running_stmt.set(self as *const PgsqlStmt);
    }

    /// `PDO_PARAM_EVT_NORMALIZE` + `PDO_PARAM_EVT_ALLOC`.
    fn normalize(&self, p: &mut BoundParam) -> Result<(), (Vec<u8>, Vec<u8>)> {
        if self.emulated {
            // supports_placeholders == NONE: only the BOOL conversion applies
            if p.param_type & 0xff == pdo::param::BOOL
                && (p.param_type & pdo::param::INPUT_OUTPUT) != pdo::param::INPUT_OUTPUT
            {
                let v = match p.value.deref() {
                    Zval::Ref(r) => r.get(),
                    v => v,
                };
                let z = Zval::Str(ZStr::new(if crate::vm::ops::truthy(&v) {
                    b"t".to_vec()
                } else {
                    b"f".to_vec()
                }));
                if let Zval::Ref(r) = &p.value {
                    r.set(z);
                } else {
                    p.value = z;
                }
                p.param_type = pdo::param::STR;
            }
            return Ok(());
        }
        // NORMALIZE: a `:name` has to resolve through the rewrite map; `$N`
        // states its position directly.
        if let Some(name) = &p.name {
            if name.first() == Some(&b'$') {
                p.paramno = atol(&name[1..]);
            } else {
                match self.plan.by_name.iter().find(|(n, _)| n == name) {
                    Some((_, i)) => p.paramno = *i,
                    None => return Err((b"HY093".to_vec(), name.clone())),
                }
            }
        }
        // ALLOC: the position has to exist in the map
        if self.plan.has_map
            && (p.paramno < 0 || !self.plan.by_index.iter().any(|&i| i == p.paramno))
        {
            return Err((b"HY093".to_vec(), b"parameter was not defined".to_vec()));
        }
        Ok(())
    }

    /// `PDO_PARAM_EVT_EXEC_PRE`: the parameters sent to libpq, indexed by
    /// placeholder ordinal.
    fn build_binds(&self, vm: &mut Vm, st: &Stmt) -> Option<Binds> {
        let params = st.params.borrow().clone();
        let n = self.plan.nargs.max(params.len());
        let mut b = Binds {
            values: vec![None; n],
            lengths: vec![0; n],
            formats: vec![0; n],
            types: vec![0; n],
        };
        for p in params.iter() {
            if p.paramno < 0 || p.paramno as usize >= n {
                continue;
            }
            let i = p.paramno as usize;
            let is_lob = p.param_type & 0xff == pdo::param::LOB;
            let mut value = match p.value.deref() {
                Zval::Ref(r) => r.get(),
                v => v,
            };
            if is_lob {
                if let Zval::Resource(r) = value.clone() {
                    if let Some(oid) = lob_stream_oid(&r) {
                        // a Pdo\Pgsql LOB stream binds its OID, not its bytes
                        b.set(i, oid.to_be_bytes().to_vec());
                        b.formats[i] = 1;
                        b.types[i] = OIDOID;
                        continue;
                    }
                    // any other stream is read to the end and bound as bytea
                    let mut s = crate::resource::stream_of_resource(vm, &r)?;
                    let mut data = Vec::new();
                    while let Some(chunk) = s.read_some(8192, vm) {
                        if chunk.is_empty() {
                            break;
                        }
                        data.extend_from_slice(&chunk);
                    }
                    value = Zval::Str(ZStr::new(data));
                    if let Zval::Ref(r) = &p.value {
                        r.set(value.clone());
                    }
                }
            }
            if value.is_null() || p.param_type & 0xff == pdo::param::NULL {
                continue;
            }
            if let Zval::Bool(bt) = value {
                b.set(i, if bt { b"t".to_vec() } else { b"f".to_vec() });
            } else {
                let s = vm.to_zstr(&value)?;
                if let Zval::Ref(r) = &p.value {
                    r.set(Zval::Str(s.clone()));
                }
                b.set(i, s.as_bytes().to_vec());
            }
            if is_lob {
                b.types[i] = 0;
                b.formats[i] = 1;
            }
        }
        Some(b)
    }

    /// The emulated path: substitute quoted values into the query text.
    fn expand(&self, vm: &mut Vm, st: &Stmt) -> Option<Vec<u8>> {
        let params = st.params.borrow().clone();
        // pdo_parse_params loops `for (plc = placeholders; plc && params; ...)`:
        // with no bound parameters nothing gets a value, but the rewrite still
        // collapses an escaped `??` to `?`.
        if params.is_empty() {
            return Some(rewrite_escaped(
                &st.query_string.borrow(),
                &self.plan.placeholders,
            ));
        }
        let real = self
            .plan
            .placeholders
            .iter()
            .filter(|p| p.bindno >= 0)
            .count();
        let placeholder_is_pos = self
            .plan
            .placeholders
            .iter()
            .any(|p| p.bindno >= 0 && p.text == b"?");
        if !params.is_empty() && real != params.len() {
            // pdo_parse_params' extra validation: a named query whose
            // placeholders are all bound is not a mismatch
            let salvaged = !placeholder_is_pos
                && real > params.len()
                && self
                    .plan
                    .placeholders
                    .iter()
                    .filter(|p| p.bindno >= 0)
                    .all(|p| {
                        params
                            .iter()
                            .any(|b| b.name.as_deref() == Some(p.text.as_slice()))
                    });
            if !salvaged {
                let sh = &self.db;
                record_error(
                    sh,
                    Some(st),
                    0,
                    Some(b"HY093"),
                    Some(b"number of bound variables does not match number of tokens"),
                );
                report_stmt(sh, vm, st);
                return None;
            }
        }
        let src = st.query_string.borrow().clone();
        let mut out = Vec::with_capacity(src.len() + 32);
        let mut prev = 0usize;
        for p in &self.plan.placeholders {
            out.extend_from_slice(&src[prev..p.pos]);
            prev = p.pos + p.len;
            if p.bindno < 0 {
                out.push(b'?');
                continue;
            }
            let positional = p.text == b"?";
            let param = if positional {
                params.iter().find(|b| b.paramno == p.bindno)
            } else {
                params
                    .iter()
                    .find(|b| b.name.as_deref() == Some(p.text.as_slice()))
            };
            let Some(param) = param else {
                record_error(
                    &self.db,
                    Some(st),
                    0,
                    Some(b"HY093"),
                    Some(b"parameter was not defined"),
                );
                report_stmt(&self.db, vm, st);
                return None;
            };
            let mut value = match param.value.deref() {
                Zval::Ref(r) => r.get(),
                v => v,
            };
            if value.is_null() || param.param_type & 0xff == pdo::param::NULL {
                out.extend_from_slice(b"NULL");
                continue;
            }
            let ty = param.param_type & 0xff;
            let quoted = match ty {
                pdo::param::BOOL => {
                    if crate::vm::ops::truthy(&value) {
                        b"1".to_vec()
                    } else {
                        b"0".to_vec()
                    }
                }
                pdo::param::INT => to_long(&value).to_string().into_bytes(),
                _ => {
                    if ty == pdo::param::LOB {
                        // only a plain stream is read; a Pgsql LOB has no value
                        if let Zval::Resource(r) = value.clone() {
                            let mut s = crate::resource::stream_of_resource(vm, &r)?;
                            let mut data = Vec::new();
                            while let Some(chunk) = s.read_some(8192, vm) {
                                if chunk.is_empty() {
                                    break;
                                }
                                data.extend_from_slice(&chunk);
                            }
                            value = Zval::Str(ZStr::new(data));
                        }
                    }
                    let s = vm.to_zstr(&value)?;
                    let conn = self.db.conn.get();
                    quote_with(conn, s.as_bytes(), ty)?
                }
            };
            out.extend_from_slice(&quoted);
        }
        out.extend_from_slice(&src[prev..]);
        Some(out)
    }
}

impl PdoStmt for PgsqlStmt {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn execute(&self, vm: &mut Vm, st: &Stmt) -> bool {
        let _g = enter(vm);
        let h = self.db.conn.get();
        let in_trans = unsafe { PQtransactionStatus(h) } > PQTRANS_IDLE;
        // libpq forbids two unbuffered statements at once: finish any running
        // stream first (the reference does this for EVERY execute, buffered or
        // not, because libpq cannot mix the two).
        let prev = self.db.running_stmt.get();
        if !prev.is_null() {
            // SAFETY: `running_stmt` is only ever set to a live statement, and
            // that statement clears it in `Drop`.
            finish(unsafe { &*prev }, FIN_CLOSE);
        }
        self.db.running_stmt.set(std::ptr::null());
        finish(self, 0);
        self.current_row.set(0);

        if let Some(cursor) = &self.cursor_name {
            if self.is_cursor_declared.get() {
                let res = unsafe { PQclosePortal(h, cursor.as_ptr()) };
                if !res.is_null() {
                    if unsafe { PQresultStatus(res) } == PGRES_COMMAND_OK {
                        self.is_cursor_declared.set(false);
                    }
                    unsafe { PQclear(res) };
                }
            }
            // a scrollable cursor is emulated: DECLARE the statement the
            // placeholders were expanded into (active_query_string)
            let Some(expanded) = self.expand(vm, st) else {
                return false;
            };
            *st.active_query.borrow_mut() = Some(expanded);
            let active = st.active_query.borrow().clone().unwrap_or_default();
            let q = format!(
                "DECLARE {} SCROLL CURSOR WITH HOLD FOR {}",
                cursor.to_string_lossy(),
                String::from_utf8_lossy(&active)
            );
            let cq = CString::new(q).unwrap_or_default();
            let res = unsafe { PQexec(h, cq.as_ptr()) };
            self.result.set(res);
            let status = if res.is_null() {
                PGRES_FATAL_ERROR
            } else {
                unsafe { PQresultStatus(res) }
            };
            if status != PGRES_COMMAND_OK && status != PGRES_TUPLES_OK {
                record_result_error(&self.db, Some(st), res);
                if !res.is_null() {
                    unsafe { PQclear(res) };
                    self.result.set(std::ptr::null_mut());
                }
                return false;
            }
            unsafe { PQclear(res) };
            self.is_cursor_declared.set(true);
            let q = format!("FETCH FORWARD 0 FROM {}", cursor.to_string_lossy());
            let cq = CString::new(q).unwrap_or_default();
            self.result.set(unsafe { PQexec(h, cq.as_ptr()) });
        } else if self.stmt_name.borrow().is_some() {
            let is_unbuffered = self.is_unbuffered.get();
            if !self.is_prepared.get() {
                loop {
                    let name = self.stmt_name.borrow().clone().unwrap();
                    let cq = CString::new(self.query.clone()).unwrap_or_default();
                    // `S->param_types` is only allocated when the query has a
                    // placeholder map; libpq sends a zero parameter count when
                    // the type array is NULL (so "SELECT 1" prepares with 0 and
                    // a later bind of 1 parameter is a protocol error).
                    let (nparams, types): (c_int, Vec<c_uint>) = if self.plan.has_map {
                        let n = st.params.borrow().len() as c_int;
                        (n, vec![0 as c_uint; n.max(0) as usize])
                    } else {
                        (0, Vec::new())
                    };
                    let res = unsafe {
                        PQprepare(
                            h,
                            name.as_ptr(),
                            cq.as_ptr(),
                            nparams,
                            if types.is_empty() {
                                std::ptr::null()
                            } else {
                                types.as_ptr()
                            },
                        )
                    };
                    let status = if res.is_null() {
                        PGRES_FATAL_ERROR
                    } else {
                        unsafe { PQresultStatus(res) }
                    };
                    match status {
                        PGRES_COMMAND_OK | PGRES_TUPLES_OK => {
                            unsafe { PQclear(res) };
                            self.is_prepared.set(true);
                            break;
                        }
                        _ => {
                            let state = sqlstate_of(res);
                            if state.as_deref() == Some(b"42P05") {
                                // a pooled connection left it behind: drop + retry
                                if !res.is_null() {
                                    unsafe { PQclear(res) };
                                }
                                close_prepared(h, &name);
                                continue;
                            }
                            record_error(
                                &self.db,
                                Some(st),
                                PGRES_FATAL_ERROR as i64,
                                state.as_deref(),
                                None,
                            );
                            if !res.is_null() {
                                unsafe { PQclear(res) };
                            }
                            return false;
                        }
                    }
                }
            }
            let Some(binds) = self.build_binds(vm, st) else {
                return false;
            };
            let n = binds.values.len() as c_int;
            let ptrs = binds.value_ptrs();
            let name = self.stmt_name.borrow().clone().unwrap();
            if is_unbuffered {
                let ok = unsafe {
                    PQsendQueryPrepared(
                        h,
                        name.as_ptr(),
                        n,
                        ptrs.as_ptr(),
                        binds.lengths.as_ptr(),
                        binds.formats.as_ptr(),
                        0,
                    )
                };
                if ok == 0 {
                    record_error(&self.db, Some(st), 0, None, None);
                    return false;
                }
                self.after_send();
            } else {
                let res = unsafe {
                    PQexecPrepared(
                        h,
                        name.as_ptr(),
                        n,
                        ptrs.as_ptr(),
                        binds.lengths.as_ptr(),
                        binds.formats.as_ptr(),
                        0,
                    )
                };
                self.result.set(res);
            }
        } else if !self.emulated {
            // native placeholders without a prepared statement
            let Some(binds) = self.build_binds(vm, st) else {
                return false;
            };
            let n = binds.values.len() as c_int;
            let ptrs = binds.value_ptrs();
            let cq = CString::new(self.query.clone()).unwrap_or_default();
            if self.is_unbuffered.get() {
                let ok = unsafe {
                    PQsendQueryParams(
                        h,
                        cq.as_ptr(),
                        n,
                        binds.types.as_ptr(),
                        ptrs.as_ptr(),
                        binds.lengths.as_ptr(),
                        binds.formats.as_ptr(),
                        0,
                    )
                };
                if ok == 0 {
                    record_error(&self.db, Some(st), 0, None, None);
                    return false;
                }
                self.after_send();
            } else {
                let res = unsafe {
                    PQexecParams(
                        h,
                        cq.as_ptr(),
                        n,
                        binds.types.as_ptr(),
                        ptrs.as_ptr(),
                        binds.lengths.as_ptr(),
                        binds.formats.as_ptr(),
                        0,
                    )
                };
                self.result.set(res);
            }
        } else {
            // emulated: the query text carries the quoted values
            let Some(expanded) = self.expand(vm, st) else {
                return false;
            };
            *st.active_query.borrow_mut() = Some(expanded.clone());
            let cq = CString::new(expanded).unwrap_or_default();
            if self.is_unbuffered.get() {
                if unsafe { PQsendQuery(h, cq.as_ptr()) } == 0 {
                    record_error(&self.db, Some(st), 0, None, None);
                    return false;
                }
                self.after_send();
            } else {
                self.result.set(unsafe { PQexec(h, cq.as_ptr()) });
            }
        }

        let res = self.result.get();
        let status = if res.is_null() {
            PGRES_FATAL_ERROR
        } else {
            unsafe { PQresultStatus(res) }
        };
        if status != PGRES_COMMAND_OK && status != PGRES_TUPLES_OK && status != PGRES_SINGLE_TUPLE {
            record_result_error(&self.db, Some(st), res);
            return false;
        }
        let nf = unsafe { PQnfields(res) };
        self.column_count.set(nf as i64);
        pdo::set_column_count(st, nf as i64);
        {
            let mut cols = self.cols.borrow_mut();
            cols.clear();
            for i in 0..nf {
                cols.push(unsafe { PQftype(res, i) });
            }
        }
        if status == PGRES_COMMAND_OK {
            let n = atol(&cstr(unsafe { PQcmdTuples(res) }));
            st.row_count.set(n);
            self.row_count.set(n);
        } else {
            let n = unsafe { PQntuples(res) } as i64;
            st.row_count.set(n);
            self.row_count.set(n);
        }
        if in_trans && unsafe { PQtransactionStatus(h) } <= PQTRANS_IDLE {
            let ids: Vec<i64> = std::mem::take(&mut *self.db.lob_streams.borrow_mut());
            close_lob_ids(vm, &ids);
        }
        true
    }

    fn fetch(&self, vm: &mut Vm, st: &Stmt) -> Option<Vec<Zval>> {
        let _g = enter(vm);
        let h = self.db.conn.get();
        if let Some(cursor) = &self.cursor_name {
            let old = self.result.get();
            if !old.is_null() {
                unsafe { PQclear(old) };
                self.result.set(std::ptr::null_mut());
            }
            let q = format!("FETCH NEXT FROM {}", cursor.to_string_lossy());
            let cq = CString::new(q).unwrap_or_default();
            let res = unsafe { PQexec(h, cq.as_ptr()) };
            self.result.set(res);
            let status = if res.is_null() {
                PGRES_FATAL_ERROR
            } else {
                unsafe { PQresultStatus(res) }
            };
            if status != PGRES_COMMAND_OK && status != PGRES_TUPLES_OK {
                record_result_error(&self.db, Some(st), res);
                return None;
            }
            if unsafe { PQntuples(res) } > 0 {
                self.current_row.set(1);
                return Some(self.row(vm, res, 0));
            }
            return None;
        }
        if self.is_running_unbuffered.get()
            && self.running_self()
            && self.current_row.get() >= st.row_count.get() as i32
        {
            let old = self.result.get();
            if !old.is_null() {
                unsafe { PQclear(old) };
                self.result.set(std::ptr::null_mut());
            }
            let res = unsafe { PQgetResult(h) };
            self.result.set(res);
            if res.is_null() {
                self.is_running_unbuffered.set(false);
                st.row_count.set(0);
                self.row_count.set(0);
                self.current_row.set(0);
                return None;
            }
            let status = unsafe { PQresultStatus(res) };
            if status != PGRES_COMMAND_OK
                && status != PGRES_TUPLES_OK
                && status != PGRES_SINGLE_TUPLE
            {
                record_result_error(&self.db, Some(st), res);
                return None;
            }
            let n = unsafe { PQntuples(res) } as i64;
            st.row_count.set(n);
            self.row_count.set(n);
            self.current_row.set(0);
            if n == 0 {
                finish(self, 0);
            }
        }
        let res = self.result.get();
        if !res.is_null() && self.current_row.get() < st.row_count.get() as i32 {
            self.current_row.set(self.current_row.get() + 1);
            let row = self.current_row.get() - 1;
            return Some(self.row(vm, res, row));
        }
        None
    }

    fn describe(&self, col: usize) -> Option<ZStr> {
        let res = self.result.get();
        if res.is_null() || col >= unsafe { PQnfields(res) } as usize {
            return None;
        }
        Some(ZStr::new(cstr(unsafe { PQfname(res, col as c_int) })))
    }

    fn describe_maxlen(&self, col: usize) -> i64 {
        let res = self.result.get();
        if res.is_null() {
            return -1;
        }
        (unsafe { PQfsize(res, col as c_int) }) as i64
    }

    fn describe_precision(&self, col: usize) -> i64 {
        let res = self.result.get();
        if res.is_null() {
            return 0;
        }
        (unsafe { PQfmod(res, col as c_int) }) as i64
    }

    fn column_count(&self) -> i64 {
        self.column_count.get()
    }

    fn row_count(&self) -> i64 {
        self.row_count.get()
    }

    fn close_cursor(&self) {
        // pdo_pgsql_stmt_cursor_closer is a no-op in the reference
    }

    fn column_meta(&self, _vm: &mut Vm, st: &Stmt, col: usize) -> Option<ZArray> {
        let res = self.result.get();
        if res.is_null() || col >= st.column_count.get().max(0) as usize {
            return None;
        }
        let oid = *self.cols.borrow().get(col)?;
        let mut a = ZArray::new();
        a.set(Key::from("pgsql:oid"), Zval::Long(oid as i64));
        let table_oid = unsafe { PQftable(res, col as c_int) };
        a.set(Key::from("pgsql:table_oid"), Zval::Long(table_oid as i64));
        if let Some(name) = table_name_for_oid(self.db.conn.get(), table_oid) {
            a.set(Key::from("table"), Zval::Str(ZStr::new(name)));
        }
        let native: Option<&str> = match oid {
            BOOLOID => Some("bool"),
            BYTEAOID => Some("bytea"),
            INT8OID => Some("int8"),
            INT2OID => Some("int2"),
            INT4OID => Some("int4"),
            FLOAT4OID => Some("float4"),
            FLOAT8OID => Some("float8"),
            TEXTOID => Some("text"),
            VARCHAROID => Some("varchar"),
            DATEOID => Some("date"),
            TIMESTAMPOID => Some("timestamp"),
            _ => None,
        };
        match native {
            Some(n) => {
                a.set(Key::from("native_type"), Zval::from(n));
            }
            None => {
                let q = format!("SELECT TYPNAME FROM PG_TYPE WHERE OID={oid}");
                let cq = CString::new(q).unwrap_or_default();
                let r = unsafe { PQexec(self.db.conn.get(), cq.as_ptr()) };
                if !r.is_null() {
                    if unsafe { PQresultStatus(r) } == PGRES_TUPLES_OK
                        && unsafe { PQntuples(r) } == 1
                    {
                        let p = unsafe { PQgetvalue(r, 0, 0) };
                        a.set(Key::from("native_type"), Zval::Str(ZStr::new(cstr(p))));
                    }
                    unsafe { PQclear(r) };
                }
            }
        }
        let pdo_type = match oid {
            BOOLOID => pdo::param::BOOL,
            INT2OID | INT4OID | INT8OID => pdo::param::INT,
            OIDOID | BYTEAOID => pdo::param::LOB,
            _ => pdo::param::STR,
        };
        a.set(Key::from("pdo_type"), Zval::Long(pdo_type));
        Some(a)
    }

    fn get_attribute(&self, _vm: &mut Vm, attr: i64) -> Option<Zval> {
        if attr == attr::RESULT_MEMORY_SIZE {
            let res = self.result.get();
            if res.is_null() {
                return None;
            }
            return Some(Zval::Long(unsafe { PQresultMemorySize(res) } as i64));
        }
        None
    }

    fn stmt_get_attribute(&self, vm: &mut Vm, attr: i64, st: &Stmt) -> Option<Zval> {
        if attr != attr::RESULT_MEMORY_SIZE {
            return self.get_attribute(vm, attr);
        }
        let res = self.result.get();
        if !res.is_null() && st.executed.get() {
            return Some(Zval::Long(unsafe { PQresultMemorySize(res) } as i64));
        }
        let name = self
            .stmt_name
            .borrow()
            .as_ref()
            .map(|c| c.to_string_lossy().into_owned())
            .unwrap_or_default();
        record_error(
            &self.db,
            Some(st),
            0,
            Some(b"HY000"),
            Some(format!("statement '{name}' has not been executed yet").as_bytes()),
        );
        Some(Zval::Null)
    }

    fn set_attribute(&self, _vm: &mut Vm, _attr: i64, _v: &Zval) -> bool {
        false
    }

    fn fetch_lob(&self, vm: &mut Vm, _st: &Stmt, col: usize) -> Option<Zval> {
        let res = self.result.get();
        if res.is_null() || self.current_row.get() <= 0 {
            return None;
        }
        let oid_type = *self.cols.borrow().get(col)?;
        if oid_type != OIDOID {
            return None;
        }
        let row = self.current_row.get() - 1;
        if unsafe { PQgetisnull(res, row, col as c_int) } != 0 {
            return None;
        }
        let p = unsafe { PQgetvalue(res, row, col as c_int) };
        let len = unsafe { PQgetlength(res, row, col as c_int) } as usize;
        let oid = atol(unsafe { std::slice::from_raw_parts(p as *const u8, len) }) as c_uint;
        let lfd = unsafe { lo_open(self.db.conn.get(), oid, INV_READ) };
        if lfd < 0 {
            return None;
        }
        Some(make_lob_stream(vm, &self.db, lfd, oid))
    }

    fn normalize_param(&self, vm: &mut Vm, st: &Stmt, p: &mut BoundParam) -> bool {
        match self.normalize(p) {
            Ok(()) => true,
            Err((state, msg)) => {
                record_error(&self.db, Some(st), 0, Some(&state), Some(&msg));
                report_stmt(&self.db, vm, st);
                false
            }
        }
    }

    fn emulate_override(&self) -> Option<bool> {
        Some(self.emulated)
    }
}

impl PgsqlStmt {
    /// Unbuffered dispatch: single-row mode plus the first result row.
    fn after_send(&self) {
        let h = self.db.conn.get();
        self.is_running_unbuffered.set(true);
        self.mark_running();
        unsafe { PQsetSingleRowMode(h) };
        self.result.set(unsafe { PQgetResult(h) });
    }

    fn row(&self, vm: &mut Vm, res: *mut PGresult, row: c_int) -> Vec<Zval> {
        let n = unsafe { PQnfields(res) };
        let cols = self.cols.borrow().clone();
        let mut out = Vec::with_capacity(n.max(0) as usize);
        for i in 0..n {
            let oid = cols.get(i as usize).copied().unwrap_or(0);
            out.push(column_value(vm, res, row, i, oid));
        }
        out
    }
}

fn table_name_for_oid(conn: *mut PGconn, oid: c_uint) -> Option<Vec<u8>> {
    let q = format!("SELECT RELNAME FROM PG_CLASS WHERE OID={}", oid as i64);
    let cq = CString::new(q).unwrap_or_default();
    let res = unsafe { PQexec(conn, cq.as_ptr()) };
    if res.is_null() {
        return None;
    }
    let mut out = None;
    if unsafe { PQresultStatus(res) } == PGRES_TUPLES_OK
        && unsafe { PQntuples(res) } >= 1
        && unsafe { PQgetisnull(res, 0, 0) } == 0
    {
        out = Some(cstr(unsafe { PQgetvalue(res, 0, 0) }));
    }
    unsafe { PQclear(res) };
    out
}

/// The OID behind a `Pdo\Pgsql::lobOpen()` stream resource.
fn lob_stream_oid(r: &crate::resource::Resource) -> Option<c_uint> {
    let k = r.kind.try_borrow().ok()?;
    match &*k {
        crate::resource::ResourceKind::Stream(s) => match &s.data {
            crate::resource::StreamData::PgsqlLob(l) => Some(l.oid),
            _ => None,
        },
        _ => None,
    }
}

// ---- large-object streams -----------------------------------------------------

/// `pdo_pgsql_lob_stream_ops`: blocking `lo_read`/`lo_write` on the connection.
pub struct LobStream {
    db: Rc<PgsqlDb>,
    lfd: c_int,
    pub oid: c_uint,
    pos: u64,
}

impl Drop for LobStream {
    fn drop(&mut self) {
        let h = self.db.conn.get();
        if !h.is_null() {
            unsafe { lo_close(h, self.lfd) };
        }
    }
}

impl LobStream {
    pub fn read_into(&mut self, buf: &mut [u8]) -> std::io::Result<(usize, bool)> {
        let h = self.db.conn.get();
        let n = unsafe { lo_read(h, self.lfd, buf.as_mut_ptr() as *mut c_char, buf.len()) };
        if n < 0 {
            return Err(std::io::Error::from_raw_os_error(libc::EIO));
        }
        Ok((n as usize, (n as usize) < buf.len()))
    }

    pub fn write(&mut self, data: &[u8]) -> Option<usize> {
        let h = self.db.conn.get();
        let n = unsafe { lo_write(h, self.lfd, data.as_ptr() as *const c_char, data.len()) };
        if n < 0 { None } else { Some(n as usize) }
    }

    pub fn seek(&mut self, pos: std::io::SeekFrom) -> std::io::Result<u64> {
        use std::io::SeekFrom;
        let h = self.db.conn.get();
        let (off, whence) = match pos {
            SeekFrom::Start(o) => (o as i64, 0),
            SeekFrom::Current(o) => (o, 1),
            SeekFrom::End(o) => (o, 2),
        };
        let n = unsafe { lo_lseek64(h, self.lfd, off, whence) };
        if n < 0 {
            return Err(std::io::Error::from_raw_os_error(libc::EIO));
        }
        self.pos = n as u64;
        Ok(n as u64)
    }

    pub fn position(&self) -> u64 {
        self.pos
    }
}

fn make_lob_stream(vm: &mut Vm, db: &Rc<PgsqlDb>, lfd: c_int, oid: c_uint) -> Zval {
    let o = super::streams::Opened::new(
        crate::resource::StreamData::PgsqlLob(Box::new(LobStream {
            db: db.clone(),
            lfd,
            oid,
            pos: 0,
        })),
        None,
        "pdo_pgsql lob stream",
        b"r+b",
    );
    // php_stream_alloc(&ops, self, 0, "r+b"): both ops are always there
    let st = o.into_stream(vm, b"", true, true, "Pdo\\Pgsql::lobOpen");
    let v = crate::resource::make_resource(vm, crate::resource::ResourceKind::Stream(st));
    if let Zval::Resource(r) = &v {
        db.lob_streams.borrow_mut().push(r.id);
    }
    v
}

// ---- Pdo\Pgsql methods ---------------------------------------------------------

fn pgsql_this(vm: &mut Vm) -> Option<(Rc<Db>, Rc<PgsqlDb>)> {
    let o = this_obj(vm)?;
    let db = o.native::<pdo::DbObj, _>(|d| d.d.clone())?;
    if db.driver.borrow().is_none() {
        vm.throw_error(
            "Error",
            format!("{} object is uninitialized", o.ce().name.to_string_lossy()),
        );
        return None;
    }
    let sh = sh_of(vm)?;
    Some((db, sh))
}

pub fn escape_identifier(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let _g = enter(vm);
    let Some((_db, sh)) = pgsql_this(vm) else {
        return Zval::Null;
    };
    let s = vm.zval_to_bytes_silent(&arg(args, 0));
    let h = sh.conn.get();
    let p = unsafe { PQescapeIdentifier(h, s.as_ptr() as *const c_char, s.len()) };
    if p.is_null() {
        record_error(&sh, None, PGRES_FATAL_ERROR as i64, None, None);
        report(&sh, vm);
        return Zval::Null;
    }
    let out = cstr(p);
    unsafe { PQfreemem(p as *mut c_void) };
    Zval::Str(ZStr::new(out))
}

/// The shared state of the COPY helpers.
struct CopyCtx {
    sh: Rc<PgsqlDb>,
}

impl CopyCtx {
    fn h(&self) -> *mut PGconn {
        self.sh.conn.get()
    }

    fn drain_results(&self) {
        loop {
            let r = unsafe { PQgetResult(self.h()) };
            if r.is_null() {
                break;
            }
            unsafe { PQclear(r) };
        }
    }

    fn fail(&self, vm: &mut Vm, res: *const PGresult, msg: Option<&[u8]>) -> bool {
        let state = sqlstate_of(res);
        record_error(
            &self.sh,
            None,
            PGRES_FATAL_ERROR as i64,
            state.as_deref(),
            msg,
        );
        report(&self.sh, vm);
        false
    }

    /// `PQexec` a COPY command, expecting `want` (`COPY_IN`/`COPY_OUT`).
    fn begin(&self, vm: &mut Vm, sql: &[u8], want: c_int) -> bool {
        self.drain_results();
        let cq = CString::new(sql.to_vec()).unwrap_or_default();
        let res = unsafe { PQexec(self.h(), cq.as_ptr()) };
        let status = if res.is_null() {
            PGRES_FATAL_ERROR
        } else {
            unsafe { PQresultStatus(res) }
        };
        if status == want {
            unsafe { PQclear(res) };
            return true;
        }
        self.fail(vm, res, None);
        if !res.is_null() {
            unsafe { PQclear(res) };
        }
        false
    }

    /// `_pdo_pgsql_send_copy_data`.
    fn send_line(&self, vm: &mut Vm, row: &Zval) -> bool {
        let Some(s) = vm.to_zstr(row) else {
            return false;
        };
        let mut data = s.as_bytes().to_vec();
        if data.last() != Some(&b'\n') {
            data.push(b'\n');
        }
        let h = self.h();
        unsafe { PQputCopyData(h, data.as_ptr() as *const c_char, data.len() as c_int) == 1 }
    }

    /// `PQputCopyEnd` + the command result.
    fn end_copy(&self, vm: &mut Vm, abort: bool) -> bool {
        let h = self.h();
        let err = if abort {
            c"COPY terminated by PDO".as_ptr()
        } else {
            std::ptr::null()
        };
        if unsafe { PQputCopyEnd(h, err) } != 1 {
            return self.fail(vm, std::ptr::null(), None);
        }
        let mut failed = false;
        loop {
            let r = unsafe { PQgetResult(h) };
            if r.is_null() {
                break;
            }
            if unsafe { PQresultStatus(r) } != PGRES_COMMAND_OK {
                let state = sqlstate_of(r);
                record_error(
                    &self.sh,
                    None,
                    PGRES_FATAL_ERROR as i64,
                    state.as_deref(),
                    None,
                );
                failed = true;
            }
            unsafe { PQclear(r) };
        }
        if failed {
            report(&self.sh, vm);
            return false;
        }
        true
    }

    /// Drain a COPY OUT stream into `out`, or into `file` when given.
    fn read_copy_out(
        &self,
        vm: &mut Vm,
        mut file: Option<&mut std::fs::File>,
    ) -> Option<Vec<Vec<u8>>> {
        let mut rows: Vec<Vec<u8>> = Vec::new();
        let h = self.h();
        loop {
            let mut buf: *mut c_char = std::ptr::null_mut();
            let n = unsafe { PQgetCopyData(h, &mut buf, 0) };
            if n == -1 {
                break;
            }
            if n > 0 {
                let data = unsafe { std::slice::from_raw_parts(buf as *const u8, n as usize) };
                match file.as_deref_mut() {
                    Some(f) => {
                        use std::io::Write;
                        if f.write_all(data).is_err() {
                            unsafe { PQfreemem(buf as *mut c_void) };
                            return None;
                        }
                    }
                    None => rows.push(data.to_vec()),
                }
                unsafe { PQfreemem(buf as *mut c_void) };
            } else {
                self.fail(vm, std::ptr::null(), None);
                return None;
            }
        }
        self.drain_results();
        Some(rows)
    }
}

fn copy_query(
    table: &[u8],
    fields: Option<&[u8]>,
    delim: Option<&[u8]>,
    null_as: Option<&[u8]>,
    to: bool,
) -> Vec<u8> {
    // `pg_delim_len ? *pg_delim : '\t'`, `pg_null_as_len ? pg_null_as : "\\\\N"`:
    // an empty string still counts as "given" in C (the length check is on the
    // caller's value, not emptiness), so only a missing argument falls back.
    let delim = delim.and_then(|d| d.first().copied()).unwrap_or(b'\t');
    let null_as = null_as.unwrap_or(b"\\\\N");
    // pre-9.0 syntax, exactly as pgsql_driver.c builds it ("TO STDIN" for a
    // COPY OUT is what the reference sends and the server accepts)
    let mut q = b"COPY ".to_vec();
    q.extend_from_slice(table);
    if let Some(f) = fields {
        q.extend_from_slice(b" (");
        q.extend_from_slice(f);
        q.push(b')');
    }
    q.extend_from_slice(if to { b" TO STDIN" } else { b" FROM STDIN" });
    q.extend_from_slice(b" WITH DELIMITER E'");
    q.push(delim);
    q.extend_from_slice(b"' NULL AS E'");
    q.extend_from_slice(null_as);
    q.extend_from_slice(b"'");
    q
}

fn copy_common(vm: &mut Vm, args: &mut CallArgs, kind: CopyKind) -> Zval {
    let _g = enter(vm);
    let Some((db, sh)) = pgsql_this(vm) else {
        return Zval::Null;
    };
    // PDO_DBH_CLEAR_ERR: a fresh error state for the whole call
    sh.err.borrow_mut().0 = 0;
    set_sqlstate(&db.error_code, pdo::ERR_NONE);
    // pgsqlCopyToArray has no filename, so its option indices shift by one
    let (delim_idx, null_idx, fields_idx) = if matches!(kind, CopyKind::ToArray) {
        (1, 2, 3)
    } else {
        (2, 3, 4)
    };
    let table = vm.zval_to_bytes_silent(&arg(args, 0));
    let to = matches!(kind, CopyKind::ToArray | CopyKind::ToFile);
    let fields = if has_arg(args, fields_idx) && !arg(args, fields_idx).is_null() {
        Some(vm.zval_to_bytes_silent(&arg(args, fields_idx)))
    } else {
        None
    };
    let delim = if has_arg(args, delim_idx) && !arg(args, delim_idx).is_null() {
        Some(vm.zval_to_bytes_silent(&arg(args, delim_idx)))
    } else {
        None
    };
    let null_as = if has_arg(args, null_idx) && !arg(args, null_idx).is_null() {
        Some(vm.zval_to_bytes_silent(&arg(args, null_idx)))
    } else {
        None
    };
    let sql = copy_query(
        &table,
        fields.as_deref(),
        delim.as_deref(),
        null_as.as_deref(),
        to,
    );
    let ctx = CopyCtx { sh: sh.clone() };
    match kind {
        CopyKind::ToArray | CopyKind::ToFile => {
            if !ctx.begin(vm, &sql, PGRES_COPY_OUT) {
                return Zval::Bool(false);
            }
            if matches!(kind, CopyKind::ToFile) {
                let name = vm.zval_to_bytes_silent(&arg(args, 1));
                let path = String::from_utf8_lossy(&name).into_owned();
                let mut file = match std::fs::File::create(std::path::Path::new(&path)) {
                    Ok(f) => f,
                    Err(_) => {
                        ctx.fail(
                            vm,
                            std::ptr::null(),
                            Some(b"Unable to open the file for writing"),
                        );
                        return Zval::Bool(false);
                    }
                };
                if ctx.read_copy_out(vm, Some(&mut file)).is_none() {
                    return Zval::Bool(false);
                }
                return Zval::Bool(true);
            }
            let Some(rows) = ctx.read_copy_out(vm, None) else {
                return Zval::Bool(false);
            };
            let mut a = ZArray::new();
            for r in rows {
                a.push(Zval::Str(ZStr::new(r)));
            }
            Zval::arr(a)
        }
        CopyKind::FromArray | CopyKind::FromFile => {
            if !ctx.begin(vm, &sql, PGRES_COPY_IN) {
                return Zval::Bool(false);
            }
            if matches!(kind, CopyKind::FromFile) {
                let name = vm.zval_to_bytes_silent(&arg(args, 1));
                let path = String::from_utf8_lossy(&name).into_owned();
                let data = match std::fs::read(std::path::Path::new(&path)) {
                    Ok(d) => d,
                    Err(_) => {
                        ctx.fail(vm, std::ptr::null(), Some(b"Unable to open the file"));
                        return Zval::Bool(false);
                    }
                };
                let h = ctx.h();
                for line in data.split(|&b| b == b'\n') {
                    if line.is_empty() {
                        continue;
                    }
                    let mut row = line.to_vec();
                    row.push(b'\n');
                    if unsafe {
                        PQputCopyData(h, row.as_ptr() as *const c_char, row.len() as c_int)
                    } != 1
                    {
                        ctx.fail(vm, std::ptr::null(), None);
                        return Zval::Bool(false);
                    }
                }
            } else {
                let source = arg(args, 1);
                let mut aborted = false;
                match source.deref() {
                    Zval::Arr(a) => {
                        let items: Vec<Zval> = a.map_entries(|_, v| v.clone());
                        for v in items {
                            if !ctx.send_line(vm, &v) {
                                aborted = true;
                                break;
                            }
                        }
                    }
                    Zval::Obj(o) => {
                        let o = o.clone();
                        let mut failed = false;
                        vm.iterate_object(&o, &mut |vm, _k, v| {
                            if !ctx.send_line(vm, &v) {
                                failed = true;
                                return false;
                            }
                            true
                        });
                        if failed {
                            aborted = true;
                        }
                    }
                    _ => {}
                }
                if aborted {
                    if vm.exception.is_some() {
                        // a row failed to convert: the reference returns with the
                        // exception pending and leaves the COPY untouched, so the
                        // connection's error info stays as it was
                        return Zval::Null;
                    }
                    ctx.fail(vm, std::ptr::null(), None);
                    return Zval::Bool(false);
                }
            }
            Zval::Bool(ctx.end_copy(vm, false))
        }
    }
}

#[derive(Clone, Copy)]
enum CopyKind {
    FromArray,
    FromFile,
    ToArray,
    ToFile,
}

pub fn copy_from_array(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    copy_common(vm, args, CopyKind::FromArray)
}

pub fn copy_from_file(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    copy_common(vm, args, CopyKind::FromFile)
}

pub fn copy_to_array(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    copy_common(vm, args, CopyKind::ToArray)
}

pub fn copy_to_file(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    copy_common(vm, args, CopyKind::ToFile)
}

pub fn lob_create(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let _g = enter(vm);
    let Some((_db, sh)) = pgsql_this(vm) else {
        return Zval::Null;
    };
    let oid = unsafe { lo_creat(sh.conn.get(), INV_READ | INV_WRITE) };
    if oid != 0 {
        return Zval::Str(ZStr::new(oid.to_string().into_bytes()));
    }
    record_error(&sh, None, PGRES_FATAL_ERROR as i64, None, None);
    report(&sh, vm);
    Zval::Bool(false)
}

pub fn lob_open(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let _g = enter(vm);
    let oid_str = vm.zval_to_bytes_silent(&arg(args, 0));
    let mode_str = if has_arg(args, 1) {
        vm.zval_to_bytes_silent(&arg(args, 1))
    } else {
        b"rb".to_vec()
    };
    let oid = atol(&oid_str) as c_uint;
    let mode = if mode_str.iter().any(|&b| b == b'+' || b == b'w') {
        INV_READ | INV_WRITE
    } else {
        INV_READ
    };
    let Some((_db, sh)) = pgsql_this(vm) else {
        return Zval::Null;
    };
    let lfd = unsafe { lo_open(sh.conn.get(), oid, mode) };
    if lfd >= 0 {
        return make_lob_stream(vm, &sh, lfd, oid);
    }
    record_error(&sh, None, PGRES_FATAL_ERROR as i64, None, None);
    report(&sh, vm);
    Zval::Bool(false)
}

pub fn lob_unlink(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let _g = enter(vm);
    let oid_str = vm.zval_to_bytes_silent(&arg(args, 0));
    let oid = atol(&oid_str) as c_uint;
    let Some((_db, sh)) = pgsql_this(vm) else {
        return Zval::Null;
    };
    if unsafe { lo_unlink(sh.conn.get(), oid) } == 1 {
        return Zval::Bool(true);
    }
    record_error(&sh, None, PGRES_FATAL_ERROR as i64, None, None);
    report(&sh, vm);
    Zval::Bool(false)
}

pub fn get_notify(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let _g = enter(vm);
    let Some((db, sh)) = pgsql_this(vm) else {
        return Zval::Null;
    };
    let mut result_type = if has_arg(args, 0) {
        to_long(&arg(args, 0).deref())
    } else {
        pdo::fetch::USE_DEFAULT
    };
    let mut ms_timeout = if has_arg(args, 1) {
        to_long(&arg(args, 1).deref())
    } else {
        0
    };
    if result_type == pdo::fetch::USE_DEFAULT {
        result_type = db.default_fetch_type.get() & !pdo::fetch::FLAGS;
    }
    if result_type != pdo::fetch::BOTH
        && result_type != pdo::fetch::ASSOC
        && result_type != pdo::fetch::NUM
    {
        vm.arg_value_error(
            1,
            "must be one of PDO::FETCH_BOTH, PDO::FETCH_ASSOC, or PDO::FETCH_NUM",
        );
        return Zval::Null;
    }
    if ms_timeout < 0 {
        vm.arg_value_error(2, "must be greater than or equal to 0");
        return Zval::Null;
    }
    if ms_timeout > c_int::MAX as i64 {
        vm.warn(format!("Timeout was shrunk to {}", c_int::MAX));
        ms_timeout = c_int::MAX as i64;
    }
    let h = sh.conn.get();
    if unsafe { PQconsumeInput(h) } == 0 {
        record_error(&sh, None, PGRES_FATAL_ERROR as i64, None, None);
        report(&sh, vm);
        return Zval::Bool(false);
    }
    let mut notify = unsafe { PQnotifies(h) };
    if ms_timeout != 0 && notify.is_null() {
        let fd = unsafe { PQsocket(h) };
        if fd >= 0 {
            let mut pfd = libc::pollfd {
                fd,
                events: libc::POLLIN,
                revents: 0,
            };
            unsafe { libc::poll(&mut pfd, 1, ms_timeout as c_int) };
        }
        if unsafe { PQconsumeInput(h) } == 0 {
            record_error(&sh, None, PGRES_FATAL_ERROR as i64, None, None);
            report(&sh, vm);
            return Zval::Bool(false);
        }
        notify = unsafe { PQnotifies(h) };
    }
    if notify.is_null() {
        return Zval::Bool(false);
    }
    let n = unsafe { &*(notify as *const PgNotify) };
    let relname = cstr(n.relname);
    let pid = n.be_pid as i64;
    let extra = cstr(n.extra);
    let mut a = ZArray::new();
    if result_type == pdo::fetch::NUM || result_type == pdo::fetch::BOTH {
        a.push(Zval::Str(ZStr::new(relname.clone())));
        a.push(Zval::Long(pid));
        if !extra.is_empty() {
            a.push(Zval::Str(ZStr::new(extra.clone())));
        }
    }
    if result_type == pdo::fetch::ASSOC || result_type == pdo::fetch::BOTH {
        a.set(Key::from("message"), Zval::Str(ZStr::new(relname)));
        a.set(Key::from("pid"), Zval::Long(pid));
        if !extra.is_empty() {
            a.set(Key::from("payload"), Zval::Str(ZStr::new(extra)));
        }
    }
    unsafe { PQfreemem(notify as *mut c_void) };
    Zval::arr(a)
}

pub fn get_pid(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let _g = enter(vm);
    let Some((_db, sh)) = pgsql_this(vm) else {
        return Zval::Null;
    };
    Zval::Long(unsafe { PQbackendPID(sh.conn.get()) } as i64)
}

pub fn set_notice_callback(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_db, sh)) = pgsql_this(vm) else {
        return Zval::Null;
    };
    let v = arg(args, 0);
    if v.deref().is_null() {
        *sh.notice_callback.borrow_mut() = None;
    } else {
        *sh.notice_callback.borrow_mut() = Some(v);
    }
    Zval::Null
}

/// The `Pdo\Pgsql` class registration: inherits the PDO handlers and adds its
/// own methods.
pub static PDO_PGSQL: crate::builtins::BuiltinClass = crate::builtins::BuiltinClass {
    name: "pdo\\pgsql",
    methods: &[
        ("escapeidentifier", escape_identifier),
        ("copyfromarray", copy_from_array),
        ("copyfromfile", copy_from_file),
        ("copytoarray", copy_to_array),
        ("copytofile", copy_to_file),
        ("lobcreate", lob_create),
        ("lobopen", lob_open),
        ("lobunlink", lob_unlink),
        ("getnotify", get_notify),
        ("getpid", get_pid),
        ("setnoticecallback", set_notice_callback),
    ],
    create: Some(pdo::create_db),
    no_new: false,
    no_clone: true,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

impl crate::object::NativeData for PgsqlDriver {
    // ext/pdo_pgsql/pgsql_driver.c: pgsql_methods.get_gc is NULL.
    fn gc_trace(&self, _: &mut dyn FnMut(&Zval)) {}

    fn trace(&self, visit: &mut dyn FnMut(&Zval)) {
        if let Some(v) = self.sh.notice_callback.borrow().as_ref() {
            visit(v);
        }
    }
}

impl crate::object::NativeData for PgsqlStmt {
    fn trace(&self, visit: &mut dyn FnMut(&Zval)) {
        let _ = visit; // Native handles only; shared DB callbacks belong to the DB object.
    }
}
