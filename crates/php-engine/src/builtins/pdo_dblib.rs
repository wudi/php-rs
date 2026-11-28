//! ext/pdo_dblib (`dblib_driver.c`, `dblib_stmt.c`, `pdo_dblib.c`): the PDO
//! driver boundary implemented over FreeTDS's DB-lib (`libsybdb`), the same
//! dylib the reference PHP links. The call sequence mirrors the C driver
//! statement for statement, because FreeTDS's own bookkeeping (dbcount,
//! dbresults, dbnextrow) is what produces the values the tests assert on.

#![allow(non_snake_case, non_camel_case_types)]

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_int};
use std::rc::{Rc, Weak};
use std::sync::Once;

use super::pdo::{self, Db, PdoDriver, PdoStmt, Stmt};
use crate::array::{Key, ZArray};
use crate::vm::Vm;
use crate::vm::ops::{is_numeric_str, to_long, truthy};
use crate::zval::{ZStr, Zval};

// ---- FreeTDS DB-lib bindings --------------------------------------------------

#[repr(C)]
struct DBPROCESS {
    _p: [u8; 0],
}

#[repr(C)]
struct LOGINREC {
    _p: [u8; 0],
}

/// `DBDATEREC`: twelve `DBINT` fields; the Sybase and Microsoft layouts are
/// physically identical (the header says so), so the Microsoft field order is
/// used to read it.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct DBDATEREC {
    year: c_int,
    quarter: c_int,
    month: c_int,
    day: c_int,
    dayofyear: c_int,
    week: c_int,
    weekday: c_int,
    hour: c_int,
    minute: c_int,
    second: c_int,
    millisecond: c_int,
    tzone: c_int,
}

#[repr(C)]
struct DBDATETIME {
    dtdays: c_int,
    dttime: c_int,
}

#[repr(C)]
struct DBTYPEINFO {
    precision: c_int,
    scale: c_int,
}

type EHANDLEFUNC =
    unsafe extern "C" fn(*mut DBPROCESS, c_int, c_int, c_int, *mut c_char, *mut c_char) -> c_int;
type MHANDLEFUNC = unsafe extern "C" fn(
    *mut DBPROCESS,
    c_int,
    c_int,
    c_int,
    *mut c_char,
    *mut c_char,
    *mut c_char,
    c_int,
) -> c_int;

unsafe extern "C" {
    fn dbinit() -> c_int;
    fn dblogin() -> *mut LOGINREC;
    fn dbloginfree(login: *mut LOGINREC);
    fn dbsetlname(login: *mut LOGINREC, value: *const c_char, which: c_int) -> c_int;
    fn dbsetlversion(login: *mut LOGINREC, version: u8) -> c_int;
    fn dbsetlogintime(seconds: c_int) -> c_int;
    fn dbsettime(seconds: c_int) -> c_int;
    // `dbopen` is a macro over `tdsdbopen(login, server, msdblib)`; the FreeTDS
    // build the reference PHP links leaves MSDBLIB undefined, so msdblib is 0.
    #[link_name = "tdsdbopen"]
    fn dbopen(login: *mut LOGINREC, server: *const c_char, msdblib: c_int) -> *mut DBPROCESS;
    fn dbclose(proc: *mut DBPROCESS);
    fn dbcmd(proc: *mut DBPROCESS, cmd: *const c_char) -> c_int;
    fn dbsqlexec(proc: *mut DBPROCESS) -> c_int;
    fn dbresults(proc: *mut DBPROCESS) -> c_int;
    fn dbnextrow(proc: *mut DBPROCESS) -> c_int;
    fn dbnumcols(proc: *mut DBPROCESS) -> c_int;
    fn dbcanquery(proc: *mut DBPROCESS) -> c_int;
    fn dbcancel(proc: *mut DBPROCESS) -> c_int;
    fn dbsetuserdata(proc: *mut DBPROCESS, ptr: *mut u8);
    fn dbgetuserdata(proc: *mut DBPROCESS) -> *mut u8;
    fn dbcount(proc: *mut DBPROCESS) -> c_int;
    fn dbcolname(proc: *mut DBPROCESS, col: c_int) -> *mut c_char;
    fn dbcoltype(proc: *mut DBPROCESS, col: c_int) -> c_int;
    fn dbcoltypeinfo(proc: *mut DBPROCESS, col: c_int) -> *mut DBTYPEINFO;
    fn dbcolsource(proc: *mut DBPROCESS, col: c_int) -> *mut c_char;
    fn dbcolutype(proc: *mut DBPROCESS, col: c_int) -> c_int;
    fn dbcollen(proc: *mut DBPROCESS, col: c_int) -> c_int;
    fn dbdata(proc: *mut DBPROCESS, col: c_int) -> *mut u8;
    fn dbdatlen(proc: *mut DBPROCESS, col: c_int) -> c_int;
    fn dbwillconvert(srctype: c_int, desttype: c_int) -> u8;
    fn dbconvert(
        proc: *mut DBPROCESS,
        srctype: c_int,
        src: *const u8,
        srclen: c_int,
        desttype: c_int,
        dest: *mut u8,
        destlen: c_int,
    ) -> c_int;
    fn dbdatecrack(proc: *mut DBPROCESS, di: *mut DBDATEREC, dt: *mut DBDATETIME) -> c_int;
    fn dbsetopt(
        proc: *mut DBPROCESS,
        option: c_int,
        char_param: *const c_char,
        int_param: c_int,
    ) -> c_int;
    fn dbversion() -> *const c_char;
    fn dbtds(proc: *mut DBPROCESS) -> c_int;
    fn dberrhandle(handler: Option<EHANDLEFUNC>) -> Option<EHANDLEFUNC>;
    fn dbmsghandle(handler: Option<MHANDLEFUNC>) -> Option<MHANDLEFUNC>;
}

// ---- FreeTDS constants (sybdb.h / php_pdo_dblib_int.h) ------------------------

const SUCCEED: c_int = 1;
const FAIL: c_int = 0;
const NO_MORE_RESULTS: c_int = 2;
const NO_MORE_ROWS: c_int = -2;

const SYBCHAR: c_int = 47;
const SYBVARCHAR: c_int = 39;
const SYBTEXT: c_int = 35;
const SYBIMAGE: c_int = 34;
const SYBBINARY: c_int = 45;
const SYBVARBINARY: c_int = 37;
const SYBDECIMAL: c_int = 106;
const SYBNUMERIC: c_int = 108;
const SYBMONEY: c_int = 60;
const SYBMONEY4: c_int = 122;
const SYBMONEYN: c_int = 110;
const SYBREAL: c_int = 59;
const SYBFLT8: c_int = 62;
const SYBINT1: c_int = 48;
const SYBINT2: c_int = 52;
const SYBINT4: c_int = 56;
const SYBINT8: c_int = 127;
const SYBBIT: c_int = 50;
const SYBDATETIME: c_int = 61;
const SYBDATETIME4: c_int = 58;
const SYBMSDATETIME2: c_int = 42;
/// `SQLUNIQUE`: FreeTDS does not export `SYBUNIQUE`, so php-src's fallback 36.
const SYBUNIQUE: c_int = 36;

const DBVERSION_42: u8 = 3;
const DBVERSION_46: u8 = 1;
const DBVERSION_70: u8 = 4;
const DBVERSION_71: u8 = 5;
const DBVERSION_72: u8 = 6;
const DBVERSION_73: u8 = 7;
const DBVERSION_74: u8 = 8;
const DBVERSION_100: u8 = 2;

const DBSETUSER: c_int = 2;
const DBSETPWD: c_int = 3;
const DBSETAPP: c_int = 5;
const DBSETCHARSET: c_int = 10;
const DBSETDBNAME: c_int = 14;

const DBTEXTSIZE: c_int = 17;
const DBQUOTEDIDENT: c_int = 35;

const SYBESEOF: c_int = 20017;
const SYBEFCON: c_int = 20002;
const SYBEMEM: c_int = 20010;
const SYBEPWD: c_int = 20014;

const INT_CANCEL: c_int = 2;

/// `"PHP " PDO_DBLIB_FLAVOUR` with config.m4's `-DPDO_DBLIB_FLAVOUR="freetds"`.
const DEFAULT_APPNAME: &str = "PHP freetds";
const DATETIME_MAX_LEN: c_int = 63;

/// `PDO_DBLIB_ATTR_*` (php_pdo_dblib_int.h).
pub mod attr {
    pub const CONNECTION_TIMEOUT: i64 = 1000;
    pub const QUERY_TIMEOUT: i64 = 1001;
    pub const STRINGIFY_UNIQUEIDENTIFIER: i64 = 1002;
    pub const VERSION: i64 = 1003;
    pub const TDS_VERSION: i64 = 1004;
    pub const SKIP_EMPTY_ROWSETS: i64 = 1005;
    pub const DATETIME_CONVERT: i64 = 1006;
}

/// `PDO_PARAM_STR_NATL` / `PDO_PARAM_STR_CHAR` (php_pdo_driver.h).
const PARAM_STR_NATL: i64 = 1 << 30;
const PARAM_STR_CHAR: i64 = 1 << 29;

// ---- error state --------------------------------------------------------------

/// `pdo_dblib_err`: the fields both handlers write and `dblib_fetch_error` reads.
#[derive(Default)]
struct ErrState {
    severity: c_int,
    oserr: c_int,
    dberr: c_int,
    oserrstr: Option<Vec<u8>>,
    dberrstr: Option<Vec<u8>>,
    lastmsg: Option<Vec<u8>>,
    /// the SQLSTATE the error handler picked; overwrites the PDO error code
    sqlstate: Option<Vec<u8>>,
}

impl ErrState {
    fn clear(&mut self) {
        *self = ErrState::default();
    }

    /// Take the SQLSTATE the error handler most recently wrote. In C
    /// `err.sqlstate` aliases the PDO error-code buffer, so `PDO_*_CLEAR_ERR`
    /// resets it; copying it here and dropping the copy gives the same
    /// one-operation lifetime.
    fn take_sqlstate(&mut self) -> Option<Vec<u8>> {
        self.sqlstate.take()
    }
}

thread_local! {
    /// `DBLIB_G(err)`: what the handlers use when the dbproc has no userdata
    /// (connection setup) or there is no dbproc at all.
    static GLOBAL_ERR: RefCell<ErrState> = RefCell::new(ErrState::default());
}

/// The error state a handler writes: the dbproc's userdata, else the global.
fn with_err_state<R>(dbproc: *mut DBPROCESS, f: impl FnOnce(&RefCell<ErrState>) -> R) -> R {
    let user = if dbproc.is_null() {
        std::ptr::null_mut()
    } else {
        unsafe { dbgetuserdata(dbproc) }
    };
    if user.is_null() {
        GLOBAL_ERR.with(f)
    } else {
        f(unsafe { &*(user as *const RefCell<ErrState>) })
    }
}

fn take_global_msg() -> Option<Vec<u8>> {
    GLOBAL_ERR.with(|g| g.borrow_mut().lastmsg.take())
}

fn clear_global_err() {
    GLOBAL_ERR.with(|g| g.borrow_mut().clear());
}

fn global_err_state() -> ErrState {
    GLOBAL_ERR.with(|g| g.borrow().clone_state())
}

fn cbytes(p: *mut c_char) -> Option<Vec<u8>> {
    if p.is_null() {
        None
    } else {
        Some(unsafe { CStr::from_ptr(p) }.to_bytes().to_vec())
    }
}

/// `pdo_dblib_error_handler`.
unsafe extern "C" fn error_handler(
    dbproc: *mut DBPROCESS,
    severity: c_int,
    dberr: c_int,
    oserr: c_int,
    dberrstr: *mut c_char,
    oserrstr: *mut c_char,
) -> c_int {
    with_err_state(dbproc, |state| {
        let mut e = state.borrow_mut();
        e.severity = severity;
        e.oserr = oserr;
        e.dberr = dberr;
        e.oserrstr = cbytes(oserrstr);
        e.dberrstr = cbytes(dberrstr);
        let code: &[u8] = match dberr {
            SYBESEOF | SYBEFCON => b"01002",
            SYBEMEM => b"HY001",
            SYBEPWD => b"28000",
            _ => b"HY000",
        };
        e.sqlstate = Some(code.to_vec());
    });
    INT_CANCEL
}

/// `pdo_dblib_msg_handler`.
unsafe extern "C" fn msg_handler(
    dbproc: *mut DBPROCESS,
    _msgno: c_int,
    _msgstate: c_int,
    severity: c_int,
    msgtext: *mut c_char,
    _srvname: *mut c_char,
    _procname: *mut c_char,
    _line: c_int,
) -> c_int {
    if severity == 0 {
        return 0;
    }
    with_err_state(dbproc, |state| {
        state.borrow_mut().lastmsg = cbytes(msgtext);
    });
    0
}

fn db_init() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| unsafe {
        dbinit();
        dberrhandle(Some(error_handler));
        dbmsghandle(Some(msg_handler));
    });
}

// ---- connection ---------------------------------------------------------------

pub struct DblibDb {
    link: Cell<*mut DBPROCESS>,
    login: Cell<*mut LOGINREC>,
    err: Box<RefCell<ErrState>>,
    assume_natl: Cell<bool>,
    stringify_uid: Cell<bool>,
    skip_empty: Cell<bool>,
    datetime_convert: Cell<bool>,
    owner: RefCell<Weak<Db>>,
}

impl Drop for DblibDb {
    fn drop(&mut self) {
        self.close_connection();
    }
}

impl DblibDb {
    fn close_connection(&self) {
        let link = self.link.get();
        if !link.is_null() {
            self.set_userdata();
            unsafe {
                dbclose(link);
            }
            self.link.set(std::ptr::null_mut());
        }
        let login = self.login.get();
        if !login.is_null() {
            unsafe { dbloginfree(login) };
            self.login.set(std::ptr::null_mut());
        }
    }

    fn set_userdata(&self) {
        let link = self.link.get();
        if !link.is_null() {
            let p = &*self.err as *const RefCell<ErrState> as *mut u8;
            unsafe { dbsetuserdata(link, p) };
        }
    }

    fn stringify(&self) -> bool {
        self.owner
            .borrow()
            .upgrade()
            .is_some_and(|db| db.stringify.get())
    }

    /// `dbh->error_code` gets the handler's SQLSTATE exactly as in C, where
    /// `err.sqlstate` points into it.
    fn sync_db_code(&self) {
        let state = self.err.borrow_mut().take_sqlstate();
        if let Some(code) = state
            && let Some(db) = self.owner.borrow().upgrade()
        {
            let mut c = db.error_code.borrow_mut();
            c.clear();
            c.extend_from_slice(&code);
        }
    }
}

pub struct DblibStmt {
    db: Rc<DblibDb>,
    err: Box<RefCell<ErrState>>,
    /// `S->computed_column_name_count`
    computed: Cell<u32>,
    maxlens: RefCell<Vec<i64>>,
    column_count: Cell<i64>,
    row_count: Cell<i64>,
}

impl DblibStmt {
    fn set_userdata(&self) {
        let link = self.db.link.get();
        if !link.is_null() {
            let p = &*self.err as *const RefCell<ErrState> as *mut u8;
            unsafe { dbsetuserdata(link, p) };
        }
    }

    fn sync_code(&self, st: &Stmt) {
        if let Some(code) = self.err.borrow_mut().take_sqlstate() {
            let mut c = st.error_code.borrow_mut();
            c.clear();
            c.extend_from_slice(&code);
        }
    }

    /// The `active_query_string` the C driver reports in error messages.
    fn query_text(st: &Stmt) -> Vec<u8> {
        st.active_query
            .borrow()
            .clone()
            .unwrap_or_else(|| st.query_string.borrow().clone())
    }

    fn next_rowset_no_cancel(&self, vm: &mut Vm, st: &Stmt) -> bool {
        let link = self.db.link.get();
        self.set_userdata();
        let mut ret;
        let mut num_fields;
        loop {
            ret = unsafe { dbresults(link) };
            num_fields = unsafe { dbnumcols(link) };
            if !(self.db.skip_empty.get() && num_fields <= 0 && ret == SUCCEED) {
                break;
            }
        }
        if ret == FAIL {
            pdo::raise_impl_error(
                vm,
                &st.db,
                Some(st),
                b"HY000",
                Some("PDO_DBLIB: dbresults() returned FAIL"),
            );
            self.sync_code(st);
            return false;
        }
        if ret == NO_MORE_RESULTS {
            return false;
        }
        if self.db.skip_empty.get() && num_fields <= 0 {
            return false;
        }
        let rc = (unsafe { dbcount(link) }) as i64;
        st.row_count.set(rc);
        self.row_count.set(rc);
        st.column_count.set(num_fields as i64);
        self.column_count.set(num_fields as i64);
        true
    }
}

impl PdoStmt for DblibStmt {
    fn execute(&self, vm: &mut Vm, st: &Stmt) -> bool {
        // `pdo_dblib_stmt_cursor_closer`
        self.close_cursor();
        let sql = st
            .active_query
            .borrow()
            .clone()
            .unwrap_or_else(|| st.query_string.borrow().clone());
        let link = self.db.link.get();
        self.set_userdata();
        let csql = CString::new(sql).unwrap_or_default();
        if (unsafe { dbcmd(link, csql.as_ptr()) }) == FAIL {
            self.sync_code(st);
            return false;
        }
        if (unsafe { dbsqlexec(link) }) == FAIL {
            self.sync_code(st);
            return false;
        }
        self.next_rowset_no_cancel(vm, st);
        let rc = (unsafe { dbcount(link) }) as i64;
        let cols = (unsafe { dbnumcols(link) }) as i64;
        st.row_count.set(rc);
        self.row_count.set(rc);
        st.column_count.set(cols);
        self.column_count.set(cols);
        self.sync_code(st);
        true
    }

    fn fetch(&self, vm: &mut Vm, st: &Stmt) -> Option<Vec<Zval>> {
        let link = self.db.link.get();
        self.set_userdata();
        let ret = unsafe { dbnextrow(link) };
        if ret == FAIL {
            pdo::raise_impl_error(
                vm,
                &st.db,
                Some(st),
                b"HY000",
                Some("PDO_DBLIB: dbnextrow() returned FAIL"),
            );
            self.sync_code(st);
            return None;
        }
        if ret == NO_MORE_ROWS {
            return None;
        }
        let n = unsafe { dbnumcols(link) };
        let mut row = Vec::with_capacity(n.max(0) as usize);
        for i in 0..n {
            row.push(self.col_value(i));
        }
        Some(row)
    }

    fn describe(&self, col: usize) -> Option<ZStr> {
        let link = self.db.link.get();
        if link.is_null() {
            return None;
        }
        let count = unsafe { dbnumcols(link) };
        if col as c_int >= count {
            return None;
        }
        if col == 0 {
            self.computed.set(0);
            self.maxlens.borrow_mut().clear();
        }
        self.set_userdata();
        let name = unsafe { dbcolname(link, col as c_int + 1) };
        let name = cbytes(name).filter(|n| !n.is_empty());
        let name = match name {
            Some(n) => n,
            None => {
                let c = self.computed.get();
                self.computed.set(c + 1);
                if c > 0 {
                    format!("computed{c}").into_bytes()
                } else {
                    b"computed".to_vec()
                }
            }
        };
        let maxlen = (unsafe { dbcollen(link, col as c_int + 1) }) as i64;
        let mut lens = self.maxlens.borrow_mut();
        if lens.len() <= col {
            lens.resize(col + 1, -1);
        }
        lens[col] = maxlen;
        Some(ZStr::new(name))
    }

    fn describe_maxlen(&self, col: usize) -> i64 {
        if let Some(v) = self.maxlens.borrow().get(col) {
            return *v;
        }
        let link = self.db.link.get();
        if link.is_null() {
            return -1;
        }
        (unsafe { dbcollen(link, col as c_int + 1) }) as i64
    }

    fn column_count(&self) -> i64 {
        self.column_count.get()
    }

    fn row_count(&self) -> i64 {
        self.row_count.get()
    }

    fn close_cursor(&self) {
        let link = self.db.link.get();
        if !link.is_null() {
            self.set_userdata();
            unsafe { dbcancel(link) };
        }
        self.db.err.borrow_mut().clear();
    }

    fn has_next_rowset(&self) -> bool {
        true
    }

    fn next_rowset(&self, vm: &mut Vm, st: &Stmt) -> bool {
        let link = self.db.link.get();
        if link.is_null() {
            return false;
        }
        self.set_userdata();
        let mut ret = SUCCEED;
        while ret != NO_MORE_ROWS {
            ret = unsafe { dbnextrow(link) };
            if ret == FAIL {
                pdo::raise_impl_error(
                    vm,
                    &st.db,
                    Some(st),
                    b"HY000",
                    Some("PDO_DBLIB: dbnextrow() returned FAIL"),
                );
                self.sync_code(st);
                return false;
            }
        }
        let ok = self.next_rowset_no_cancel(vm, st);
        self.sync_code(st);
        ok
    }

    fn column_meta(&self, _vm: &mut Vm, _st: &Stmt, col: usize) -> Option<ZArray> {
        let link = self.db.link.get();
        if link.is_null() {
            return None;
        }
        let count = unsafe { dbnumcols(link) };
        if col as c_int >= count {
            return None;
        }
        self.set_userdata();
        let info = unsafe { dbcoltypeinfo(link, col as c_int + 1) };
        if info.is_null() {
            return None;
        }
        let coltype = unsafe { dbcoltype(link, col as c_int + 1) };
        let mut a = ZArray::new();
        a.set(
            Key::from("max_length"),
            Zval::Long((unsafe { dbcollen(link, col as c_int + 1) }) as i64),
        );
        a.set(
            Key::from("precision"),
            Zval::Long((unsafe { (*info).precision }) as i64),
        );
        a.set(
            Key::from("scale"),
            Zval::Long((unsafe { (*info).scale }) as i64),
        );
        a.set(
            Key::from("column_source"),
            Zval::Str(ZStr::new(
                cbytes(unsafe { dbcolsource(link, col as c_int + 1) }).unwrap_or_default(),
            )),
        );
        a.set(
            Key::from("native_type"),
            Zval::from(field_type_name(coltype)),
        );
        a.set(Key::from("native_type_id"), Zval::Long(coltype as i64));
        a.set(
            Key::from("native_usertype_id"),
            Zval::Long((unsafe { dbcolutype(link, col as c_int + 1) }) as i64),
        );
        let pdo_type = match coltype {
            SYBBIT | SYBINT1 | SYBINT2 | SYBINT4 => pdo::param::INT,
            _ => pdo::param::STR,
        };
        a.set(Key::from("pdo_type"), Zval::Long(pdo_type));
        Some(a)
    }

    fn get_attribute(&self, _vm: &mut Vm, _attr: i64) -> Option<Zval> {
        None
    }

    fn set_attribute(&self, _vm: &mut Vm, _attr: i64, _v: &Zval) -> bool {
        false
    }

    fn has_attribute_methods(&self) -> bool {
        // dblib_stmt_methods leaves both set_attr and get_attr NULL
        false
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

impl DblibStmt {
    fn col_value(&self, col: c_int) -> Zval {
        let link = self.db.link.get();
        let coltype = unsafe { dbcoltype(link, col + 1) };
        let data = unsafe { dbdata(link, col + 1) };
        let data_len = unsafe { dbdatlen(link, col + 1) };
        if data_len == 0 && data.is_null() {
            return Zval::Null;
        }
        let bytes = unsafe { std::slice::from_raw_parts(data, data_len.max(0) as usize) };
        if self.should_stringify(coltype) && (unsafe { dbwillconvert(coltype, SYBCHAR) }) != 0 {
            return stringify_col(coltype, data, data_len);
        }
        match coltype {
            SYBCHAR | SYBVARCHAR | SYBTEXT | SYBVARBINARY | SYBBINARY | SYBIMAGE => {
                Zval::Str(ZStr::new(bytes.to_vec()))
            }
            SYBMSDATETIME2 | SYBDATETIME | SYBDATETIME4 => {
                let mut dt = DBDATETIME {
                    dtdays: 0,
                    dttime: 0,
                };
                unsafe {
                    dbconvert(
                        link,
                        coltype,
                        data,
                        -1,
                        SYBDATETIME,
                        &mut dt as *mut DBDATETIME as *mut u8,
                        -1,
                    );
                }
                let mut di = DBDATEREC::default();
                unsafe { dbdatecrack(link, &mut di, &mut dt) };
                Zval::from(format!(
                    "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
                    di.year,
                    di.month + 1,
                    di.day,
                    di.hour,
                    di.minute,
                    di.second
                ))
            }
            SYBREAL => {
                Zval::Double((unsafe { std::ptr::read_unaligned(data as *const f32) }) as f64)
            }
            SYBFLT8 => Zval::Double(unsafe { std::ptr::read_unaligned(data as *const f64) }),
            SYBINT8 => Zval::Long(unsafe { std::ptr::read_unaligned(data as *const i64) }),
            SYBINT4 => Zval::Long((unsafe { std::ptr::read_unaligned(data as *const i32) }) as i64),
            SYBINT2 => Zval::Long((unsafe { std::ptr::read_unaligned(data as *const i16) }) as i64),
            SYBINT1 | SYBBIT => Zval::Long((unsafe { *data }) as i64),
            SYBDECIMAL | SYBNUMERIC | SYBMONEY | SYBMONEY4 | SYBMONEYN => {
                let mut f: f64 = 0.0;
                unsafe {
                    dbconvert(
                        std::ptr::null_mut(),
                        coltype,
                        data,
                        8,
                        SYBFLT8,
                        &mut f as *mut f64 as *mut u8,
                        -1,
                    );
                }
                Zval::Double(f)
            }
            SYBUNIQUE => {
                if self.db.stringify_uid.get() {
                    let mut buf = [0u8; 36];
                    let n = unsafe {
                        dbconvert(
                            std::ptr::null_mut(),
                            SYBUNIQUE,
                            data,
                            data_len,
                            SYBCHAR,
                            buf.as_mut_ptr(),
                            buf.len() as c_int,
                        )
                    };
                    let n = n.max(0) as usize;
                    Zval::Str(ZStr::new(buf[..n].to_ascii_uppercase()))
                } else {
                    Zval::Str(ZStr::new(bytes.to_vec()))
                }
            }
            _ => {
                if (unsafe { dbwillconvert(coltype, SYBCHAR) }) != 0 {
                    stringify_col(coltype, data, data_len)
                } else {
                    Zval::Null
                }
            }
        }
    }

    /// `pdo_dblib_stmt_should_stringify_col`.
    fn should_stringify(&self, coltype: c_int) -> bool {
        match coltype {
            SYBDECIMAL | SYBNUMERIC | SYBMONEY | SYBMONEY4 | SYBMONEYN | SYBREAL | SYBFLT8
            | SYBINT4 | SYBINT2 | SYBINT1 | SYBBIT => self.db.stringify(),
            // 64-bit zend_long holds a DBBIGINT, so only ATTR_STRINGIFY_FETCHES
            SYBINT8 => self.db.stringify(),
            SYBMSDATETIME2 | SYBDATETIME | SYBDATETIME4 => self.db.datetime_convert.get(),
            _ => false,
        }
    }
}

/// `pdo_dblib_stmt_stringify_col`: convert to text and rtrim spaces.
fn stringify_col(coltype: c_int, data: *const u8, data_len: c_int) -> Zval {
    let mut tmp_len = 32 + 2 * data_len;
    if matches!(coltype, SYBDATETIME | SYBDATETIME4) && tmp_len < DATETIME_MAX_LEN {
        tmp_len = DATETIME_MAX_LEN;
    }
    let mut tmp = vec![0u8; tmp_len.max(0) as usize];
    let n = unsafe {
        dbconvert(
            std::ptr::null_mut(),
            coltype,
            data,
            data_len,
            SYBCHAR,
            tmp.as_mut_ptr(),
            tmp_len,
        )
    };
    if n > 0 {
        let mut n = n as usize;
        while n > 0 && tmp[n - 1] == b' ' {
            n -= 1;
        }
        Zval::Str(ZStr::new(tmp[..n].to_vec()))
    } else {
        Zval::empty_str()
    }
}

/// `pdo_dblib_get_field_name`.
fn field_type_name(ty: c_int) -> &'static str {
    match ty {
        31 => "nvarchar",
        34 => "image",
        35 => "text",
        36 => "uniqueidentifier",
        37 => "varbinary",
        38 => "bigint",
        39 => "varchar",
        40 => "date",
        41 => "time",
        42 => "datetime2",
        43 => "datetimeoffset",
        45 => "binary",
        47 => "char",
        48 => "tinyint",
        50 => "bit",
        52 => "smallint",
        55 => "decimal",
        56 => "int",
        58 => "smalldatetime",
        59 => "real",
        60 => "money",
        61 => "datetime",
        62 => "float",
        63 => "numeric",
        98 => "sql_variant",
        99 => "ntext",
        104 => "bit",
        106 => "decimal",
        108 => "numeric",
        122 => "smallmoney",
        127 => "bigint",
        165 => "varbinary",
        167 => "varchar",
        173 => "binary",
        175 => "char",
        189 => "timestamp",
        231 => "nvarchar",
        239 => "nchar",
        240 => "geometry",
        241 => "xml",
        _ => "unknown",
    }
}

// ---- PDO connection driver ----------------------------------------------------

pub struct DblibDriver {
    db: Rc<DblibDb>,
}

impl PdoDriver for DblibDriver {
    fn request_shutdown(&self) { // No request-owned PHP callbacks.
    }

    fn driver_name(&self) -> &'static str {
        "dblib"
    }

    fn close_connection(&self) {
        self.db.close_connection();
    }

    fn prepare(&self, _vm: &mut Vm, _sql: &[u8], st: &Stmt) -> bool {
        *st.driver.borrow_mut() = Some(Rc::new(DblibStmt {
            db: self.db.clone(),
            err: Box::new(RefCell::new(ErrState::default())),
            computed: Cell::new(0),
            maxlens: RefCell::new(Vec::new()),
            column_count: Cell::new(0),
            row_count: Cell::new(0),
        }) as Rc<dyn PdoStmt>);
        true
    }

    fn do_query(&self, _vm: &mut Vm, sql: &[u8]) -> Option<i64> {
        let link = self.db.link.get();
        self.db.set_userdata();
        self.db.err.borrow_mut().clear();
        let csql = CString::new(sql).unwrap_or_default();
        if (unsafe { dbcmd(link, csql.as_ptr()) }) == FAIL {
            self.db.sync_db_code();
            return None;
        }
        if (unsafe { dbsqlexec(link) }) == FAIL {
            self.db.sync_db_code();
            return None;
        }
        let resret = unsafe { dbresults(link) };
        if resret == FAIL {
            self.db.sync_db_code();
            return None;
        }
        let ret = unsafe { dbnextrow(link) };
        if ret == FAIL {
            self.db.sync_db_code();
            return None;
        }
        self.db.sync_db_code();
        if unsafe { dbnumcols(link) } <= 0 {
            return Some((unsafe { dbcount(link) }) as i64);
        }
        // throw away any rows it might have returned
        unsafe { dbcanquery(link) };
        Some((unsafe { dbcount(link) }) as i64)
    }

    fn last_insert_id(&self, _name: Option<&[u8]>) -> Option<Vec<u8>> {
        let link = self.db.link.get();
        self.db.set_userdata();
        self.db.err.borrow_mut().clear();
        let sql = c"SELECT @@IDENTITY";
        if (unsafe { dbcmd(link, sql.as_ptr()) }) == FAIL {
            self.db.sync_db_code();
            return None;
        }
        if (unsafe { dbsqlexec(link) }) == FAIL {
            self.db.sync_db_code();
            return None;
        }
        let ret = unsafe { dbresults(link) };
        if ret == FAIL || ret == NO_MORE_RESULTS {
            unsafe { dbcancel(link) };
            return None;
        }
        let ret = unsafe { dbnextrow(link) };
        if ret == FAIL || ret == NO_MORE_ROWS {
            unsafe { dbcancel(link) };
            return None;
        }
        let data = unsafe { dbdata(link, 1) };
        let data_len = unsafe { dbdatlen(link, 1) };
        if data_len == 0 {
            unsafe { dbcancel(link) };
            return None;
        }
        let coltype = unsafe { dbcoltype(link, 1) };
        let mut id = [0u8; 40];
        let n = unsafe {
            dbconvert(
                std::ptr::null_mut(),
                coltype,
                data,
                data_len,
                SYBCHAR,
                id.as_mut_ptr(),
                id.len() as c_int,
            )
        };
        unsafe { dbcancel(link) };
        if n < 0 {
            return None;
        }
        Some(id[..n as usize].to_vec())
    }

    fn quote(&self, _vm: &mut Vm, s: &[u8], typ: i64) -> Option<Vec<u8>> {
        let mut natl = self.db.assume_natl.get();
        if typ & PARAM_STR_NATL == PARAM_STR_NATL {
            natl = true;
        }
        if typ & PARAM_STR_CHAR == PARAM_STR_CHAR {
            natl = false;
        }
        let extra = s.iter().filter(|&&b| b == b'\'').count();
        let len = s.len() + extra + 2 + usize::from(natl);
        if len > isize::MAX as usize {
            return None;
        }
        let mut out = Vec::with_capacity(len);
        if natl {
            out.push(b'N');
        }
        out.push(b'\'');
        for &b in s {
            if b == b'\'' {
                out.push(b'\'');
            }
            out.push(b);
        }
        out.push(b'\'');
        Some(out)
    }

    fn begin(&self, _vm: &mut Vm) -> bool {
        self.txn_cmd(c"BEGIN TRANSACTION")
    }

    fn commit(&self, _vm: &mut Vm) -> bool {
        self.txn_cmd(c"COMMIT TRANSACTION")
    }

    fn rollback(&self, _vm: &mut Vm) -> bool {
        self.txn_cmd(c"ROLLBACK TRANSACTION")
    }

    fn in_transaction(&self) -> bool {
        // pdo_dblib leaves this to PDO's internal tracking (methods->in_transaction
        // is NULL); the flag lives on the Db.
        self.db
            .owner
            .borrow()
            .upgrade()
            .is_some_and(|db| db.in_txn.get())
    }

    fn get_attribute(&self, _vm: &mut Vm, attrno: i64) -> Option<Zval> {
        let link = self.db.link.get();
        match attrno {
            pdo::attr::DEFAULT_STR_PARAM => Some(Zval::Long(if self.db.assume_natl.get() {
                PARAM_STR_NATL
            } else {
                PARAM_STR_CHAR
            })),
            pdo::attr::EMULATE_PREPARES => Some(Zval::Bool(true)),
            attr::STRINGIFY_UNIQUEIDENTIFIER => Some(Zval::Bool(self.db.stringify_uid.get())),
            attr::VERSION => Some(Zval::Str(ZStr::new(
                cbytes(unsafe { dbversion() } as *mut c_char).unwrap_or_default(),
            ))),
            attr::TDS_VERSION => Some(tds_version(unsafe { dbtds(link) })),
            attr::SKIP_EMPTY_ROWSETS => Some(Zval::Bool(self.db.skip_empty.get())),
            attr::DATETIME_CONVERT => Some(Zval::Bool(self.db.datetime_convert.get())),
            _ => None,
        }
    }

    fn set_attribute(&self, vm: &mut Vm, attrno: i64, v: &Zval) -> bool {
        match attrno {
            pdo::attr::DEFAULT_STR_PARAM => {
                let Some(l) = long_attr(vm, v) else {
                    return false;
                };
                self.db.assume_natl.set(l == PARAM_STR_NATL);
                true
            }
            pdo::attr::TIMEOUT | attr::QUERY_TIMEOUT => {
                let Some(l) = long_attr(vm, v) else {
                    return false;
                };
                (unsafe { dbsettime(l as c_int) }) == SUCCEED
            }
            attr::STRINGIFY_UNIQUEIDENTIFIER => {
                let Some(b) = bool_attr(vm, v) else {
                    return false;
                };
                self.db.stringify_uid.set(b);
                true
            }
            attr::SKIP_EMPTY_ROWSETS => {
                let Some(b) = bool_attr(vm, v) else {
                    return false;
                };
                self.db.skip_empty.set(b);
                true
            }
            attr::DATETIME_CONVERT => {
                let Some(b) = bool_attr(vm, v) else {
                    return false;
                };
                self.db.datetime_convert.set(b);
                true
            }
            _ => false,
        }
    }

    fn fetch_err(&self) -> Option<(i64, Vec<u8>)> {
        let e = self.db.err.borrow();
        let msg = e
            .lastmsg
            .clone()
            .or_else(take_global_msg)
            .or_else(|| e.dberrstr.clone());
        if msg.is_none() && e.dberr == 0 && e.oserr == 0 && e.severity == 0 {
            return None;
        }
        Some((e.dberr as i64, err_message(&e, msg.as_deref(), b"")))
    }

    fn placeholder_mode(&self) -> i64 {
        pdo::placeholder::NONE
    }

    fn fill_error_info(&self, st: Option<&Stmt>, info: &mut ZArray) -> bool {
        // `dblib_fetch_error` reads the statement's error state when it has one.
        let driver = st.and_then(|s| s.driver());
        let stmt_state = driver
            .as_ref()
            .and_then(|d| d.as_any().downcast_ref::<DblibStmt>());
        let (e, query) = match stmt_state {
            Some(ss) => (ss.err.borrow(), DblibStmt::query_text(st.unwrap())),
            None => (self.db.err.borrow(), Vec::new()),
        };
        let msg = e
            .lastmsg
            .clone()
            .or_else(take_global_msg)
            .or_else(|| e.dberrstr.clone());
        if msg.is_none() && e.dberr == 0 && e.oserr == 0 && e.severity == 0 {
            return false;
        }
        info.push(Zval::Long(e.dberr as i64));
        info.push(Zval::Str(ZStr::new(err_message(
            &e,
            msg.as_deref(),
            &query,
        ))));
        info.push(Zval::Long(e.oserr as i64));
        info.push(Zval::Long(e.severity as i64));
        if let Some(s) = &e.oserrstr {
            info.push(Zval::Str(ZStr::new(s.clone())));
        }
        true
    }

    fn as_any(&self) -> &dyn Any {
        &*self.db
    }
}

/// `spprintf("%s [%d] (severity %d) [%s]", msg, dberr, severity, query)` where a
/// NULL `msg` prints as `(null)`.
fn err_message(e: &ErrState, msg: Option<&[u8]>, query: &[u8]) -> Vec<u8> {
    format!(
        "{} [{}] (severity {}) [{}]",
        msg.map(|m| String::from_utf8_lossy(m).into_owned())
            .unwrap_or_else(|| "(null)".into()),
        e.dberr,
        e.severity,
        String::from_utf8_lossy(query)
    )
    .into_bytes()
}

fn tds_version(tds: c_int) -> Zval {
    let s = match tds {
        1 => "2.0",
        2 => "3.4",
        3 => "4.0",
        4 => "4.2",
        5 => "4.6",
        6 => "4.9.5",
        7 => "5.0",
        8 => "7.0",
        9 => "7.1",
        10 => "7.2",
        11 => "7.3",
        12 => "7.4",
        _ => return Zval::Bool(false),
    };
    Zval::from(s)
}

impl DblibDriver {
    fn txn_cmd(&self, cmd: &std::ffi::CStr) -> bool {
        let link = self.db.link.get();
        self.db.set_userdata();
        self.db.err.borrow_mut().clear();
        if (unsafe { dbcmd(link, cmd.as_ptr()) }) == FAIL {
            self.db.sync_db_code();
            return false;
        }
        if (unsafe { dbsqlexec(link) }) == FAIL {
            self.db.sync_db_code();
            return false;
        }
        true
    }
}

/// `pdo_get_long_param`.
fn long_attr(vm: &mut Vm, v: &Zval) -> Option<i64> {
    match v.deref() {
        Zval::Long(l) => Some(l),
        Zval::Bool(b) => Some(b as i64),
        Zval::Str(s) => {
            if is_numeric_str(s.as_bytes(), false).is_some() {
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

// ---- DSN parsing (ext/pdo/pdo.c: php_pdo_parse_data_source) --------------------

const DSN_KEYS: &[&str] = &[
    "charset", "appname", "host", "dbname", "secure", "version", "user", "password",
];

fn parse_dsn(data: &[u8]) -> Vec<Option<Vec<u8>>> {
    let mut out: Vec<Option<Vec<u8>>> = vec![None; DSN_KEYS.len()];
    out[1] = Some(DEFAULT_APPNAME.as_bytes().to_vec());
    out[2] = Some(b"127.0.0.1".to_vec());
    let mut i = 0;
    let mut optstart = 0;
    while i < data.len() {
        if data[i] == 0 {
            break;
        }
        if data[i] != b'=' {
            i += 1;
            continue;
        }
        let valstart = i + 1;
        i = valstart;
        let mut semi: Option<usize> = None;
        while i < data.len() {
            if data[i] == 0 {
                semi = Some(i);
                i += 1;
                break;
            }
            if data[i] == b';' {
                if i + 1 >= data.len() || data[i + 1] != b';' {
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
        if semi >= valstart && optstart < valstart {
            let nlen = valstart - optstart - 1;
            if let Some(j) = DSN_KEYS
                .iter()
                .position(|k| k.len() == nlen && &data[optstart..optstart + nlen] == k.as_bytes())
            {
                // `;;` collapses to `;`
                let mut val = Vec::with_capacity(semi - valstart);
                let mut k = valstart;
                while k < semi {
                    if data[k] == b';' && k + 1 < semi && data[k + 1] == b';' {
                        val.push(b';');
                        k += 2;
                    } else {
                        val.push(data[k]);
                        k += 1;
                    }
                }
                out[j] = Some(val);
            }
        }
        while i < data.len() && (data[i] as char).is_ascii_whitespace() {
            i += 1;
        }
        optstart = i;
    }
    out
}

// ---- handle factory -----------------------------------------------------------

/// `pdo_dblib_handle_factory`.
pub fn open(
    vm: &mut Vm,
    db: &Rc<Db>,
    source: &[u8],
    username: &Option<Vec<u8>>,
    password: &Option<Vec<u8>>,
    options: Option<&ZArray>,
) -> bool {
    db_init();
    let vars = parse_dsn(source);
    let sh = Rc::new(DblibDb {
        link: Cell::new(std::ptr::null_mut()),
        login: Cell::new(std::ptr::null_mut()),
        err: Box::new(RefCell::new(ErrState::default())),
        assume_natl: Cell::new(false),
        stringify_uid: Cell::new(false),
        skip_empty: Cell::new(false),
        datetime_convert: Cell::new(false),
        owner: RefCell::new(Rc::downgrade(db)),
    });
    let login = unsafe { dblogin() };
    sh.login.set(login);
    if login.is_null() {
        return factory_failure(vm, &sh);
    }
    if let Some(opts) = options {
        let mut connect_timeout = attr_lval(opts, attr::CONNECTION_TIMEOUT, -1);
        let mut query_timeout = attr_lval(opts, attr::QUERY_TIMEOUT, -1);
        let timeout = attr_lval(opts, pdo::attr::TIMEOUT, 30);
        if connect_timeout == -1 {
            connect_timeout = timeout;
        }
        if query_timeout == -1 {
            query_timeout = timeout;
        }
        unsafe {
            dbsetlogintime(connect_timeout as c_int);
            dbsettime(query_timeout as c_int);
        }
        sh.assume_natl
            .set(attr_lval(opts, pdo::attr::DEFAULT_STR_PARAM, 0) == PARAM_STR_NATL);
        sh.stringify_uid
            .set(attr_lval(opts, attr::STRINGIFY_UNIQUEIDENTIFIER, 0) != 0);
        sh.skip_empty
            .set(attr_lval(opts, attr::SKIP_EMPTY_ROWSETS, 0) != 0);
        sh.datetime_convert
            .set(attr_lval(opts, attr::DATETIME_CONVERT, 0) != 0);
    }

    unsafe {
        dberrhandle(Some(error_handler));
        dbmsghandle(Some(msg_handler));
    }
    clear_global_err();

    if let Some(version) = vars[5].as_deref() {
        let table: &[(&str, u8)] = &[
            ("4.2", DBVERSION_42),
            ("4.6", DBVERSION_46),
            ("5.0", DBVERSION_70),
            ("6.0", DBVERSION_70),
            ("7.0", DBVERSION_70),
            ("7.1", DBVERSION_71),
            ("7.2", DBVERSION_72),
            ("8.0", DBVERSION_72),
            ("7.3", DBVERSION_73),
            ("7.4", DBVERSION_74),
            ("10.0", DBVERSION_100),
            ("auto", 0),
        ];
        match table.iter().find(|(k, _)| k.as_bytes() == version) {
            Some((_, v)) => {
                if (unsafe { dbsetlversion(login, *v) }) == FAIL {
                    pdo::raise_impl_error(
                        vm,
                        db,
                        None,
                        b"HY000",
                        Some("PDO_DBLIB: Failed to set version specified in connection string."),
                    );
                    return factory_failure(vm, &sh);
                }
            }
            None => {
                pdo::raise_impl_error(
                    vm,
                    db,
                    None,
                    b"HY000",
                    Some("PDO_DBLIB: Invalid version specified in connection string."),
                );
                return factory_failure(vm, &sh);
            }
        }
    }

    let user = username.clone().or_else(|| vars[6].clone());
    if let Some(u) = &user {
        let cu = CString::new(u.as_slice()).unwrap_or_default();
        if (unsafe { dbsetlname(login, cu.as_ptr(), DBSETUSER) }) == FAIL {
            return factory_failure(vm, &sh);
        }
    }
    let pass = password.clone().or_else(|| vars[7].clone());
    if let Some(p) = &pass {
        let cp = CString::new(p.as_slice()).unwrap_or_default();
        if (unsafe { dbsetlname(login, cp.as_ptr(), DBSETPWD) }) == FAIL {
            return factory_failure(vm, &sh);
        }
    }
    if let Some(charset) = vars[0].as_deref() {
        let cs = CString::new(charset).unwrap_or_default();
        unsafe { dbsetlname(login, cs.as_ptr(), DBSETCHARSET) };
    }
    if let Some(app) = vars[1].as_deref() {
        let ca = CString::new(app).unwrap_or_default();
        unsafe { dbsetlname(login, ca.as_ptr(), DBSETAPP) };
    }
    if let Some(dbname) = vars[3].as_deref() {
        let cd = CString::new(dbname).unwrap_or_default();
        if (unsafe { dbsetlname(login, cd.as_ptr(), DBSETDBNAME) }) == FAIL {
            return factory_failure(vm, &sh);
        }
    }
    let host = vars[2].clone().unwrap_or_else(|| b"127.0.0.1".to_vec());
    let chost = CString::new(host).unwrap_or_default();
    let link = unsafe { dbopen(login, chost.as_ptr(), 0) };
    sh.link.set(link);
    if link.is_null() {
        return factory_failure(vm, &sh);
    }
    // limit text/image from network, and allow double-quoted identifiers
    let textsize = c"2147483647";
    let quoted = c"1";
    unsafe {
        dbsetopt(link, DBTEXTSIZE, textsize.as_ptr(), -1);
        dbsetopt(link, DBQUOTEDIDENT, quoted.as_ptr(), -1);
    }
    sh.set_userdata();
    *db.driver.borrow_mut() = Some(Rc::new(DblibDriver { db: sh.clone() }) as Rc<dyn PdoDriver>);
    true
}

/// The factory's own exception when it gives up:
/// `SQLSTATE[%s] %s (severity %d)` with `dberr` as the code.
fn factory_failure(vm: &mut Vm, sh: &DblibDb) -> bool {
    let g = global_err_state();
    let dberrstr = g
        .dberrstr
        .as_deref()
        .map(|s| String::from_utf8_lossy(s).into_owned())
        .unwrap_or_else(|| "(null)".into());
    let sqlstate = String::from_utf8_lossy(g.sqlstate.as_deref().unwrap_or(b"")).into_owned();
    let msg = format!("SQLSTATE[{sqlstate}] {dberrstr} (severity {})", g.severity);
    let _ = sh;
    let ex = vm.new_exception(b"PDOException", msg.as_bytes(), g.dberr as i64);
    vm.throw(ex);
    false
}

impl ErrState {
    fn clone_state(&self) -> ErrState {
        ErrState {
            severity: self.severity,
            oserr: self.oserr,
            dberr: self.dberr,
            oserrstr: self.oserrstr.clone(),
            dberrstr: self.dberrstr.clone(),
            lastmsg: self.lastmsg.clone(),
            sqlstate: self.sqlstate.clone(),
        }
    }
}

fn attr_lval(options: &ZArray, idx: i64, def: i64) -> i64 {
    match options.get_int(idx) {
        Some(v) => to_long(&v.deref()),
        None => def,
    }
}

/// The `Pdo\Dblib` class: inherits every PDO handler and declares no methods of
/// its own (pdo_dblib.stub.php carries only constants).
pub static PDO_DBLIB: crate::builtins::BuiltinClass = crate::builtins::BuiltinClass {
    name: "pdo\\dblib",
    methods: &[],
    create: Some(pdo::create_db),
    no_new: false,
    no_clone: true,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

impl crate::object::NativeData for DblibDriver {
    fn trace(&self, visit: &mut dyn FnMut(&Zval)) {
        let _ = visit; // Native handles only; shared DB callbacks belong to the DB object.
    }
}

impl crate::object::NativeData for DblibStmt {
    fn trace(&self, visit: &mut dyn FnMut(&Zval)) {
        let _ = visit; // Native handles only; shared DB callbacks belong to the DB object.
    }
}
