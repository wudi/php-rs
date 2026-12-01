//! ext/pdo_sqlite (`sqlite_driver.c`, `sqlite_statement.c`): the PDO driver
//! boundary implemented over the same `libsqlite3-sys` bindings as
//! `sqlite3.rs`, plus the `Pdo\Sqlite` UDF/collation/authorizer surface.

#![allow(non_snake_case)]

use crate::args::Arguments as CallArgs;
use std::any::Any;
use std::cell::{Cell, RefCell};
use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_int, c_void};
use std::rc::{Rc, Weak};

use libsqlite3_sys as ffi;

use super::pdo::{self, Db, PdoDriver, PdoStmt, Stmt};
use super::{arg, has_arg, this_obj};
use crate::array::ZArray;
use crate::vm::Vm;
use crate::vm::ops::to_long;
use crate::zval::{ZRef, ZStr, Zval};

// libsqlite3-sys's bundled bindings predate 3.44, which added these.
unsafe extern "C" {
    fn sqlite3_stmt_explain(stmt: *mut ffi::sqlite3_stmt, mode: c_int) -> c_int;
    fn sqlite3_stmt_isexplain(stmt: *mut ffi::sqlite3_stmt) -> c_int;
    // HAVE_SQLITE3_COLUMN_TABLE_NAME (the system library exports it)
    fn sqlite3_column_table_name(stmt: *mut ffi::sqlite3_stmt, col: c_int) -> *const c_char;
}

const SQLITE_UTF8: c_int = 1;

/// `PDO_SQLITE_ATTR_*` (ext/pdo_sqlite/php_pdo_sqlite.h).
pub mod attr {
    pub const OPEN_FLAGS: i64 = 1000;
    pub const READONLY_STATEMENT: i64 = 1001;
    pub const EXTENDED_RESULT_CODES: i64 = 1002;
    pub const BUSY_STATEMENT: i64 = 1003;
    pub const EXPLAIN_STATEMENT: i64 = 1004;
    pub const TRANSACTION_MODE: i64 = 1005;
}

pub mod txn {
    pub const DEFERRED: i64 = 0;
    pub const IMMEDIATE: i64 = 1;
    pub const EXCLUSIVE: i64 = 2;
}

// ---- VM access for sqlite callbacks ------------------------------------------

thread_local! {
    /// The VM C callbacks (UDF, aggregate, collation, authorizer) report to;
    /// set around every call that can run user code and restored on the way out.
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

// ---- shared state ------------------------------------------------------------

struct FuncCb {
    func: Option<Zval>,
    step: Option<Zval>,
    fini: Option<Zval>,
    argc: c_int,
    name: CString,
}

struct CollCb {
    cmp: Zval,
    name: CString,
}

struct AggState {
    ctx: Option<Zval>,
    row: i64,
}

pub struct SqliteDb {
    db: Cell<*mut ffi::sqlite3>,
    /// `pdo_sqlite_error_info`
    err: RefCell<(i64, Vec<u8>)>,
    txn_mode: Cell<i64>,
    funcs: RefCell<Vec<Box<FuncCb>>>,
    collations: RefCell<Vec<Box<CollCb>>>,
    authorizer: RefCell<Option<Zval>>,
    owner: RefCell<Weak<Db>>,
    self_ref: RefCell<Weak<SqliteDb>>,
}

impl Drop for SqliteDb {
    fn drop(&mut self) {
        self.close_connection();
    }
}

impl SqliteDb {
    fn close_connection(&self) {
        self.clear_callbacks();
        let h = self.db.replace(std::ptr::null_mut());
        if !h.is_null() {
            unsafe { ffi::sqlite3_close_v2(h) };
        }
    }

    fn clear_callbacks(&self) {
        let h = self.db.get();
        if !h.is_null() {
            // delete the registered functions/collations before closing
            let funcs = std::mem::take(&mut *self.funcs.borrow_mut());
            for f in &funcs {
                unsafe {
                    ffi::sqlite3_create_function(
                        h,
                        f.name.as_ptr(),
                        f.argc,
                        SQLITE_UTF8,
                        std::ptr::null_mut(),
                        None,
                        None,
                        None,
                    );
                }
            }
            drop(funcs);
            let colls = std::mem::take(&mut *self.collations.borrow_mut());
            for c in &colls {
                unsafe {
                    ffi::sqlite3_create_collation(
                        h,
                        c.name.as_ptr(),
                        SQLITE_UTF8,
                        std::ptr::null_mut(),
                        None,
                    );
                }
            }
            drop(colls);
            unsafe { ffi::sqlite3_set_authorizer(h, None, std::ptr::null_mut()) };
        }
        self.authorizer.borrow_mut().take();
    }
}

pub struct SqliteStmt {
    db: Rc<SqliteDb>,
    stmt: Cell<*mut ffi::sqlite3_stmt>,
    done: Cell<bool>,
    pre_fetched: Cell<bool>,
    row_count: Cell<i64>,
}

impl Drop for SqliteStmt {
    fn drop(&mut self) {
        let s = self.stmt.get();
        if !s.is_null() {
            unsafe { ffi::sqlite3_finalize(s) };
            self.stmt.set(std::ptr::null_mut());
        }
    }
}

fn db_this(vm: &mut Vm) -> Option<(crate::object::ZObj, Rc<Db>)> {
    let o = this_obj(vm)?;
    let db = o.native::<pdo::DbObj, _>(|d| d.d.clone())?;
    Some((o, db))
}

fn cstr_bytes(p: *const c_char) -> Vec<u8> {
    if p.is_null() {
        Vec::new()
    } else {
        unsafe { CStr::from_ptr(p) }.to_bytes().to_vec()
    }
}

fn errmsg(h: *mut ffi::sqlite3) -> Vec<u8> {
    if h.is_null() {
        Vec::new()
    } else {
        cstr_bytes(unsafe { ffi::sqlite3_errmsg(h) })
    }
}

/// `_pdo_sqlite_error`: refresh the error info and record the SQLSTATE on the
/// connection (no stmt) or the statement.
fn record_error(sh: &SqliteDb, st: Option<&Stmt>) {
    let h = sh.db.get();
    let code = if h.is_null() {
        0
    } else {
        unsafe { ffi::sqlite3_errcode(h) }
    };
    let state: &[u8] = if code == ffi::SQLITE_OK {
        pdo::ERR_NONE
    } else {
        sqlstate(code)
    };
    if code != ffi::SQLITE_OK {
        *sh.err.borrow_mut() = (code as i64, errmsg(h));
    }
    match st {
        Some(s) => set_code(&s.error_code, state),
        None => {
            if let Some(db) = sh.owner.borrow().upgrade() {
                set_code(&db.error_code, state);
            }
        }
    }
}

fn set_code(slot: &RefCell<Vec<u8>>, code: &[u8]) {
    let mut c = slot.borrow_mut();
    c.clear();
    c.extend_from_slice(code);
}

/// The SQLSTATE `_pdo_sqlite_error` maps a primary result code to.
fn sqlstate(code: c_int) -> &'static [u8] {
    match code {
        ffi::SQLITE_NOTFOUND => b"42S02",
        ffi::SQLITE_INTERRUPT => b"01002",
        ffi::SQLITE_NOLFS => b"HYC00",
        ffi::SQLITE_TOOBIG => b"22001",
        ffi::SQLITE_CONSTRAINT => b"23000",
        _ => b"HY000",
    }
}

fn opt_lval(options: Option<&ZArray>, idx: i64, def: i64) -> i64 {
    match options.and_then(|o| o.get_int(idx)) {
        Some(v) => to_long(&v.deref()),
        None => def,
    }
}

fn open_basedir_set(vm: &Vm) -> bool {
    vm.ini
        .get(ZStr::from("open_basedir").as_bytes())
        .is_some_and(|s| !s.as_bytes().is_empty())
}

/// `make_filename_safe`: `Err(Some(warning))` carries the open_basedir
/// violation text the caller chains as the previous exception.
fn make_filename_safe(vm: &mut Vm, filename: &[u8]) -> Result<Vec<u8>, Option<String>> {
    if !filename.is_empty() && filename.len() >= 5 && filename[..5].eq_ignore_ascii_case(b"file:") {
        if open_basedir_set(vm) {
            return Err(None);
        }
        return Ok(filename.to_vec());
    }
    if !filename.is_empty() && filename != b":memory:" {
        let Some(full) = super::fs::expand_filepath(vm, filename, None) else {
            return Err(None);
        };
        if let Some(msg) = super::fs::open_basedir_violation(vm, &full) {
            return Err(Some(msg));
        }
        return Ok(full);
    }
    Ok(filename.to_vec())
}

// ---- PDO connection ----------------------------------------------------------

/// `pdo_sqlite_handle_factory`.
pub fn open(
    vm: &mut Vm,
    db: &Rc<Db>,
    filename: &[u8],
    _username: &Option<Vec<u8>>,
    _password: &Option<Vec<u8>>,
    options: Option<&ZArray>,
) -> bool {
    let path = match make_filename_safe(vm, filename) {
        Ok(p) => p,
        Err(prev) => {
            let msg = format!(
                "open_basedir prohibits opening {}",
                String::from_utf8_lossy(filename)
            );
            let ex = vm.new_exception(b"PDOException", msg.as_bytes(), 0);
            if let Some(p) = prev {
                let prev_ex = vm.new_exception(b"PDOException", p.as_bytes(), 0);
                crate::vm::errors::set_previous(&ex, &prev_ex);
            }
            vm.throw(ex);
            return false;
        }
    };
    let mut flags = opt_lval(
        options,
        attr::OPEN_FLAGS,
        (ffi::SQLITE_OPEN_READWRITE | ffi::SQLITE_OPEN_CREATE) as i64,
    ) as c_int;
    if !open_basedir_set(vm) {
        flags |= ffi::SQLITE_OPEN_URI;
    }
    let sh = Rc::new(SqliteDb {
        db: Cell::new(std::ptr::null_mut()),
        err: RefCell::new((0, Vec::new())),
        txn_mode: Cell::new(txn::DEFERRED),
        funcs: RefCell::new(Vec::new()),
        collations: RefCell::new(Vec::new()),
        authorizer: RefCell::new(None),
        owner: RefCell::new(Rc::downgrade(db)),
        self_ref: RefCell::new(Weak::new()),
    });
    *sh.self_ref.borrow_mut() = Rc::downgrade(&sh);
    let cpath = CString::new(path).unwrap_or_default();
    let mut handle: *mut ffi::sqlite3 = std::ptr::null_mut();
    let rc = unsafe { ffi::sqlite3_open_v2(cpath.as_ptr(), &mut handle, flags, std::ptr::null()) };
    sh.db.set(handle);
    if rc != ffi::SQLITE_OK {
        record_error(&sh, None);
        let (errcode, msg) = sh.err.borrow().clone();
        pdo::throw_pdo_exception(vm, sqlstate(rc), errcode, &msg);
        unsafe { ffi::sqlite3_close_v2(handle) };
        sh.db.set(std::ptr::null_mut());
        return false;
    }
    unsafe {
        ffi::sqlite3_set_authorizer(
            handle,
            Some(authorizer_cb),
            Rc::as_ptr(&sh) as *const SqliteDb as *mut c_void,
        );
    }
    let timeout = opt_lval(options, pdo::attr::TIMEOUT, 60);
    unsafe { ffi::sqlite3_busy_timeout(handle, (timeout * 1000) as c_int) };
    *db.driver.borrow_mut() = Some(Rc::new(SqliteDriver { sh: sh.clone() }) as Rc<dyn PdoDriver>);
    true
}

/// The `pdo_dbh_methods` holder. All state lives in the shared `SqliteDb`.
pub struct SqliteDriver {
    sh: Rc<SqliteDb>,
}

impl PdoDriver for SqliteDriver {
    fn request_shutdown(&self) {
        self.sh.clear_callbacks();
    }

    fn driver_name(&self) -> &'static str {
        "sqlite"
    }

    fn check_liveness(&self) -> bool {
        !self.sh.db.get().is_null()
    }

    fn close_connection(&self) {
        self.sh.close_connection();
    }

    fn prepare(&self, vm: &mut Vm, sql: &[u8], st: &Stmt) -> bool {
        let _g = enter(vm);
        let sql_c = CString::new(sql).unwrap_or_default();
        let mut handle: *mut ffi::sqlite3_stmt = std::ptr::null_mut();
        let rc = unsafe {
            ffi::sqlite3_prepare_v2(
                self.sh.db.get(),
                sql_c.as_ptr(),
                sql.len() as c_int,
                &mut handle,
                std::ptr::null_mut(),
            )
        };
        if rc != ffi::SQLITE_OK {
            record_error(&self.sh, None);
            return false;
        }
        *st.driver.borrow_mut() = Some(Rc::new(SqliteStmt {
            db: self.sh.clone(),
            stmt: Cell::new(handle),
            done: Cell::new(false),
            pre_fetched: Cell::new(false),
            row_count: Cell::new(0),
        }) as Rc<dyn PdoStmt>);
        true
    }

    fn do_query(&self, vm: &mut Vm, sql: &[u8]) -> Option<i64> {
        let _g = enter(vm);
        let sql_c = CString::new(sql).unwrap_or_default();
        let rc = unsafe {
            ffi::sqlite3_exec(
                self.sh.db.get(),
                sql_c.as_ptr(),
                None,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        if rc != ffi::SQLITE_OK {
            record_error(&self.sh, None);
            return None;
        }
        Some(unsafe { ffi::sqlite3_changes(self.sh.db.get()) } as i64)
    }

    fn last_insert_id(&self, _name: Option<&[u8]>) -> Option<Vec<u8>> {
        let id = unsafe { ffi::sqlite3_last_insert_rowid(self.sh.db.get()) };
        Some(id.to_string().into_bytes())
    }

    fn quote(&self, vm: &mut Vm, s: &[u8], _typ: i64) -> Option<Vec<u8>> {
        if s.contains(&0) {
            let db = self.sh.owner.borrow().upgrade()?;
            if db.error_mode.get() == pdo::errmode::EXCEPTION {
                let ex = vm.new_exception(
                    b"PDOException",
                    b"SQLite PDO::quote does not support null bytes",
                    0,
                );
                vm.throw(ex);
            } else if db.error_mode.get() == pdo::errmode::WARNING {
                vm.warn("SQLite PDO::quote does not support null bytes");
            }
            return None;
        }
        let mut out = Vec::with_capacity(s.len() * 2 + 3);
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

    fn begin(&self, vm: &mut Vm) -> bool {
        let _g = enter(vm);
        let sql: &[u8] = match self.sh.txn_mode.get() {
            txn::IMMEDIATE => b"BEGIN IMMEDIATE TRANSACTION",
            txn::EXCLUSIVE => b"BEGIN EXCLUSIVE TRANSACTION",
            _ => b"BEGIN DEFERRED TRANSACTION",
        };
        let sql_c = CString::new(sql).unwrap_or_default();
        let rc = unsafe {
            ffi::sqlite3_exec(
                self.sh.db.get(),
                sql_c.as_ptr(),
                None,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        if rc != ffi::SQLITE_OK {
            record_error(&self.sh, None);
            return false;
        }
        true
    }

    fn commit(&self, vm: &mut Vm) -> bool {
        self.exec_simple(vm, b"COMMIT")
    }

    fn rollback(&self, vm: &mut Vm) -> bool {
        self.exec_simple(vm, b"ROLLBACK")
    }

    fn rollback_on_close(&self) {
        let h = self.sh.db.get();
        if !h.is_null() {
            let sql = CString::new("ROLLBACK").unwrap_or_default();
            unsafe {
                ffi::sqlite3_exec(
                    h,
                    sql.as_ptr(),
                    None,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                )
            };
        }
    }

    fn in_transaction(&self) -> bool {
        let h = self.sh.db.get();
        !h.is_null() && unsafe { ffi::sqlite3_get_autocommit(h) } == 0
    }

    fn get_attribute(&self, _vm: &mut Vm, attr: i64) -> Option<Zval> {
        match attr {
            pdo::attr::CLIENT_VERSION | pdo::attr::SERVER_VERSION => {
                let v = cstr_bytes(unsafe { ffi::sqlite3_libversion() });
                Some(Zval::Str(ZStr::new(v)))
            }
            attr::TRANSACTION_MODE => Some(Zval::Long(self.sh.txn_mode.get())),
            _ => None,
        }
    }

    fn set_attribute(&self, vm: &mut Vm, attr: i64, v: &Zval) -> bool {
        match attr {
            pdo::attr::TIMEOUT => {
                let Some(l) = long_attr(vm, v) else {
                    return false;
                };
                unsafe { ffi::sqlite3_busy_timeout(self.sh.db.get(), (l * 1000) as c_int) };
                true
            }
            attr::EXTENDED_RESULT_CODES => {
                let Some(l) = long_attr(vm, v) else {
                    return false;
                };
                unsafe { ffi::sqlite3_extended_result_codes(self.sh.db.get(), l as c_int) };
                true
            }
            attr::TRANSACTION_MODE => {
                let Some(l) = long_attr(vm, v) else {
                    return false;
                };
                if (txn::DEFERRED..=txn::EXCLUSIVE).contains(&l) {
                    self.sh.txn_mode.set(l);
                    true
                } else {
                    false
                }
            }
            _ => false,
        }
    }

    fn fetch_err(&self) -> Option<(i64, Vec<u8>)> {
        let e = self.sh.err.borrow();
        if e.0 != 0 {
            Some((e.0, e.1.clone()))
        } else {
            None
        }
    }

    fn as_any(&self) -> &dyn Any {
        &*self.sh
    }
}

impl SqliteDriver {
    fn exec_simple(&self, vm: &mut Vm, sql: &[u8]) -> bool {
        let _g = enter(vm);
        let sql_c = CString::new(sql).unwrap_or_default();
        let rc = unsafe {
            ffi::sqlite3_exec(
                self.sh.db.get(),
                sql_c.as_ptr(),
                None,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        if rc != ffi::SQLITE_OK {
            record_error(&self.sh, None);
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

// ---- PDOStatement ------------------------------------------------------------

impl SqliteStmt {
    fn bind_params(&self, vm: &mut Vm, st: &Stmt) -> bool {
        // `dispatch_param_event(EXEC_PRE)`: hold `in_param_event` while a
        // param `__toString()` may call bind/execute/closeCursor. The flag
        // clears on every return, including a panic inside the conversion.
        struct Clear<'a>(&'a Cell<bool>);
        impl Drop for Clear<'_> {
            fn drop(&mut self) {
                self.0.set(false);
            }
        }
        st.in_param_event.set(true);
        let _clear = Clear(&st.in_param_event);
        self.bind_params_inner(vm, st)
    }

    fn bind_params_inner(&self, vm: &mut Vm, st: &Stmt) -> bool {
        let stmt = self.stmt.get();
        // a param __toString() may rebind: iterate a copy, not the live list
        let params = st.params.borrow().clone();
        for p in params.iter() {
            if !p.is_param {
                continue;
            }
            let mut paramno = p.paramno;
            if paramno == -1 {
                let Some(name) = &p.name else { continue };
                let cname = CString::new(name.as_slice()).unwrap_or_default();
                paramno =
                    unsafe { ffi::sqlite3_bind_parameter_index(stmt, cname.as_ptr()) } as i64 - 1;
            }
            let number = paramno as c_int + 1;
            let value = p.value.clone();
            let target = match &value {
                Zval::Ref(r) => r.get(),
                v => v.clone(),
            };
            let ty = p.param_type & 0xff;
            let ok = match ty {
                pdo::param::STMT => return false,
                pdo::param::NULL => {
                    (unsafe { ffi::sqlite3_bind_null(stmt, number) }) == ffi::SQLITE_OK
                }
                pdo::param::INT | pdo::param::BOOL => {
                    if target.is_null() {
                        (unsafe { ffi::sqlite3_bind_null(stmt, number) }) == ffi::SQLITE_OK
                    } else {
                        let n = to_long(&target);
                        if let Zval::Ref(r) = &value {
                            r.set(Zval::Long(n));
                        }
                        (unsafe { ffi::sqlite3_bind_int64(stmt, number, n) }) == ffi::SQLITE_OK
                    }
                }
                pdo::param::LOB => {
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
                                if let Zval::Ref(r) = &value {
                                    r.set(Zval::Str(ZStr::new(data.clone())));
                                }
                                (unsafe {
                                    ffi::sqlite3_bind_blob(
                                        stmt,
                                        number,
                                        data.as_ptr() as *const c_void,
                                        data.len() as c_int,
                                        ffi::SQLITE_TRANSIENT(),
                                    )
                                }) == ffi::SQLITE_OK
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
                    } else if target.is_null() {
                        (unsafe { ffi::sqlite3_bind_null(stmt, number) }) == ffi::SQLITE_OK
                    } else {
                        let Some(s) = vm.to_zstr(&target) else {
                            return false;
                        };
                        if let Zval::Ref(r) = &value {
                            r.set(Zval::Str(s.clone()));
                        }
                        (unsafe {
                            ffi::sqlite3_bind_blob(
                                stmt,
                                number,
                                s.as_bytes().as_ptr() as *const c_void,
                                s.as_bytes().len() as c_int,
                                ffi::SQLITE_TRANSIENT(),
                            )
                        }) == ffi::SQLITE_OK
                    }
                }
                _ => {
                    if target.is_null() {
                        (unsafe { ffi::sqlite3_bind_null(stmt, number) }) == ffi::SQLITE_OK
                    } else {
                        let Some(s) = vm.to_zstr(&target) else {
                            return false;
                        };
                        if let Zval::Ref(r) = &value {
                            r.set(Zval::Str(s.clone()));
                        }
                        (unsafe {
                            ffi::sqlite3_bind_text(
                                stmt,
                                number,
                                s.as_bytes().as_ptr() as *const c_char,
                                s.as_bytes().len() as c_int,
                                ffi::SQLITE_TRANSIENT(),
                            )
                        }) == ffi::SQLITE_OK
                    }
                }
            };
            if !ok {
                drop(params);
                record_error(&self.db, Some(st));
                return false;
            }
        }
        true
    }

    fn column(&self, col: c_int) -> Zval {
        let stmt = self.stmt.get();
        unsafe {
            match ffi::sqlite3_column_type(stmt, col) {
                ffi::SQLITE_INTEGER => Zval::Long(ffi::sqlite3_column_int64(stmt, col)),
                ffi::SQLITE_FLOAT => Zval::Double(ffi::sqlite3_column_double(stmt, col)),
                ffi::SQLITE_NULL => Zval::Null,
                ffi::SQLITE_BLOB => {
                    let p = ffi::sqlite3_column_blob(stmt, col);
                    let n = ffi::sqlite3_column_bytes(stmt, col);
                    if p.is_null() {
                        Zval::Str(ZStr::empty())
                    } else {
                        Zval::Str(ZStr::new(
                            std::slice::from_raw_parts(p as *const u8, n as usize).to_vec(),
                        ))
                    }
                }
                _ => {
                    let p = ffi::sqlite3_column_text(stmt, col);
                    let n = ffi::sqlite3_column_bytes(stmt, col);
                    if p.is_null() {
                        Zval::Str(ZStr::empty())
                    } else {
                        Zval::Str(ZStr::new(
                            std::slice::from_raw_parts(p as *const u8, n as usize).to_vec(),
                        ))
                    }
                }
            }
        }
    }
}

impl PdoStmt for SqliteStmt {
    fn execute(&self, vm: &mut Vm, st: &Stmt) -> bool {
        let _g = enter(vm);
        let handle = self.stmt.get();
        if st.executed.get() && !self.done.get() {
            unsafe { ffi::sqlite3_reset(handle) };
        }
        self.done.set(false);
        if !self.bind_params(vm, st) {
            return false;
        }
        match unsafe { ffi::sqlite3_step(handle) } {
            ffi::SQLITE_ROW => {
                self.pre_fetched.set(true);
                pdo::set_column_count(st, unsafe { ffi::sqlite3_data_count(handle) } as i64);
                true
            }
            ffi::SQLITE_DONE => {
                pdo::set_column_count(st, unsafe { ffi::sqlite3_column_count(handle) } as i64);
                let n = unsafe { ffi::sqlite3_changes(self.db.db.get()) } as i64;
                st.row_count.set(n);
                self.row_count.set(n);
                unsafe { ffi::sqlite3_reset(handle) };
                self.done.set(true);
                true
            }
            _ => {
                unsafe { ffi::sqlite3_reset(handle) };
                record_error(&self.db, Some(st));
                false
            }
        }
    }

    fn fetch(&self, vm: &mut Vm, st: &Stmt) -> Option<Vec<Zval>> {
        let _g = enter(vm);
        let handle = self.stmt.get();
        if handle.is_null() {
            return None;
        }
        if self.pre_fetched.get() {
            self.pre_fetched.set(false);
        } else {
            if self.done.get() {
                return None;
            }
            match unsafe { ffi::sqlite3_step(handle) } {
                ffi::SQLITE_ROW => {}
                ffi::SQLITE_DONE => {
                    self.done.set(true);
                    unsafe { ffi::sqlite3_reset(handle) };
                    return None;
                }
                _ => {
                    unsafe { ffi::sqlite3_reset(handle) };
                    record_error(&self.db, Some(st));
                    return None;
                }
            }
        }
        let n = unsafe { ffi::sqlite3_data_count(handle) };
        let mut row = Vec::with_capacity(n.max(0) as usize);
        for i in 0..n {
            row.push(self.column(i));
        }
        Some(row)
    }

    fn describe(&self, col: usize) -> Option<ZStr> {
        let n = unsafe { ffi::sqlite3_column_count(self.stmt.get()) };
        if col as c_int >= n {
            return None;
        }
        let p = unsafe { ffi::sqlite3_column_name(self.stmt.get(), col as c_int) };
        Some(ZStr::new(cstr_bytes(p)))
    }

    fn column_count(&self) -> i64 {
        (unsafe { ffi::sqlite3_column_count(self.stmt.get()) }) as i64
    }

    fn row_count(&self) -> i64 {
        self.row_count.get()
    }

    fn close_cursor(&self) {
        let h = self.stmt.get();
        if !h.is_null() {
            unsafe { ffi::sqlite3_reset(h) };
        }
    }

    fn column_meta(&self, _vm: &mut Vm, st: &Stmt, col: usize) -> Option<ZArray> {
        let handle = self.stmt.get();
        if handle.is_null() || !st.executed.get() {
            return None;
        }
        if col as c_int >= unsafe { ffi::sqlite3_column_count(handle) } {
            record_error(&self.db, Some(st));
            return None;
        }
        let mut a = ZArray::new();
        let mut flags = ZArray::new();
        match unsafe { ffi::sqlite3_column_type(handle, col as c_int) } {
            ffi::SQLITE_NULL => {
                a.set(crate::array::Key::from("native_type"), Zval::from("null"));
                a.set(
                    crate::array::Key::from("pdo_type"),
                    Zval::Long(pdo::param::NULL),
                );
            }
            ffi::SQLITE_FLOAT => {
                a.set(crate::array::Key::from("native_type"), Zval::from("double"));
                a.set(
                    crate::array::Key::from("pdo_type"),
                    Zval::Long(pdo::param::STR),
                );
            }
            ffi::SQLITE_BLOB | ffi::SQLITE3_TEXT => {
                if unsafe { ffi::sqlite3_column_type(handle, col as c_int) } == ffi::SQLITE_BLOB {
                    flags.push(Zval::from("blob"));
                }
                a.set(crate::array::Key::from("native_type"), Zval::from("string"));
                a.set(
                    crate::array::Key::from("pdo_type"),
                    Zval::Long(pdo::param::STR),
                );
            }
            ffi::SQLITE_INTEGER => {
                a.set(
                    crate::array::Key::from("native_type"),
                    Zval::from("integer"),
                );
                a.set(
                    crate::array::Key::from("pdo_type"),
                    Zval::Long(pdo::param::INT),
                );
            }
            _ => {}
        }
        let decl = unsafe { ffi::sqlite3_column_decltype(handle, col as c_int) };
        if !decl.is_null() {
            a.set(
                crate::array::Key::from("sqlite:decl_type"),
                Zval::Str(ZStr::new(cstr_bytes(decl))),
            );
        }
        let table = unsafe { sqlite3_column_table_name(handle, col as c_int) };
        if !table.is_null() {
            a.set(
                crate::array::Key::from("table"),
                Zval::Str(ZStr::new(cstr_bytes(table))),
            );
        }
        a.set(crate::array::Key::from("flags"), Zval::arr(flags));
        Some(a)
    }

    fn get_attribute(&self, vm: &mut Vm, attr: i64) -> Option<Zval> {
        let h = self.stmt.get();
        match attr {
            attr::READONLY_STATEMENT => Some(Zval::Bool(
                !h.is_null() && unsafe { ffi::sqlite3_stmt_readonly(h) } != 0,
            )),
            attr::BUSY_STATEMENT => Some(Zval::Bool(
                !h.is_null() && unsafe { ffi::sqlite3_stmt_busy(h) } != 0,
            )),
            attr::EXPLAIN_STATEMENT => {
                if h.is_null() {
                    return None;
                }
                Some(Zval::Long(unsafe { sqlite3_stmt_isexplain(h) } as i64))
            }
            _ => {
                let _ = vm;
                None
            }
        }
    }

    fn set_attribute(&self, vm: &mut Vm, attr: i64, v: &Zval) -> bool {
        if attr != attr::EXPLAIN_STATEMENT {
            return false;
        }
        let Zval::Long(mode) = v.deref() else {
            vm.type_error(format!(
                "explain mode must be of type int, {} given",
                v.deref().value_name()
            ));
            return false;
        };
        if !(0..=2).contains(&mode) {
            vm.value_error("explain mode must be one of the Pdo\\Sqlite::EXPLAIN_MODE_* constants");
            return false;
        }
        let h = self.stmt.get();
        h.is_null() || (unsafe { sqlite3_stmt_explain(h, mode as c_int) }) == ffi::SQLITE_OK
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

// ---- UDF / collation / authorizer callbacks ----------------------------------

unsafe fn value_to_zval(v: *mut ffi::sqlite3_value) -> Zval {
    if v.is_null() {
        return Zval::Null;
    }
    unsafe {
        match ffi::sqlite3_value_type(v) {
            ffi::SQLITE_INTEGER => Zval::Long(ffi::sqlite3_value_int64(v)),
            ffi::SQLITE_FLOAT => Zval::Double(ffi::sqlite3_value_double(v)),
            ffi::SQLITE_NULL => Zval::Null,
            _ => {
                let p = ffi::sqlite3_value_text(v);
                let n = ffi::sqlite3_value_bytes(v) as usize;
                if p.is_null() {
                    Zval::Str(ZStr::empty())
                } else {
                    Zval::Str(ZStr::new(
                        std::slice::from_raw_parts(p as *const u8, n).to_vec(),
                    ))
                }
            }
        }
    }
}

unsafe fn agg_context(ctx: *mut ffi::sqlite3_context) -> *mut *mut AggState {
    unsafe {
        ffi::sqlite3_aggregate_context(ctx, std::mem::size_of::<*mut AggState>() as c_int)
            as *mut *mut AggState
    }
}

/// `do_callback` for scalars and aggregates.
unsafe fn do_callback(
    f: &mut FuncCb,
    argc: c_int,
    argv: *mut *mut ffi::sqlite3_value,
    ctx: *mut ffi::sqlite3_context,
    is_agg: bool,
) {
    let finishing = argv.is_null();
    let cb = if is_agg && finishing {
        f.fini.clone()
    } else if is_agg {
        f.step.clone()
    } else {
        f.func.clone()
    };
    let Some(cb) = cb else { return };
    let mut zargs: Vec<Zval> = Vec::with_capacity(argc as usize + 2);
    let agg = if is_agg {
        let a = unsafe { agg_context(ctx) };
        if a.is_null() {
            return;
        }
        if unsafe { *a }.is_null() {
            unsafe { *a = Box::into_raw(Box::new(AggState { ctx: None, row: 0 })) };
        }
        let st = unsafe { &mut **a };
        st.row += 1;
        // the aggregate context is passed as a reference (ZVAL_NEW_REF)
        let ctx_ref = st
            .ctx
            .get_or_insert_with(|| Zval::Ref(ZRef::new(Zval::Null)))
            .clone();
        zargs.push(ctx_ref);
        zargs.push(Zval::Long(st.row));
        Some(a)
    } else {
        None
    };
    for i in 0..argc {
        zargs.push(unsafe { value_to_zval(*argv.add(i as usize)) });
    }
    let ret = with_vm(|vm| vm.call_value(&cb, zargs));
    let ret = ret.unwrap_or(None);
    if !is_agg || finishing {
        match &ret {
            None => unsafe {
                ffi::sqlite3_result_error(ctx, c"failed to invoke callback".as_ptr(), 0)
            },
            Some(v) => match v {
                Zval::Long(l) => unsafe { ffi::sqlite3_result_int64(ctx, *l) },
                Zval::Null => unsafe { ffi::sqlite3_result_null(ctx) },
                Zval::Double(d) => unsafe { ffi::sqlite3_result_double(ctx, *d) },
                other => {
                    let s = with_vm(|vm| {
                        let _ = vm;
                        vm.to_zstr(other)
                    })
                    .flatten();
                    if let Some(s) = s {
                        unsafe {
                            ffi::sqlite3_result_text(
                                ctx,
                                s.as_bytes().as_ptr() as *const c_char,
                                s.as_bytes().len() as c_int,
                                ffi::SQLITE_TRANSIENT(),
                            );
                        }
                    }
                }
            },
        }
        if let Some(a) = agg {
            let boxed = unsafe { Box::from_raw(*a) };
            unsafe { *a = std::ptr::null_mut() };
            drop(boxed);
        }
    } else if let Some(a) = agg {
        // step: the return value is stored into the shared context reference
        if let Some(v) = ret {
            match unsafe { &*(*a) }.ctx.as_ref() {
                Some(Zval::Ref(r)) => {
                    r.set(v);
                }
                _ => unsafe { (**a).ctx = Some(v) },
            }
        }
    }
}

unsafe extern "C" fn func_cb(
    ctx: *mut ffi::sqlite3_context,
    argc: c_int,
    argv: *mut *mut ffi::sqlite3_value,
) {
    let p = unsafe { ffi::sqlite3_user_data(ctx) } as *mut FuncCb;
    if !p.is_null() {
        unsafe { do_callback(&mut *p, argc, argv, ctx, false) };
    }
}

unsafe extern "C" fn step_cb(
    ctx: *mut ffi::sqlite3_context,
    argc: c_int,
    argv: *mut *mut ffi::sqlite3_value,
) {
    let p = unsafe { ffi::sqlite3_user_data(ctx) } as *mut FuncCb;
    if !p.is_null() {
        unsafe { do_callback(&mut *p, argc, argv, ctx, true) };
    }
}

unsafe extern "C" fn final_cb(ctx: *mut ffi::sqlite3_context) {
    let p = unsafe { ffi::sqlite3_user_data(ctx) } as *mut FuncCb;
    if !p.is_null() {
        unsafe { do_callback(&mut *p, 0, std::ptr::null_mut(), ctx, true) };
    }
}

extern "C" fn collation_cb(
    arg: *mut c_void,
    len1: c_int,
    s1: *const c_void,
    len2: c_int,
    s2: *const c_void,
) -> c_int {
    let c = arg as *const CollCb;
    if c.is_null() {
        return 0;
    }
    let c = unsafe { &*c };
    let a = Zval::Str(ZStr::new(unsafe {
        std::slice::from_raw_parts(s1 as *const u8, len1 as usize).to_vec()
    }));
    let b = Zval::Str(ZStr::new(unsafe {
        std::slice::from_raw_parts(s2 as *const u8, len2 as usize).to_vec()
    }));
    let ret = with_vm(|vm| vm.call_value(&c.cmp, vec![a, b]));
    match ret.unwrap_or(None) {
        Some(Zval::Long(l)) => {
            if l > 0 {
                1
            } else if l < 0 {
                -1
            } else {
                0
            }
        }
        Some(other) => {
            with_vm(|vm| {
                let name = vm.current_function_name();
                vm.type_error(format!(
                    "{name}(): Return value of the collation callback must be of type int, {} returned",
                    other.value_name()
                ));
            });
            0
        }
        None => 0,
    }
}

extern "C" fn authorizer_cb(
    arg: *mut c_void,
    access_type: c_int,
    a1: *const c_char,
    a2: *const c_char,
    a3: *const c_char,
    a4: *const c_char,
) -> c_int {
    if arg.is_null() {
        return ffi::SQLITE_OK;
    }
    let sh = unsafe { &*(arg as *const SqliteDb) };
    // the open_basedir ATTACH check runs before the user callback
    // (sqlite_driver.c:839)
    if open_basedir_set_opt() && access_type == ffi::SQLITE_ATTACH {
        let name = if a1.is_null() {
            None
        } else {
            Some(cstr_bytes(a1))
        };
        let ok = with_vm(|vm| match &name {
            // a NULL filename cannot be checked: deny (make_filename_safe)
            None => false,
            Some(n) if n.len() >= 5 && n[..5].eq_ignore_ascii_case(b"file:") => {
                !open_basedir_set(vm)
            }
            Some(n) => make_filename_safe(vm, n).is_ok(),
        })
        .unwrap_or(false);
        if !ok {
            return ffi::SQLITE_DENY;
        }
    }
    let cb = sh.authorizer.borrow().clone();
    let Some(cb) = cb else {
        return ffi::SQLITE_OK;
    };
    let opt = |p: *const c_char| -> Zval {
        if p.is_null() {
            Zval::Null
        } else {
            Zval::Str(ZStr::new(cstr_bytes(p)))
        }
    };
    let args = vec![
        Zval::Long(access_type as i64),
        opt(a1),
        opt(a2),
        opt(a3),
        opt(a4),
    ];
    let ret = with_vm(|vm| {
        let r = vm.call_value(&cb, args);
        match r {
            None => None,
            Some(Zval::Long(l)) => Some(l),
            Some(other) => {
                let name = vm.current_function_name();
                vm.type_error(format!(
                    "{name}(): Return value of the authorizer callback must be of type int, {} returned",
                    other.value_name()
                ));
                None
            }
        }
    });
    match ret.unwrap_or(None) {
        Some(l)
            if l == ffi::SQLITE_OK as i64
                || l == ffi::SQLITE_IGNORE as i64
                || l == ffi::SQLITE_DENY as i64 =>
        {
            l as c_int
        }
        Some(_) => {
            with_vm(|vm| {
                let name = vm.current_function_name();
                vm.value_error(format!(
                    "{name}(): Return value of the authorizer callback must be one of Pdo\\Sqlite::OK, Pdo\\Sqlite::DENY, or Pdo\\Sqlite::IGNORE"
                ));
            });
            ffi::SQLITE_DENY
        }
        None => ffi::SQLITE_DENY,
    }
}

fn open_basedir_set_opt() -> bool {
    with_vm(|vm| open_basedir_set(vm)).unwrap_or(false)
}

// ---- Pdo\Sqlite and PDO::sqlite* methods -------------------------------------

fn sqlite_this(vm: &mut Vm) -> Option<(Rc<Db>, Rc<SqliteDb>)> {
    let (o, db) = db_this(vm)?;
    if db.driver.borrow().is_none() {
        vm.throw_error(
            "Error",
            format!("{} object is uninitialized", o.ce().name.to_string_lossy()),
        );
        return None;
    }
    let sh = sqlite_handle(&db)?;
    Some((db, sh))
}

fn sqlite_handle(db: &Rc<Db>) -> Option<Rc<SqliteDb>> {
    let d = db.driver()?;
    // the driver's sole state: recover an owned handle through its own weak
    // self-reference (the UDF trampolines need the Rc)
    let sh = d.as_any().downcast_ref::<SqliteDb>()?;
    sh.self_ref.borrow().upgrade()
}

/// `pdo_sqlite_create_function_internal`.
/// Freeze a callable with the registering scope, as `zend_fcc` does, so a
/// private method stays callable from sqlite.
fn scoped_callable(vm: &mut Vm, cb: Zval) -> Zval {
    if matches!(&cb, Zval::Obj(o) if o.ce().lcname.as_bytes() == b"closure") {
        return cb;
    }
    let fi = vm.caller_frame_idx();
    match vm.callable_to_call(fi, &cb, false) {
        // only a restricted method needs the frozen scope; a public one is
        // callable as it stands (and a Closure object would use an object handle)
        Some(c)
            if c.func.visibility() & (crate::func::acc::PRIVATE | crate::func::acc::PROTECTED)
                != 0 =>
        {
            vm.closure_from_call(c).map(Zval::Obj).unwrap_or(cb)
        }
        _ => cb,
    }
}

pub fn create_function(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_db, sh)) = sqlite_this(vm) else {
        return Zval::Null;
    };
    let name = vm.zval_to_bytes_silent(&arg(args, 0));
    let cb = scoped_callable(vm, arg(args, 1));
    let argc = if has_arg(args, 2) {
        to_long(&arg(args, 2).deref())
    } else {
        -1
    };
    let flags = if has_arg(args, 3) {
        to_long(&arg(args, 3).deref())
    } else {
        0
    };
    let cname = CString::new(name).unwrap_or_default();
    let mut f = Box::new(FuncCb {
        func: Some(cb),
        step: None,
        fini: None,
        argc: argc as c_int,
        name: cname,
    });
    let rc = unsafe {
        ffi::sqlite3_create_function(
            sh.db.get(),
            f.name.as_ptr(),
            f.argc,
            (flags as c_int) | SQLITE_UTF8,
            &mut *f as *mut FuncCb as *mut c_void,
            Some(func_cb),
            None,
            None,
        )
    };
    if rc != ffi::SQLITE_OK {
        record_error(&sh, None);
        return Zval::Bool(false);
    }
    sh.funcs.borrow_mut().push(f);
    Zval::Bool(true)
}

/// `pdo_sqlite_create_aggregate_internal`.
pub fn create_aggregate(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_db, sh)) = sqlite_this(vm) else {
        return Zval::Null;
    };
    let name = vm.zval_to_bytes_silent(&arg(args, 0));
    let step = scoped_callable(vm, arg(args, 1));
    let fini = scoped_callable(vm, arg(args, 2));
    let argc = if has_arg(args, 3) {
        to_long(&arg(args, 3).deref())
    } else {
        -1
    };
    let cname = CString::new(name).unwrap_or_default();
    let mut f = Box::new(FuncCb {
        func: None,
        step: Some(step),
        fini: Some(fini),
        argc: argc as c_int,
        name: cname,
    });
    let rc = unsafe {
        ffi::sqlite3_create_function(
            sh.db.get(),
            f.name.as_ptr(),
            f.argc,
            SQLITE_UTF8,
            &mut *f as *mut FuncCb as *mut c_void,
            None,
            Some(step_cb),
            Some(final_cb),
        )
    };
    if rc != ffi::SQLITE_OK {
        record_error(&sh, None);
        return Zval::Bool(false);
    }
    sh.funcs.borrow_mut().push(f);
    Zval::Bool(true)
}

/// `pdo_sqlite_create_collation_internal`.
pub fn create_collation(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_db, sh)) = sqlite_this(vm) else {
        return Zval::Null;
    };
    let name = vm.zval_to_bytes_silent(&arg(args, 0));
    let cb = scoped_callable(vm, arg(args, 1));
    let cname = CString::new(name).unwrap_or_default();
    let mut c = Box::new(CollCb {
        cmp: cb,
        name: cname,
    });
    let rc = unsafe {
        ffi::sqlite3_create_collation(
            sh.db.get(),
            c.name.as_ptr(),
            SQLITE_UTF8,
            &mut *c as *mut CollCb as *mut c_void,
            Some(collation_cb),
        )
    };
    if rc != ffi::SQLITE_OK {
        record_error(&sh, None);
        return Zval::Bool(false);
    }
    sh.collations.borrow_mut().push(c);
    Zval::Bool(true)
}

pub fn set_authorizer(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_db, sh)) = sqlite_this(vm) else {
        return Zval::Null;
    };
    let v = arg(args, 0);
    let cb = match v.deref() {
        Zval::Null => None,
        _ if vm.is_callable(&v, None) => Some(scoped_callable(vm, v)),
        _ => {
            vm.arg_type_error(1, "must be a valid callback or null");
            return Zval::Null;
        }
    };
    *sh.authorizer.borrow_mut() = cb;
    Zval::Null
}

/// `Pdo\Sqlite::openBlob`: a blob as a `PDOSQLite` stream.
pub fn open_blob(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_db, sh)) = sqlite_this(vm) else {
        return Zval::Null;
    };
    let table = vm.zval_to_bytes_silent(&arg(args, 0));
    let column = vm.zval_to_bytes_silent(&arg(args, 1));
    let rowid = to_long(&arg(args, 2).deref());
    let dbname = if has_arg(args, 3) {
        vm.zval_to_bytes_silent(&arg(args, 3))
    } else {
        b"main".to_vec()
    };
    let flags = if has_arg(args, 4) {
        to_long(&arg(args, 4).deref())
    } else {
        ffi::SQLITE_OPEN_READONLY as i64
    };
    let sqlite_flags = if flags & ffi::SQLITE_OPEN_READWRITE as i64 != 0 {
        1
    } else {
        0
    };
    let ctable = CString::new(table).unwrap_or_default();
    let ccolumn = CString::new(column).unwrap_or_default();
    let cdb = CString::new(dbname).unwrap_or_default();
    let mut blob: *mut ffi::sqlite3_blob = std::ptr::null_mut();
    let rc = unsafe {
        ffi::sqlite3_blob_open(
            sh.db.get(),
            cdb.as_ptr(),
            ctable.as_ptr(),
            ccolumn.as_ptr(),
            rowid,
            sqlite_flags,
            &mut blob,
        )
    };
    if rc != ffi::SQLITE_OK {
        let msg = String::from_utf8_lossy(&errmsg(sh.db.get())).into_owned();
        vm.warn(format!("Unable to open blob: {msg}"));
        return Zval::Bool(false);
    }
    let mode: &[u8] = if sqlite_flags != 0 { b"r+b" } else { b"rb" };
    let opened = super::streams::Opened::new(
        crate::resource::StreamData::SqliteBlob(Box::new(super::sqlite3::BlobStream::new(
            blob,
            flags as c_int,
        ))),
        None,
        "PDOSQLite",
        mode,
    );
    let s = opened.into_stream(vm, b"", true, true, "Pdo\\Sqlite::openBlob");
    crate::resource::make_resource(vm, crate::resource::ResourceKind::Stream(s))
}

pub fn load_extension(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_db, sh)) = sqlite_this(vm) else {
        return Zval::Null;
    };
    let name = vm.zval_to_bytes_silent(&arg(args, 0));
    if name.is_empty() {
        vm.arg_value_error(1, "must not be empty");
        return Zval::Null;
    }
    let full = match std::fs::canonicalize(std::path::Path::new(&*String::from_utf8_lossy(&name))) {
        Ok(p) => p.to_string_lossy().into_owned().into_bytes(),
        Err(_) => {
            let msg = format!(
                "Unable to load extension \"{}\"",
                String::from_utf8_lossy(&name)
            );
            let ex = vm.new_exception(b"PDOException", msg.as_bytes(), 0);
            vm.throw(ex);
            return Zval::Null;
        }
    };
    let cfull = CString::new(full).unwrap_or_default();
    let h = sh.db.get();
    unsafe {
        // SQLITE_DBCONFIG_ENABLE_LOAD_EXTENSION no longer sets the flag in
        // current library builds; the older API does.
        ffi::sqlite3_enable_load_extension(h, 1);
        let mut errtext: *mut c_char = std::ptr::null_mut();
        let rc = ffi::sqlite3_load_extension(h, cfull.as_ptr(), std::ptr::null(), &mut errtext);
        if rc != ffi::SQLITE_OK {
            let msg = format!(
                "Unable to load extension \"{}\"",
                String::from_utf8_lossy(&cstr_bytes(errtext))
            );
            ffi::sqlite3_free(errtext as *mut c_void);
            ffi::sqlite3_enable_load_extension(h, 0);
            let ex = vm.new_exception(b"PDOException", msg.as_bytes(), 0);
            vm.throw(ex);
            return Zval::Null;
        }
        ffi::sqlite3_enable_load_extension(h, 0);
    }
    Zval::Null
}

/// The `Pdo\Sqlite` class registration: inherits the PDO handlers and adds its
/// own methods.
pub static PDO_SQLITE: crate::builtins::BuiltinClass = crate::builtins::BuiltinClass {
    name: "pdo\\sqlite",
    methods: &[
        ("createfunction", create_function),
        ("createaggregate", create_aggregate),
        ("createcollation", create_collation),
        ("setauthorizer", set_authorizer),
        ("loadextension", load_extension),
        ("openblob", open_blob),
    ],
    create: Some(pdo::create_db),
    no_new: false,
    no_clone: true,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

impl crate::object::NativeData for SqliteDriver {
    fn trace(&self, visit: &mut dyn FnMut(&Zval)) {
        let d = &self.sh;
        if let Some(v) = d.authorizer.borrow().as_ref() {
            visit(v);
        }
        for cb in d.funcs.borrow().iter() {
            for v in [&cb.func, &cb.step, &cb.fini].into_iter().flatten() {
                visit(v);
            }
        }
        for cb in d.collations.borrow().iter() {
            visit(&cb.cmp);
        }
    }
}

impl crate::object::NativeData for SqliteStmt {
    fn trace(&self, visit: &mut dyn FnMut(&Zval)) {
        let _ = visit; // Native handles only; shared DB callbacks belong to the DB object.
    }
}
