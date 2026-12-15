//! ext/odbc (`php_odbc.c`): the procedural unixODBC extension.
//!
//! Linked against the same `libodbc` the reference PHP uses. Shared FFI
//! declarations and `php_odbc_connstr_*` helpers live in `unixodbc.rs`; this
//! module is the PHP surface: `Odbc\Connection`, `Odbc\Result`, the native
//! function registrations, and the `odbc.*` INI defaults.

use std::cell::{Cell, RefCell};
use std::os::raw::c_void;
use std::ptr;
use std::rc::{Rc, Weak};

use super::unixodbc as odbc_api;
use super::{BuiltinClass, arg, has_arg};
use crate::args::Arguments as CallArgs;
use crate::array::{BoxArray, Key, ZArray};
use crate::object::{Extra, ZObj};
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

use odbc_api::{
    SQLCHAR, SQLHDBC, SQLHENV, SQLHSTMT, SQLINTEGER, SQLLEN, SQLPOINTER, SQLRETURN, SQLSMALLINT,
    SQLUINTEGER, SQLULEN, SQLUSMALLINT, succeeded,
};

const ODBC_TYPE: &[u8] = b"unixODBC";
const CLOSED_LINK: &str = "ODBC connection has already been closed";
const CLOSED_RESULT: &str = "ODBC result has already been closed";

const ODBC_NUM: i32 = 1;
const ODBC_OBJECT: i32 = 2;

const SQL_ALL_TYPES: SQLSMALLINT = 0;
const SQL_COLUMN_LENGTH: SQLUSMALLINT = 3;
const SQL_COLUMN_PRECISION: SQLUSMALLINT = 4;
const SQL_COLUMN_SCALE: SQLUSMALLINT = 5;
const SQL_COLUMN_TYPE_NAME: SQLUSMALLINT = 14;
const SQL_NEED_DATA: SQLRETURN = 99;

fn is_sql_long(t: SQLLEN) -> bool {
    t == odbc_api::SQL_LONGVARBINARY as SQLLEN
        || t == odbc_api::SQL_LONGVARCHAR as SQLLEN
        || t == odbc_api::SQL_WLONGVARCHAR as SQLLEN
}

fn is_sql_binary(t: SQLLEN) -> bool {
    t == odbc_api::SQL_BINARY as SQLLEN
        || t == odbc_api::SQL_VARBINARY as SQLLEN
        || t == odbc_api::SQL_LONGVARBINARY as SQLLEN
}

// ---- INI -----------------------------------------------------------------------

fn ini_long(vm: &Vm, name: &[u8], default: i64) -> i64 {
    match vm.ini.get(name) {
        Some(v) => crate::vm::ops::to_long(&Zval::Str(v.clone())),
        None => default,
    }
}

fn ini_bool(vm: &Vm, name: &[u8], default: bool) -> bool {
    match vm.ini.get(name) {
        Some(v) => {
            let b = v.as_bytes();
            !matches!(b, b"" | b"0" | b"off" | b"Off" | b"false" | b"no" | b"none")
        }
        None => default,
    }
}

fn allow_persistent(vm: &Vm) -> bool {
    ini_bool(vm, b"odbc.allow_persistent", true)
}
fn max_persistent(vm: &Vm) -> i64 {
    ini_long(vm, b"odbc.max_persistent", -1)
}
fn max_links(vm: &Vm) -> i64 {
    ini_long(vm, b"odbc.max_links", -1)
}
fn defaultlrl(vm: &Vm) -> i64 {
    ini_long(vm, b"odbc.defaultlrl", 4096)
}
fn defaultbinmode(vm: &Vm) -> i64 {
    ini_long(vm, b"odbc.defaultbinmode", 1)
}
fn check_persistent(vm: &Vm) -> bool {
    ini_bool(vm, b"odbc.check_persistent", true)
}
fn default_cursortype(vm: &Vm) -> i64 {
    ini_long(vm, b"odbc.default_cursortype", 3)
}

// ---- module state --------------------------------------------------------------

/// `ODBCG(...)`: the request-scoped state of `ext/odbc`.
pub struct State {
    /// `ODBCG(connections)`: hash -> connection object
    pub connections: Vec<(Vec<u8>, ZObj)>,
    /// `EG(persistent_list)`: hash -> shared connection
    pub persistent: Vec<(Vec<u8>, Rc<ConnectionShared>)>,
    pub num_links: i64,
    pub num_persistent: i64,
    pub laststate: [u8; 6],
    pub lasterrormsg: Vec<u8>,
}

impl Default for State {
    fn default() -> State {
        State {
            connections: Vec::new(),
            persistent: Vec::new(),
            num_links: 0,
            num_persistent: 0,
            laststate: [0; 6],
            lasterrormsg: vec![0; odbc_api::SQL_MAX_MESSAGE_LENGTH],
        }
    }
}

impl State {
    fn find(&self, hash: &[u8]) -> Option<ZObj> {
        self.connections
            .iter()
            .find(|(h, _)| h.as_slice() == hash)
            .map(|(_, o)| o.clone())
    }

    fn store(&mut self, hash: &[u8], o: ZObj) {
        match self
            .connections
            .iter_mut()
            .find(|(h, _)| h.as_slice() == hash)
        {
            Some(e) => e.1 = o,
            None => self.connections.push((hash.to_vec(), o)),
        }
    }

    fn remove(&mut self, hash: &[u8]) {
        self.connections.retain(|(h, _)| h.as_slice() != hash);
    }
}

// ---- native objects ------------------------------------------------------------

/// `odbc_connection`.
pub struct ConnectionShared {
    pub henv: Cell<*mut c_void>,
    pub hdbc: Cell<*mut c_void>,
    pub laststate: RefCell<[u8; 6]>,
    pub lasterrormsg: RefCell<Vec<u8>>,
    pub results: RefCell<Vec<(usize, Weak<ResultShared>)>>,
    pub next_result_index: Cell<usize>,
    pub persistent: Cell<bool>,
}

impl ConnectionShared {
    fn new(persistent: bool) -> Rc<ConnectionShared> {
        Rc::new(ConnectionShared {
            henv: Cell::new(ptr::null_mut()),
            hdbc: Cell::new(ptr::null_mut()),
            laststate: RefCell::new([0; 6]),
            lasterrormsg: RefCell::new(vec![0; odbc_api::SQL_MAX_MESSAGE_LENGTH]),
            results: RefCell::new(Vec::new()),
            next_result_index: Cell::new(0),
            persistent: Cell::new(persistent),
        })
    }

    fn live(&self) -> bool {
        !self.hdbc.get().is_null()
    }
}

impl Drop for ConnectionShared {
    fn drop(&mut self) {
        close_results(self);
        disconnect(self);
    }
}

/// `odbc_link`.
pub struct LinkObj {
    pub shared: Rc<ConnectionShared>,
    pub hash: Vec<u8>,
    pub persistent: bool,
}

impl Drop for LinkObj {
    fn drop(&mut self) {
        if !self.persistent && self.shared.live() {
            close_results(&self.shared);
            disconnect(&self.shared);
        }
    }
}

/// One bound (or SQLGetData) column: `odbc_result_value`.
pub struct ColValue {
    pub name: Vec<u8>,
    pub value: Option<Vec<u8>>,
    pub vallen: Cell<SQLLEN>,
    pub value_max_len: SQLLEN,
    pub coltype: SQLLEN,
}

/// `odbc_param_info`.
#[derive(Clone, Copy)]
pub struct ParamInfo {
    pub sqltype: SQLSMALLINT,
    pub scale: SQLSMALLINT,
    pub nullable: SQLSMALLINT,
    pub precision: SQLULEN,
}

/// `odbc_result`.
pub struct ResultShared {
    pub stmt: Cell<SQLHSTMT>,
    pub values: RefCell<Vec<ColValue>>,
    pub numcols: Cell<SQLSMALLINT>,
    pub numparams: Cell<SQLSMALLINT>,
    pub fetch_abs: Cell<i32>,
    pub longreadlen: Cell<i64>,
    pub binmode: Cell<i32>,
    pub fetched: Cell<i32>,
    pub param_info: RefCell<Vec<ParamInfo>>,
    pub conn: RefCell<Option<Weak<ConnectionShared>>>,
    pub index: Cell<usize>,
    pub closed: Cell<bool>,
}

impl ResultShared {
    fn empty() -> Rc<ResultShared> {
        Rc::new(ResultShared {
            stmt: Cell::new(ptr::null_mut()),
            values: RefCell::new(Vec::new()),
            numcols: Cell::new(0),
            numparams: Cell::new(0),
            fetch_abs: Cell::new(0),
            longreadlen: Cell::new(0),
            binmode: Cell::new(1),
            fetched: Cell::new(0),
            param_info: RefCell::new(Vec::new()),
            conn: RefCell::new(None),
            index: Cell::new(0),
            closed: Cell::new(true),
        })
    }

    fn live(&self) -> bool {
        !self.closed.get() && self.conn.borrow().is_some()
    }
}

impl Drop for ResultShared {
    fn drop(&mut self) {
        result_free(self);
    }
}

pub struct ResultObj {
    pub shared: Rc<ResultShared>,
}

fn create_link(_vm: &mut Vm, _ce: &Rc<crate::class::ClassEntry>) -> Extra {
    Extra::Native(Box::new(LinkObj {
        shared: ConnectionShared::new(false),
        hash: Vec::new(),
        persistent: false,
    }))
}

fn create_result(_vm: &mut Vm, _ce: &Rc<crate::class::ClassEntry>) -> Extra {
    Extra::Native(Box::new(ResultObj {
        shared: ResultShared::empty(),
    }))
}

fn link_of(o: &ZObj) -> Option<Rc<ConnectionShared>> {
    o.native::<LinkObj, _>(|l| l.shared.clone())
}

fn link_meta(o: &ZObj) -> Option<(Rc<ConnectionShared>, Vec<u8>, bool)> {
    o.native::<LinkObj, _>(|l| (l.shared.clone(), l.hash.clone(), l.persistent))
}

fn result_of(o: &ZObj) -> Option<Rc<ResultShared>> {
    o.native::<ResultObj, _>(|r| r.shared.clone())
}

fn is_odbc_connection(o: &ZObj) -> bool {
    o.ce()
        .name
        .as_bytes()
        .eq_ignore_ascii_case(b"odbc\\connection")
}

fn is_odbc_result(o: &ZObj) -> bool {
    o.ce().name.as_bytes().eq_ignore_ascii_case(b"odbc\\result")
}

// ---- errors --------------------------------------------------------------------

fn docref_warn(vm: &mut Vm, msg: &[u8]) {
    let f = vm.current_function_name();
    let mut m = format!("{f}(): ").into_bytes();
    m.extend_from_slice(msg);
    vm.error_bytes(crate::vm::E::WARNING, &m);
}

fn cstr_bytes(b: &[u8]) -> &[u8] {
    match b.iter().position(|&c| c == 0) {
        Some(i) => &b[..i],
        None => b,
    }
}

fn copy_errbuf(dst: &mut Vec<u8>, src: &[u8]) {
    dst.clear();
    dst.resize(odbc_api::SQL_MAX_MESSAGE_LENGTH, 0);
    let n = src.len().min(dst.len());
    dst[..n].copy_from_slice(&src[..n]);
}

/// `odbc_sql_error`.
fn sql_error(vm: &mut Vm, conn: Option<&ConnectionShared>, stmt: SQLHSTMT, func: Option<&str>) {
    let (henv, hdbc) = match conn {
        Some(c) => (c.henv.get(), c.hdbc.get()),
        None => (odbc_api::SQL_NULL_HENV, odbc_api::SQL_NULL_HDBC),
    };
    let mut native: SQLINTEGER = 0;
    let mut msglen: SQLSMALLINT = 0;
    let mut state = [0u8; 6];
    let mut msg = vec![0u8; odbc_api::SQL_MAX_MESSAGE_LENGTH];
    let rc = unsafe {
        odbc_api::SQLError(
            henv,
            hdbc,
            stmt,
            state.as_mut_ptr(),
            &mut native,
            msg.as_mut_ptr(),
            (odbc_api::SQL_MAX_MESSAGE_LENGTH as SQLSMALLINT) - 1,
            &mut msglen,
        )
    };
    if !succeeded(rc) {
        state = [b'H', b'Y', b'0', b'0', b'0', 0];
        let fail = b"Failed to fetch error message";
        msg[..fail.len()].copy_from_slice(fail);
        msg[fail.len()] = 0;
    }
    vm.ext.odbc_mut().laststate = state;
    copy_errbuf(&mut vm.ext.odbc_mut().lasterrormsg, &msg);
    if let Some(c) = conn {
        *c.laststate.borrow_mut() = state;
        copy_errbuf(&mut c.lasterrormsg.borrow_mut(), &msg);
    }
    let mut body = b"SQL error: ".to_vec();
    body.extend_from_slice(cstr_bytes(&msg));
    body.extend_from_slice(b", SQL state ");
    body.extend_from_slice(cstr_bytes(&state));
    if let Some(f) = func {
        body.extend_from_slice(b" in ");
        body.extend_from_slice(f.as_bytes());
    }
    docref_warn(vm, &body);
}

fn opt_obj(args: &CallArgs, i: usize) -> Option<ZObj> {
    match arg(args, i) {
        Zval::Obj(o) => Some(o),
        _ => None,
    }
}

fn checked_conn(vm: &mut Vm, o: &ZObj) -> Result<Rc<ConnectionShared>, ()> {
    let Some(sh) = link_of(o) else {
        vm.plain_error(CLOSED_LINK);
        return Err(());
    };
    if !sh.live() {
        vm.plain_error(CLOSED_LINK);
        return Err(());
    }
    Ok(sh)
}

fn checked_result(vm: &mut Vm, o: &ZObj) -> Result<Rc<ResultShared>, ()> {
    let Some(sh) = result_of(o) else {
        vm.plain_error(CLOSED_RESULT);
        return Err(());
    };
    if !sh.live() {
        vm.plain_error(CLOSED_RESULT);
        return Err(());
    }
    Ok(sh)
}

fn conn_arg(vm: &mut Vm, args: &CallArgs, i: usize) -> Result<Rc<ConnectionShared>, ()> {
    let Some(o) = opt_obj(args, i) else {
        vm.plain_error(CLOSED_LINK);
        return Err(());
    };
    checked_conn(vm, &o)
}

fn result_arg(vm: &mut Vm, args: &CallArgs, i: usize) -> Result<Rc<ResultShared>, ()> {
    let Some(o) = opt_obj(args, i) else {
        vm.plain_error(CLOSED_RESULT);
        return Err(());
    };
    checked_result(vm, &o)
}

fn opt_bytes(vm: &Vm, args: &CallArgs, i: usize) -> Option<Vec<u8>> {
    if !has_arg(args, i) {
        return None;
    }
    match arg(args, i) {
        Zval::Null => None,
        v => Some(vm.zval_to_bytes_silent(&v)),
    }
}

fn req_bytes(vm: &Vm, args: &CallArgs, i: usize) -> Vec<u8> {
    match arg(args, i) {
        Zval::Null => Vec::new(),
        v => vm.zval_to_bytes_silent(&v),
    }
}

fn opt_row(args: &CallArgs, i: usize) -> (i64, bool) {
    if !has_arg(args, i) {
        return (0, true);
    }
    match arg(args, i) {
        Zval::Null => (0, true),
        v => (crate::vm::ops::to_long(&v), false),
    }
}

fn memnistr(hay: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() || needle.len() > hay.len() {
        return false;
    }
    hay.windows(needle.len())
        .any(|w| w.eq_ignore_ascii_case(needle))
}

fn zstr(b: &[u8]) -> Zval {
    Zval::Str(ZStr::from_slice(b))
}

// ---- handle lifetime -----------------------------------------------------------

fn disconnect(sh: &ConnectionShared) {
    let hdbc = sh.hdbc.get();
    if !hdbc.is_null() {
        unsafe {
            let rc = odbc_api::SQLDisconnect(hdbc);
            if rc == odbc_api::SQL_ERROR {
                odbc_api::SQLTransact(
                    odbc_api::SQL_NULL_HENV,
                    hdbc,
                    odbc_api::SQL_ROLLBACK as SQLUSMALLINT,
                );
                odbc_api::SQLDisconnect(hdbc);
            }
            odbc_api::SQLFreeConnect(hdbc);
        }
        sh.hdbc.set(ptr::null_mut());
    }
    let henv = sh.henv.get();
    if !henv.is_null() {
        unsafe {
            odbc_api::SQLFreeEnv(henv);
        }
        sh.henv.set(ptr::null_mut());
    }
}

fn close_results(sh: &ConnectionShared) {
    let items = std::mem::take(&mut *sh.results.borrow_mut());
    for (_, w) in items {
        if let Some(rsh) = w.upgrade() {
            free_stmt_only(&rsh);
            *rsh.conn.borrow_mut() = None;
            rsh.closed.set(true);
        }
    }
}

fn free_stmt_only(sh: &ResultShared) {
    let stmt = sh.stmt.get();
    if !stmt.is_null() {
        unsafe {
            odbc_api::SQLFreeStmt(stmt, odbc_api::SQL_DROP);
        }
        sh.stmt.set(ptr::null_mut());
    }
    sh.values.borrow_mut().clear();
    sh.numcols.set(0);
    sh.param_info.borrow_mut().clear();
}

fn result_free(sh: &ResultShared) {
    if sh.closed.get() && sh.stmt.get().is_null() {
        return;
    }
    free_stmt_only(sh);
    let idx = sh.index.get();
    if let Some(conn) = sh.conn.borrow().as_ref().and_then(|w| w.upgrade()) {
        conn.results.borrow_mut().retain(|(i, _)| *i != idx);
    }
    *sh.conn.borrow_mut() = None;
    sh.closed.set(true);
}

fn insert_result(conn: &ConnectionShared, sh: &Rc<ResultShared>) {
    let idx = conn.next_result_index.get();
    conn.next_result_index.set(idx + 1);
    sh.index.set(idx);
    conn.results.borrow_mut().push((idx, Rc::downgrade(sh)));
}

fn link_free(vm: &mut Vm, o: &ZObj) {
    let Some((sh, hash, persistent)) = link_meta(o) else {
        return;
    };
    if !sh.live() {
        return;
    }
    close_results(&sh);
    if !persistent {
        disconnect(&sh);
        vm.ext.odbc_mut().num_links -= 1;
    }
    vm.ext.odbc_mut().remove(&hash);
}

// ---- bindcols ------------------------------------------------------------------

fn bindcols(vm: &mut Vm, sh: &ResultShared) {
    let n = sh.numcols.get() as usize;
    sh.longreadlen.set(defaultlrl(vm));
    sh.binmode.set(defaultbinmode(vm) as i32);
    let stmt = sh.stmt.get();
    let mut cols = Vec::with_capacity(n);
    for i in 0..n {
        let mut namebuf = [0u8; 256];
        let mut namelen: SQLSMALLINT = 0;
        let mut coltype: SQLLEN = 0;
        unsafe {
            odbc_api::SQLColAttribute(
                stmt,
                (i + 1) as SQLUSMALLINT,
                odbc_api::SQL_DESC_NAME as SQLUSMALLINT,
                namebuf.as_mut_ptr() as SQLPOINTER,
                256,
                &mut namelen,
                ptr::null_mut(),
            );
            odbc_api::SQLColAttribute(
                stmt,
                (i + 1) as SQLUSMALLINT,
                odbc_api::SQL_COLUMN_TYPE,
                ptr::null_mut(),
                0,
                ptr::null_mut(),
                &mut coltype,
            );
        }
        let nlen = namebuf
            .iter()
            .position(|&c| c == 0)
            .unwrap_or((namelen as usize).min(255));
        let name = namebuf[..nlen].to_vec();
        let mut col = ColValue {
            name,
            value: None,
            vallen: Cell::new(0),
            value_max_len: 0,
            coltype,
        };
        match coltype as SQLSMALLINT {
            odbc_api::SQL_BINARY
            | odbc_api::SQL_VARBINARY
            | odbc_api::SQL_LONGVARBINARY
            | odbc_api::SQL_LONGVARCHAR
            | odbc_api::SQL_WLONGVARCHAR => {
                cols.push(col);
            }
            t @ (odbc_api::SQL_CHAR
            | odbc_api::SQL_VARCHAR
            | odbc_api::SQL_WCHAR
            | odbc_api::SQL_WVARCHAR) => {
                let mut fieldid = odbc_api::SQL_DESC_OCTET_LENGTH as SQLUSMALLINT;
                let mut displaysize: SQLLEN = 0;
                let mut char_extra = false;
                let rc = unsafe {
                    odbc_api::SQLColAttribute(
                        stmt,
                        (i + 1) as SQLUSMALLINT,
                        fieldid,
                        ptr::null_mut(),
                        0,
                        ptr::null_mut(),
                        &mut displaysize,
                    )
                };
                if rc != odbc_api::SQL_SUCCESS {
                    displaysize = 0;
                }
                if !succeeded(rc) && fieldid == odbc_api::SQL_DESC_OCTET_LENGTH as SQLUSMALLINT {
                    char_extra = true;
                    fieldid = odbc_api::SQL_COLUMN_DISPLAY_SIZE;
                    let rc2 = unsafe {
                        odbc_api::SQLColAttribute(
                            stmt,
                            (i + 1) as SQLUSMALLINT,
                            fieldid,
                            ptr::null_mut(),
                            0,
                            ptr::null_mut(),
                            &mut displaysize,
                        )
                    };
                    if rc2 != odbc_api::SQL_SUCCESS {
                        displaysize = 0;
                    }
                }
                if t == odbc_api::SQL_WVARCHAR && displaysize == 0 {
                    col.coltype = odbc_api::SQL_WLONGVARCHAR as SQLLEN;
                    cols.push(col);
                    continue;
                }
                if t == odbc_api::SQL_VARCHAR && displaysize == 0 {
                    col.coltype = odbc_api::SQL_LONGVARCHAR as SQLLEN;
                    cols.push(col);
                    continue;
                }
                if char_extra {
                    displaysize = displaysize.saturating_mul(4);
                }
                if displaysize < 0 {
                    displaysize = 0;
                }
                let buflen = (displaysize as usize).saturating_add(1);
                col.value = Some(vec![0u8; buflen]);
                col.value_max_len = displaysize;
                cols.push(col);
            }
            _ => {
                let mut displaysize: SQLLEN = 0;
                let rc = unsafe {
                    odbc_api::SQLColAttribute(
                        stmt,
                        (i + 1) as SQLUSMALLINT,
                        odbc_api::SQL_COLUMN_DISPLAY_SIZE,
                        ptr::null_mut(),
                        0,
                        ptr::null_mut(),
                        &mut displaysize,
                    )
                };
                if rc != odbc_api::SQL_SUCCESS {
                    displaysize = 0;
                }
                if coltype == odbc_api::SQL_TIMESTAMP as SQLLEN {
                    displaysize = displaysize.saturating_add(3);
                }
                if displaysize < 0 {
                    displaysize = 0;
                }
                let buflen = (displaysize as usize).saturating_add(1);
                col.value = Some(vec![0u8; buflen]);
                col.value_max_len = displaysize;
                cols.push(col);
            }
        }
    }
    *sh.values.borrow_mut() = cols;
    let mut values = sh.values.borrow_mut();
    for (i, col) in values.iter_mut().enumerate() {
        if let Some(buf) = col.value.as_mut() {
            unsafe {
                odbc_api::SQLBindCol(
                    stmt,
                    (i + 1) as SQLUSMALLINT,
                    odbc_api::SQL_C_CHAR,
                    buf.as_mut_ptr() as SQLPOINTER,
                    buf.len() as SQLLEN,
                    col.vallen.as_ptr(),
                );
            }
        }
    }
}

fn alloc_stmt(vm: &mut Vm, conn: &ConnectionShared) -> Option<SQLHSTMT> {
    let mut stmt: SQLHSTMT = ptr::null_mut();
    let rc =
        unsafe { odbc_api::SQLAllocHandle(odbc_api::SQL_HANDLE_STMT, conn.hdbc.get(), &mut stmt) };
    if rc == odbc_api::SQL_INVALID_HANDLE {
        docref_warn(vm, b"SQLAllocStmt error 'Invalid Handle'");
        return None;
    }
    if rc == odbc_api::SQL_ERROR {
        sql_error(
            vm,
            Some(conn),
            odbc_api::SQL_NULL_HSTMT,
            Some("SQLAllocStmt"),
        );
        return None;
    }
    Some(stmt)
}

fn setup_scroll(vm: &Vm, conn: &ConnectionShared, stmt: SQLHSTMT) -> i32 {
    let mut scrollopts: SQLUINTEGER = 0;
    let rc = unsafe {
        odbc_api::SQLGetInfo(
            conn.hdbc.get(),
            odbc_api::SQL_FETCH_DIRECTION,
            (&mut scrollopts as *mut SQLUINTEGER).cast(),
            std::mem::size_of::<SQLUINTEGER>() as SQLSMALLINT,
            ptr::null_mut(),
        )
    };
    if rc == odbc_api::SQL_SUCCESS {
        let fetch_abs = (scrollopts & odbc_api::SQL_FD_FETCH_ABSOLUTE) as i32;
        if fetch_abs != 0 {
            let ctype = default_cursortype(vm) as usize as SQLPOINTER;
            unsafe {
                odbc_api::SQLSetStmtAttr(stmt, odbc_api::SQL_ATTR_CURSOR_TYPE, ctype, 0);
            }
        }
        fetch_abs
    } else {
        0
    }
}

fn finish_result(
    vm: &mut Vm,
    conn: &Rc<ConnectionShared>,
    stmt: SQLHSTMT,
    fetch_abs: i32,
    numparams: SQLSMALLINT,
) -> Option<Zval> {
    let mut numcols: SQLSMALLINT = 0;
    unsafe {
        odbc_api::SQLNumResultCols(stmt, &mut numcols);
    }
    let ce = vm.find_class(b"Odbc\\Result")?;
    let o = vm.instantiate_raw(&ce);
    let sh = ResultShared::empty();
    sh.closed.set(false);
    sh.stmt.set(stmt);
    sh.numcols.set(numcols);
    sh.numparams.set(numparams);
    sh.fetch_abs.set(fetch_abs);
    sh.fetched.set(0);
    *sh.conn.borrow_mut() = Some(Rc::downgrade(conn));
    if numcols > 0 {
        bindcols(vm, &sh);
    }
    o.native::<ResultObj, _>(|r| {
        r.shared = sh.clone();
    })?;
    insert_result(conn, &sh);
    Some(Zval::Obj(o))
}

fn catalog_result(
    vm: &mut Vm,
    conn: &Rc<ConnectionShared>,
    api: &str,
    call: impl FnOnce(SQLHSTMT) -> SQLRETURN,
) -> Zval {
    let Some(stmt) = alloc_stmt(vm, conn) else {
        return Zval::Bool(false);
    };
    let rc = call(stmt);
    if rc == odbc_api::SQL_ERROR {
        sql_error(vm, Some(conn), stmt, Some(api));
        unsafe {
            odbc_api::SQLFreeStmt(stmt, odbc_api::SQL_DROP);
        }
        return Zval::Bool(false);
    }
    finish_result(vm, conn, stmt, 0, 0).unwrap_or(Zval::Bool(false))
}

struct CArg {
    buf: Option<Vec<u8>>,
}

impl CArg {
    fn from_opt(s: Option<&[u8]>) -> CArg {
        match s {
            Some(b) => {
                let mut v = b.to_vec();
                v.push(0);
                CArg { buf: Some(v) }
            }
            None => CArg { buf: None },
        }
    }
    fn ptr(&self) -> *mut SQLCHAR {
        match &self.buf {
            Some(v) => v.as_ptr() as *mut SQLCHAR,
            None => ptr::null_mut(),
        }
    }
    fn nts(&self) -> SQLSMALLINT {
        if self.buf.is_some() {
            odbc_api::SQL_NTS
        } else {
            0
        }
    }
    fn len(&self) -> SQLSMALLINT {
        match &self.buf {
            Some(v) => (v.len().saturating_sub(1)) as SQLSMALLINT,
            None => 0,
        }
    }
}

// ---- connect -------------------------------------------------------------------

fn conn_hash(
    persistent: bool,
    db: &[u8],
    uid: Option<&[u8]>,
    pwd: Option<&[u8]>,
    cur_opt: i64,
) -> Vec<u8> {
    let mut h = b"odbc_".to_vec();
    h.extend_from_slice(if persistent { b"1" } else { b"0" });
    h.push(b'_');
    h.extend_from_slice(ODBC_TYPE);
    h.push(b'_');
    h.extend_from_slice(db);
    h.push(b'_');
    match uid {
        Some(u) => h.extend_from_slice(u),
        None => h.extend_from_slice(b"(null)"),
    }
    h.push(b'_');
    match pwd {
        Some(p) => h.extend_from_slice(p),
        None => h.extend_from_slice(b"(null)"),
    }
    h.push(b'_');
    h.extend_from_slice(cur_opt.to_string().as_bytes());
    h
}

fn quote_if_needed(s: &[u8]) -> Vec<u8> {
    if !odbc_api::connstr_is_quoted(s) && odbc_api::connstr_should_quote(s) {
        odbc_api::connstr_quote(s)
    } else {
        s.to_vec()
    }
}

fn build_driver_dsn(db: &[u8], uid: Option<&[u8]>, pwd: Option<&[u8]>) -> Vec<u8> {
    let use_uid = uid.is_some() && !memnistr(db, b"uid=");
    let use_pwd = pwd.is_some() && !memnistr(db, b"pwd=");
    if !use_uid && !use_pwd {
        return db.to_vec();
    }
    let mut base = db.to_vec();
    if base.last() == Some(&b';') {
        base.pop();
    }
    if use_uid {
        base.extend_from_slice(b";UID=");
        base.extend_from_slice(&quote_if_needed(uid.unwrap()));
    }
    if use_pwd {
        base.extend_from_slice(b";PWD=");
        base.extend_from_slice(&quote_if_needed(pwd.unwrap()));
    }
    base.push(b';');
    base
}

fn sql_connect(
    vm: &mut Vm,
    sh: &ConnectionShared,
    db: &[u8],
    uid: Option<&[u8]>,
    pwd: Option<&[u8]>,
    cur_opt: i64,
) -> bool {
    let mut henv: SQLHENV = ptr::null_mut();
    let mut hdbc: SQLHDBC = ptr::null_mut();
    let ret = unsafe { odbc_api::SQLAllocEnv(&mut henv) };
    if !succeeded(ret) {
        sql_error(vm, Some(sh), odbc_api::SQL_NULL_HSTMT, Some("SQLAllocEnv"));
        return false;
    }
    sh.henv.set(henv);
    let ret = unsafe { odbc_api::SQLAllocConnect(henv, &mut hdbc) };
    if !succeeded(ret) {
        sql_error(
            vm,
            Some(sh),
            odbc_api::SQL_NULL_HSTMT,
            Some("SQLAllocConnect"),
        );
        return false;
    }
    sh.hdbc.set(hdbc);
    if cur_opt != odbc_api::SQL_CUR_DEFAULT {
        let rc = unsafe {
            odbc_api::SQLSetConnectAttr(
                hdbc,
                odbc_api::SQL_ATTR_ODBC_CURSORS,
                cur_opt as usize as SQLPOINTER,
                0,
            )
        };
        if rc != odbc_api::SQL_SUCCESS {
            sql_error(
                vm,
                Some(sh),
                odbc_api::SQL_NULL_HSTMT,
                Some("SQLSetConnectOption"),
            );
            return false;
        }
    }
    let rc = if db.contains(&b'=') {
        let dsn = build_driver_dsn(db, uid, pwd);
        let mut out = [0u8; 1024];
        let mut outlen: SQLSMALLINT = 0;
        unsafe {
            odbc_api::SQLDriverConnect(
                hdbc,
                ptr::null_mut(),
                dsn.as_ptr(),
                dsn.len() as SQLSMALLINT,
                out.as_mut_ptr(),
                (out.len() as SQLSMALLINT) - 1,
                &mut outlen,
                odbc_api::SQL_DRIVER_NOPROMPT,
            )
        }
    } else {
        let dbc = CArg::from_opt(Some(db));
        let uidc = CArg::from_opt(uid);
        let pwdc = CArg::from_opt(pwd);
        unsafe {
            odbc_api::SQLConnect(
                hdbc,
                dbc.ptr(),
                odbc_api::SQL_NTS,
                uidc.ptr(),
                odbc_api::SQL_NTS,
                pwdc.ptr(),
                odbc_api::SQL_NTS,
            )
        }
    };
    if !succeeded(rc) {
        sql_error(vm, Some(sh), odbc_api::SQL_NULL_HSTMT, Some("SQLConnect"));
        return false;
    }
    true
}

fn persistent_alive(vm: &Vm, sh: &ConnectionShared) -> bool {
    if !check_persistent(vm) {
        return true;
    }
    let mut dead: SQLUINTEGER = odbc_api::SQL_CD_FALSE;
    let ret = unsafe {
        odbc_api::SQLGetConnectAttr(
            sh.hdbc.get(),
            odbc_api::SQL_ATTR_CONNECTION_DEAD,
            (&mut dead as *mut SQLUINTEGER).cast(),
            0,
            ptr::null_mut(),
        )
    };
    if ret == odbc_api::SQL_SUCCESS && dead == odbc_api::SQL_CD_TRUE {
        return false;
    }
    let mut d_name = [0u8; 32];
    let mut len: SQLSMALLINT = 0;
    let ret = unsafe {
        odbc_api::SQLGetInfo(
            sh.hdbc.get(),
            odbc_api::SQL_DATA_SOURCE_READ_ONLY,
            d_name.as_mut_ptr() as SQLPOINTER,
            d_name.len() as SQLSMALLINT,
            &mut len,
        )
    };
    ret == odbc_api::SQL_SUCCESS && len != 0
}

fn wrap_link(
    vm: &mut Vm,
    sh: Rc<ConnectionShared>,
    hash: Vec<u8>,
    persistent: bool,
) -> Option<Zval> {
    let ce = vm.find_class(b"Odbc\\Connection")?;
    let o = vm.instantiate_raw(&ce);
    o.native::<LinkObj, _>(|l| {
        l.shared = sh;
        l.hash = hash;
        l.persistent = persistent;
    })?;
    Some(Zval::Obj(o))
}

fn do_connect(vm: &mut Vm, args: &CallArgs, mut persistent: bool) -> Zval {
    let db = req_bytes(vm, args, 0);
    let uid = opt_bytes(vm, args, 1);
    let pwd = opt_bytes(vm, args, 2);
    let cur_opt = if has_arg(args, 3) {
        crate::vm::ops::to_long(&arg(args, 3))
    } else {
        odbc_api::SQL_CUR_DEFAULT
    };
    if cur_opt != odbc_api::SQL_CUR_DEFAULT
        && cur_opt != odbc_api::SQL_CUR_USE_IF_NEEDED as i64
        && cur_opt != odbc_api::SQL_CUR_USE_ODBC as i64
        && cur_opt != odbc_api::SQL_CUR_USE_DRIVER as i64
    {
        vm.arg_value_error(
            4,
            "must be one of SQL_CUR_USE_IF_NEEDED, SQL_CUR_USE_ODBC, or SQL_CUR_USE_DRIVER",
        );
        return Zval::Null;
    }
    if !allow_persistent(vm) {
        persistent = false;
    }
    let hash = conn_hash(persistent, &db, uid.as_deref(), pwd.as_deref(), cur_opt);
    let max_l = max_links(vm);
    let max_p = max_persistent(vm);

    if persistent {
        loop {
            let existing = vm
                .ext
                .odbc_mut()
                .persistent
                .iter()
                .find(|(h, _)| h.as_slice() == hash.as_slice())
                .map(|(_, sh)| sh.clone());
            match existing {
                None => {
                    let num_links = vm.ext.odbc_mut().num_links;
                    if max_l != -1 && num_links >= max_l {
                        docref_warn(vm, format!("Too many open links ({num_links})").as_bytes());
                        return Zval::Bool(false);
                    }
                    let num_persistent = vm.ext.odbc_mut().num_persistent;
                    if max_p != -1 && num_persistent >= max_p {
                        docref_warn(
                            vm,
                            format!("Too many open persistent links ({num_persistent})").as_bytes(),
                        );
                        return Zval::Bool(false);
                    }
                    let sh = ConnectionShared::new(true);
                    if !sql_connect(vm, &sh, &db, uid.as_deref(), pwd.as_deref(), cur_opt) {
                        disconnect(&sh);
                        return Zval::Bool(false);
                    }
                    vm.ext.odbc_mut().num_persistent += 1;
                    vm.ext.odbc_mut().num_links += 1;
                    let Some(o) = wrap_link(vm, sh.clone(), hash.clone(), true) else {
                        disconnect(&sh);
                        return Zval::Bool(false);
                    };
                    vm.ext.odbc_mut().persistent.push((hash.clone(), sh));
                    if let Zval::Obj(ref obj) = o {
                        vm.ext.odbc_mut().store(&hash, obj.clone());
                    }
                    return o;
                }
                Some(sh) => {
                    if !persistent_alive(vm, &sh) {
                        vm.ext
                            .odbc_mut()
                            .persistent
                            .retain(|(h, _)| h.as_slice() != hash.as_slice());
                        continue;
                    }
                    if let Some(existing) = vm.ext.odbc_mut().find(&hash) {
                        return Zval::Obj(existing);
                    }
                    let Some(o) = wrap_link(vm, sh, hash.clone(), true) else {
                        return Zval::Bool(false);
                    };
                    if let Zval::Obj(ref obj) = o {
                        vm.ext.odbc_mut().store(&hash, obj.clone());
                    }
                    return o;
                }
            }
        }
    }

    if let Some(existing) = vm.ext.odbc_mut().find(&hash) {
        return Zval::Obj(existing);
    }
    let num_links = vm.ext.odbc_mut().num_links;
    if max_l != -1 && num_links >= max_l {
        docref_warn(
            vm,
            format!("Too many open connections ({num_links})").as_bytes(),
        );
        return Zval::Bool(false);
    }
    let sh = ConnectionShared::new(false);
    if !sql_connect(vm, &sh, &db, uid.as_deref(), pwd.as_deref(), cur_opt) {
        disconnect(&sh);
        return Zval::Bool(false);
    }
    vm.ext.odbc_mut().num_links += 1;
    let Some(o) = wrap_link(vm, sh, hash.clone(), false) else {
        return Zval::Bool(false);
    };
    if let Zval::Obj(ref obj) = o {
        vm.ext.odbc_mut().store(&hash, obj.clone());
    }
    o
}

pub fn odbc_connect(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    do_connect(vm, args, false)
}

pub fn odbc_pconnect(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    do_connect(vm, args, true)
}

pub fn odbc_close(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = opt_obj(args, 0) else {
        vm.plain_error(CLOSED_LINK);
        return Zval::Null;
    };
    let Some((sh, hash, persistent)) = link_meta(&o) else {
        vm.plain_error(CLOSED_LINK);
        return Zval::Null;
    };
    if !sh.live() {
        vm.plain_error(CLOSED_LINK);
        return Zval::Null;
    }
    close_results(&sh);
    if !persistent {
        disconnect(&sh);
        vm.ext.odbc_mut().num_links -= 1;
    }
    vm.ext.odbc_mut().remove(&hash);
    if persistent {
        disconnect(&sh);
        vm.ext
            .odbc_mut()
            .persistent
            .retain(|(h, _)| h.as_slice() != hash.as_slice());
        vm.ext.odbc_mut().num_links -= 1;
        vm.ext.odbc_mut().num_persistent -= 1;
    }
    Zval::Null
}

pub fn odbc_close_all(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let links: Vec<ZObj> = vm
        .ext
        .odbc_mut()
        .connections
        .iter()
        .map(|(_, o)| o.clone())
        .collect();
    for o in links {
        link_free(vm, &o);
    }
    vm.ext.odbc_mut().connections.clear();
    let pers: Vec<Rc<ConnectionShared>> = vm
        .ext
        .odbc_mut()
        .persistent
        .drain(..)
        .map(|(_, sh)| sh)
        .collect();
    for sh in pers {
        close_results(&sh);
        if sh.live() {
            disconnect(&sh);
            vm.ext.odbc_mut().num_links -= 1;
            vm.ext.odbc_mut().num_persistent -= 1;
        }
    }
    Zval::Null
}

// ---- exec / prepare / execute --------------------------------------------------

pub fn odbc_exec(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Ok(conn) = conn_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let query = req_bytes(vm, args, 1);
    let Some(stmt) = alloc_stmt(vm, &conn) else {
        return Zval::Bool(false);
    };
    let fetch_abs = setup_scroll(vm, &conn, stmt);
    let mut q = query;
    q.push(0);
    let rc = unsafe { odbc_api::SQLExecDirect(stmt, q.as_ptr(), odbc_api::SQL_NTS as SQLINTEGER) };
    if rc != odbc_api::SQL_SUCCESS
        && rc != odbc_api::SQL_SUCCESS_WITH_INFO
        && rc != odbc_api::SQL_NO_DATA_FOUND
    {
        sql_error(vm, Some(&conn), stmt, Some("SQLExecDirect"));
        unsafe {
            odbc_api::SQLFreeStmt(stmt, odbc_api::SQL_DROP);
        }
        return Zval::Bool(false);
    }
    finish_result(vm, &conn, stmt, fetch_abs, 0).unwrap_or(Zval::Bool(false))
}

pub fn odbc_do(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    odbc_exec(vm, args)
}

pub fn odbc_prepare(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Ok(conn) = conn_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let query = req_bytes(vm, args, 1);
    let Some(stmt) = alloc_stmt(vm, &conn) else {
        return Zval::Bool(false);
    };
    let fetch_abs = setup_scroll(vm, &conn, stmt);
    let mut q = query;
    q.push(0);
    let rc = unsafe { odbc_api::SQLPrepare(stmt, q.as_ptr(), odbc_api::SQL_NTS as SQLINTEGER) };
    match rc {
        odbc_api::SQL_SUCCESS => {}
        odbc_api::SQL_SUCCESS_WITH_INFO => {
            sql_error(vm, Some(&conn), stmt, Some("SQLPrepare"));
        }
        _ => {
            sql_error(vm, Some(&conn), stmt, Some("SQLPrepare"));
            unsafe {
                odbc_api::SQLFreeStmt(stmt, odbc_api::SQL_DROP);
            }
            return Zval::Bool(false);
        }
    }
    let mut numparams: SQLSMALLINT = 0;
    unsafe {
        odbc_api::SQLNumParams(stmt, &mut numparams);
    }
    let Some(zv) = finish_result(vm, &conn, stmt, fetch_abs, numparams) else {
        return Zval::Bool(false);
    };
    let Zval::Obj(ref o) = zv else {
        return Zval::Bool(false);
    };
    let Some(sh) = result_of(o) else {
        return Zval::Bool(false);
    };
    let mut info = Vec::with_capacity(numparams as usize);
    for i in 0..numparams {
        let mut p = ParamInfo {
            sqltype: 0,
            scale: 0,
            nullable: 0,
            precision: 0,
        };
        let rc = unsafe {
            odbc_api::SQLDescribeParam(
                stmt,
                (i + 1) as SQLUSMALLINT,
                &mut p.sqltype,
                &mut p.precision,
                &mut p.scale,
                &mut p.nullable,
            )
        };
        if rc == odbc_api::SQL_ERROR {
            sql_error(vm, Some(&conn), stmt, Some("SQLDescribeParameter"));
            result_free(&sh);
            return Zval::Bool(false);
        }
        info.push(p);
    }
    *sh.param_info.borrow_mut() = info;
    zv
}

pub fn odbc_execute(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Ok(sh) = result_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let conn = match sh.conn.borrow().as_ref().and_then(|w| w.upgrade()) {
        Some(c) => c,
        None => {
            vm.plain_error(CLOSED_RESULT);
            return Zval::Null;
        }
    };
    let nparams = sh.numparams.get() as usize;
    struct Bound {
        bytes: Vec<u8>,
        vallen: Cell<SQLLEN>,
    }
    let mut bound: Vec<Bound> = Vec::new();
    if nparams > 0 {
        let params_zv = if has_arg(args, 1) {
            arg(args, 1)
        } else {
            Zval::arr(ZArray::new())
        };
        let Zval::Arr(arr) = params_zv.deref() else {
            docref_warn(
                vm,
                format!("Not enough parameters (0 should be {nparams}) given").as_bytes(),
            );
            return Zval::Bool(false);
        };
        if arr.len() < nparams {
            docref_warn(
                vm,
                format!(
                    "Not enough parameters ({} should be {nparams}) given",
                    arr.len()
                )
                .as_bytes(),
            );
            return Zval::Bool(false);
        }
        let info = sh.param_info.borrow().clone();
        let entries: Vec<Zval> = arr.map_entries(|_, v| v.clone());
        for (i, v) in entries.iter().take(nparams).enumerate() {
            let is_null = matches!(v.deref(), Zval::Null);
            let Some(s) = vm.to_zstr(v) else {
                return Zval::Null;
            };
            let mut bytes = s.as_bytes().to_vec();
            bytes.push(0);
            let vallen = if is_null {
                odbc_api::SQL_NULL_DATA
            } else {
                (bytes.len() - 1) as SQLLEN
            };
            bound.push(Bound {
                bytes,
                vallen: Cell::new(vallen),
            });
            let ctype = if is_sql_binary(info[i].sqltype as SQLLEN) {
                odbc_api::SQL_C_BINARY
            } else {
                odbc_api::SQL_C_CHAR
            };
            let b = bound.last_mut().unwrap();
            let rc = unsafe {
                odbc_api::SQLBindParameter(
                    sh.stmt.get(),
                    (i + 1) as SQLUSMALLINT,
                    odbc_api::SQL_PARAM_INPUT,
                    ctype,
                    info[i].sqltype,
                    info[i].precision,
                    info[i].scale,
                    b.bytes.as_mut_ptr() as SQLPOINTER,
                    0,
                    b.vallen.as_ptr(),
                )
            };
            if rc == odbc_api::SQL_ERROR {
                sql_error(vm, Some(&conn), sh.stmt.get(), Some("SQLBindParameter"));
                unsafe {
                    odbc_api::SQLFreeStmt(sh.stmt.get(), odbc_api::SQL_RESET_PARAMS);
                }
                return Zval::Bool(false);
            }
        }
    }
    let rc = unsafe { odbc_api::SQLFreeStmt(sh.stmt.get(), odbc_api::SQL_CLOSE) };
    if rc == odbc_api::SQL_ERROR {
        sql_error(vm, Some(&conn), sh.stmt.get(), Some("SQLFreeStmt"));
    }
    sh.fetched.set(0);
    let rc = unsafe { odbc_api::SQLExecute(sh.stmt.get()) };
    match rc {
        odbc_api::SQL_SUCCESS => {}
        odbc_api::SQL_NO_DATA_FOUND | odbc_api::SQL_SUCCESS_WITH_INFO => {
            sql_error(vm, Some(&conn), sh.stmt.get(), Some("SQLExecute"));
        }
        SQL_NEED_DATA => {
            sql_error(vm, Some(&conn), sh.stmt.get(), Some("SQLExecute"));
        }
        _ => {
            sql_error(vm, Some(&conn), sh.stmt.get(), Some("SQLExecute"));
            if nparams > 0 {
                unsafe {
                    odbc_api::SQLFreeStmt(sh.stmt.get(), odbc_api::SQL_RESET_PARAMS);
                }
            }
            let _ = bound;
            return Zval::Bool(false);
        }
    }
    if nparams > 0 {
        unsafe {
            odbc_api::SQLFreeStmt(sh.stmt.get(), odbc_api::SQL_RESET_PARAMS);
        }
    }
    let _ = bound;
    if sh.numcols.get() == 0 {
        let mut n: SQLSMALLINT = 0;
        unsafe {
            odbc_api::SQLNumResultCols(sh.stmt.get(), &mut n);
        }
        sh.numcols.set(n);
        if n > 0 {
            bindcols(vm, &sh);
        }
    }
    if succeeded(rc) || rc == odbc_api::SQL_NO_DATA_FOUND {
        Zval::Bool(true)
    } else {
        Zval::Bool(false)
    }
}

pub fn odbc_cursor(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Ok(_sh) = result_arg(vm, args, 0) else {
        return Zval::Null;
    };
    docref_warn(vm, b"SQLGetCursorName is not available");
    Zval::Bool(false)
}

pub fn odbc_data_source(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Ok(conn) = conn_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let fetch_type = crate::vm::ops::to_long(&arg(args, 1)) as SQLSMALLINT;
    if fetch_type != odbc_api::SQL_FETCH_FIRST && fetch_type != odbc_api::SQL_FETCH_NEXT {
        vm.arg_value_error(2, "must be either SQL_FETCH_FIRST or SQL_FETCH_NEXT");
        return Zval::Null;
    }
    let mut server = [0u8; 100];
    let mut desc = [0u8; 200];
    let mut len1: SQLSMALLINT = 0;
    let mut len2: SQLSMALLINT = 0;
    let rc = unsafe {
        odbc_api::SQLDataSources(
            conn.henv.get(),
            fetch_type as SQLUSMALLINT,
            server.as_mut_ptr(),
            server.len() as SQLSMALLINT,
            &mut len1,
            desc.as_mut_ptr(),
            desc.len() as SQLSMALLINT,
            &mut len2,
        )
    };
    if rc == odbc_api::SQL_NO_DATA {
        return Zval::Null;
    }
    if rc != odbc_api::SQL_SUCCESS {
        sql_error(
            vm,
            Some(&conn),
            odbc_api::SQL_NULL_HSTMT,
            Some("SQLDataSources"),
        );
        return Zval::Bool(false);
    }
    if len1 == 0 || len2 == 0 {
        return Zval::Bool(false);
    }
    let mut a = ZArray::new();
    a.set(Key::from_bytes(b"server"), zstr(cstr_bytes(&server)));
    a.set(Key::from_bytes(b"description"), zstr(cstr_bytes(&desc)));
    Zval::arr(a)
}

// ---- fetch ---------------------------------------------------------------------

fn sql_fetch(sh: &ResultShared, row: i64, row_is_null: bool, require_positive: bool) -> SQLRETURN {
    let stmt = sh.stmt.get();
    if sh.fetch_abs.get() != 0 {
        let mut crow: SQLULEN = 0;
        let mut status: [SQLUSMALLINT; 1] = [0];
        let use_abs = if require_positive {
            !row_is_null && row > 0
        } else {
            !row_is_null
        };
        if use_abs {
            unsafe {
                odbc_api::SQLExtendedFetch(
                    stmt,
                    odbc_api::SQL_FETCH_ABSOLUTE,
                    row as SQLLEN,
                    &mut crow,
                    status.as_mut_ptr(),
                )
            }
        } else {
            unsafe {
                odbc_api::SQLExtendedFetch(
                    stmt,
                    odbc_api::SQL_FETCH_NEXT as SQLUSMALLINT,
                    1,
                    &mut crow,
                    status.as_mut_ptr(),
                )
            }
        }
    } else {
        unsafe { odbc_api::SQLFetch(stmt) }
    }
}

fn no_tuples(vm: &mut Vm) {
    docref_warn(vm, b"No tuples available at this result index");
}

fn read_long_col(
    vm: &mut Vm,
    sh: &ResultShared,
    i: usize,
    col: &ColValue,
    sql_c_type: SQLSMALLINT,
    buf: &mut Vec<u8>,
) -> Result<Zval, ()> {
    let conn = sh.conn.borrow().as_ref().and_then(|w| w.upgrade());
    let lrl = sh.longreadlen.get();
    buf.clear();
    buf.resize((lrl.max(0) as usize).saturating_add(1), 0);
    let rc = unsafe {
        odbc_api::SQLGetData(
            sh.stmt.get(),
            (i + 1) as SQLUSMALLINT,
            sql_c_type,
            buf.as_mut_ptr() as SQLPOINTER,
            buf.len() as SQLLEN,
            col.vallen.as_ptr(),
        )
    };
    if rc == odbc_api::SQL_ERROR {
        sql_error(vm, conn.as_deref(), sh.stmt.get(), Some("SQLGetData"));
        return Err(());
    }
    let vallen = col.vallen.get();
    if rc == odbc_api::SQL_SUCCESS_WITH_INFO {
        Ok(zstr(&buf[..lrl.max(0) as usize]))
    } else if rc != odbc_api::SQL_SUCCESS {
        docref_warn(
            vm,
            format!("Cannot get data of column #{} (retcode {rc})", i + 1).as_bytes(),
        );
        Ok(Zval::Bool(false))
    } else if vallen == odbc_api::SQL_NULL_DATA {
        Ok(Zval::Null)
    } else if vallen == odbc_api::SQL_NO_TOTAL {
        docref_warn(
            vm,
            format!(
                "Cannot get data of column #{} (driver cannot determine length)",
                i + 1
            )
            .as_bytes(),
        );
        Ok(Zval::Bool(false))
    } else {
        let n = (vallen as usize).min(buf.len());
        Ok(zstr(&buf[..n]))
    }
}

fn bound_col_zval(vm: &mut Vm, i: usize, col: &ColValue) -> Zval {
    let vallen = col.vallen.get();
    if vallen == odbc_api::SQL_NULL_DATA {
        return Zval::Null;
    }
    if vallen == odbc_api::SQL_NO_TOTAL {
        docref_warn(
            vm,
            format!(
                "Cannot get data of column #{} (driver cannot determine length)",
                i + 1
            )
            .as_bytes(),
        );
        return Zval::Bool(false);
    }
    let Some(buf) = col.value.as_ref() else {
        return Zval::empty_str();
    };
    let mut n = vallen;
    if n > col.value_max_len {
        n = col.value_max_len;
    }
    if n < 0 {
        n = 0;
    }
    zstr(&buf[..n as usize])
}

fn fetch_col_value(
    vm: &mut Vm,
    sh: &ResultShared,
    i: usize,
    col: &ColValue,
    long_buf: &mut Vec<u8>,
) -> Result<Zval, ()> {
    let mut sql_c_type = odbc_api::SQL_C_CHAR;
    match col.coltype as SQLSMALLINT {
        odbc_api::SQL_BINARY | odbc_api::SQL_VARBINARY | odbc_api::SQL_LONGVARBINARY => {
            if sh.binmode.get() <= 0 {
                return Ok(Zval::empty_str());
            }
            if sh.binmode.get() == 1 {
                sql_c_type = odbc_api::SQL_C_BINARY;
            }
            if is_sql_long(col.coltype) && sh.longreadlen.get() <= 0 {
                return Ok(Zval::empty_str());
            }
            read_long_col(vm, sh, i, col, sql_c_type, long_buf)
        }
        odbc_api::SQL_LONGVARCHAR | odbc_api::SQL_WLONGVARCHAR => {
            if is_sql_long(col.coltype) && sh.longreadlen.get() <= 0 {
                return Ok(Zval::empty_str());
            }
            read_long_col(vm, sh, i, col, sql_c_type, long_buf)
        }
        _ => Ok(bound_col_zval(vm, i, col)),
    }
}

fn fetch_hash(vm: &mut Vm, args: &CallArgs, result_type: i32) -> Zval {
    let Ok(sh) = result_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let (row, row_is_null) = opt_row(args, 1);
    if sh.numcols.get() == 0 {
        no_tuples(vm);
        return Zval::Bool(false);
    }
    let rc = sql_fetch(&sh, row, row_is_null, true);
    if !succeeded(rc) {
        if rc == odbc_api::SQL_ERROR {
            let conn = sh.conn.borrow().as_ref().and_then(|w| w.upgrade());
            sql_error(vm, conn.as_deref(), sh.stmt.get(), Some("SQLExtendedFetch"));
        }
        return Zval::Bool(false);
    }
    if !row_is_null && row > 0 && sh.fetch_abs.get() != 0 {
        sh.fetched.set(row as i32);
    } else {
        sh.fetched.set(sh.fetched.get() + 1);
    }
    let mut arr = ZArray::new();
    let mut long_buf = Vec::new();
    let n = sh.numcols.get() as usize;
    for i in 0..n {
        let tmp = {
            let values = sh.values.borrow();
            let col = &values[i];
            match fetch_col_value(vm, &sh, i, col, &mut long_buf) {
                Ok(v) => v,
                Err(()) => return Zval::Bool(false),
            }
        };
        if result_type & ODBC_NUM != 0 {
            arr.set(Key::Int(i as i64), tmp);
        } else {
            let values = sh.values.borrow();
            let name = values[i].name.clone();
            drop(values);
            // Column names stay strings even when numeric (php-src add_assoc_*;
            // bug46050 expects ["1"] not [1] for `SELECT 1`).
            if name.is_empty() {
                if let Zval::Str(ref s) = tmp {
                    arr.set(Key::Str(s.clone()), tmp);
                } else {
                    arr.set(Key::Str(ZStr::from("")), tmp);
                }
            } else {
                arr.set(Key::Str(ZStr::from_slice(&name)), tmp);
            }
        }
    }
    Zval::arr(arr)
}

pub fn odbc_fetch_array(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    fetch_hash(vm, args, ODBC_OBJECT)
}

pub fn odbc_fetch_object(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let zv = fetch_hash(vm, args, ODBC_OBJECT);
    let Zval::Arr(a) = zv else {
        return zv;
    };
    let o = vm.new_stdclass();
    *o.dyn_props.borrow_mut() = Some(BoxArray::new(Clone::clone(&*a)));
    Zval::Obj(o)
}

pub fn odbc_fetch_into(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Ok(sh) = result_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let (row, row_is_null) = opt_row(args, 2);
    if sh.numcols.get() == 0 {
        no_tuples(vm);
        return Zval::Bool(false);
    }
    let out = ZArray::new();
    if let Some(slot) = args.get(1).as_deref()
        && let Zval::Ref(r) = slot
    {
        r.set(Zval::arr(ZArray::new()));
    }
    let rc = sql_fetch(&sh, row, row_is_null, true);
    if !succeeded(rc) {
        if rc == odbc_api::SQL_ERROR {
            let conn = sh.conn.borrow().as_ref().and_then(|w| w.upgrade());
            sql_error(vm, conn.as_deref(), sh.stmt.get(), Some("SQLExtendedFetch"));
        }
        return Zval::Bool(false);
    }
    if !row_is_null && row > 0 && sh.fetch_abs.get() != 0 {
        sh.fetched.set(row as i32);
    } else {
        sh.fetched.set(sh.fetched.get() + 1);
    }
    let mut arr = out;
    let mut long_buf = Vec::new();
    let n = sh.numcols.get() as usize;
    for i in 0..n {
        let tmp = {
            let values = sh.values.borrow();
            let col = &values[i];
            match fetch_col_value(vm, &sh, i, col, &mut long_buf) {
                Ok(v) => v,
                Err(()) => return Zval::Bool(false),
            }
        };
        arr.set(Key::Int(i as i64), tmp);
    }
    if let Some(slot) = args.get(1).as_deref()
        && let Zval::Ref(r) = slot
    {
        r.set(Zval::arr(arr));
    }
    Zval::Long(sh.numcols.get() as i64)
}

pub fn odbc_fetch_row(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Ok(sh) = result_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let (row, row_is_null) = opt_row(args, 1);
    if !row_is_null && row < 1 {
        docref_warn(vm, b"Argument #3 ($row) must be greater than or equal to 1");
        return Zval::Bool(false);
    }
    if sh.numcols.get() == 0 {
        no_tuples(vm);
        return Zval::Bool(false);
    }
    let rc = sql_fetch(&sh, row, row_is_null, false);
    if !succeeded(rc) {
        if rc == odbc_api::SQL_ERROR {
            let conn = sh.conn.borrow().as_ref().and_then(|w| w.upgrade());
            sql_error(vm, conn.as_deref(), sh.stmt.get(), Some("SQLExtendedFetch"));
        }
        return Zval::Bool(false);
    }
    if !row_is_null {
        sh.fetched.set(row as i32);
    } else {
        sh.fetched.set(sh.fetched.get() + 1);
    }
    Zval::Bool(true)
}

pub fn odbc_result(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Ok(sh) = result_arg(vm, args, 0) else {
        return Zval::Null;
    };
    if sh.numcols.get() == 0 {
        no_tuples(vm);
        return Zval::Bool(false);
    }
    let field = arg(args, 1);
    let field_ind = match field.deref() {
        Zval::Str(s) => {
            let name = s.as_bytes();
            if sh.values.borrow().is_empty() {
                docref_warn(vm, b"Result set contains no data");
                return Zval::Bool(false);
            }
            let mut found = -1i32;
            for (i, col) in sh.values.borrow().iter().enumerate() {
                if col.name.eq_ignore_ascii_case(name) {
                    found = i as i32;
                    break;
                }
            }
            if found < 0 {
                let mut m = b"Field ".to_vec();
                m.extend_from_slice(name);
                m.extend_from_slice(b" not found");
                docref_warn(vm, &m);
                return Zval::Bool(false);
            }
            found
        }
        v => {
            let idx = crate::vm::ops::to_long(&v) as i32 - 1;
            if idx < 0 || idx >= sh.numcols.get() as i32 {
                docref_warn(vm, b"Field index is larger than the number of fields");
                return Zval::Bool(false);
            }
            idx
        }
    };
    let fi = field_ind as usize;
    if sh.fetched.get() == 0 {
        let rc = sql_fetch(&sh, 0, true, true);
        if !succeeded(rc) {
            if rc == odbc_api::SQL_ERROR {
                let conn = sh.conn.borrow().as_ref().and_then(|w| w.upgrade());
                sql_error(vm, conn.as_deref(), sh.stmt.get(), Some("SQLExtendedFetch"));
            }
            return Zval::Bool(false);
        }
        sh.fetched.set(1);
    }
    let coltype = sh.values.borrow()[fi].coltype;
    let binmode = sh.binmode.get();
    let lrl = sh.longreadlen.get();
    let mut sql_c_type = odbc_api::SQL_C_CHAR;
    let mut stream = false;
    match coltype as SQLSMALLINT {
        odbc_api::SQL_BINARY | odbc_api::SQL_VARBINARY | odbc_api::SQL_LONGVARBINARY => {
            if binmode <= 1 {
                sql_c_type = odbc_api::SQL_C_BINARY;
            }
            if binmode <= 0 {
                stream = true;
            }
        }
        odbc_api::SQL_LONGVARCHAR | odbc_api::SQL_WLONGVARCHAR => {
            if is_sql_long(coltype) && lrl <= 0 {
                stream = true;
            }
        }
        _ => {
            return bound_col_zval(vm, fi, &sh.values.borrow()[fi]);
        }
    }
    if !stream {
        let fieldsize = if lrl <= 0 { 4096 } else { lrl };
        let mut buf = vec![0u8; fieldsize as usize];
        let vallen_ptr = {
            let values = sh.values.borrow();
            values[fi].vallen.as_ptr()
        };
        let rc = unsafe {
            odbc_api::SQLGetData(
                sh.stmt.get(),
                (fi + 1) as SQLUSMALLINT,
                sql_c_type,
                buf.as_mut_ptr() as SQLPOINTER,
                fieldsize as SQLLEN,
                vallen_ptr,
            )
        };
        let conn = sh.conn.borrow().as_ref().and_then(|w| w.upgrade());
        if rc == odbc_api::SQL_ERROR {
            sql_error(vm, conn.as_deref(), sh.stmt.get(), Some("SQLGetData"));
            return Zval::Bool(false);
        }
        if rc != odbc_api::SQL_SUCCESS && rc != odbc_api::SQL_SUCCESS_WITH_INFO {
            docref_warn(
                vm,
                format!("Cannot get data of column #{} (retcode {rc})", fi + 1).as_bytes(),
            );
            return Zval::Bool(false);
        }
        let vallen = sh.values.borrow()[fi].vallen.get();
        if vallen == odbc_api::SQL_NULL_DATA {
            return Zval::Null;
        }
        if vallen == odbc_api::SQL_NO_TOTAL {
            docref_warn(
                vm,
                format!(
                    "Cannot get data of column #{} (driver cannot determine length)",
                    fi + 1
                )
                .as_bytes(),
            );
            return Zval::Bool(false);
        }
        if rc != odbc_api::SQL_SUCCESS_WITH_INFO {
            let n = (vallen as usize).min(buf.len());
            return zstr(&buf[..n]);
        }
        return zstr(&buf[..fieldsize as usize]);
    }
    let fieldsize: SQLLEN = if sql_c_type == odbc_api::SQL_C_CHAR {
        4096
    } else {
        4095
    };
    let mut buf = vec![0u8; fieldsize as usize];
    loop {
        let vallen_ptr = {
            let values = sh.values.borrow();
            values[fi].vallen.as_ptr()
        };
        let rc = unsafe {
            odbc_api::SQLGetData(
                sh.stmt.get(),
                (fi + 1) as SQLUSMALLINT,
                sql_c_type,
                buf.as_mut_ptr() as SQLPOINTER,
                fieldsize,
                vallen_ptr,
            )
        };
        let conn = sh.conn.borrow().as_ref().and_then(|w| w.upgrade());
        if rc == odbc_api::SQL_ERROR {
            sql_error(vm, conn.as_deref(), sh.stmt.get(), Some("SQLGetData"));
            return Zval::Bool(false);
        }
        if rc != odbc_api::SQL_SUCCESS && rc != odbc_api::SQL_SUCCESS_WITH_INFO {
            docref_warn(
                vm,
                format!("Cannot get data of column #{} (retcode {rc})", fi + 1).as_bytes(),
            );
            return Zval::Bool(false);
        }
        let vallen = sh.values.borrow()[fi].vallen.get();
        if vallen == odbc_api::SQL_NULL_DATA {
            return Zval::Null;
        }
        if vallen == odbc_api::SQL_NO_TOTAL {
            docref_warn(
                vm,
                format!(
                    "Cannot get data of column #{} (driver cannot determine length)",
                    fi + 1
                )
                .as_bytes(),
            );
            return Zval::Bool(false);
        }
        let n = if rc == odbc_api::SQL_SUCCESS_WITH_INFO {
            4095
        } else {
            vallen as usize
        };
        vm.echo_bytes(&buf[..n.min(buf.len())]);
        if rc == odbc_api::SQL_SUCCESS {
            return Zval::Bool(true);
        }
    }
}

pub fn odbc_result_all(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Ok(sh) = result_arg(vm, args, 0) else {
        return Zval::Null;
    };
    if sh.numcols.get() == 0 {
        no_tuples(vm);
        return Zval::Bool(false);
    }
    let format = if has_arg(args, 1) {
        req_bytes(vm, args, 1)
    } else {
        Vec::new()
    };
    let mut rc = sql_fetch(&sh, 0, true, true);
    if !succeeded(rc) {
        vm.echo_bytes(b"<h2>No rows found</h2>\n");
        return Zval::Long(0);
    }
    if format.is_empty() {
        vm.echo_bytes(b"<table><tr>");
    } else {
        vm.echo_bytes(b"<table ");
        vm.echo_bytes(&format);
        vm.echo_bytes(b" ><tr>");
    }
    {
        let values = sh.values.borrow();
        for col in values.iter() {
            vm.echo_bytes(b"<th>");
            vm.echo_bytes(&col.name);
            vm.echo_bytes(b"</th>");
        }
    }
    vm.echo_bytes(b"</tr>\n");
    let mut long_buf = Vec::new();
    while succeeded(rc) {
        sh.fetched.set(sh.fetched.get() + 1);
        vm.echo_bytes(b"<tr>");
        let n = sh.numcols.get() as usize;
        for i in 0..n {
            let tmp = {
                let values = sh.values.borrow();
                let col = &values[i];
                match col.coltype as SQLSMALLINT {
                    odbc_api::SQL_BINARY
                    | odbc_api::SQL_VARBINARY
                    | odbc_api::SQL_LONGVARBINARY
                        if sh.binmode.get() <= 0 =>
                    {
                        None
                    }
                    odbc_api::SQL_LONGVARCHAR | odbc_api::SQL_WLONGVARCHAR
                        if is_sql_long(col.coltype) && sh.longreadlen.get() <= 0 =>
                    {
                        None
                    }
                    _ => match fetch_col_value(vm, &sh, i, col, &mut long_buf) {
                        Ok(v) => Some(v),
                        Err(()) => {
                            vm.echo_bytes(b"</td></tr></table>");
                            return Zval::Bool(false);
                        }
                    },
                }
            };
            match tmp {
                None => vm.echo_bytes(b"<td>Not printable</td>"),
                Some(Zval::Null) => vm.echo_bytes(b"<td>NULL</td>"),
                Some(Zval::Bool(false)) => vm.echo_bytes(b"<td>FALSE</td>"),
                Some(Zval::Str(s)) => {
                    vm.echo_bytes(b"<td>");
                    vm.echo_bytes(s.as_bytes());
                    vm.echo_bytes(b"</td>");
                }
                Some(_) => vm.echo_bytes(b"<td></td>"),
            }
        }
        vm.echo_bytes(b"</tr>\n");
        rc = sql_fetch(&sh, 0, true, true);
    }
    vm.echo_bytes(b"</table>\n");
    Zval::Long(sh.fetched.get() as i64)
}

pub fn odbc_free_result(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Ok(sh) = result_arg(vm, args, 0) else {
        return Zval::Null;
    };
    result_free(&sh);
    Zval::Bool(true)
}

pub fn odbc_binmode(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Ok(sh) = result_arg(vm, args, 0) else {
        return Zval::Null;
    };
    sh.binmode
        .set(crate::vm::ops::to_long(&arg(args, 1)) as i32);
    Zval::Bool(true)
}

pub fn odbc_longreadlen(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Ok(sh) = result_arg(vm, args, 0) else {
        return Zval::Null;
    };
    sh.longreadlen.set(crate::vm::ops::to_long(&arg(args, 1)));
    Zval::Bool(true)
}

// ---- metadata on results -------------------------------------------------------

pub fn odbc_num_rows(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Ok(sh) = result_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let mut rows: SQLLEN = 0;
    unsafe {
        odbc_api::SQLRowCount(sh.stmt.get(), &mut rows);
    }
    Zval::Long(rows as i64)
}

pub fn odbc_next_result(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Ok(sh) = result_arg(vm, args, 0) else {
        return Zval::Null;
    };
    sh.values.borrow_mut().clear();
    sh.numcols.set(0);
    sh.fetched.set(0);
    let rc = unsafe { odbc_api::SQLMoreResults(sh.stmt.get()) };
    if succeeded(rc) {
        unsafe {
            odbc_api::SQLFreeStmt(sh.stmt.get(), odbc_api::SQL_UNBIND);
        }
        let mut np: SQLSMALLINT = 0;
        let mut nc: SQLSMALLINT = 0;
        unsafe {
            odbc_api::SQLNumParams(sh.stmt.get(), &mut np);
            odbc_api::SQLNumResultCols(sh.stmt.get(), &mut nc);
        }
        sh.numparams.set(np);
        sh.numcols.set(nc);
        if nc > 0 {
            bindcols(vm, &sh);
        }
        Zval::Bool(true)
    } else if rc == odbc_api::SQL_NO_DATA_FOUND {
        Zval::Bool(false)
    } else {
        let conn = sh.conn.borrow().as_ref().and_then(|w| w.upgrade());
        sql_error(vm, conn.as_deref(), sh.stmt.get(), Some("SQLMoreResults"));
        Zval::Bool(false)
    }
}

pub fn odbc_num_fields(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Ok(sh) = result_arg(vm, args, 0) else {
        return Zval::Null;
    };
    Zval::Long(sh.numcols.get() as i64)
}

fn field_index(vm: &mut Vm, sh: &ResultShared, args: &CallArgs) -> Result<SQLUSMALLINT, Zval> {
    let pv_num = crate::vm::ops::to_long(&arg(args, 1));
    if pv_num < 1 {
        vm.arg_value_error(2, "must be greater than 0");
        return Err(Zval::Null);
    }
    if sh.numcols.get() == 0 {
        no_tuples(vm);
        return Err(Zval::Bool(false));
    }
    if pv_num > sh.numcols.get() as i64 {
        docref_warn(vm, b"Field index larger than number of fields");
        return Err(Zval::Bool(false));
    }
    Ok(pv_num as SQLUSMALLINT)
}

pub fn odbc_field_name(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Ok(sh) = result_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let idx = match field_index(vm, &sh, args) {
        Ok(i) => i,
        Err(z) => return z,
    };
    let values = sh.values.borrow();
    zstr(&values[(idx as usize) - 1].name)
}

pub fn odbc_field_type(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Ok(sh) = result_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let idx = match field_index(vm, &sh, args) {
        Ok(i) => i,
        Err(z) => return z,
    };
    let mut tmp = [0u8; 32];
    let mut tmplen: SQLSMALLINT = 0;
    let rc = unsafe {
        odbc_api::SQLColAttribute(
            sh.stmt.get(),
            idx,
            SQL_COLUMN_TYPE_NAME,
            tmp.as_mut_ptr() as SQLPOINTER,
            (tmp.len() as SQLSMALLINT) - 1,
            &mut tmplen,
            ptr::null_mut(),
        )
    };
    if !succeeded(rc) {
        docref_warn(
            vm,
            format!("SQLColAttribute failed for field #{idx}").as_bytes(),
        );
        return Zval::Bool(false);
    }
    zstr(cstr_bytes(&tmp))
}

fn column_lengths(vm: &mut Vm, args: &CallArgs, scale: bool) -> Zval {
    let Ok(sh) = result_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let idx = match field_index(vm, &sh, args) {
        Ok(i) => i,
        Err(z) => return z,
    };
    let mut len: SQLLEN = 0;
    let field = if scale {
        SQL_COLUMN_SCALE
    } else {
        SQL_COLUMN_PRECISION
    };
    let rc = unsafe {
        odbc_api::SQLColAttribute(
            sh.stmt.get(),
            idx,
            field,
            ptr::null_mut(),
            0,
            ptr::null_mut(),
            &mut len,
        )
    };
    if !succeeded(rc) {
        docref_warn(
            vm,
            format!("SQLColAttribute failed for field #{idx}").as_bytes(),
        );
        len = 0;
    }
    let _ = SQL_COLUMN_LENGTH;
    Zval::Long(len as i64)
}

pub fn odbc_field_len(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    column_lengths(vm, args, false)
}

pub fn odbc_field_precision(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    odbc_field_len(vm, args)
}

pub fn odbc_field_scale(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    column_lengths(vm, args, true)
}

pub fn odbc_field_num(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Ok(sh) = result_arg(vm, args, 0) else {
        return Zval::Null;
    };
    if sh.numcols.get() == 0 {
        no_tuples(vm);
        return Zval::Bool(false);
    }
    let fname = req_bytes(vm, args, 1);
    let mut field_ind: i64 = -1;
    for (i, col) in sh.values.borrow().iter().enumerate() {
        if col.name.eq_ignore_ascii_case(&fname) {
            field_ind = (i + 1) as i64;
        }
    }
    if field_ind == -1 {
        Zval::Bool(false)
    } else {
        Zval::Long(field_ind)
    }
}

// ---- connection options / errors -----------------------------------------------

pub fn odbc_autocommit(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Ok(conn) = conn_arg(vm, args, 0) else {
        return Zval::Null;
    };
    if has_arg(args, 1) && !matches!(arg(args, 1), Zval::Null) {
        let on = crate::vm::ops::to_long(&arg(args, 1)) != 0;
        let val = if on {
            odbc_api::SQL_AUTOCOMMIT_ON
        } else {
            odbc_api::SQL_AUTOCOMMIT_OFF
        };
        let rc = unsafe {
            odbc_api::SQLSetConnectAttr(
                conn.hdbc.get(),
                odbc_api::SQL_ATTR_AUTOCOMMIT,
                val as usize as SQLPOINTER,
                0,
            )
        };
        if !succeeded(rc) {
            sql_error(
                vm,
                Some(&conn),
                odbc_api::SQL_NULL_HSTMT,
                Some("Set autocommit"),
            );
            return Zval::Bool(false);
        }
        Zval::Bool(true)
    } else {
        let mut status: SQLINTEGER = 0;
        let rc = unsafe {
            odbc_api::SQLGetConnectAttr(
                conn.hdbc.get(),
                odbc_api::SQL_ATTR_AUTOCOMMIT,
                (&mut status as *mut SQLINTEGER).cast(),
                odbc_api::SQL_IS_INTEGER,
                ptr::null_mut(),
            )
        };
        if !succeeded(rc) {
            sql_error(
                vm,
                Some(&conn),
                odbc_api::SQL_NULL_HSTMT,
                Some("Get commit status"),
            );
            return Zval::Bool(false);
        }
        Zval::Long(status as i64)
    }
}

fn transact(vm: &mut Vm, args: &CallArgs, commit: bool) -> Zval {
    let Ok(conn) = conn_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let kind = if commit {
        odbc_api::SQL_COMMIT
    } else {
        odbc_api::SQL_ROLLBACK
    };
    let rc =
        unsafe { odbc_api::SQLTransact(conn.henv.get(), conn.hdbc.get(), kind as SQLUSMALLINT) };
    if !succeeded(rc) {
        sql_error(
            vm,
            Some(&conn),
            odbc_api::SQL_NULL_HSTMT,
            Some("SQLTransact"),
        );
        return Zval::Bool(false);
    }
    Zval::Bool(true)
}

pub fn odbc_commit(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    transact(vm, args, true)
}

pub fn odbc_rollback(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    transact(vm, args, false)
}

fn last_error(vm: &mut Vm, args: &CallArgs, msg: bool) -> Zval {
    if has_arg(args, 0) && !matches!(arg(args, 0), Zval::Null) {
        let Ok(conn) = conn_arg(vm, args, 0) else {
            return Zval::Null;
        };
        if msg {
            zstr(cstr_bytes(&conn.lasterrormsg.borrow()))
        } else {
            zstr(cstr_bytes(&conn.laststate.borrow()[..]))
        }
    } else if msg {
        zstr(cstr_bytes(&vm.ext.odbc_mut().lasterrormsg))
    } else {
        zstr(cstr_bytes(&vm.ext.odbc_mut().laststate))
    }
}

pub fn odbc_error(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    last_error(vm, args, false)
}

pub fn odbc_errormsg(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    last_error(vm, args, true)
}

pub fn odbc_setoption(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = opt_obj(args, 0) else {
        return Zval::Null;
    };
    let which = crate::vm::ops::to_long(&arg(args, 1));
    let opt = crate::vm::ops::to_long(&arg(args, 2));
    let val = crate::vm::ops::to_long(&arg(args, 3));
    match which {
        1 => {
            if !is_odbc_connection(&o) {
                vm.arg_type_error(
                    1,
                    "must be of type Odbc\\Connection for SQLSetConnectOption()",
                );
                return Zval::Null;
            }
            let Some((sh, _, persistent)) = link_meta(&o) else {
                vm.plain_error(CLOSED_LINK);
                return Zval::Null;
            };
            if !sh.live() {
                vm.plain_error(CLOSED_LINK);
                return Zval::Null;
            }
            if persistent {
                docref_warn(vm, b"Unable to set option for persistent connection");
                return Zval::Bool(false);
            }
            let rc = unsafe {
                odbc_api::SQLSetConnectAttr(
                    sh.hdbc.get(),
                    opt as SQLINTEGER,
                    val as usize as SQLPOINTER,
                    0,
                )
            };
            if !succeeded(rc) {
                sql_error(
                    vm,
                    Some(&sh),
                    odbc_api::SQL_NULL_HSTMT,
                    Some("SetConnectOption"),
                );
                return Zval::Bool(false);
            }
        }
        2 => {
            if !is_odbc_result(&o) {
                vm.arg_type_error(1, "must be of type Odbc\\Result for SQLSetStmtOption()");
                return Zval::Null;
            }
            let Ok(sh) = checked_result(vm, &o) else {
                return Zval::Null;
            };
            let rc = unsafe {
                odbc_api::SQLSetStmtAttr(
                    sh.stmt.get(),
                    opt as SQLINTEGER,
                    val as usize as SQLPOINTER,
                    0,
                )
            };
            if !succeeded(rc) {
                let conn = sh.conn.borrow().as_ref().and_then(|w| w.upgrade());
                sql_error(vm, conn.as_deref(), sh.stmt.get(), Some("SetStmtOption"));
                return Zval::Bool(false);
            }
        }
        _ => {
            vm.arg_value_error(
                2,
                "must be 1 for SQLSetConnectOption(), or 2 for SQLSetStmtOption()",
            );
            return Zval::Null;
        }
    }
    Zval::Bool(true)
}

// ---- catalog -------------------------------------------------------------------

pub fn odbc_tables(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Ok(conn) = conn_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let cat = opt_bytes(vm, args, 1);
    let mut schema = opt_bytes(vm, args, 2);
    let table = opt_bytes(vm, args, 3);
    let types = opt_bytes(vm, args, 4);
    if schema.as_ref().is_some_and(|s| s.is_empty())
        && table.as_ref().is_some_and(|t| !t.is_empty())
    {
        schema = None;
    }
    let cat = CArg::from_opt(cat.as_deref());
    let schema = CArg::from_opt(schema.as_deref());
    let table = CArg::from_opt(table.as_deref());
    let types = CArg::from_opt(types.as_deref());
    catalog_result(vm, &conn, "SQLTables", |stmt| unsafe {
        odbc_api::SQLTables(
            stmt,
            cat.ptr(),
            cat.nts(),
            schema.ptr(),
            schema.nts(),
            table.ptr(),
            table.nts(),
            types.ptr(),
            types.nts(),
        )
    })
}

pub fn odbc_columns(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Ok(conn) = conn_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let cat = opt_bytes(vm, args, 1);
    let mut schema = opt_bytes(vm, args, 2);
    let table = opt_bytes(vm, args, 3);
    let column = opt_bytes(vm, args, 4);
    if table.as_ref().is_some_and(|t| !t.is_empty())
        && schema.as_ref().is_some_and(|s| s.is_empty())
    {
        schema = None;
    }
    let cat = CArg::from_opt(cat.as_deref());
    let schema = CArg::from_opt(schema.as_deref());
    let table = CArg::from_opt(table.as_deref());
    let column = CArg::from_opt(column.as_deref());
    catalog_result(vm, &conn, "SQLColumns", |stmt| unsafe {
        odbc_api::SQLColumns(
            stmt,
            cat.ptr(),
            cat.len(),
            schema.ptr(),
            schema.len(),
            table.ptr(),
            table.len(),
            column.ptr(),
            column.len(),
        )
    })
}

pub fn odbc_gettypeinfo(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Ok(conn) = conn_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let data_type = if has_arg(args, 1) {
        crate::vm::ops::to_long(&arg(args, 1)) as SQLSMALLINT
    } else {
        SQL_ALL_TYPES
    };
    catalog_result(vm, &conn, "SQLGetTypeInfo", |stmt| unsafe {
        odbc_api::SQLGetTypeInfo(stmt, data_type)
    })
}

pub fn odbc_primarykeys(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Ok(conn) = conn_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let cat = CArg::from_opt(opt_bytes(vm, args, 1).as_deref());
    let schema = CArg::from_opt(Some(&req_bytes(vm, args, 2)));
    let table = CArg::from_opt(Some(&req_bytes(vm, args, 3)));
    catalog_result(vm, &conn, "SQLPrimaryKeys", |stmt| unsafe {
        odbc_api::SQLPrimaryKeys(
            stmt,
            cat.ptr(),
            cat.nts(),
            schema.ptr(),
            schema.nts(),
            table.ptr(),
            table.nts(),
        )
    })
}

pub fn odbc_procedurecolumns(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Ok(conn) = conn_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let cat = CArg::from_opt(opt_bytes(vm, args, 1).as_deref());
    let schema = CArg::from_opt(opt_bytes(vm, args, 2).as_deref());
    let proc = CArg::from_opt(opt_bytes(vm, args, 3).as_deref());
    let column = CArg::from_opt(opt_bytes(vm, args, 4).as_deref());
    catalog_result(vm, &conn, "SQLProcedureColumns", |stmt| unsafe {
        odbc_api::SQLProcedureColumns(
            stmt,
            cat.ptr(),
            cat.nts(),
            schema.ptr(),
            schema.nts(),
            proc.ptr(),
            proc.nts(),
            column.ptr(),
            column.nts(),
        )
    })
}

pub fn odbc_procedures(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Ok(conn) = conn_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let cat = CArg::from_opt(opt_bytes(vm, args, 1).as_deref());
    let schema = CArg::from_opt(opt_bytes(vm, args, 2).as_deref());
    let proc = CArg::from_opt(opt_bytes(vm, args, 3).as_deref());
    catalog_result(vm, &conn, "SQLProcedures", |stmt| unsafe {
        odbc_api::SQLProcedures(
            stmt,
            cat.ptr(),
            cat.nts(),
            schema.ptr(),
            schema.nts(),
            proc.ptr(),
            proc.nts(),
        )
    })
}

pub fn odbc_foreignkeys(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Ok(conn) = conn_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let pcat = CArg::from_opt(opt_bytes(vm, args, 1).as_deref());
    let pschema = CArg::from_opt(Some(&req_bytes(vm, args, 2)));
    let ptable = CArg::from_opt(Some(&req_bytes(vm, args, 3)));
    let fcat = CArg::from_opt(Some(&req_bytes(vm, args, 4)));
    let fschema = CArg::from_opt(Some(&req_bytes(vm, args, 5)));
    let ftable = CArg::from_opt(Some(&req_bytes(vm, args, 6)));
    catalog_result(vm, &conn, "SQLForeignKeys", |stmt| unsafe {
        odbc_api::SQLForeignKeys(
            stmt,
            pcat.ptr(),
            pcat.nts(),
            pschema.ptr(),
            pschema.nts(),
            ptable.ptr(),
            ptable.nts(),
            fcat.ptr(),
            fcat.nts(),
            fschema.ptr(),
            fschema.nts(),
            ftable.ptr(),
            ftable.nts(),
        )
    })
}

pub fn odbc_specialcolumns(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Ok(conn) = conn_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let type_ = crate::vm::ops::to_long(&arg(args, 1)) as SQLUSMALLINT;
    let cat = CArg::from_opt(opt_bytes(vm, args, 2).as_deref());
    let schema = CArg::from_opt(Some(&req_bytes(vm, args, 3)));
    let table = CArg::from_opt(Some(&req_bytes(vm, args, 4)));
    let scope = crate::vm::ops::to_long(&arg(args, 5)) as SQLUSMALLINT;
    let nullable = crate::vm::ops::to_long(&arg(args, 6)) as SQLUSMALLINT;
    catalog_result(vm, &conn, "SQLSpecialColumns", |stmt| unsafe {
        odbc_api::SQLSpecialColumns(
            stmt,
            type_,
            cat.ptr(),
            cat.nts(),
            schema.ptr(),
            schema.nts(),
            table.ptr(),
            table.nts(),
            scope,
            nullable,
        )
    })
}

pub fn odbc_statistics(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Ok(conn) = conn_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let cat = CArg::from_opt(opt_bytes(vm, args, 1).as_deref());
    let schema = CArg::from_opt(Some(&req_bytes(vm, args, 2)));
    let table = CArg::from_opt(Some(&req_bytes(vm, args, 3)));
    let unique = crate::vm::ops::to_long(&arg(args, 4)) as SQLUSMALLINT;
    let accuracy = crate::vm::ops::to_long(&arg(args, 5)) as SQLUSMALLINT;
    catalog_result(vm, &conn, "SQLStatistics", |stmt| unsafe {
        odbc_api::SQLStatistics(
            stmt,
            cat.ptr(),
            cat.nts(),
            schema.ptr(),
            schema.nts(),
            table.ptr(),
            table.nts(),
            unique,
            accuracy,
        )
    })
}

pub fn odbc_tableprivileges(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Ok(conn) = conn_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let cat = CArg::from_opt(opt_bytes(vm, args, 1).as_deref());
    let schema = CArg::from_opt(Some(&req_bytes(vm, args, 2)));
    let table = CArg::from_opt(Some(&req_bytes(vm, args, 3)));
    catalog_result(vm, &conn, "SQLTablePrivileges", |stmt| unsafe {
        odbc_api::SQLTablePrivileges(
            stmt,
            cat.ptr(),
            cat.nts(),
            schema.ptr(),
            schema.nts(),
            table.ptr(),
            table.nts(),
        )
    })
}

pub fn odbc_columnprivileges(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Ok(conn) = conn_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let cat = CArg::from_opt(opt_bytes(vm, args, 1).as_deref());
    let schema = CArg::from_opt(Some(&req_bytes(vm, args, 2)));
    let table = CArg::from_opt(Some(&req_bytes(vm, args, 3)));
    let column = CArg::from_opt(Some(&req_bytes(vm, args, 4)));
    catalog_result(vm, &conn, "SQLColumnPrivileges", |stmt| unsafe {
        odbc_api::SQLColumnPrivileges(
            stmt,
            cat.ptr(),
            cat.nts(),
            schema.ptr(),
            schema.nts(),
            table.ptr(),
            table.nts(),
            column.ptr(),
            column.nts(),
        )
    })
}

// ---- connection-string utils ---------------------------------------------------

pub fn odbc_connection_string_is_quoted(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let s = req_bytes(vm, args, 0);
    Zval::Bool(odbc_api::connstr_is_quoted(&s))
}

pub fn odbc_connection_string_should_quote(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let s = req_bytes(vm, args, 0);
    Zval::Bool(odbc_api::connstr_should_quote(&s))
}

pub fn odbc_connection_string_quote(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let s = req_bytes(vm, args, 0);
    zstr(&odbc_api::connstr_quote(&s))
}

// ---- class tables --------------------------------------------------------------

pub static ODBC_CONNECTION: BuiltinClass = BuiltinClass {
    name: "odbc\\connection",
    methods: &[],
    create: Some(create_link),
    no_new: false,
    no_clone: true,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: Some(
        "Cannot directly construct Odbc\\Connection, use odbc_connect() or odbc_pconnect() instead",
    ),
};

pub static ODBC_RESULT: BuiltinClass = BuiltinClass {
    name: "odbc\\result",
    methods: &[],
    create: Some(create_result),
    no_new: false,
    no_clone: true,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: Some(
        "Cannot directly construct Odbc\\Result, use an appropriate odbc_* function instead",
    ),
};

pub static FUNCS: &[crate::builtins::signatures::Function] = &[
    php_function!("odbc", odbc_close_all() -> void),
    php_function!("odbc", odbc_binmode(
        php_param!(statement: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Odbc\x5cResult"))] }]),
        php_param!(mode: int)
    ) -> true),
    php_function!("odbc", odbc_longreadlen(
        php_param!(statement: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Odbc\x5cResult"))] }]),
        php_param!(length: int)
    ) -> true),
    php_function!("odbc", odbc_prepare(
        php_param!(odbc: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Odbc\x5cConnection"))] }]),
        php_param!(query: string)
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Odbc\x5cResult"))] }]),
    php_function!("odbc", odbc_execute(
        php_param!(statement: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Odbc\x5cResult"))] }]),
        php_param!(params: array = ("[]", crate::constexpr::CExpr::Lit(crate::builtins::signatures::empty_array_default())))
    ) -> bool),
    php_function!("odbc", odbc_cursor(
        php_param!(statement: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Odbc\x5cResult"))] }])
    ) -> (false|string)),
    php_function!("odbc", odbc_data_source(
        php_param!(odbc: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Odbc\x5cConnection"))] }]),
        php_param!(fetch_type: int)
    ) -> (null|false|array)),
    php_function!("odbc", odbc_exec(
        php_param!(odbc: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Odbc\x5cConnection"))] }]),
        php_param!(query: string)
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Odbc\x5cResult"))] }]),
    php_function!("odbc", odbc_do(
        php_param!(odbc: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Odbc\x5cConnection"))] }]),
        php_param!(query: string)
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Odbc\x5cResult"))] }]),
    php_function!("odbc", odbc_fetch_object(
        php_param!(statement: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Odbc\x5cResult"))] }]),
        php_param!(row: (null|int) = php_default!(null))
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"stdClass"))] }]),
    php_function!("odbc", odbc_fetch_array(
        php_param!(statement: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Odbc\x5cResult"))] }]),
        php_param!(row: (null|int) = php_default!(null))
    ) -> (false|array)),
    php_function!("odbc", odbc_fetch_into(
        php_param!(statement: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Odbc\x5cResult"))] }]),
        php_param!(&array: none),
        php_param!(row: (null|int) = php_default!(null))
    ) -> (false|int)),
    php_function!("odbc", odbc_fetch_row(
        php_param!(statement: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Odbc\x5cResult"))] }]),
        php_param!(row: (null|int) = php_default!(null))
    ) -> bool),
    php_function!("odbc", odbc_result(
        php_param!(statement: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Odbc\x5cResult"))] }]),
        php_param!(field: (int|string))
    ) -> (bool|null|string)),
    php_function!("odbc", odbc_result_all(
        php_param!(statement: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Odbc\x5cResult"))] }]),
        php_param!(format: string = ("''", crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"")))))
    ) -> (false|int); flags: 2048, attrs: vec![crate::func::AttrDecl { name: crate::zval::ZStr::from_slice(b"Deprecated"), args: vec![(Some(crate::zval::ZStr::from_slice(b"since")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"8.1"))))], line: 1, strict_types: false, validation_error: None }], line_start: 2, line_end: 2),
    php_function!("odbc", odbc_free_result(
        php_param!(statement: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Odbc\x5cResult"))] }])
    ) -> true),
    crate::builtins::signatures::Function {
        name: "odbc_connect",
        module: "odbc",
        handler: odbc_connect,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"dsn"),
                    ty: Some(crate::types::TypeDecl::simple(32)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"user"),
                    ty: Some(crate::types::TypeDecl::simple(33)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Null)),
                    default_text: Some("null".to_owned()),
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"password"),
                    ty: Some(crate::types::TypeDecl::simple(33)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Null)),
                    default_text: Some("null".to_owned()),
                    attrs: vec![crate::func::AttrDecl {
                        name: crate::zval::ZStr::from_slice(b"SensitiveParameter"),
                        args: vec![],
                        line: 1,
                        strict_types: false,
                        validation_error: None,
                    }],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"cursor_option"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Const {
                        name: crate::zval::ZStr::from_slice(b"SQL_CUR_USE_DRIVER"),
                        fallback: None,
                        line: 1,
                    }),
                    default_text: Some("SQL_CUR_USE_DRIVER".to_owned()),
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl {
                mask: 2,
                classes: vec![crate::types::TypeClass::Name(
                    crate::zval::ZStr::from_slice(b"Odbc\x5cConnection"),
                )],
            }),
            flags: 4096,
            required: Some(1),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "odbc_pconnect",
        module: "odbc",
        handler: odbc_pconnect,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"dsn"),
                    ty: Some(crate::types::TypeDecl::simple(32)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"user"),
                    ty: Some(crate::types::TypeDecl::simple(33)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Null)),
                    default_text: Some("null".to_owned()),
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"password"),
                    ty: Some(crate::types::TypeDecl::simple(33)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Null)),
                    default_text: Some("null".to_owned()),
                    attrs: vec![crate::func::AttrDecl {
                        name: crate::zval::ZStr::from_slice(b"SensitiveParameter"),
                        args: vec![],
                        line: 1,
                        strict_types: false,
                        validation_error: None,
                    }],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"cursor_option"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Const {
                        name: crate::zval::ZStr::from_slice(b"SQL_CUR_USE_DRIVER"),
                        fallback: None,
                        line: 1,
                    }),
                    default_text: Some("SQL_CUR_USE_DRIVER".to_owned()),
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl {
                mask: 2,
                classes: vec![crate::types::TypeClass::Name(
                    crate::zval::ZStr::from_slice(b"Odbc\x5cConnection"),
                )],
            }),
            flags: 4096,
            required: Some(1),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    php_function!("odbc", odbc_close(
        php_param!(odbc: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Odbc\x5cConnection"))] }])
    ) -> void),
    php_function!("odbc", odbc_num_rows(
        php_param!(statement: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Odbc\x5cResult"))] }])
    ) -> int),
    php_function!("odbc", odbc_next_result(
        php_param!(statement: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Odbc\x5cResult"))] }])
    ) -> bool),
    php_function!("odbc", odbc_num_fields(
        php_param!(statement: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Odbc\x5cResult"))] }])
    ) -> int),
    php_function!("odbc", odbc_field_name(
        php_param!(statement: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Odbc\x5cResult"))] }]),
        php_param!(field: int)
    ) -> (false|string)),
    php_function!("odbc", odbc_field_type(
        php_param!(statement: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Odbc\x5cResult"))] }]),
        php_param!(field: int)
    ) -> (false|string)),
    php_function!("odbc", odbc_field_len(
        php_param!(statement: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Odbc\x5cResult"))] }]),
        php_param!(field: int)
    ) -> (false|int)),
    php_function!("odbc", odbc_field_precision(
        php_param!(statement: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Odbc\x5cResult"))] }]),
        php_param!(field: int)
    ) -> (false|int)),
    php_function!("odbc", odbc_field_scale(
        php_param!(statement: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Odbc\x5cResult"))] }]),
        php_param!(field: int)
    ) -> (false|int)),
    php_function!("odbc", odbc_field_num(
        php_param!(statement: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Odbc\x5cResult"))] }]),
        php_param!(field: string)
    ) -> (false|int)),
    php_function!("odbc", odbc_autocommit(
        php_param!(odbc: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Odbc\x5cConnection"))] }]),
        php_param!(enable: (bool|null) = php_default!(null))
    ) -> (bool|int)),
    php_function!("odbc", odbc_commit(
        php_param!(odbc: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Odbc\x5cConnection"))] }])
    ) -> bool),
    php_function!("odbc", odbc_rollback(
        php_param!(odbc: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Odbc\x5cConnection"))] }])
    ) -> bool),
    php_function!("odbc", odbc_error(
        php_param!(odbc: [crate::types::TypeDecl { mask: 1, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Odbc\x5cConnection"))] }] = php_default!(null))
    ) -> string),
    php_function!("odbc", odbc_errormsg(
        php_param!(odbc: [crate::types::TypeDecl { mask: 1, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Odbc\x5cConnection"))] }] = php_default!(null))
    ) -> string),
    php_function!("odbc", odbc_setoption(
        php_param!(odbc: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Odbc\x5cConnection")), crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Odbc\x5cResult"))] }]),
        php_param!(which: int),
        php_param!(option: int),
        php_param!(value: int)
    ) -> bool),
    php_function!("odbc", odbc_tables(
        php_param!(odbc: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Odbc\x5cConnection"))] }]),
        php_param!(catalog: (null|string) = php_default!(null)),
        php_param!(schema: (null|string) = php_default!(null)),
        php_param!(table: (null|string) = php_default!(null)),
        php_param!(types: (null|string) = php_default!(null))
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Odbc\x5cResult"))] }]),
    php_function!("odbc", odbc_columns(
        php_param!(odbc: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Odbc\x5cConnection"))] }]),
        php_param!(catalog: (null|string) = php_default!(null)),
        php_param!(schema: (null|string) = php_default!(null)),
        php_param!(table: (null|string) = php_default!(null)),
        php_param!(column: (null|string) = php_default!(null))
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Odbc\x5cResult"))] }]),
    php_function!("odbc", odbc_gettypeinfo(
        php_param!(odbc: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Odbc\x5cConnection"))] }]),
        php_param!(data_type: int = php_default!(0))
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Odbc\x5cResult"))] }]),
    php_function!("odbc", odbc_primarykeys(
        php_param!(odbc: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Odbc\x5cConnection"))] }]),
        php_param!(catalog: (null|string)),
        php_param!(schema: string),
        php_param!(table: string)
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Odbc\x5cResult"))] }]),
    php_function!("odbc", odbc_procedurecolumns(
        php_param!(odbc: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Odbc\x5cConnection"))] }]),
        php_param!(catalog: (null|string) = php_default!(null)),
        php_param!(schema: (null|string) = php_default!(null)),
        php_param!(procedure: (null|string) = php_default!(null)),
        php_param!(column: (null|string) = php_default!(null))
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Odbc\x5cResult"))] }]),
    php_function!("odbc", odbc_procedures(
        php_param!(odbc: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Odbc\x5cConnection"))] }]),
        php_param!(catalog: (null|string) = php_default!(null)),
        php_param!(schema: (null|string) = php_default!(null)),
        php_param!(procedure: (null|string) = php_default!(null))
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Odbc\x5cResult"))] }]),
    php_function!("odbc", odbc_foreignkeys(
        php_param!(odbc: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Odbc\x5cConnection"))] }]),
        php_param!(pk_catalog: (null|string)),
        php_param!(pk_schema: string),
        php_param!(pk_table: string),
        php_param!(fk_catalog: string),
        php_param!(fk_schema: string),
        php_param!(fk_table: string)
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Odbc\x5cResult"))] }]),
    php_function!("odbc", odbc_specialcolumns(
        php_param!(odbc: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Odbc\x5cConnection"))] }]),
        php_param!("type": int),
        php_param!(catalog: (null|string)),
        php_param!(schema: string),
        php_param!(table: string),
        php_param!(scope: int),
        php_param!(nullable: int)
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Odbc\x5cResult"))] }]),
    php_function!("odbc", odbc_statistics(
        php_param!(odbc: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Odbc\x5cConnection"))] }]),
        php_param!(catalog: (null|string)),
        php_param!(schema: string),
        php_param!(table: string),
        php_param!(unique: int),
        php_param!(accuracy: int)
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Odbc\x5cResult"))] }]),
    php_function!("odbc", odbc_tableprivileges(
        php_param!(odbc: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Odbc\x5cConnection"))] }]),
        php_param!(catalog: (null|string)),
        php_param!(schema: string),
        php_param!(table: string)
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Odbc\x5cResult"))] }]),
    php_function!("odbc", odbc_columnprivileges(
        php_param!(odbc: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Odbc\x5cConnection"))] }]),
        php_param!(catalog: (null|string)),
        php_param!(schema: string),
        php_param!(table: string),
        php_param!(column: string)
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Odbc\x5cResult"))] }]),
    php_function!("odbc", odbc_connection_string_is_quoted(php_param!(str: string)) -> bool),
    php_function!("odbc", odbc_connection_string_should_quote(php_param!(str: string)) -> bool),
    php_function!("odbc", odbc_connection_string_quote(php_param!(str: string)) -> string),
];

crate::native_leaf!(
    LinkObj,
    LinkObj {
        shared: _,
        hash: _,
        persistent: _
    }
);
crate::native_leaf!(ResultObj, ResultObj { shared: _ });
