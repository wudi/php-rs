//! ext/pdo_odbc (`odbc_driver.c`, `odbc_stmt.c`, `pdo_odbc.c`): the PDO
//! driver boundary over unixODBC (`unixodbc.rs` / Homebrew `libodbc`).
//! The factory, connect-string quoting, and statement execute/fetch sequence
//! follow the C driver so DSN-less SQLite ODBC connects
//! (`Driver=/path/libsqlite3odbc.dylib;Database=:memory:`) work.

#![allow(non_snake_case, non_camel_case_types)]

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use super::pdo::{self, Db, PdoDriver, PdoStmt, Stmt};
use super::unixodbc::{self, SQLHANDLE, SQLHDBC, SQLHENV, SQLHSTMT, SQLLEN, SQLRETURN, succeeded};
use crate::array::ZArray;
use crate::vm::Vm;
use crate::vm::ops::{to_long, truthy};
use crate::zval::{ZStr, Zval};

/// `PDO_ODBC_ATTR_*` (`php_pdo_odbc_int.h`: `PDO_ATTR_DRIVER_SPECIFIC` + 1).
pub mod attr {
    pub const USE_CURSOR_LIBRARY: i64 = 1000;
    pub const ASSUME_UTF8: i64 = 1001;
}

pub const ATTR_USE_CURSOR_LIBRARY: i64 = attr::USE_CURSOR_LIBRARY;
pub const ATTR_ASSUME_UTF8: i64 = attr::ASSUME_UTF8;

const SQL_DBMS_NAME: unixodbc::SQLUSMALLINT = 17;
const SQL_DBMS_VER: unixodbc::SQLUSMALLINT = 18;
const SQL_ATTR_CURSOR_SCROLLABLE: unixodbc::SQLINTEGER = -1;
const SQL_SCROLLABLE: unixodbc::SQLULEN = 1;
const PDO_CURSOR_FWDONLY: i64 = 0;
/// `LONG_COLUMN_BUFFER_SIZE`: Zend page size minus string-header overhead.
const LONG_COLUMN_BUFFER_SIZE: usize = 4096 - 32;
const PDO_ODBC_TYPE: &str = "unixODBC";

// ---- error state (`pdo_odbc_errinfo`) ----------------------------------------

#[derive(Clone, Default)]
struct ErrInfo {
    last_state: Vec<u8>,
    last_err_msg: Vec<u8>,
    last_error: unixodbc::SQLINTEGER,
    file: &'static str,
    line: u32,
    what: &'static str,
}

impl ErrInfo {
    fn is_empty(&self) -> bool {
        self.last_err_msg.is_empty()
    }

    fn info_message(&self) -> Vec<u8> {
        format!(
            "{} ({}[{}] at {}:{})",
            String::from_utf8_lossy(&self.last_err_msg),
            self.what,
            self.last_error,
            self.file,
            self.line
        )
        .into_bytes()
    }
}

fn c_bytes(s: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(s.len() + 1);
    v.extend_from_slice(s);
    v.push(0);
    v
}

fn bytes_until_nul(buf: &[u8]) -> Vec<u8> {
    match buf.iter().position(|&b| b == 0) {
        Some(n) => buf[..n].to_vec(),
        None => buf.to_vec(),
    }
}

fn contains_ci(hay: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() || needle.len() > hay.len() {
        return false;
    }
    hay.windows(needle.len())
        .any(|w| w.eq_ignore_ascii_case(needle))
}

fn maybe_quote(s: &[u8]) -> Vec<u8> {
    if !unixodbc::connstr_is_quoted(s) && unixodbc::connstr_should_quote(s) {
        unixodbc::connstr_quote(s)
    } else {
        s.to_vec()
    }
}

fn opt_lval(options: Option<&ZArray>, idx: i64, def: i64) -> i64 {
    match options.and_then(|o| o.get_int(idx)) {
        Some(v) => to_long(&v.deref()),
        None => def,
    }
}

fn int_as_ptr(v: usize) -> unixodbc::SQLPOINTER {
    v as unixodbc::SQLPOINTER
}

fn set_code(slot: &RefCell<Vec<u8>>, code: &[u8]) {
    let mut c = slot.borrow_mut();
    c.clear();
    c.extend_from_slice(code);
}

fn sql_error(
    htype: unixodbc::SQLSMALLINT,
    eh: SQLHANDLE,
    state: &mut [u8],
    native: &mut unixodbc::SQLINTEGER,
    message: &mut [u8],
    msglen: &mut unixodbc::SQLSMALLINT,
) -> SQLRETURN {
    let max = (message.len().saturating_sub(1)) as unixodbc::SQLSMALLINT;
    unsafe {
        match htype {
            unixodbc::SQL_HANDLE_STMT => unixodbc::SQLError(
                unixodbc::SQL_NULL_HENV,
                unixodbc::SQL_NULL_HDBC,
                eh,
                state.as_mut_ptr(),
                native,
                message.as_mut_ptr(),
                max,
                msglen,
            ),
            unixodbc::SQL_HANDLE_DBC => unixodbc::SQLError(
                unixodbc::SQL_NULL_HENV,
                eh,
                unixodbc::SQL_NULL_HSTMT,
                state.as_mut_ptr(),
                native,
                message.as_mut_ptr(),
                max,
                msglen,
            ),
            _ => unixodbc::SQLError(
                eh,
                unixodbc::SQL_NULL_HDBC,
                unixodbc::SQL_NULL_HSTMT,
                state.as_mut_ptr(),
                native,
                message.as_mut_ptr(),
                max,
                msglen,
            ),
        }
    }
}

fn fill_einfo(
    e: &mut ErrInfo,
    rc: SQLRETURN,
    state: &[u8],
    native: unixodbc::SQLINTEGER,
    message: &[u8],
    msglen: unixodbc::SQLSMALLINT,
    what: &'static str,
    file: &'static str,
    line: u32,
) {
    if succeeded(rc) {
        let n = (msglen.max(0) as usize).min(message.len().saturating_sub(1));
        e.last_err_msg = message[..n].to_vec();
        while e.last_err_msg.last() == Some(&0) {
            e.last_err_msg.pop();
        }
        e.last_state = bytes_until_nul(state);
        e.last_error = native;
    } else {
        e.last_err_msg.clear();
        e.last_state.clear();
        e.last_error = 0;
    }
    e.file = file;
    e.line = line;
    e.what = what;
}

/// `pdo_odbc_error`: pull SQLError/SQLGetDiagRec-style diagnostics into
/// `einfo` and the PDO SQLSTATE slot. Throws immediately during factory
/// (`!dbh->methods`).
fn record_error(
    vm: Option<&mut Vm>,
    sh: &OdbcDb,
    st: Option<&Stmt>,
    statement: SQLHSTMT,
    what: &'static str,
    file: &'static str,
    line: u32,
) {
    let env = sh.env.get();
    let dbc = sh.dbc.get();
    let (htype, eh) = if !statement.is_null() {
        (unixodbc::SQL_HANDLE_STMT, statement)
    } else if !dbc.is_null() {
        (unixodbc::SQL_HANDLE_DBC, dbc)
    } else {
        (unixodbc::SQL_HANDLE_ENV, env)
    };

    let mut state = [0u8; 6];
    let mut native: unixodbc::SQLINTEGER = 0;
    let mut message = [0u8; unixodbc::SQL_MAX_MESSAGE_LENGTH];
    let mut msglen: unixodbc::SQLSMALLINT = 0;
    let rc = sql_error(
        htype,
        eh,
        &mut state,
        &mut native,
        &mut message,
        &mut msglen,
    );

    let stmt_driver = st.and_then(|s| s.driver());
    let stmt_odbc = stmt_driver
        .as_ref()
        .and_then(|d| d.as_any().downcast_ref::<OdbcStmt>());
    let snap = if let Some(os) = stmt_odbc {
        fill_einfo(
            &mut os.err.borrow_mut(),
            rc,
            &state,
            native,
            &message,
            msglen,
            what,
            file,
            line,
        );
        os.err.borrow().clone()
    } else {
        fill_einfo(
            &mut sh.err.borrow_mut(),
            rc,
            &state,
            native,
            &message,
            msglen,
            what,
            file,
            line,
        );
        sh.err.borrow().clone()
    };
    match st {
        Some(s) => set_code(&s.error_code, &snap.last_state),
        None => {
            if let Some(db) = sh.owner.upgrade() {
                set_code(&db.error_code, &snap.last_state);
            }
        }
    }

    // Drain remaining diagnostic records the way `SQLGetDiagRec` looping does.
    if succeeded(rc) {
        loop {
            let mut discard_state = [0u8; 6];
            let mut discard_buf = [0u8; 1024];
            let mut code: unixodbc::SQLINTEGER = 0;
            let mut dlen: unixodbc::SQLSMALLINT = 0;
            let nrc = sql_error(
                htype,
                eh,
                &mut discard_state,
                &mut code,
                &mut discard_buf,
                &mut dlen,
            );
            if !succeeded(nrc) {
                break;
            }
        }
    }

    let factory = sh
        .owner
        .upgrade()
        .is_none_or(|db| db.driver.borrow().is_none());
    if factory && let Some(vm) = vm {
        let text = format!(
            "SQLSTATE[{}] {}: {} {}",
            String::from_utf8_lossy(&snap.last_state),
            what,
            snap.last_error,
            String::from_utf8_lossy(&snap.last_err_msg)
        );
        let ex = vm.new_exception(b"PDOException", text.as_bytes(), snap.last_error as i64);
        vm.throw(ex);
    }
}

macro_rules! odbc_err {
    ($vm:expr, $sh:expr, $st:expr, $stmt:expr, $what:expr) => {
        record_error($vm, $sh, $st, $stmt, $what, file!(), line!())
    };
}

// ---- connection ---------------------------------------------------------------

pub struct OdbcDb {
    env: Cell<SQLHENV>,
    dbc: Cell<SQLHDBC>,
    err: RefCell<ErrInfo>,
    assume_utf8: Cell<bool>,
    cursor_lib: Cell<i64>,
    owner: Weak<Db>,
}

impl Drop for OdbcDb {
    fn drop(&mut self) {
        self.close_connection();
    }
}

impl OdbcDb {
    fn close_connection(&self) {
        let dbc = self.dbc.get();
        if !dbc.is_null() {
            unsafe {
                unixodbc::SQLTransact(
                    unixodbc::SQL_NULL_HENV,
                    dbc,
                    unixodbc::SQL_ROLLBACK as unixodbc::SQLUSMALLINT,
                );
                unixodbc::SQLDisconnect(dbc);
                unixodbc::SQLFreeHandle(unixodbc::SQL_HANDLE_DBC, dbc);
            }
            self.dbc.set(unixodbc::SQL_NULL_HDBC);
        }
        let env = self.env.get();
        if !env.is_null() {
            unsafe { unixodbc::SQLFreeHandle(unixodbc::SQL_HANDLE_ENV, env) };
            self.env.set(unixodbc::SQL_NULL_HENV);
        }
    }
}

struct OdbcCol {
    name: Vec<u8>,
    data: Vec<u8>,
    fetched_len: Cell<SQLLEN>,
    coltype: unixodbc::SQLSMALLINT,
    datalen: usize,
    is_long: bool,
}

struct BoundBuf {
    data: Vec<u8>,
    ind: Cell<SQLLEN>,
    /// Index into `Stmt::params` when `output` is set.
    param_index: usize,
    /// `PDO_PARAM_INPUT_OUTPUT` or a positive `bindParam` maxlen.
    output: bool,
    outbuflen: usize,
}

pub struct OdbcStmt {
    db: Rc<OdbcDb>,
    stmt: Cell<SQLHSTMT>,
    err: RefCell<ErrInfo>,
    cols: RefCell<Vec<OdbcCol>>,
    going_long: Cell<bool>,
    column_count: Cell<i64>,
    row_count: Cell<i64>,
    assume_utf8: Cell<bool>,
    bound: RefCell<Vec<BoundBuf>>,
}

impl Drop for OdbcStmt {
    fn drop(&mut self) {
        self.free_handle();
    }
}

impl OdbcStmt {
    fn free_handle(&self) {
        let h = self.stmt.get();
        if h.is_null() {
            return;
        }
        if !self.db.dbc.get().is_null() {
            unsafe { unixodbc::SQLFreeHandle(unixodbc::SQL_HANDLE_STMT, h) };
        }
        self.stmt.set(unixodbc::SQL_NULL_HSTMT);
    }

    fn handle(&self) -> SQLHSTMT {
        self.stmt.get()
    }

    /// `PDO_PARAM_EVT_EXEC_POST`: copy an output buffer back into the bound
    /// reference, capped at the declared maxlen (`odbc_stmt.c`).
    fn write_bound_outputs(&self, st: &Stmt) {
        let bound = self.bound.borrow();
        let params = st.params.borrow();
        for b in bound.iter() {
            if !b.output {
                continue;
            }
            let Some(p) = params.get(b.param_index) else {
                continue;
            };
            let Zval::Ref(r) = &p.value else {
                continue;
            };
            let n = b.ind.get();
            if n < 0 {
                r.set(Zval::Null);
                continue;
            }
            let n = (n as usize).min(b.outbuflen).min(b.data.len());
            r.set(Zval::Str(ZStr::from_slice(&b.data[..n])));
        }
    }

    fn bind_params(&self, vm: &mut Vm, st: &Stmt) -> bool {
        let h = self.handle();
        if h.is_null() {
            return false;
        }
        let rc = unsafe { unixodbc::SQLFreeStmt(h, unixodbc::SQL_RESET_PARAMS) };
        if !succeeded(rc) {
            odbc_err!(
                Some(vm),
                &self.db,
                Some(st),
                h,
                "SQLFreeStmt: SQL_RESET_PARAMS"
            );
            return false;
        }
        self.bound.borrow_mut().clear();
        let params = st.params.borrow().clone();
        if params.is_empty() {
            return true;
        }
        // Allocate every buffer first so later `as_mut_ptr` stays valid.
        {
            let mut bound = self.bound.borrow_mut();
            bound.clear();
            for (pi, p) in params.iter().enumerate() {
                if !p.is_param {
                    continue;
                }
                let target = match &p.value {
                    Zval::Ref(r) => r.get(),
                    v => v.clone(),
                };
                let ty = p.param_type & 0xff;
                if ty == pdo::param::STMT {
                    return false;
                }
                let (data, ind) = if ty == pdo::param::NULL || target.is_null() {
                    (Vec::new(), unixodbc::SQL_NULL_DATA)
                } else if ty == pdo::param::LOB {
                    if let Zval::Resource(res) = &target {
                        match crate::resource::stream_of_resource(vm, res) {
                            Some(mut s) => {
                                let mut data = Vec::new();
                                while let Some(b) = s.read_some(8192, vm) {
                                    if b.is_empty() {
                                        break;
                                    }
                                    data.extend_from_slice(&b);
                                }
                                let n = data.len() as SQLLEN;
                                (data, n)
                            }
                            None => {
                                pdo::raise_impl_error(
                                    vm,
                                    &st.db,
                                    Some(st),
                                    b"HY105",
                                    Some("Expected a stream resource"),
                                );
                                return false;
                            }
                        }
                    } else {
                        let Some(s) = vm.to_zstr(&target) else {
                            return false;
                        };
                        let b = s.as_bytes().to_vec();
                        let n = b.len() as SQLLEN;
                        (b, n)
                    }
                } else {
                    let Some(s) = vm.to_zstr(&target) else {
                        return false;
                    };
                    let b = s.as_bytes().to_vec();
                    let n = b.len() as SQLLEN;
                    (b, n)
                };
                bound.push(BoundBuf {
                    data,
                    ind: Cell::new(ind),
                    param_index: pi,
                    output: false,
                    outbuflen: 0,
                });
            }
        }
        let mut bound = self.bound.borrow_mut();
        let mut bi = 0;
        for p in params.iter() {
            if !p.is_param {
                continue;
            }
            if p.paramno < 0 {
                bi += 1;
                continue;
            }
            let number = (p.paramno as unixodbc::SQLUSMALLINT).saturating_add(1);
            let ty = p.param_type & 0xff;
            let mut sqltype: unixodbc::SQLSMALLINT = unixodbc::SQL_LONGVARCHAR;
            let mut precision: unixodbc::SQLULEN = 4000;
            let mut scale: unixodbc::SQLSMALLINT = 5;
            let mut nullable: unixodbc::SQLSMALLINT = 0;
            let drc = unsafe {
                unixodbc::SQLDescribeParam(
                    h,
                    number,
                    &mut sqltype,
                    &mut precision,
                    &mut scale,
                    &mut nullable,
                )
            };
            if !succeeded(drc) {
                sqltype = match ty {
                    pdo::param::INT => unixodbc::SQL_INTEGER,
                    pdo::param::LOB => unixodbc::SQL_LONGVARBINARY,
                    _ => unixodbc::SQL_LONGVARCHAR,
                };
                precision = 4000;
                scale = 5;
                if p.max_value_len > 0 {
                    precision = p.max_value_len as unixodbc::SQLULEN;
                }
            }
            let ctype = if matches!(
                sqltype,
                unixodbc::SQL_BINARY | unixodbc::SQL_VARBINARY | unixodbc::SQL_LONGVARBINARY
            ) {
                unixodbc::SQL_C_BINARY
            } else {
                unixodbc::SQL_C_CHAR
            };
            // `odbc_stmt_param_hook`: INPUT_OUTPUT (or a positive maxlen with
            // no input flag) binds a buffer of `max_value_len` and copies at
            // most that many bytes. EXEC_POST writes that buffer back.
            let paramtype = if p.param_type & pdo::param::INPUT_OUTPUT == pdo::param::INPUT_OUTPUT {
                unixodbc::SQL_PARAM_INPUT_OUTPUT
            } else if p.max_value_len <= 0 {
                unixodbc::SQL_PARAM_INPUT
            } else {
                unixodbc::SQL_PARAM_OUTPUT
            };
            let buf = &mut bound[bi];
            if paramtype != unixodbc::SQL_PARAM_INPUT && ty != pdo::param::NULL {
                if ty == pdo::param::LOB {
                    pdo::raise_impl_error(
                        vm,
                        &st.db,
                        Some(st),
                        b"HY000",
                        Some("Can't bind a lob for output"),
                    );
                    return false;
                }
                let outlen = if p.max_value_len > 0 {
                    p.max_value_len as usize
                } else {
                    precision as usize
                };
                if buf.ind.get() != unixodbc::SQL_NULL_DATA {
                    let n = (buf.data.len() as SQLLEN).min(outlen as SQLLEN);
                    if buf.data.len() > outlen {
                        buf.data.truncate(outlen);
                    }
                    // One spare byte past `outbuflen`, matching the C
                    // `emalloc(P->len + 1)` so a driver that scans for NUL
                    // stops inside the allocation. `BufferLength` stays
                    // `outlen`.
                    buf.data.resize(outlen.saturating_add(1), 0);
                    buf.ind.set(n);
                } else {
                    buf.data.resize(outlen.saturating_add(1), 0);
                }
                buf.output = true;
                buf.outbuflen = outlen;
            }
            let col_size = if buf.output || buf.ind.get() == unixodbc::SQL_NULL_DATA {
                precision.max(1)
            } else {
                (buf.data.len() as unixodbc::SQLULEN).max(1).max(precision)
            };
            let buflen = if buf.output {
                buf.outbuflen as SQLLEN
            } else {
                buf.data.len() as SQLLEN
            };
            let ptr = if buf.data.is_empty() {
                std::ptr::null_mut()
            } else {
                buf.data.as_mut_ptr() as unixodbc::SQLPOINTER
            };
            let rc = unsafe {
                unixodbc::SQLBindParameter(
                    h,
                    number,
                    paramtype,
                    ctype,
                    sqltype,
                    col_size,
                    scale,
                    ptr,
                    buflen,
                    buf.ind.as_ptr(),
                )
            };
            if !succeeded(rc) {
                odbc_err!(Some(vm), &self.db, Some(st), h, "SQLBindParameter");
                return false;
            }
            bi += 1;
        }
        true
    }

    fn describe_into(&self, col: usize) -> bool {
        let h = self.handle();
        if h.is_null() {
            return false;
        }
        let mut cols = self.cols.borrow_mut();
        if col >= cols.len() {
            return false;
        }
        let mut name = [0u8; 128];
        let mut namelen: unixodbc::SQLSMALLINT = 0;
        let mut numeric: SQLLEN = 0;
        let rc = unsafe {
            unixodbc::SQLColAttribute(
                h,
                (col as unixodbc::SQLUSMALLINT).saturating_add(1),
                unixodbc::SQL_DESC_NAME as unixodbc::SQLUSMALLINT,
                name.as_mut_ptr() as unixodbc::SQLPOINTER,
                name.len() as unixodbc::SQLSMALLINT,
                &mut namelen,
                &mut numeric,
            )
        };
        if !succeeded(rc) && rc != unixodbc::SQL_SUCCESS_WITH_INFO {
            odbc_err!(None, &self.db, None, h, "SQLColAttribute");
            if rc != unixodbc::SQL_SUCCESS_WITH_INFO {
                return false;
            }
        }
        let nlen = namelen.max(0) as usize;
        let nlen = nlen.min(name.len().saturating_sub(1));
        cols[col].name = name[..nlen].to_vec();

        let mut coltype: SQLLEN = 0;
        let _ = unsafe {
            unixodbc::SQLColAttribute(
                h,
                (col as unixodbc::SQLUSMALLINT).saturating_add(1),
                unixodbc::SQL_COLUMN_TYPE,
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                &mut coltype,
            )
        };
        cols[col].coltype = coltype as unixodbc::SQLSMALLINT;

        let mut displaysize: SQLLEN = 0;
        let rc = unsafe {
            unixodbc::SQLColAttribute(
                h,
                (col as unixodbc::SQLUSMALLINT).saturating_add(1),
                unixodbc::SQL_COLUMN_DISPLAY_SIZE,
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                &mut displaysize,
            )
        };
        if !succeeded(rc) && rc != unixodbc::SQL_SUCCESS_WITH_INFO {
            odbc_err!(None, &self.db, None, h, "SQLColAttribute");
            if rc != unixodbc::SQL_SUCCESS_WITH_INFO {
                return false;
            }
        }
        let mut colsize = displaysize.max(0) as usize;
        if colsize == 0
            && matches!(
                cols[col].coltype,
                unixodbc::SQL_VARCHAR
                    | unixodbc::SQL_LONGVARCHAR
                    | unixodbc::SQL_WVARCHAR
                    | unixodbc::SQL_WLONGVARCHAR
                    | unixodbc::SQL_VARBINARY
                    | unixodbc::SQL_LONGVARBINARY
            )
        {
            self.going_long.set(true);
        }
        if colsize < LONG_COLUMN_BUFFER_SIZE && !self.going_long.get() {
            cols[col].datalen = colsize;
            cols[col].is_long = false;
            cols[col].data = vec![0u8; colsize + 1];
            let rc = unsafe {
                unixodbc::SQLBindCol(
                    h,
                    (col as unixodbc::SQLUSMALLINT).saturating_add(1),
                    unixodbc::SQL_C_CHAR,
                    cols[col].data.as_mut_ptr() as unixodbc::SQLPOINTER,
                    (cols[col].datalen + 1) as SQLLEN,
                    cols[col].fetched_len.as_ptr(),
                )
            };
            if !succeeded(rc) {
                odbc_err!(None, &self.db, None, h, "SQLBindCol");
                return false;
            }
        } else {
            colsize = LONG_COLUMN_BUFFER_SIZE;
            cols[col].datalen = colsize;
            cols[col].is_long = true;
            cols[col].data = vec![0u8; LONG_COLUMN_BUFFER_SIZE];
            self.going_long.set(true);
        }
        true
    }

    fn col_value(&self, col: usize) -> Zval {
        let h = self.handle();
        let cols = self.cols.borrow();
        let Some(c) = cols.get(col) else {
            return Zval::Null;
        };
        if c.is_long {
            drop(cols);
            return self.get_long_col(h, col);
        }
        let flen = c.fetched_len.get();
        if flen == unixodbc::SQL_NULL_DATA {
            return Zval::Null;
        }
        if flen < 0 {
            return Zval::Null;
        }
        let mut n = flen as usize;
        if n > c.datalen {
            n = c.datalen;
        }
        n = n.min(c.data.len());
        let bytes = c.data[..n].to_vec();
        drop(cols);
        Zval::Str(ZStr::new(bytes))
    }

    fn get_long_col(&self, h: SQLHSTMT, col: usize) -> Zval {
        let mut chunk = vec![0u8; LONG_COLUMN_BUFFER_SIZE];
        let mut ind: SQLLEN = 0;
        let rc = unsafe {
            unixodbc::SQLGetData(
                h,
                (col as unixodbc::SQLUSMALLINT).saturating_add(1),
                unixodbc::SQL_C_CHAR,
                chunk.as_mut_ptr() as unixodbc::SQLPOINTER,
                chunk.len() as SQLLEN,
                &mut ind,
            )
        };
        if ind == unixodbc::SQL_NULL_DATA {
            return Zval::Null;
        }
        if !succeeded(rc) && rc != unixodbc::SQL_NO_DATA {
            if rc != unixodbc::SQL_SUCCESS_WITH_INFO {
                odbc_err!(None, &self.db, None, h, "SQLGetData");
                return Zval::Null;
            }
        }
        if succeeded(rc) && ind >= 0 && (ind as usize) < LONG_COLUMN_BUFFER_SIZE {
            let n = (ind as usize).min(chunk.len());
            return Zval::Str(ZStr::new(chunk[..n].to_vec()));
        }
        if ind < 0 && ind != unixodbc::SQL_NO_TOTAL {
            return Zval::Null;
        }
        let mut out = Vec::new();
        let first =
            if ind == unixodbc::SQL_NO_TOTAL || ind >= (LONG_COLUMN_BUFFER_SIZE as SQLLEN - 1) {
                LONG_COLUMN_BUFFER_SIZE - 1
            } else {
                ind.max(0) as usize
            };
        out.extend_from_slice(&chunk[..first.min(chunk.len())]);
        if rc == unixodbc::SQL_SUCCESS {
            return Zval::Str(ZStr::new(out));
        }
        loop {
            ind = 0;
            let nrc = unsafe {
                unixodbc::SQLGetData(
                    h,
                    (col as unixodbc::SQLUSMALLINT).saturating_add(1),
                    unixodbc::SQL_C_CHAR,
                    chunk.as_mut_ptr() as unixodbc::SQLPOINTER,
                    chunk.len() as SQLLEN,
                    &mut ind,
                )
            };
            if nrc == unixodbc::SQL_NO_DATA {
                break;
            }
            if ind == unixodbc::SQL_NULL_DATA {
                break;
            }
            let n = if ind == unixodbc::SQL_NO_TOTAL
                || ind >= (LONG_COLUMN_BUFFER_SIZE as SQLLEN - 1)
            {
                LONG_COLUMN_BUFFER_SIZE - 1
            } else if ind > 0 {
                ind as usize
            } else {
                break;
            };
            out.extend_from_slice(&chunk[..n.min(chunk.len())]);
            if nrc == unixodbc::SQL_SUCCESS {
                break;
            }
            if !succeeded(nrc) && nrc != unixodbc::SQL_SUCCESS_WITH_INFO {
                break;
            }
        }
        Zval::Str(ZStr::new(out))
    }
}

impl PdoStmt for OdbcStmt {
    fn execute(&self, vm: &mut Vm, st: &Stmt) -> bool {
        let h = self.handle();
        if h.is_null() {
            return false;
        }
        if st.executed.get() {
            unsafe { unixodbc::SQLFreeStmt(h, unixodbc::SQL_CLOSE) };
        }
        if !self.bind_params(vm, st) {
            return false;
        }
        let rc = unsafe { unixodbc::SQLExecute(h) };
        match rc {
            unixodbc::SQL_SUCCESS => {}
            unixodbc::SQL_NO_DATA | unixodbc::SQL_SUCCESS_WITH_INFO => {
                odbc_err!(Some(vm), &self.db, Some(st), h, "SQLExecute");
            }
            _ => {
                odbc_err!(Some(vm), &self.db, Some(st), h, "SQLExecute");
                return false;
            }
        }
        let mut row_count: SQLLEN = -1;
        unsafe { unixodbc::SQLRowCount(h, &mut row_count) };
        let rc_rows = if row_count < 0 { 0 } else { row_count as i64 };
        st.row_count.set(rc_rows);
        self.row_count.set(rc_rows);
        self.write_bound_outputs(st);

        if self.cols.borrow().is_empty() {
            let mut colcount: unixodbc::SQLSMALLINT = 0;
            unsafe { unixodbc::SQLNumResultCols(h, &mut colcount) };
            let n = colcount.max(0) as usize;
            pdo::set_column_count(st, n as i64);
            self.column_count.set(n as i64);
            *self.cols.borrow_mut() = (0..n)
                .map(|_| OdbcCol {
                    name: Vec::new(),
                    data: Vec::new(),
                    fetched_len: Cell::new(0),
                    coltype: 0,
                    datalen: 0,
                    is_long: false,
                })
                .collect();
            self.going_long.set(false);
        }
        true
    }

    fn fetch(&self, vm: &mut Vm, st: &Stmt) -> Option<Vec<Zval>> {
        let h = self.handle();
        if h.is_null() {
            return None;
        }
        let rc = unsafe { unixodbc::SQLFetch(h) };
        if rc == unixodbc::SQL_NO_DATA {
            return None;
        }
        if rc == unixodbc::SQL_SUCCESS_WITH_INFO {
            odbc_err!(Some(vm), &self.db, Some(st), h, "SQLFetch");
        } else if !succeeded(rc) {
            odbc_err!(Some(vm), &self.db, Some(st), h, "SQLFetch");
            return None;
        }
        let n = self.cols.borrow().len();
        let mut row = Vec::with_capacity(n);
        for i in 0..n {
            row.push(self.col_value(i));
        }
        Some(row)
    }

    fn describe(&self, col: usize) -> Option<ZStr> {
        if !self.describe_into(col) {
            return None;
        }
        let cols = self.cols.borrow();
        cols.get(col).map(|c| ZStr::new(c.name.clone()))
    }

    fn describe_maxlen(&self, col: usize) -> i64 {
        self.cols
            .borrow()
            .get(col)
            .map(|c| c.datalen as i64)
            .unwrap_or(-1)
    }

    fn column_count(&self) -> i64 {
        self.column_count.get()
    }

    fn row_count(&self) -> i64 {
        self.row_count.get()
    }

    fn close_cursor(&self) {
        let h = self.handle();
        if !h.is_null() {
            unsafe { unixodbc::SQLFreeStmt(h, unixodbc::SQL_CLOSE) };
        }
    }

    fn has_next_rowset(&self) -> bool {
        true
    }

    fn next_rowset(&self, vm: &mut Vm, st: &Stmt) -> bool {
        let h = self.handle();
        if h.is_null() {
            return false;
        }
        let rc = unsafe { unixodbc::SQLMoreResults(h) };
        if !succeeded(rc) {
            return false;
        }
        self.cols.borrow_mut().clear();
        self.going_long.set(false);
        let mut colcount: unixodbc::SQLSMALLINT = 0;
        unsafe { unixodbc::SQLNumResultCols(h, &mut colcount) };
        let n = colcount.max(0) as usize;
        pdo::set_column_count(st, n as i64);
        self.column_count.set(n as i64);
        *self.cols.borrow_mut() = (0..n)
            .map(|_| OdbcCol {
                name: Vec::new(),
                data: Vec::new(),
                fetched_len: Cell::new(0),
                coltype: 0,
                datalen: 0,
                is_long: false,
            })
            .collect();
        let _ = vm;
        true
    }

    fn column_meta(&self, _vm: &mut Vm, _st: &Stmt, _col: usize) -> Option<ZArray> {
        // `odbc_stmt_get_column_meta` always returns an array. The generic
        // `getColumnMeta` then raises SQLSTATE[07009] when the index is past
        // the result, including before execute.
        let mut a = ZArray::new();
        a.set(
            crate::array::Key::from("pdo_type"),
            Zval::Long(pdo::param::STR),
        );
        Some(a)
    }

    fn get_attribute(&self, _vm: &mut Vm, attrno: i64) -> Option<Zval> {
        match attrno {
            attr::ASSUME_UTF8 => Some(Zval::Bool(self.assume_utf8.get())),
            _ => None,
        }
    }

    fn set_attribute(&self, _vm: &mut Vm, attrno: i64, v: &Zval) -> bool {
        match attrno {
            attr::ASSUME_UTF8 => {
                self.assume_utf8.set(truthy(&v.deref()));
                true
            }
            _ => {
                let mut e = self.err.borrow_mut();
                e.last_err_msg = b"Unknown Attribute".to_vec();
                e.what = "setAttribute";
                e.last_state = b"IM001".to_vec();
                false
            }
        }
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

// ---- PDO connection driver ----------------------------------------------------

pub struct OdbcDriver {
    sh: Rc<OdbcDb>,
}

impl OdbcDriver {
    fn end_tran(&self, vm: &mut Vm, completion: unixodbc::SQLSMALLINT, what: &'static str) -> bool {
        let dbc = self.sh.dbc.get();
        if dbc.is_null() {
            return false;
        }
        let rc = unsafe {
            unixodbc::SQLTransact(
                unixodbc::SQL_NULL_HENV,
                dbc,
                completion as unixodbc::SQLUSMALLINT,
            )
        };
        if rc != unixodbc::SQL_SUCCESS {
            odbc_err!(Some(vm), &self.sh, None, unixodbc::SQL_NULL_HSTMT, what);
            if rc != unixodbc::SQL_SUCCESS_WITH_INFO {
                return false;
            }
        }
        if self
            .sh
            .owner
            .upgrade()
            .is_some_and(|db| db.auto_commit.get())
            && !dbc.is_null()
        {
            let rc = unsafe {
                unixodbc::SQLSetConnectAttr(
                    dbc,
                    unixodbc::SQL_ATTR_AUTOCOMMIT,
                    int_as_ptr(unixodbc::SQL_AUTOCOMMIT_ON as usize),
                    unixodbc::SQL_IS_INTEGER,
                )
            };
            if rc != unixodbc::SQL_SUCCESS {
                odbc_err!(
                    Some(vm),
                    &self.sh,
                    None,
                    unixodbc::SQL_NULL_HSTMT,
                    "SQLSetConnectAttr AUTOCOMMIT = ON"
                );
                return false;
            }
        }
        true
    }

    fn info_string(&self, info: unixodbc::SQLUSMALLINT) -> Option<Zval> {
        let dbc = self.sh.dbc.get();
        if dbc.is_null() {
            return None;
        }
        let mut buf = [0u8; 256];
        let mut out_len: unixodbc::SQLSMALLINT = 0;
        let rc = unsafe {
            unixodbc::SQLGetInfo(
                dbc,
                info,
                buf.as_mut_ptr() as unixodbc::SQLPOINTER,
                buf.len() as unixodbc::SQLSMALLINT,
                &mut out_len,
            )
        };
        if !succeeded(rc) {
            return None;
        }
        let n = out_len.max(0) as usize;
        let n = n.min(buf.len());
        Some(Zval::Str(ZStr::new(buf[..n].to_vec())))
    }
}

impl PdoDriver for OdbcDriver {
    fn driver_name(&self) -> &'static str {
        "odbc"
    }

    fn prepare(&self, vm: &mut Vm, sql: &[u8], st: &Stmt) -> bool {
        let dbc = self.sh.dbc.get();
        if dbc.is_null() {
            return false;
        }
        let mut h: SQLHSTMT = unixodbc::SQL_NULL_HSTMT;
        let rc = unsafe { unixodbc::SQLAllocHandle(unixodbc::SQL_HANDLE_STMT, dbc, &mut h) };
        if rc == unixodbc::SQL_INVALID_HANDLE || rc == unixodbc::SQL_ERROR {
            odbc_err!(
                Some(vm),
                &self.sh,
                None,
                unixodbc::SQL_NULL_HSTMT,
                "SQLAllocStmt"
            );
            return false;
        }
        let os = Rc::new(OdbcStmt {
            db: self.sh.clone(),
            stmt: Cell::new(h),
            err: RefCell::new(ErrInfo::default()),
            cols: RefCell::new(Vec::new()),
            going_long: Cell::new(false),
            column_count: Cell::new(0),
            row_count: Cell::new(0),
            assume_utf8: Cell::new(self.sh.assume_utf8.get()),
            bound: RefCell::new(Vec::new()),
        });
        *st.driver.borrow_mut() = Some(os.clone() as Rc<dyn PdoStmt>);
        let cursor = opt_lval(
            st.driver_options.borrow().as_ref(),
            pdo::attr::CURSOR,
            PDO_CURSOR_FWDONLY,
        );
        if cursor != PDO_CURSOR_FWDONLY {
            let rc = unsafe {
                unixodbc::SQLSetStmtAttr(
                    h,
                    SQL_ATTR_CURSOR_SCROLLABLE,
                    int_as_ptr(SQL_SCROLLABLE as usize),
                    0,
                )
            };
            if !succeeded(rc) {
                odbc_err!(
                    Some(vm),
                    &self.sh,
                    Some(st),
                    h,
                    "SQLSetStmtAttr: SQL_ATTR_CURSOR_SCROLLABLE"
                );
                unsafe { unixodbc::SQLFreeHandle(unixodbc::SQL_HANDLE_STMT, h) };
                os.stmt.set(unixodbc::SQL_NULL_HSTMT);
                return false;
            }
        }
        let sql_c = c_bytes(sql);
        let rc =
            unsafe { unixodbc::SQLPrepare(h, sql_c.as_ptr(), sql.len() as unixodbc::SQLINTEGER) };
        if rc != unixodbc::SQL_SUCCESS {
            odbc_err!(Some(vm), &self.sh, Some(st), h, "SQLPrepare");
            if rc != unixodbc::SQL_SUCCESS_WITH_INFO {
                let se = os.err.borrow();
                let mut de = self.sh.err.borrow_mut();
                de.last_err_msg = se.last_err_msg.clone();
                de.file = se.file;
                de.line = se.line;
                de.what = se.what;
                de.last_state = se.last_state.clone();
                de.last_error = se.last_error;
                drop(se);
                if let Some(db) = self.sh.owner.upgrade() {
                    let mut c = db.error_code.borrow_mut();
                    c.clear();
                    c.extend_from_slice(&st.error_code.borrow());
                }
                return false;
            }
        }
        true
    }

    fn do_query(&self, vm: &mut Vm, sql: &[u8]) -> Option<i64> {
        let dbc = self.sh.dbc.get();
        if dbc.is_null() {
            return None;
        }
        let mut stmt: SQLHSTMT = unixodbc::SQL_NULL_HSTMT;
        let rc = unsafe { unixodbc::SQLAllocHandle(unixodbc::SQL_HANDLE_STMT, dbc, &mut stmt) };
        if !succeeded(rc) {
            odbc_err!(
                Some(vm),
                &self.sh,
                None,
                unixodbc::SQL_NULL_HSTMT,
                "SQLAllocHandle: STMT"
            );
            return None;
        }
        let sql_c = c_bytes(sql);
        let rc = unsafe {
            unixodbc::SQLExecDirect(stmt, sql_c.as_ptr(), sql.len() as unixodbc::SQLINTEGER)
        };
        let mut row_count: SQLLEN = -1;
        let result = if rc == unixodbc::SQL_NO_DATA {
            Some(0)
        } else if !succeeded(rc) {
            odbc_err!(Some(vm), &self.sh, None, stmt, "SQLExecDirect");
            None
        } else {
            let rrc = unsafe { unixodbc::SQLRowCount(stmt, &mut row_count) };
            if !succeeded(rrc) {
                odbc_err!(Some(vm), &self.sh, None, stmt, "SQLRowCount");
                None
            } else {
                Some(if row_count < 0 { 0 } else { row_count as i64 })
            }
        };
        unsafe { unixodbc::SQLFreeHandle(unixodbc::SQL_HANDLE_STMT, stmt) };
        result
    }

    fn last_insert_id(&self, _name: Option<&[u8]>) -> Option<Vec<u8>> {
        None
    }

    fn quote(&self, _vm: &mut Vm, _s: &[u8], _typ: i64) -> Option<Vec<u8>> {
        // pdo_odbc has no quoter in C (`odbc_methods.quoter` is NULL).
        None
    }

    fn begin(&self, vm: &mut Vm) -> bool {
        let auto = self
            .sh
            .owner
            .upgrade()
            .is_none_or(|db| db.auto_commit.get());
        if auto {
            let dbc = self.sh.dbc.get();
            let rc = unsafe {
                unixodbc::SQLSetConnectAttr(
                    dbc,
                    unixodbc::SQL_ATTR_AUTOCOMMIT,
                    int_as_ptr(unixodbc::SQL_AUTOCOMMIT_OFF as usize),
                    unixodbc::SQL_IS_INTEGER,
                )
            };
            if rc != unixodbc::SQL_SUCCESS {
                odbc_err!(
                    Some(vm),
                    &self.sh,
                    None,
                    unixodbc::SQL_NULL_HSTMT,
                    "SQLSetConnectAttr AUTOCOMMIT = OFF"
                );
                return false;
            }
        }
        true
    }

    fn commit(&self, vm: &mut Vm) -> bool {
        self.end_tran(vm, unixodbc::SQL_COMMIT, "SQLEndTran: Commit")
    }

    fn rollback(&self, vm: &mut Vm) -> bool {
        self.end_tran(vm, unixodbc::SQL_ROLLBACK, "SQLEndTran: Rollback")
    }

    fn in_transaction(&self) -> bool {
        self.sh.owner.upgrade().is_some_and(|db| db.in_txn.get())
    }

    fn check_liveness(&self) -> bool {
        let dbc = self.sh.dbc.get();
        if dbc.is_null() {
            return false;
        }
        let mut dead: unixodbc::SQLUINTEGER = unixodbc::SQL_CD_FALSE;
        let ret = unsafe {
            unixodbc::SQLGetConnectAttr(
                dbc,
                unixodbc::SQL_ATTR_CONNECTION_DEAD,
                &mut dead as *mut unixodbc::SQLUINTEGER as unixodbc::SQLPOINTER,
                0,
                std::ptr::null_mut(),
            )
        };
        if ret == unixodbc::SQL_SUCCESS && dead == unixodbc::SQL_CD_TRUE {
            return false;
        }
        let mut d_name = [0u8; 32];
        let mut len: unixodbc::SQLSMALLINT = 0;
        let ret = unsafe {
            unixodbc::SQLGetInfo(
                dbc,
                unixodbc::SQL_DATA_SOURCE_READ_ONLY,
                d_name.as_mut_ptr() as unixodbc::SQLPOINTER,
                d_name.len() as unixodbc::SQLSMALLINT,
                &mut len,
            )
        };
        ret == unixodbc::SQL_SUCCESS && len != 0
    }

    fn rollback_on_close(&self) {
        let dbc = self.sh.dbc.get();
        if !dbc.is_null() {
            unsafe {
                unixodbc::SQLTransact(
                    unixodbc::SQL_NULL_HENV,
                    dbc,
                    unixodbc::SQL_ROLLBACK as unixodbc::SQLUSMALLINT,
                );
            }
        }
    }

    fn close_connection(&self) {
        self.sh.close_connection();
    }

    fn request_shutdown(&self) {
        // C `request_shutdown` is NULL; persistent handles keep the native DBC.
    }

    fn get_attribute(&self, _vm: &mut Vm, attrno: i64) -> Option<Zval> {
        match attrno {
            pdo::attr::CLIENT_VERSION => Some(Zval::from(format!("ODBC-{PDO_ODBC_TYPE}"))),
            pdo::attr::SERVER_VERSION => self.info_string(SQL_DBMS_VER),
            pdo::attr::SERVER_INFO => self.info_string(SQL_DBMS_NAME),
            attr::ASSUME_UTF8 => Some(Zval::Bool(self.sh.assume_utf8.get())),
            attr::USE_CURSOR_LIBRARY => Some(Zval::Long(self.sh.cursor_lib.get())),
            pdo::attr::AUTOCOMMIT => Some(Zval::Bool(
                self.sh
                    .owner
                    .upgrade()
                    .is_none_or(|db| db.auto_commit.get()),
            )),
            _ => None,
        }
    }

    fn set_attribute(&self, vm: &mut Vm, attrno: i64, v: &Zval) -> bool {
        match attrno {
            attr::ASSUME_UTF8 => {
                let Some(b) = bool_attr(vm, v) else {
                    return false;
                };
                self.sh.assume_utf8.set(b);
                true
            }
            attr::USE_CURSOR_LIBRARY => {
                let Some(l) = long_attr(vm, v) else {
                    return false;
                };
                let dbc = self.sh.dbc.get();
                let rc = unsafe {
                    unixodbc::SQLSetConnectAttr(
                        dbc,
                        unixodbc::SQL_ODBC_CURSORS,
                        int_as_ptr(l as usize),
                        unixodbc::SQL_IS_INTEGER,
                    )
                };
                if !succeeded(rc) && l != unixodbc::SQL_CUR_USE_IF_NEEDED as i64 {
                    odbc_err!(
                        Some(vm),
                        &self.sh,
                        None,
                        unixodbc::SQL_NULL_HSTMT,
                        "SQLSetConnectAttr SQL_ODBC_CURSORS"
                    );
                    return false;
                }
                self.sh.cursor_lib.set(l);
                true
            }
            pdo::attr::AUTOCOMMIT => {
                let Some(b) = bool_attr(vm, v) else {
                    return false;
                };
                let Some(db) = self.sh.owner.upgrade() else {
                    return false;
                };
                if db.in_txn.get() {
                    pdo::raise_impl_error(
                        vm,
                        &db,
                        None,
                        b"HY000",
                        Some("Cannot change autocommit mode while a transaction is already open"),
                    );
                    return false;
                }
                if db.auto_commit.get() != b {
                    db.auto_commit.set(b);
                    let rc = unsafe {
                        unixodbc::SQLSetConnectAttr(
                            self.sh.dbc.get(),
                            unixodbc::SQL_ATTR_AUTOCOMMIT,
                            int_as_ptr(if b {
                                unixodbc::SQL_AUTOCOMMIT_ON as usize
                            } else {
                                unixodbc::SQL_AUTOCOMMIT_OFF as usize
                            }),
                            unixodbc::SQL_IS_INTEGER,
                        )
                    };
                    if rc != unixodbc::SQL_SUCCESS {
                        odbc_err!(
                            Some(vm),
                            &self.sh,
                            None,
                            unixodbc::SQL_NULL_HSTMT,
                            if b {
                                "SQLSetConnectAttr AUTOCOMMIT = ON"
                            } else {
                                "SQLSetConnectAttr AUTOCOMMIT = OFF"
                            }
                        );
                        return false;
                    }
                }
                true
            }
            _ => {
                let mut e = self.sh.err.borrow_mut();
                e.last_err_msg = b"Unknown Attribute".to_vec();
                e.what = "setAttribute";
                e.last_state = b"IM001".to_vec();
                false
            }
        }
    }

    fn fetch_err(&self) -> Option<(i64, Vec<u8>)> {
        let e = self.sh.err.borrow();
        if e.is_empty() {
            return None;
        }
        Some((e.last_error as i64, e.info_message()))
    }

    fn placeholder_mode(&self) -> i64 {
        pdo::placeholder::POSITIONAL
    }

    fn fill_error_info(&self, st: Option<&Stmt>, info: &mut ZArray) -> bool {
        let stmt_driver = st.and_then(|s| s.driver());
        let stmt_odbc = stmt_driver
            .as_ref()
            .and_then(|d| d.as_any().downcast_ref::<OdbcStmt>());
        let e = match stmt_odbc {
            Some(os) => os.err.borrow(),
            None => self.sh.err.borrow(),
        };
        if e.is_empty() {
            return false;
        }
        info.push(Zval::Long(e.last_error as i64));
        info.push(Zval::Str(ZStr::new(e.info_message())));
        info.push(Zval::Str(ZStr::new(e.last_state.clone())));
        true
    }

    fn as_any(&self) -> &dyn Any {
        &*self.sh
    }
}

/// `pdo_get_long_param`.
fn long_attr(vm: &mut Vm, v: &Zval) -> Option<i64> {
    match v.deref() {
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
        _ => {
            vm.type_error(format!(
                "Attribute value must be of type int for selected attribute, {} given",
                v.deref().value_name()
            ));
            None
        }
    }
}

/// `pdo_get_bool_param`.
fn bool_attr(vm: &mut Vm, v: &Zval) -> Option<bool> {
    match v.deref() {
        Zval::Bool(b) => Some(b),
        Zval::Long(_) => Some(truthy(&v.deref())),
        _ => {
            vm.type_error(format!(
                "Attribute value must be of type bool for selected attribute, {} given",
                v.deref().value_name()
            ));
            None
        }
    }
}

// ---- handle factory (`pdo_odbc_handle_factory`) -------------------------------

/// `pdo_odbc_handle_factory`.
pub fn open(
    vm: &mut Vm,
    db: &Rc<Db>,
    data_source: &[u8],
    username: &Option<Vec<u8>>,
    password: &Option<Vec<u8>>,
    options: Option<&ZArray>,
) -> bool {
    let sh = Rc::new(OdbcDb {
        env: Cell::new(unixodbc::SQL_NULL_HENV),
        dbc: Cell::new(unixodbc::SQL_NULL_HDBC),
        err: RefCell::new(ErrInfo::default()),
        assume_utf8: Cell::new(opt_lval(options, attr::ASSUME_UTF8, 0) != 0),
        cursor_lib: Cell::new(opt_lval(
            options,
            attr::USE_CURSOR_LIBRARY,
            unixodbc::SQL_CUR_USE_IF_NEEDED as i64,
        )),
        owner: Rc::downgrade(db),
    });

    let mut env: SQLHANDLE = unixodbc::SQL_NULL_HANDLE;
    let rc = unsafe {
        unixodbc::SQLAllocHandle(
            unixodbc::SQL_HANDLE_ENV,
            unixodbc::SQL_NULL_HANDLE,
            &mut env,
        )
    };
    sh.env.set(env);
    if !succeeded(rc) {
        odbc_err!(
            Some(vm),
            &sh,
            None,
            unixodbc::SQL_NULL_HSTMT,
            "SQLAllocHandle: ENV"
        );
        return false;
    }

    let rc = unsafe {
        unixodbc::SQLSetEnvAttr(
            env,
            unixodbc::SQL_ATTR_ODBC_VERSION,
            int_as_ptr(unixodbc::SQL_OV_ODBC3 as usize),
            0,
        )
    };
    if !succeeded(rc) {
        odbc_err!(
            Some(vm),
            &sh,
            None,
            unixodbc::SQL_NULL_HSTMT,
            "SQLSetEnvAttr: ODBC3"
        );
        return false;
    }

    let mut dbc: SQLHANDLE = unixodbc::SQL_NULL_HANDLE;
    let rc = unsafe { unixodbc::SQLAllocHandle(unixodbc::SQL_HANDLE_DBC, env, &mut dbc) };
    sh.dbc.set(dbc);
    if !succeeded(rc) {
        odbc_err!(
            Some(vm),
            &sh,
            None,
            unixodbc::SQL_NULL_HSTMT,
            "SQLAllocHandle: DBC"
        );
        return false;
    }

    let ac = if db.auto_commit.get() {
        unixodbc::SQL_AUTOCOMMIT_ON
    } else {
        unixodbc::SQL_AUTOCOMMIT_OFF
    };
    let rc = unsafe {
        unixodbc::SQLSetConnectAttr(
            dbc,
            unixodbc::SQL_ATTR_AUTOCOMMIT,
            int_as_ptr(ac as usize),
            unixodbc::SQL_IS_INTEGER,
        )
    };
    if rc != unixodbc::SQL_SUCCESS {
        odbc_err!(
            Some(vm),
            &sh,
            None,
            unixodbc::SQL_NULL_HSTMT,
            "SQLSetConnectAttr AUTOCOMMIT"
        );
        return false;
    }

    let cursor_lib = sh.cursor_lib.get();
    let rc = unsafe {
        unixodbc::SQLSetConnectAttr(
            dbc,
            unixodbc::SQL_ODBC_CURSORS,
            int_as_ptr(cursor_lib as usize),
            unixodbc::SQL_IS_INTEGER,
        )
    };
    if rc != unixodbc::SQL_SUCCESS && cursor_lib != unixodbc::SQL_CUR_USE_IF_NEEDED as i64 {
        odbc_err!(
            Some(vm),
            &sh,
            None,
            unixodbc::SQL_NULL_HSTMT,
            "SQLSetConnectAttr SQL_ODBC_CURSORS"
        );
        return false;
    }

    let use_direct = data_source.contains(&b'=');
    let rc = if use_direct {
        let mut dsn = data_source.to_vec();
        let use_uid = username.is_some() && !contains_ci(&dsn, b"uid=");
        let use_pwd = password.is_some() && !contains_ci(&dsn, b"pwd=");
        if use_uid || use_pwd {
            if dsn.last() == Some(&b';') {
                dsn.pop();
            }
            if use_uid && let Some(u) = username {
                let uid = maybe_quote(u);
                dsn.extend_from_slice(b";UID=");
                dsn.extend_from_slice(&uid);
            }
            if use_pwd && let Some(p) = password {
                let pwd = maybe_quote(p);
                dsn.extend_from_slice(b";PWD=");
                dsn.extend_from_slice(&pwd);
            }
            dsn.push(b';');
        }
        let dsn_c = c_bytes(&dsn);
        let mut out = [0u8; 1024];
        let mut out_len: unixodbc::SQLSMALLINT = 0;
        let in_len = dsn.len().min(i16::MAX as usize) as unixodbc::SQLSMALLINT;
        unsafe {
            unixodbc::SQLDriverConnect(
                dbc,
                std::ptr::null_mut(),
                dsn_c.as_ptr(),
                in_len,
                out.as_mut_ptr(),
                (out.len() - 1) as unixodbc::SQLSMALLINT,
                &mut out_len,
                unixodbc::SQL_DRIVER_NOPROMPT,
            )
        }
    } else {
        let dsn_c = c_bytes(data_source);
        let user = username.as_deref().unwrap_or(b"");
        let pass = password.as_deref().unwrap_or(b"");
        let user_c = c_bytes(user);
        let pass_c = c_bytes(pass);
        unsafe {
            unixodbc::SQLConnect(
                dbc,
                dsn_c.as_ptr(),
                unixodbc::SQL_NTS,
                user_c.as_ptr(),
                unixodbc::SQL_NTS,
                pass_c.as_ptr(),
                unixodbc::SQL_NTS,
            )
        }
    };
    if !succeeded(rc) {
        odbc_err!(
            Some(vm),
            &sh,
            None,
            unixodbc::SQL_NULL_HSTMT,
            if use_direct {
                "SQLDriverConnect"
            } else {
                "SQLConnect"
            }
        );
        return false;
    }

    *db.driver.borrow_mut() = Some(Rc::new(OdbcDriver { sh: sh.clone() }) as Rc<dyn PdoDriver>);
    true
}

/// The `Pdo\Odbc` class: inherits every PDO handler and declares no methods of
/// its own (`pdo_odbc.stub.php` carries only constants).
pub static PDO_ODBC: crate::builtins::BuiltinClass = crate::builtins::BuiltinClass {
    name: "pdo\\odbc",
    methods: &[],
    create: Some(pdo::create_db),
    no_new: false,
    no_clone: true,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

impl crate::object::NativeData for OdbcDriver {
    fn trace(&self, visit: &mut dyn FnMut(&Zval)) {
        let _ = visit; // Native handles only; no request-owned PHP values.
    }
}

impl crate::object::NativeData for OdbcStmt {
    fn trace(&self, visit: &mut dyn FnMut(&Zval)) {
        let _ = visit; // Native handles only; shared DB callbacks belong to the DB object.
    }
}
