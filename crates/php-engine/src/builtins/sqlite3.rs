//! ext/sqlite3 (`ext/sqlite3/sqlite3.c`).
//!
//! SQL parsing, execution and value conversion are libsqlite3's; the engine
//! links the same library build as the reference PHP (build.rs) so
//! `SQLite3::version()` and every error string match it.
//!
//! Object lifetimes follow the C object handlers: a statement keeps the
//! connection object alive, the connection keeps a list of live statements to
//! finalize when it closes, and its destructor uses `sqlite3_close_v2` because
//! a blob stream may still be open on the connection.

#![allow(non_camel_case_types, non_snake_case)]

use crate::args::Arguments as CallArgs;
use std::cell::{Cell, RefCell};
use std::ffi::{CStr, CString};
use std::io::SeekFrom;
use std::os::raw::{c_char, c_int, c_void};
use std::rc::{Rc, Weak};

use libsqlite3_sys as ffi;

use super::{BuiltinClass, arg, this_obj};
use crate::array::{Key, ZArray};
use crate::func::BuiltinFn;
use crate::object::{Extra, ZObj};
use crate::resource::{ResourceKind, StreamData, make_resource};
use crate::vm::Vm;
use crate::vm::ops::{to_long, truthy};
use crate::zval::{ZStr, Zval};

pub const FUNCS: &[(&str, BuiltinFn)] = &[];

/// ext/sqlite3 has no version of its own: `phpversion('sqlite3')` is PHP's.
pub const VERSION: &str = crate::builtins::constants::PHP_VERSION;

const SQLITE_UTF8: c_int = 1;
/// `PHP_SQLITE3_ASSOC|PHP_SQLITE3_NUM`
const BOTH: i64 = 3;
/// libsqlite3-sys's bundled bindings predate 3.38, which added these
const SQLITE_DBCONFIG_DEFENSIVE: c_int = 1010;

unsafe extern "C" {
    fn sqlite3_stmt_explain(stmt: *mut ffi::sqlite3_stmt, mode: c_int) -> c_int;
    fn sqlite3_stmt_isexplain(stmt: *mut ffi::sqlite3_stmt) -> c_int;
}

// ---- shared state ------------------------------------------------------------

/// The `php_sqlite3_db_object`. Everything stays in `Cell`s: a userland
/// callback can re-enter the connection, so no borrow may outlive a call
/// into the VM.
pub struct DbShared {
    db: Cell<*mut ffi::sqlite3>,
    initialised: Cell<bool>,
    exception: Cell<bool>,
    in_callback: Cell<u32>,
    /// the VM the UDF/collation/authorizer trampolines call into, set around
    /// every call that can run SQL and restored on the way out
    vm: Cell<*mut c_void>,
    authorizer: RefCell<Option<Zval>>,
    /// registered functions and collations; their box addresses are sqlite's
    /// `pApp` and must stay put
    #[allow(clippy::vec_box, reason = "SQLite retains the callback address")]
    funcs: RefCell<Vec<Box<FuncCb>>>,
    #[allow(clippy::vec_box, reason = "SQLite retains the collation address")]
    collations: RefCell<Vec<Box<CollCb>>>,
    /// `db_obj->free_list`: statements finalized when the db closes
    free_list: RefCell<Vec<Weak<StmtShared>>>,
}

impl DbShared {
    fn new() -> Rc<DbShared> {
        Rc::new(DbShared {
            db: Cell::new(std::ptr::null_mut()),
            initialised: Cell::new(false),
            exception: Cell::new(false),
            in_callback: Cell::new(0),
            vm: Cell::new(std::ptr::null_mut()),
            authorizer: RefCell::new(None),
            funcs: RefCell::new(Vec::new()),
            collations: RefCell::new(Vec::new()),
            free_list: RefCell::new(Vec::new()),
        })
    }

    fn enter(&self, vm: &mut Vm) -> VmGuard<'_> {
        let prev = self.vm.replace(std::ptr::from_mut(vm).cast());
        VmGuard {
            cell: &self.vm,
            prev,
        }
    }

    /// `zend_llist_clean(&free_list)`: every live statement is finalized and
    /// left un-initialised, so its object reports "already closed".
    fn finalize_statements(&self) {
        for w in std::mem::take(&mut *self.free_list.borrow_mut()) {
            if let Some(st) = w.upgrade()
                && st.initialised.get()
            {
                unsafe { ffi::sqlite3_finalize(st.stmt.get()) };
                st.initialised.set(false);
            }
        }
    }
}

struct VmGuard<'a> {
    cell: &'a Cell<*mut c_void>,
    prev: *mut c_void,
}

impl Drop for VmGuard<'_> {
    fn drop(&mut self) {
        self.cell.set(self.prev);
    }
}

struct FuncCb {
    db: *const DbShared,
    /// the scalar function, or an aggregate's step function
    func: Option<Zval>,
    /// an aggregate's final function
    fini: Option<Zval>,
    argc: c_int,
    name: CString,
}

struct CollCb {
    db: *const DbShared,
    cmp: Zval,
    name: CString,
}

struct BoundParam {
    /// the hash key C replaces the parameter under (`zend_hash_index_del` then
    /// update by name or index)
    key: Key,
    number: c_int,
    typ: c_int,
    value: Zval,
}

pub struct StmtShared {
    db: Rc<DbShared>,
    /// `stmt_obj->db_obj`, the SQLite3 *object*: Z_ADDREF_P keeps it alive
    db_obj: RefCell<Option<ZObj>>,
    stmt: Cell<*mut ffi::sqlite3_stmt>,
    initialised: Cell<bool>,
    bound: RefCell<Vec<BoundParam>>,
}

impl Drop for StmtShared {
    fn drop(&mut self) {
        // php_sqlite3_stmt_object_free_storage
        drop(std::mem::take(&mut *self.bound.get_mut()));
        if self.initialised.get() {
            let me = self as *const StmtShared;
            self.db
                .free_list
                .borrow_mut()
                .retain(|w| !std::ptr::eq(w.as_ptr(), me));
            unsafe { ffi::sqlite3_finalize(self.stmt.get()) };
            self.initialised.set(false);
        }
        self.db_obj.get_mut().take();
    }
}

pub struct ResultShared {
    db: Rc<DbShared>,
    stmt: Rc<StmtShared>,
    stmt_obj: Option<ZObj>,
    is_prepared_statement: bool,
    /// `result_obj->column_names`, filled by the first ASSOC fetch
    column_names: RefCell<Option<Vec<ZStr>>>,
    column_count: Cell<i64>,
}

impl Drop for ResultShared {
    fn drop(&mut self) {
        *self.column_names.get_mut() = None;
        if self.stmt.initialised.get() {
            unsafe { ffi::sqlite3_reset(self.stmt.stmt.get()) };
        }
    }
}

struct DbObj {
    shared: Rc<DbShared>,
}

impl Drop for DbObj {
    fn drop(&mut self) {
        // php_sqlite3_object_free_storage
        self.shared.authorizer.borrow_mut().take();
        let open = self.shared.initialised.get() && !self.shared.db.get().is_null();
        let funcs = std::mem::take(&mut *self.shared.funcs.borrow_mut());
        if open {
            for f in &funcs {
                unsafe {
                    ffi::sqlite3_create_function(
                        self.shared.db.get(),
                        f.name.as_ptr(),
                        f.argc,
                        SQLITE_UTF8,
                        f.as_ref() as *const FuncCb as *mut c_void,
                        None,
                        None,
                        None,
                    );
                }
            }
        }
        drop(funcs);
        let collations = std::mem::take(&mut *self.shared.collations.borrow_mut());
        if open {
            for c in &collations {
                unsafe {
                    ffi::sqlite3_create_collation(
                        self.shared.db.get(),
                        c.name.as_ptr(),
                        SQLITE_UTF8,
                        std::ptr::null_mut(),
                        None,
                    );
                }
            }
        }
        drop(collations);
        if open {
            self.shared.finalize_statements();
            unsafe { ffi::sqlite3_close_v2(self.shared.db.get()) };
            self.shared.initialised.set(false);
        }
    }
}

struct StmtObj {
    shared: Rc<StmtShared>,
}

struct ResultObj {
    shared: Rc<ResultShared>,
}

fn create_db(_vm: &mut Vm, _ce: &Rc<crate::class::ClassEntry>) -> Extra {
    Extra::Native(Box::new(DbObj {
        shared: DbShared::new(),
    }))
}

fn create_stmt(_vm: &mut Vm, _ce: &Rc<crate::class::ClassEntry>) -> Extra {
    // `new SQLite3Stmt` is refused by the stub's private constructor; the
    // state is only ever installed by SQLite3::prepare()
    Extra::Native(Box::new(None::<StmtObj>))
}

fn create_result(_vm: &mut Vm, _ce: &Rc<crate::class::ClassEntry>) -> Extra {
    Extra::Native(Box::new(None::<ResultObj>))
}

fn db_of(o: &ZObj) -> Option<Rc<DbShared>> {
    o.native::<DbObj, _>(|d| d.shared.clone())
}

fn stmt_of(o: &ZObj) -> Option<Rc<StmtShared>> {
    o.native::<Option<StmtObj>, _>(|d| d.as_ref().map(|s| s.shared.clone()))
        .flatten()
}

fn result_of(o: &ZObj) -> Option<Rc<ResultShared>> {
    o.native::<Option<ResultObj>, _>(|d| d.as_ref().map(|r| r.shared.clone()))
        .flatten()
}

// ---- error reporting ---------------------------------------------------------

fn cstr_bytes(p: *const c_char) -> Vec<u8> {
    if p.is_null() {
        Vec::new()
    } else {
        unsafe { CStr::from_ptr(p) }.to_bytes().to_vec()
    }
}

/// `php_sqlite3_error`: an `SQLite3Exception` in exception mode, else a
/// warning named after the running function (`fwrite` for the blob ops).
fn sqlite_error(vm: &mut Vm, exception: bool, errcode: c_int, msg: &[u8]) {
    if exception {
        let ex = vm.new_exception(b"SQLite3Exception", msg, errcode as i64);
        vm.throw(ex);
    } else {
        let f = vm.current_function_name();
        vm.warn(format!("{f}(): {}", String::from_utf8_lossy(msg)));
    }
}

fn db_error(vm: &mut Vm, db: &Rc<DbShared>, errcode: c_int, msg: &[u8]) {
    sqlite_error(vm, db.exception.get(), errcode, msg);
}

fn with_prefix(prefix: &[u8], tail: &[u8]) -> Vec<u8> {
    let mut m = prefix.to_vec();
    m.extend_from_slice(tail);
    m
}

/// `SQLITE3_CHECK_INITIALIZED`: an Error, never an SQLite3Exception.
fn check_init(vm: &mut Vm, ok: bool, class: &str) -> bool {
    if !ok {
        vm.plain_error(format!(
            "The {class} object has not been correctly initialised or is already closed"
        ));
    }
    ok
}

fn errmsg(db: *mut ffi::sqlite3) -> Vec<u8> {
    if db.is_null() {
        Vec::new()
    } else {
        cstr_bytes(unsafe { ffi::sqlite3_errmsg(db) })
    }
}

/// Was argument `i` actually passed? The caller fills stub defaults in, so
/// `has_arg` cannot tell an omitted optional from an explicit one.
fn passed(vm: &Vm, i: usize) -> bool {
    i < vm.frame().num_args as usize
}

fn opt_long(vm: &Vm, args: &CallArgs, i: usize, def: i64) -> i64 {
    if passed(vm, i) {
        to_long(&arg(args, i))
    } else {
        def
    }
}

fn opt_bytes(vm: &Vm, args: &CallArgs, i: usize, def: &[u8]) -> Vec<u8> {
    if passed(vm, i) {
        vm.zval_to_bytes_silent(&arg(args, i))
    } else {
        def.to_vec()
    }
}

// ---- bound parameters --------------------------------------------------------

fn int_in_place(v: &Zval) -> i64 {
    // convert_to_long writes through the reference bindParam() was given
    let n = to_long(v);
    if let Zval::Ref(r) = v {
        r.set(Zval::Long(n));
    }
    n
}

fn double_in_place(v: &Zval) -> f64 {
    let d = crate::vm::ops::to_double(v);
    if let Zval::Ref(r) = v {
        r.set(Zval::Double(d));
    }
    d
}

fn bind_error(vm: &mut Vm, db: &Rc<DbShared>, number: c_int, rc: c_int) {
    db_error(
        vm,
        db,
        rc,
        format!("Unable to bind parameter number {number}").as_bytes(),
    );
}

/// `php_sqlite3_bind_params`; false is FAILURE (an error may be pending).
fn bind_params(vm: &mut Vm, st: &StmtShared) -> bool {
    let stmt = st.stmt.get();
    let params = std::mem::take(&mut *st.bound.borrow_mut());
    let mut ok = true;
    for p in &params {
        let number = p.number;
        let v = p.value.deref();
        if v.is_null() {
            let rc = unsafe { ffi::sqlite3_bind_null(stmt, number) };
            if rc != ffi::SQLITE_OK {
                bind_error(vm, &st.db, number, rc);
            }
            continue;
        }
        match p.typ {
            ffi::SQLITE_INTEGER => {
                let n = int_in_place(&p.value);
                let rc = unsafe { ffi::sqlite3_bind_int64(stmt, number, n) };
                if rc != ffi::SQLITE_OK {
                    bind_error(vm, &st.db, number, rc);
                }
            }
            ffi::SQLITE_FLOAT => {
                let d = double_in_place(&p.value);
                let rc = unsafe { ffi::sqlite3_bind_double(stmt, number, d) };
                if rc != ffi::SQLITE_OK {
                    bind_error(vm, &st.db, number, rc);
                }
            }
            ffi::SQLITE_BLOB => {
                // a resource binds its whole contents; a failing stream is a
                // warning, not a NULL bind
                let buf = match &v {
                    Zval::Resource(r) => match crate::resource::stream_of_resource(vm, r) {
                        Some(mut s) => {
                            let mut data = Vec::new();
                            while let Some(b) = s.read_some(8192, vm) {
                                if b.is_empty() {
                                    break;
                                }
                                data.extend_from_slice(&b);
                            }
                            Some(data)
                        }
                        None => {
                            db_error(
                                vm,
                                &st.db,
                                0,
                                format!("Unable to read stream for parameter {number}").as_bytes(),
                            );
                            ok = false;
                            break;
                        }
                    },
                    _ => Some(vm.zval_to_bytes_silent(&v)),
                };
                let rc = match &buf {
                    Some(b) => unsafe {
                        ffi::sqlite3_bind_blob(
                            stmt,
                            number,
                            b.as_ptr() as *const c_void,
                            b.len() as c_int,
                            ffi::SQLITE_TRANSIENT(),
                        )
                    },
                    None => unsafe { ffi::sqlite3_bind_null(stmt, number) },
                };
                if rc != ffi::SQLITE_OK {
                    bind_error(vm, &st.db, number, rc);
                }
            }
            ffi::SQLITE3_TEXT => {
                let Some(s) = vm.to_zstr(&v) else {
                    ok = false;
                    break;
                };
                let rc = unsafe {
                    ffi::sqlite3_bind_text(
                        stmt,
                        number,
                        s.as_bytes().as_ptr() as *const c_char,
                        s.as_bytes().len() as c_int,
                        ffi::SQLITE_TRANSIENT(),
                    )
                };
                if rc != ffi::SQLITE_OK {
                    bind_error(vm, &st.db, number, rc);
                }
            }
            ffi::SQLITE_NULL => {
                let rc = unsafe { ffi::sqlite3_bind_null(stmt, number) };
                if rc != ffi::SQLITE_OK {
                    bind_error(vm, &st.db, number, rc);
                }
            }
            other => {
                db_error(
                    vm,
                    &st.db,
                    0,
                    format!("Unknown parameter type: {other} for parameter {number}").as_bytes(),
                );
                ok = false;
                break;
            }
        }
    }
    *st.bound.borrow_mut() = params;
    ok
}

// ---- value conversion --------------------------------------------------------

/// `sqlite_value_to_zval`.
fn column_to_zval(
    db: &Rc<DbShared>,
    vm: &mut Vm,
    stmt: *mut ffi::sqlite3_stmt,
    col: c_int,
) -> Zval {
    unsafe {
        match ffi::sqlite3_column_type(stmt, col) {
            ffi::SQLITE_INTEGER => Zval::Long(ffi::sqlite3_column_int64(stmt, col)),
            ffi::SQLITE_FLOAT => Zval::Double(ffi::sqlite3_column_double(stmt, col)),
            ffi::SQLITE_NULL => Zval::Null,
            ffi::SQLITE3_TEXT => {
                let p = ffi::sqlite3_column_text(stmt, col);
                if p.is_null() {
                    db_error(
                        vm,
                        db,
                        ffi::SQLITE_NOMEM,
                        b"Failed to retrieve column value due to out of memory",
                    );
                    Zval::Null
                } else {
                    // ZVAL_STRING: a C string, so an embedded NUL truncates
                    Zval::Str(ZStr::new(cstr_bytes(p as *const c_char)))
                }
            }
            _ => {
                let p = ffi::sqlite3_column_blob(stmt, col);
                if p.is_null() {
                    if ffi::sqlite3_errcode(ffi::sqlite3_db_handle(stmt)) == ffi::SQLITE_NOMEM {
                        db_error(
                            vm,
                            db,
                            ffi::SQLITE_NOMEM,
                            b"Failed to retrieve column value due to out of memory",
                        );
                        Zval::Null
                    } else {
                        Zval::Str(ZStr::empty())
                    }
                } else {
                    let n = ffi::sqlite3_column_bytes(stmt, col);
                    Zval::Str(ZStr::new(
                        std::slice::from_raw_parts(p.cast::<u8>(), n as usize).to_vec(),
                    ))
                }
            }
        }
    }
}

fn fill_column_names(r: &ResultShared, n: c_int) {
    let mut v = Vec::with_capacity(n.max(0) as usize);
    for i in 0..n {
        let p = unsafe { ffi::sqlite3_column_name(r.stmt.stmt.get(), i) };
        v.push(ZStr::new(cstr_bytes(p)));
    }
    *r.column_names.borrow_mut() = Some(v);
}

/// `sqlite3result_clear_column_names_cache`
fn clear_column_names(r: &ResultShared) {
    *r.column_names.borrow_mut() = None;
    r.column_count.set(-1);
}

/// `php_sqlite3_fetch_one`: NUM and ASSOC entries share the converted value.
fn fetch_one(
    db: &Rc<DbShared>,
    vm: &mut Vm,
    r: &ResultShared,
    n_cols: c_int,
    mode: i64,
    out: &mut ZArray,
) {
    for i in 0..n_cols {
        let data = column_to_zval(db, vm, r.stmt.stmt.get(), i);
        if mode & 2 != 0 {
            out.set(Key::Int(i as i64), data.clone());
        }
        if mode & 1 != 0 {
            // zend_symtable_update: a numeric column name becomes an int key
            // and a repeated name keeps the last column
            let name = r
                .column_names
                .borrow()
                .as_ref()
                .and_then(|v| v.get(i as usize).cloned())
                .unwrap_or_default();
            out.set(Key::from_zstr(&name), data);
        }
    }
}

// ---- sqlite callbacks --------------------------------------------------------

/// C's `agg_context->zval_context` plus the row counter.
struct AggState {
    ctx: Option<Zval>,
    row_count: i64,
}

/// The aggregate context is sqlite-owned storage that starts zeroed, so only
/// the pointer to our box lives there.
unsafe fn agg_state(ctx: *mut ffi::sqlite3_context) -> *mut *mut AggState {
    unsafe {
        ffi::sqlite3_aggregate_context(ctx, std::mem::size_of::<*mut AggState>() as c_int)
            as *mut *mut AggState
    }
}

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
                    Zval::Str(ZStr::new(std::slice::from_raw_parts(p, n).to_vec()))
                }
            }
        }
    }
}

/// `sqlite3_do_callback`; `argv` is null for an aggregate's final call.
unsafe fn do_callback(
    cb: &FuncCb,
    argc: c_int,
    argv: *mut *mut ffi::sqlite3_value,
    ctx: *mut ffi::sqlite3_context,
    is_agg: bool,
) {
    let finishing = argv.is_null();
    let fcc = if is_agg && finishing {
        cb.fini.as_ref()
    } else {
        cb.func.as_ref()
    };
    let Some(fcc) = fcc else { return };
    let db = unsafe { &*cb.db };
    let vmp = db.vm.get();
    if vmp.is_null() {
        return;
    }
    let vm = unsafe { &mut *vmp.cast::<Vm<'_>>() };

    let mut zargs: Vec<Zval> = Vec::with_capacity(argc as usize + 2);
    let agg = if is_agg {
        let a = unsafe { agg_state(ctx) };
        if a.is_null() {
            return;
        }
        if unsafe { *a }.is_null() {
            unsafe {
                *a = Box::into_raw(Box::new(AggState {
                    ctx: None,
                    row_count: 0,
                }))
            };
        }
        let st = unsafe { &mut **a };
        zargs.push(st.ctx.clone().unwrap_or(Zval::Null));
        zargs.push(Zval::Long(st.row_count));
        Some(a)
    } else {
        None
    };
    for i in 0..argc {
        zargs.push(unsafe { value_to_zval(*argv.add(i as usize)) });
    }

    db.in_callback.set(db.in_callback.get() + 1);
    let mut ret = vm.call_value(fcc, zargs);
    db.in_callback.set(db.in_callback.get() - 1);

    if !is_agg || finishing {
        // a scalar call, or an aggregate finishing: this is the SQL result
        match &ret {
            None => unsafe {
                ffi::sqlite3_result_error(ctx, c"failed to invoke callback".as_ptr(), 0)
            },
            Some(v) => match v {
                Zval::Long(l) => unsafe { ffi::sqlite3_result_int64(ctx, *l) },
                Zval::Null => unsafe { ffi::sqlite3_result_null(ctx) },
                Zval::Double(d) => unsafe { ffi::sqlite3_result_double(ctx, *d) },
                other => {
                    if let Some(s) = vm.to_zstr(other) {
                        unsafe {
                            ffi::sqlite3_result_text(
                                ctx,
                                s.as_bytes().as_ptr() as *const c_char,
                                s.as_bytes().len() as c_int,
                                ffi::SQLITE_TRANSIENT(),
                            );
                        }
                    }
                    // a failed conversion sets no result; the pending
                    // exception is what the caller sees
                }
            },
        }
    } else if let Some(a) = agg {
        // stepping: the return value becomes the next context
        unsafe { (**a).ctx = ret.take() };
    }
}

unsafe extern "C" fn func_cb(
    ctx: *mut ffi::sqlite3_context,
    argc: c_int,
    argv: *mut *mut ffi::sqlite3_value,
) {
    let p = unsafe { ffi::sqlite3_user_data(ctx) } as *const FuncCb;
    if !p.is_null() {
        unsafe { do_callback(&*p, argc, argv, ctx, false) };
    }
}

unsafe extern "C" fn step_cb(
    ctx: *mut ffi::sqlite3_context,
    argc: c_int,
    argv: *mut *mut ffi::sqlite3_value,
) {
    let p = unsafe { ffi::sqlite3_user_data(ctx) } as *const FuncCb;
    if p.is_null() {
        return;
    }
    let a = unsafe { agg_state(ctx) };
    if a.is_null() {
        return;
    }
    if unsafe { *a }.is_null() {
        unsafe {
            *a = Box::into_raw(Box::new(AggState {
                ctx: None,
                row_count: 0,
            }))
        };
    }
    unsafe { (**a).row_count += 1 };
    unsafe { do_callback(&*p, argc, argv, ctx, true) };
}

unsafe extern "C" fn final_cb(ctx: *mut ffi::sqlite3_context) {
    let p = unsafe { ffi::sqlite3_user_data(ctx) } as *const FuncCb;
    if p.is_null() {
        return;
    }
    let a = unsafe { agg_state(ctx) };
    if a.is_null() {
        return;
    }
    if !unsafe { *a }.is_null() {
        unsafe { (**a).row_count = 0 };
    }
    unsafe { do_callback(&*p, 0, std::ptr::null_mut(), ctx, true) };
    if !a.is_null() && !unsafe { *a }.is_null() {
        // sqlite frees the context buffer itself, not the box it points at
        let b = unsafe { std::ptr::replace(a, std::ptr::null_mut()) };
        drop(unsafe { Box::from_raw(b) });
    }
}

unsafe extern "C" fn collation_cb(
    coll: *mut c_void,
    a_len: c_int,
    a: *const c_void,
    b_len: c_int,
    b: *const c_void,
) -> c_int {
    let cb = unsafe { &*(coll as *const CollCb) };
    let db = unsafe { &*cb.db };
    let vmp = db.vm.get();
    if vmp.is_null() {
        return 0;
    }
    let vm = unsafe { &mut *vmp.cast::<Vm<'_>>() };
    if vm.exception.is_some() {
        return 0;
    }
    let a = unsafe { std::slice::from_raw_parts(a as *const u8, a_len.max(0) as usize) };
    let b = unsafe { std::slice::from_raw_parts(b as *const u8, b_len.max(0) as usize) };
    let zargs = vec![
        Zval::Str(ZStr::new(a.to_vec())),
        Zval::Str(ZStr::new(b.to_vec())),
    ];
    db.in_callback.set(db.in_callback.get() + 1);
    let ret = vm.call_value(&cb.cmp, zargs);
    db.in_callback.set(db.in_callback.get() - 1);
    if vm.exception.is_some() {
        return 0;
    }
    match ret {
        Some(Zval::Long(l)) => l as c_int,
        _ => {
            sqlite_error(
                vm,
                false,
                0,
                b"An error occurred while invoking the compare callback (invalid return type).  Collation behaviour is undefined.",
            );
            0
        }
    }
}

unsafe extern "C" fn authorizer_cb(
    autharg: *mut c_void,
    action: c_int,
    arg1: *const c_char,
    arg2: *const c_char,
    arg3: *const c_char,
    arg4: *const c_char,
) -> c_int {
    let db = unsafe { &*(autharg as *const DbShared) };
    let vmp = db.vm.get();
    let mut vm = if vmp.is_null() {
        None
    } else {
        Some(unsafe { &mut *vmp.cast::<Vm<'_>>() })
    };

    // open_basedir applies to ATTACH before any userland callback runs
    let basedir_set = vm.as_deref().is_some_and(|vm| {
        vm.ini
            .get(ZStr::from("open_basedir").as_bytes())
            .is_some_and(|s| !s.is_empty())
    });
    if basedir_set && action == ffi::SQLITE_ATTACH {
        // a bound parameter leaves the name NULL at prepare time: denied
        if arg1.is_null() {
            return ffi::SQLITE_DENY;
        }
        let name = cstr_bytes(arg1);
        if !name.is_empty() && name != b":memory:" {
            if name.starts_with(b"file:") {
                return ffi::SQLITE_DENY;
            }
            if let Some(vm) = vm.as_deref_mut()
                && super::fs::check_open_basedir(vm, &name)
            {
                return ffi::SQLITE_DENY;
            }
        }
    }

    let fcc = db.authorizer.borrow().clone();
    let (Some(fcc), Some(vm)) = (fcc, vm) else {
        return ffi::SQLITE_OK;
    };
    let opt = |p: *const c_char| {
        if p.is_null() {
            Zval::Null
        } else {
            Zval::Str(ZStr::new(cstr_bytes(p)))
        }
    };
    let argv = vec![
        Zval::Long(action as i64),
        opt(arg1),
        opt(arg2),
        opt(arg3),
        opt(arg4),
    ];
    db.in_callback.set(db.in_callback.get() + 1);
    let ret = vm.call_value(&fcc, argv);
    db.in_callback.set(db.in_callback.get() - 1);
    let exception = db.exception.get();
    let mut authreturn = ffi::SQLITE_DENY;
    match ret {
        None => sqlite_error(
            vm,
            exception,
            0,
            b"An error occurred while invoking the authorizer callback",
        ),
        Some(Zval::Long(l)) => {
            authreturn = l as c_int;
            if !matches!(
                authreturn,
                ffi::SQLITE_OK | ffi::SQLITE_IGNORE | ffi::SQLITE_DENY
            ) {
                sqlite_error(
                    vm,
                    exception,
                    0,
                    format!("The authorizer callback returned an invalid value: {authreturn}")
                        .as_bytes(),
                );
                authreturn = ffi::SQLITE_DENY;
            }
        }
        Some(_) => sqlite_error(
            vm,
            exception,
            0,
            b"The authorizer callback returned an invalid type: expected int",
        ),
    }
    authreturn
}

// ---- SQLite3 -----------------------------------------------------------------

fn db_this(vm: &mut Vm) -> Option<(ZObj, Rc<DbShared>)> {
    let o = this_obj(vm)?;
    let db = db_of(&o)?;
    Some((o, db))
}

fn open_db(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_o, db)) = db_this(vm) else {
        return Zval::Null;
    };
    let filename = vm.zval_to_bytes_silent(&arg(args, 0));
    if db.initialised.get() {
        vm.throw_error("Exception", "Already initialised DB Object");
        return Zval::Null;
    }
    let fullpath: Vec<u8> = if !filename.is_empty() && filename != b":memory:" {
        let Some(full) = super::fs::expand_filepath(vm, &filename, None) else {
            vm.throw_error("Exception", "Unable to expand filepath");
            return Zval::Null;
        };
        if super::fs::check_open_basedir(vm, &full) {
            vm.throw_error_bytes(
                "Exception",
                &with_prefix(b"open_basedir prohibits opening ", &full),
            );
            return Zval::Null;
        }
        full
    } else {
        filename
    };
    let flags = opt_long(
        vm,
        args,
        1,
        (ffi::SQLITE_OPEN_READWRITE | ffi::SQLITE_OPEN_CREATE) as i64,
    ) as c_int;
    let cpath = CString::new(fullpath).unwrap_or_default();
    let mut handle: *mut ffi::sqlite3 = std::ptr::null_mut();
    let rc = unsafe { ffi::sqlite3_open_v2(cpath.as_ptr(), &mut handle, flags, std::ptr::null()) };
    db.db.set(handle);
    if rc != ffi::SQLITE_OK {
        let msg = if !handle.is_null() {
            errmsg(handle)
        } else {
            cstr_bytes(unsafe { ffi::sqlite3_errstr(rc) })
        };
        vm.throw_error_bytes(
            "Exception",
            &with_prefix(b"Unable to open database: ", &msg),
        );
        unsafe { ffi::sqlite3_close(handle) };
        db.db.set(std::ptr::null_mut());
        return Zval::Null;
    }
    db.initialised.set(true);
    *db.authorizer.borrow_mut() = None;
    unsafe {
        ffi::sqlite3_set_authorizer(
            handle,
            Some(authorizer_cb),
            Rc::as_ptr(&db).cast_mut().cast(),
        );
    }
    if defensive_on(vm) {
        unsafe {
            ffi::sqlite3_db_config(
                handle,
                SQLITE_DBCONFIG_DEFENSIVE,
                1,
                std::ptr::null_mut::<c_int>(),
            );
        }
    }
    Zval::Null
}

/// `sqlite3.defensive` (PHP_INI_USER, default "1").
fn defensive_on(vm: &Vm) -> bool {
    match vm.ini.get(ZStr::from("sqlite3.defensive").as_bytes()) {
        Some(v) => !matches!(
            v.as_bytes(),
            b"" | b"0"
                | b"off"
                | b"Off"
                | b"OFF"
                | b"false"
                | b"False"
                | b"FALSE"
                | b"no"
                | b"No"
                | b"none"
                | b"None"
        ),
        None => true,
    }
}

fn close_db(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some((_o, db)) = db_this(vm) else {
        return Zval::Null;
    };
    if db.initialised.get() {
        if db.in_callback.get() > 0 {
            vm.plain_error("Cannot close SQLite3 database while inside a callback");
            return Zval::Null;
        }
        db.finalize_statements();
        let h = db.db.get();
        if !h.is_null() {
            let rc = unsafe { ffi::sqlite3_close(h) };
            if rc != ffi::SQLITE_OK {
                db_error(
                    vm,
                    &db,
                    rc,
                    &with_prefix(b"Unable to close database: ", &errmsg(h)),
                );
                return Zval::Bool(false);
            }
        }
        db.initialised.set(false);
    }
    Zval::Bool(true)
}

fn version(_vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let mut a = ZArray::new();
    a.set(
        Key::from("versionString"),
        Zval::Str(ZStr::new(cstr_bytes(unsafe { ffi::sqlite3_libversion() }))),
    );
    a.set(
        Key::from("versionNumber"),
        Zval::Long(unsafe { ffi::sqlite3_libversion_number() } as i64),
    );
    Zval::arr(a)
}

fn last_insert_rowid(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some((_o, db)) = db_this(vm) else {
        return Zval::Null;
    };
    if !check_init(vm, db.initialised.get(), "SQLite3") {
        return Zval::Null;
    }
    Zval::Long(unsafe { ffi::sqlite3_last_insert_rowid(db.db.get()) })
}

fn last_error_code(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some((_o, db)) = db_this(vm) else {
        return Zval::Null;
    };
    if !check_init(vm, !db.db.get().is_null(), "SQLite3") {
        return Zval::Null;
    }
    if db.initialised.get() {
        Zval::Long(unsafe { ffi::sqlite3_errcode(db.db.get()) } as i64)
    } else {
        Zval::Long(0)
    }
}

fn last_extended_error_code(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some((_o, db)) = db_this(vm) else {
        return Zval::Null;
    };
    if !check_init(vm, !db.db.get().is_null(), "SQLite3") {
        return Zval::Null;
    }
    if db.initialised.get() {
        Zval::Long(unsafe { ffi::sqlite3_extended_errcode(db.db.get()) } as i64)
    } else {
        Zval::Long(0)
    }
}

fn last_error_msg(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some((_o, db)) = db_this(vm) else {
        return Zval::Null;
    };
    if !check_init(vm, !db.db.get().is_null(), "SQLite3") {
        return Zval::Null;
    }
    if db.initialised.get() {
        Zval::Str(ZStr::new(errmsg(db.db.get())))
    } else {
        Zval::Str(ZStr::empty())
    }
}

fn changes(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some((_o, db)) = db_this(vm) else {
        return Zval::Null;
    };
    if !check_init(vm, db.initialised.get(), "SQLite3") {
        return Zval::Null;
    }
    Zval::Long(unsafe { ffi::sqlite3_changes(db.db.get()) } as i64)
}

fn busy_timeout(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_o, db)) = db_this(vm) else {
        return Zval::Null;
    };
    let ms = to_long(&arg(args, 0));
    if !check_init(vm, db.initialised.get(), "SQLite3") {
        return Zval::Null;
    }
    // release builds have no SQLITE_ENABLE_API_ARMOR, so the result is ignored
    unsafe { ffi::sqlite3_busy_timeout(db.db.get(), ms as c_int) };
    Zval::Bool(true)
}

fn enable_extended_result_codes(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_o, db)) = db_this(vm) else {
        return Zval::Null;
    };
    let enable = truthy(&arg(args, 0));
    if !check_init(vm, !db.db.get().is_null(), "SQLite3") {
        return Zval::Null;
    }
    if db.initialised.get()
        && unsafe { ffi::sqlite3_extended_result_codes(db.db.get(), enable as c_int) }
            == ffi::SQLITE_OK
    {
        return Zval::Bool(true);
    }
    Zval::Bool(false)
}

fn load_extension(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_o, db)) = db_this(vm) else {
        return Zval::Null;
    };
    let ext = vm.zval_to_bytes_silent(&arg(args, 0));
    if !check_init(vm, db.initialised.get(), "SQLite3") {
        return Zval::Null;
    }
    let dir = match vm.ini.get(ZStr::from("sqlite3.extension_dir").as_bytes()) {
        Some(v) if !v.is_empty() => v.as_bytes().to_vec(),
        _ => {
            db_error(vm, &db, 0, b"SQLite Extensions are disabled");
            return Zval::Bool(false);
        }
    };
    if ext.is_empty() {
        vm.arg_value_error(1, "must not be empty");
        return Zval::Null;
    }
    let mut lib_path = dir.clone();
    if lib_path.last() != Some(&b'/') {
        lib_path.push(b'/');
    }
    lib_path.extend_from_slice(&ext);
    let Some(fullpath) = realpath(&lib_path) else {
        let mut m = b"Unable to load extension at '".to_vec();
        m.extend_from_slice(&lib_path);
        m.push(b'\'');
        sqlite_error(vm, db.exception.get(), 0, &m);
        return Zval::Bool(false);
    };
    if !fullpath.starts_with(&dir) {
        db_error(
            vm,
            &db,
            0,
            b"Unable to open extensions outside the defined directory",
        );
        return Zval::Bool(false);
    }
    let cfull = CString::new(fullpath).unwrap_or_default();
    let mut errtext: *mut c_char = std::ptr::null_mut();
    unsafe { ffi::sqlite3_enable_load_extension(db.db.get(), 1) };
    let rc = unsafe {
        ffi::sqlite3_load_extension(db.db.get(), cfull.as_ptr(), std::ptr::null(), &mut errtext)
    };
    unsafe { ffi::sqlite3_enable_load_extension(db.db.get(), 0) };
    if rc != ffi::SQLITE_OK {
        let msg = cstr_bytes(errtext);
        unsafe { ffi::sqlite3_free(errtext as *mut c_void) };
        sqlite_error(vm, db.exception.get(), 0, &msg);
        return Zval::Bool(false);
    }
    Zval::Bool(true)
}

fn realpath(p: &[u8]) -> Option<Vec<u8>> {
    use std::os::unix::ffi::OsStrExt;
    let os = std::ffi::OsStr::from_bytes(p);
    std::fs::canonicalize(os)
        .ok()
        .map(|p| p.as_os_str().as_bytes().to_vec())
}

fn escape_string(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let s = vm.zval_to_bytes_silent(&arg(args, 0));
    if s.is_empty() {
        return Zval::Str(ZStr::empty());
    }
    // %q reads a C string and writes one back
    let head = s.split(|&b| b == 0).next().unwrap_or(&[]);
    let cs = CString::new(head).unwrap_or_default();
    let ret = unsafe { ffi::sqlite3_mprintf(c"%q".as_ptr(), cs.as_ptr()) };
    if ret.is_null() {
        return Zval::Null;
    }
    let out = cstr_bytes(ret);
    unsafe { ffi::sqlite3_free(ret as *mut c_void) };
    Zval::Str(ZStr::new(out))
}

/// `sqlite3_prepare_v2` into a statement object, or None after reporting.
fn prepare_stmt(
    vm: &mut Vm,
    db: &Rc<DbShared>,
    db_obj: &ZObj,
    sql: &[u8],
) -> Option<Rc<StmtShared>> {
    let mut handle: *mut ffi::sqlite3_stmt = std::ptr::null_mut();
    let rc = unsafe {
        ffi::sqlite3_prepare_v2(
            db.db.get(),
            sql.as_ptr() as *const c_char,
            sql.len() as c_int,
            &mut handle,
            std::ptr::null_mut(),
        )
    };
    if rc != ffi::SQLITE_OK {
        db_error(
            vm,
            db,
            rc,
            &with_prefix(b"Unable to prepare statement: ", &errmsg(db.db.get())),
        );
        return None;
    }
    Some(Rc::new(StmtShared {
        db: db.clone(),
        db_obj: RefCell::new(Some(db_obj.clone())),
        stmt: Cell::new(handle),
        initialised: Cell::new(true),
        bound: RefCell::new(Vec::new()),
    }))
}

fn new_stmt_object(vm: &mut Vm, st: Rc<StmtShared>) -> Option<ZObj> {
    let ce = vm.find_class(b"SQLite3Stmt")?;
    let o = vm.instantiate_raw(&ce);
    o.native::<Option<StmtObj>, _>(|s| *s = Some(StmtObj { shared: st }))?;
    Some(o)
}

fn new_result_object(vm: &mut Vm, r: Rc<ResultShared>) -> Option<ZObj> {
    let ce = vm.find_class(b"SQLite3Result")?;
    let o = vm.instantiate_raw(&ce);
    o.native::<Option<ResultObj>, _>(|s| *s = Some(ResultObj { shared: r }))?;
    Some(o)
}

/// `sqlite3_exec`, reporting a failure (the `!USED_RET()` query path).
fn exec_sql(vm: &mut Vm, db: &Rc<DbShared>, sql: &[u8]) {
    let cs = CString::new(sql.split(|&b| b == 0).next().unwrap_or(&[])).unwrap_or_default();
    let mut errtext: *mut c_char = std::ptr::null_mut();
    let rc = unsafe {
        ffi::sqlite3_exec(
            db.db.get(),
            cs.as_ptr(),
            None,
            std::ptr::null_mut(),
            &mut errtext,
        )
    };
    if rc != ffi::SQLITE_OK {
        let msg = cstr_bytes(errtext);
        unsafe { ffi::sqlite3_free(errtext as *mut c_void) };
        sqlite_error(vm, db.exception.get(), rc, &msg);
    }
}

fn prepare(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((db_obj, db)) = db_this(vm) else {
        return Zval::Null;
    };
    let sql = vm.zval_to_bytes_silent(&arg(args, 0));
    if !check_init(vm, db.initialised.get(), "SQLite3") {
        return Zval::Null;
    }
    if sql.is_empty() {
        return Zval::Bool(false);
    }
    let _g = db.enter(vm);
    let Some(st) = prepare_stmt(vm, &db, &db_obj, &sql) else {
        return Zval::Bool(false);
    };
    db.free_list.borrow_mut().push(Rc::downgrade(&st));
    match new_stmt_object(vm, st) {
        Some(o) => Zval::Obj(o),
        None => Zval::Bool(false),
    }
}

fn exec(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_o, db)) = db_this(vm) else {
        return Zval::Null;
    };
    let sql = vm.zval_to_bytes_silent(&arg(args, 0));
    if !check_init(vm, db.initialised.get(), "SQLite3") {
        return Zval::Null;
    }
    let _g = db.enter(vm);
    let cs = CString::new(sql.split(|&b| b == 0).next().unwrap_or(&[])).unwrap_or_default();
    let mut errtext: *mut c_char = std::ptr::null_mut();
    let rc = unsafe {
        ffi::sqlite3_exec(
            db.db.get(),
            cs.as_ptr(),
            None,
            std::ptr::null_mut(),
            &mut errtext,
        )
    };
    if rc != ffi::SQLITE_OK {
        let msg = cstr_bytes(errtext);
        unsafe { ffi::sqlite3_free(errtext as *mut c_void) };
        sqlite_error(vm, db.exception.get(), rc, &msg);
        return Zval::Bool(false);
    }
    Zval::Bool(true)
}

fn query(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((db_obj, db)) = db_this(vm) else {
        return Zval::Null;
    };
    let sql = vm.zval_to_bytes_silent(&arg(args, 0));
    if !check_init(vm, db.initialised.get(), "SQLite3") {
        return Zval::Null;
    }
    if sql.is_empty() {
        return Zval::Bool(false);
    }
    let _g = db.enter(vm);
    if vm.frame().flags & crate::vm::fflags::RESULT_UNUSED != 0 {
        exec_sql(vm, &db, &sql);
        return Zval::Bool(false);
    }
    let Some(st) = prepare_stmt(vm, &db, &db_obj, &sql) else {
        return Zval::Bool(false);
    };
    match unsafe { ffi::sqlite3_step(st.stmt.get()) } {
        ffi::SQLITE_ROW | ffi::SQLITE_DONE => {
            db.free_list.borrow_mut().push(Rc::downgrade(&st));
            unsafe { ffi::sqlite3_reset(st.stmt.get()) };
        }
        _ => {
            if vm.exception.is_none() {
                db_error(
                    vm,
                    &db,
                    unsafe { ffi::sqlite3_errcode(db.db.get()) },
                    &with_prefix(b"Unable to execute statement: ", &errmsg(db.db.get())),
                );
            }
            unsafe { ffi::sqlite3_finalize(st.stmt.get()) };
            st.initialised.set(false);
            return Zval::Bool(false);
        }
    }
    let r = Rc::new(ResultShared {
        db: db.clone(),
        stmt: st,
        stmt_obj: None,
        is_prepared_statement: false,
        column_names: RefCell::new(None),
        column_count: Cell::new(-1),
    });
    match new_result_object(vm, r) {
        Some(o) => Zval::Obj(o),
        None => Zval::Bool(false),
    }
}

fn query_single(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_o, db)) = db_this(vm) else {
        return Zval::Null;
    };
    let sql = vm.zval_to_bytes_silent(&arg(args, 0));
    let entire_row = passed(vm, 1) && truthy(&arg(args, 1));
    if !check_init(vm, db.initialised.get(), "SQLite3") {
        return Zval::Null;
    }
    if sql.is_empty() {
        return Zval::Bool(false);
    }
    let _g = db.enter(vm);
    if vm.frame().flags & crate::vm::fflags::RESULT_UNUSED != 0 {
        exec_sql(vm, &db, &sql);
        return Zval::Bool(false);
    }
    let mut handle: *mut ffi::sqlite3_stmt = std::ptr::null_mut();
    let rc = unsafe {
        ffi::sqlite3_prepare_v2(
            db.db.get(),
            sql.as_ptr() as *const c_char,
            sql.len() as c_int,
            &mut handle,
            std::ptr::null_mut(),
        )
    };
    if rc != ffi::SQLITE_OK {
        db_error(
            vm,
            &db,
            rc,
            &with_prefix(b"Unable to prepare statement: ", &errmsg(db.db.get())),
        );
        return Zval::Bool(false);
    }
    let out = match unsafe { ffi::sqlite3_step(handle) } {
        ffi::SQLITE_ROW => {
            if !entire_row {
                column_to_zval(&db, vm, handle, 0)
            } else {
                let count = unsafe { ffi::sqlite3_data_count(handle) };
                let mut a = ZArray::new();
                for i in 0..count {
                    let data = column_to_zval(&db, vm, handle, i);
                    let name = cstr_bytes(unsafe { ffi::sqlite3_column_name(handle, i) });
                    a.set(Key::from_bytes(&name), data);
                }
                Zval::arr(a)
            }
        }
        ffi::SQLITE_DONE => {
            if entire_row {
                Zval::arr(ZArray::new())
            } else {
                Zval::Null
            }
        }
        _ => {
            if vm.exception.is_none() {
                db_error(
                    vm,
                    &db,
                    unsafe { ffi::sqlite3_errcode(db.db.get()) },
                    &with_prefix(b"Unable to execute statement: ", &errmsg(db.db.get())),
                );
            }
            Zval::Bool(false)
        }
    };
    unsafe { ffi::sqlite3_finalize(handle) };
    out
}

fn create_function(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_o, db)) = db_this(vm) else {
        return Zval::Null;
    };
    let name = vm.zval_to_bytes_silent(&arg(args, 0));
    let callback = args.get(1).as_deref().cloned().unwrap_or(Zval::Null);
    let argc = opt_long(vm, args, 2, -1) as c_int;
    let flags = opt_long(vm, args, 3, 0) as c_int;
    if !check_init(vm, db.initialised.get(), "SQLite3") {
        return Zval::Null;
    }
    if name.is_empty() {
        return Zval::Bool(false);
    }
    let cname = CString::new(name.split(|&b| b == 0).next().unwrap_or(&[])).unwrap_or_default();
    let cb = Box::new(FuncCb {
        db: Rc::as_ptr(&db),
        func: Some(callback),
        fini: None,
        argc,
        name: cname,
    });
    let rc = unsafe {
        ffi::sqlite3_create_function(
            db.db.get(),
            cb.name.as_ptr(),
            argc,
            flags | SQLITE_UTF8,
            cb.as_ref() as *const FuncCb as *mut c_void,
            Some(func_cb),
            None,
            None,
        )
    };
    if rc != ffi::SQLITE_OK {
        return Zval::Bool(false);
    }
    db.funcs.borrow_mut().push(cb);
    Zval::Bool(true)
}

fn create_aggregate(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_o, db)) = db_this(vm) else {
        return Zval::Null;
    };
    let name = vm.zval_to_bytes_silent(&arg(args, 0));
    let step = args.get(1).as_deref().cloned().unwrap_or(Zval::Null);
    let fini = args.get(2).as_deref().cloned().unwrap_or(Zval::Null);
    let argc = opt_long(vm, args, 3, -1) as c_int;
    if !check_init(vm, db.initialised.get(), "SQLite3") {
        return Zval::Null;
    }
    if name.is_empty() {
        return Zval::Bool(false);
    }
    let cname = CString::new(name.split(|&b| b == 0).next().unwrap_or(&[])).unwrap_or_default();
    let cb = Box::new(FuncCb {
        db: Rc::as_ptr(&db),
        func: Some(step),
        fini: Some(fini),
        argc,
        name: cname,
    });
    let rc = unsafe {
        ffi::sqlite3_create_function(
            db.db.get(),
            cb.name.as_ptr(),
            argc,
            SQLITE_UTF8,
            cb.as_ref() as *const FuncCb as *mut c_void,
            None,
            Some(step_cb),
            Some(final_cb),
        )
    };
    if rc != ffi::SQLITE_OK {
        return Zval::Bool(false);
    }
    db.funcs.borrow_mut().push(cb);
    Zval::Bool(true)
}

fn create_collation(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_o, db)) = db_this(vm) else {
        return Zval::Null;
    };
    let name = vm.zval_to_bytes_silent(&arg(args, 0));
    let cmp = args.get(1).as_deref().cloned().unwrap_or(Zval::Null);
    if !check_init(vm, db.initialised.get(), "SQLite3") {
        return Zval::Null;
    }
    if name.is_empty() {
        return Zval::Bool(false);
    }
    let cname = CString::new(name.split(|&b| b == 0).next().unwrap_or(&[])).unwrap_or_default();
    let cb = Box::new(CollCb {
        db: Rc::as_ptr(&db),
        cmp,
        name: cname,
    });
    let rc = unsafe {
        ffi::sqlite3_create_collation(
            db.db.get(),
            cb.name.as_ptr(),
            SQLITE_UTF8,
            cb.as_ref() as *const CollCb as *mut c_void,
            Some(collation_cb),
        )
    };
    if rc != ffi::SQLITE_OK {
        return Zval::Bool(false);
    }
    db.collations.borrow_mut().push(cb);
    Zval::Bool(true)
}

fn set_authorizer(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_o, db)) = db_this(vm) else {
        return Zval::Null;
    };
    let cb = args.first().as_deref().cloned().unwrap_or(Zval::Null);
    if !check_init(vm, db.initialised.get(), "SQLite3") {
        return Zval::Null;
    }
    // NULL clears the previous callback
    *db.authorizer.borrow_mut() = if cb.is_null() { None } else { Some(cb) };
    Zval::Bool(true)
}

fn backup(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_o, source)) = db_this(vm) else {
        return Zval::Null;
    };
    let Zval::Obj(dest_obj) = arg(args, 0) else {
        return Zval::Null;
    };
    let Some(dest) = db_of(&dest_obj) else {
        return Zval::Null;
    };
    let src_name = opt_bytes(vm, args, 1, b"main");
    let dst_name = opt_bytes(vm, args, 2, b"main");
    if !check_init(vm, source.initialised.get(), "SQLite3") {
        return Zval::Null;
    }
    if !check_init(vm, dest.initialised.get(), "SQLite3") {
        return Zval::Null;
    }
    let csrc = CString::new(src_name).unwrap_or_default();
    let cdst = CString::new(dst_name).unwrap_or_default();
    let _g = source.enter(vm);
    let bk = unsafe {
        ffi::sqlite3_backup_init(dest.db.get(), cdst.as_ptr(), source.db.get(), csrc.as_ptr())
    };
    let rc = if bk.is_null() {
        unsafe { ffi::sqlite3_errcode(source.db.get()) }
    } else {
        // the last step reports SQLITE_DONE on success; finish carries the
        // real verdict, as in ext/sqlite3
        while unsafe { ffi::sqlite3_backup_step(bk, -1) } == ffi::SQLITE_OK {}
        unsafe { ffi::sqlite3_backup_finish(bk) }
    };
    if rc != ffi::SQLITE_OK {
        let msg: Vec<u8> = if rc == ffi::SQLITE_BUSY {
            b"Backup failed: source database is busy".to_vec()
        } else if rc == ffi::SQLITE_LOCKED {
            b"Backup failed: source database is locked".to_vec()
        } else {
            with_prefix(b"Backup failed: ", &errmsg(source.db.get()))
        };
        db_error(vm, &source, rc, &msg);
        return Zval::Bool(false);
    }
    Zval::Bool(true)
}

fn open_blob(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_o, db)) = db_this(vm) else {
        return Zval::Null;
    };
    let table = vm.zval_to_bytes_silent(&arg(args, 0));
    let column = vm.zval_to_bytes_silent(&arg(args, 1));
    let rowid = to_long(&arg(args, 2));
    let dbname = opt_bytes(vm, args, 3, b"main");
    let flags = opt_long(vm, args, 4, ffi::SQLITE_OPEN_READONLY as i64) as c_int;
    if !check_init(vm, db.initialised.get(), "SQLite3") {
        return Zval::Null;
    }
    let sqlite_flags = if flags & ffi::SQLITE_OPEN_READWRITE != 0 {
        ffi::SQLITE_OPEN_READWRITE
    } else {
        0
    };
    let ctable = CString::new(table).unwrap_or_default();
    let ccolumn = CString::new(column).unwrap_or_default();
    let cdb = CString::new(dbname).unwrap_or_default();
    let mut blob: *mut ffi::sqlite3_blob = std::ptr::null_mut();
    let rc = unsafe {
        ffi::sqlite3_blob_open(
            db.db.get(),
            cdb.as_ptr(),
            ctable.as_ptr(),
            ccolumn.as_ptr(),
            rowid,
            sqlite_flags,
            &mut blob,
        )
    };
    if rc != ffi::SQLITE_OK {
        db_error(
            vm,
            &db,
            unsafe { ffi::sqlite3_errcode(db.db.get()) },
            &with_prefix(b"Unable to open blob: ", &errmsg(db.db.get())),
        );
        return Zval::Bool(false);
    }
    let mode: &[u8] = if sqlite_flags != 0 { b"r+b" } else { b"rb" };
    let opened = super::streams::Opened::new(
        StreamData::SqliteBlob(Box::new(BlobStream::new(blob, flags))),
        None,
        "SQLite3",
        mode,
    );
    // _php_stream_write only requires a write op, so a read-only blob stays
    // "writable" here and the op reports the failure itself
    let s = opened.into_stream(vm, b"", true, true, "SQLite3::openBlob");
    make_resource(vm, ResourceKind::Stream(s))
}

fn enable_exceptions(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_o, db)) = db_this(vm) else {
        return Zval::Null;
    };
    let enable = truthy(&arg(args, 0));
    let old = db.exception.get();
    if !enable {
        let f = vm.current_function_name();
        vm.deprecated(format!("{f}(): Use of warnings for SQLite3 is deprecated"));
    }
    db.exception.set(enable);
    Zval::Bool(old)
}

// ---- SQLite3Stmt -------------------------------------------------------------

/// `SQLITE3_CHECK_INITIALIZED(db_obj, stmt_obj->initialised, SQLite3)` — the
/// first of the two checks every statement method makes.
fn stmt_exists(vm: &mut Vm, o: &ZObj) -> Option<Rc<StmtShared>> {
    let st = stmt_of(o);
    if !st.as_ref().is_some_and(|s| s.initialised.get()) {
        check_init(vm, false, "SQLite3");
        return None;
    }
    st
}

/// `... , stmt_obj->stmt != NULL, SQLite3Stmt)`
fn stmt_checked(vm: &mut Vm, o: &ZObj) -> Option<Rc<StmtShared>> {
    let st = stmt_exists(vm, o)?;
    if !check_init(vm, !st.stmt.get().is_null(), "SQLite3Stmt") {
        return None;
    }
    Some(st)
}

fn stmt_param_count(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let Some(st) = stmt_checked(vm, &o) else {
        return Zval::Null;
    };
    Zval::Long(unsafe { ffi::sqlite3_bind_parameter_count(st.stmt.get()) } as i64)
}

fn stmt_close(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let Some(st) = stmt_exists(vm, &o) else {
        return Zval::Null;
    };
    // zend_llist_del_element runs the free-list dtor, which finalizes
    let me = Rc::as_ptr(&st);
    st.db
        .free_list
        .borrow_mut()
        .retain(|w| !std::ptr::eq(w.as_ptr(), me));
    unsafe { ffi::sqlite3_finalize(st.stmt.get()) };
    st.initialised.set(false);
    Zval::Bool(true)
}

fn stmt_reset(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let Some(st) = stmt_checked(vm, &o) else {
        return Zval::Null;
    };
    let rc = unsafe { ffi::sqlite3_reset(st.stmt.get()) };
    if rc != ffi::SQLITE_OK {
        let h = unsafe { ffi::sqlite3_db_handle(st.stmt.get()) };
        db_error(
            vm,
            &st.db,
            rc,
            &with_prefix(b"Unable to reset statement: ", &errmsg(h)),
        );
        return Zval::Bool(false);
    }
    Zval::Bool(true)
}

fn stmt_clear(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let Some(st) = stmt_checked(vm, &o) else {
        return Zval::Null;
    };
    let rc = unsafe { ffi::sqlite3_clear_bindings(st.stmt.get()) };
    if rc != ffi::SQLITE_OK {
        let h = unsafe { ffi::sqlite3_db_handle(st.stmt.get()) };
        db_error(
            vm,
            &st.db,
            rc,
            &with_prefix(b"Unable to clear statement: ", &errmsg(h)),
        );
        return Zval::Bool(false);
    }
    st.bound.borrow_mut().clear();
    Zval::Bool(true)
}

fn stmt_read_only(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let Some(st) = stmt_checked(vm, &o) else {
        return Zval::Null;
    };
    Zval::Bool(unsafe { ffi::sqlite3_stmt_readonly(st.stmt.get()) } != 0)
}

fn stmt_busy(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let Some(st) = stmt_checked(vm, &o) else {
        return Zval::Null;
    };
    Zval::Bool(unsafe { ffi::sqlite3_stmt_busy(st.stmt.get()) } != 0)
}

fn stmt_explain(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let Some(st) = stmt_checked(vm, &o) else {
        return Zval::Null;
    };
    Zval::Long(unsafe { sqlite3_stmt_isexplain(st.stmt.get()) } as i64)
}

fn stmt_set_explain(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let mode = to_long(&arg(args, 0));
    // the range check runs before the initialised checks
    if !(0..=2).contains(&mode) {
        vm.arg_value_error(
            1,
            "must be one of the SQLite3Stmt::EXPLAIN_MODE_* constants",
        );
        return Zval::Null;
    }
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let Some(st) = stmt_checked(vm, &o) else {
        return Zval::Null;
    };
    Zval::Bool(unsafe { sqlite3_stmt_explain(st.stmt.get(), mode as c_int) } == ffi::SQLITE_OK)
}

/// `sqlite3stmt_bind`, shared by bindParam() and bindValue().
fn stmt_bind(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let Some(st) = stmt_checked(vm, &o) else {
        return Zval::Null;
    };
    // the raw argument: bindParam's is a reference, which PHP_SQLITE3_SET_TYPE
    // types as TEXT
    let parameter = args.get(1).as_deref().cloned().unwrap_or(Zval::Null);
    let (key, number) = match &arg(args, 0) {
        Zval::Str(s) => {
            let mut name = s.as_bytes().to_vec();
            if !matches!(name.first(), Some(b':') | Some(b'@')) {
                name.insert(0, b':');
            }
            let c = CString::new(name.split(|&b| b == 0).next().unwrap_or(&[])).unwrap_or_default();
            let idx = unsafe { ffi::sqlite3_bind_parameter_index(st.stmt.get(), c.as_ptr()) };
            (Key::Str(ZStr::new(name)), idx)
        }
        other => {
            let n = to_long(other) as c_int;
            (Key::Int(n as i64), n)
        }
    };
    if number < 1 {
        return Zval::Bool(false);
    }
    let typ = if passed(vm, 2) {
        to_long(&arg(args, 2)) as c_int
    } else {
        match &parameter {
            Zval::Long(_) | Zval::Bool(_) => ffi::SQLITE_INTEGER,
            Zval::Double(_) => ffi::SQLITE_FLOAT,
            Zval::Null => ffi::SQLITE_NULL,
            _ => ffi::SQLITE3_TEXT,
        }
    };
    let mut bound = st.bound.borrow_mut();
    // zend_hash_index_del(hash, param_number), then update by name or index
    bound.retain(|p| p.key != Key::Int(number as i64));
    match bound.iter().position(|p| p.key == key) {
        Some(i) => {
            bound[i].number = number;
            bound[i].typ = typ;
            bound[i].value = parameter;
        }
        None => bound.push(BoundParam {
            key,
            number,
            typ,
            value: parameter,
        }),
    }
    Zval::Bool(true)
}

fn stmt_get_sql(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let expand = truthy(&arg(args, 0));
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let Some(st) = stmt_checked(vm, &o) else {
        return Zval::Null;
    };
    let _g = st.db.enter(vm);
    if !bind_params(vm, &st) || vm.exception.is_some() {
        return Zval::Bool(false);
    }
    if expand {
        let p = unsafe { ffi::sqlite3_expanded_sql(st.stmt.get()) };
        let out = cstr_bytes(p);
        unsafe { ffi::sqlite3_free(p as *mut c_void) };
        Zval::Str(ZStr::new(out))
    } else {
        Zval::Str(ZStr::new(cstr_bytes(unsafe {
            ffi::sqlite3_sql(st.stmt.get())
        })))
    }
}

fn stmt_execute(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let Some(st) = stmt_exists(vm, &o) else {
        return Zval::Null;
    };
    let db = st.db.clone();
    let _g = db.enter(vm);
    // always reset before executing (bug #77051)
    unsafe { ffi::sqlite3_reset(st.stmt.get()) };
    if !bind_params(vm, &st) || vm.exception.is_some() {
        return Zval::Bool(false);
    }
    match unsafe { ffi::sqlite3_step(st.stmt.get()) } {
        ffi::SQLITE_ROW | ffi::SQLITE_DONE => {
            unsafe { ffi::sqlite3_reset(st.stmt.get()) };
            let r = Rc::new(ResultShared {
                db: st.db.clone(),
                stmt: st,
                stmt_obj: Some(o.clone()),
                is_prepared_statement: true,
                column_names: RefCell::new(None),
                column_count: Cell::new(-1),
            });
            match new_result_object(vm, r) {
                Some(o) => Zval::Obj(o),
                None => Zval::Bool(false),
            }
        }
        rc => {
            if rc == ffi::SQLITE_ERROR {
                unsafe { ffi::sqlite3_reset(st.stmt.get()) };
            }
            if vm.exception.is_none() {
                let h = unsafe { ffi::sqlite3_db_handle(st.stmt.get()) };
                db_error(
                    vm,
                    &st.db,
                    rc,
                    &with_prefix(b"Unable to execute statement: ", &errmsg(h)),
                );
            }
            Zval::Bool(false)
        }
    }
}

// ---- SQLite3Result -----------------------------------------------------------

fn result_checked(vm: &mut Vm, o: &ZObj) -> Option<Rc<ResultShared>> {
    let r = result_of(o);
    if !r.as_ref().is_some_and(|r| r.stmt.initialised.get()) {
        check_init(vm, false, "SQLite3Result");
        return None;
    }
    r
}

fn result_num_columns(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let Some(r) = result_checked(vm, &o) else {
        return Zval::Null;
    };
    Zval::Long(unsafe { ffi::sqlite3_column_count(r.stmt.stmt.get()) } as i64)
}

fn result_column_name(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let col = to_long(&arg(args, 0)) as c_int;
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let Some(r) = result_checked(vm, &o) else {
        return Zval::Null;
    };
    let p = unsafe { ffi::sqlite3_column_name(r.stmt.stmt.get(), col) };
    if p.is_null() {
        return Zval::Bool(false);
    }
    Zval::Str(ZStr::new(cstr_bytes(p)))
}

fn result_column_type(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let col = to_long(&arg(args, 0)) as c_int;
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let Some(r) = result_checked(vm, &o) else {
        return Zval::Null;
    };
    let stmt = r.stmt.stmt.get();
    if unsafe { ffi::sqlite3_data_count(stmt) } == 0 {
        return Zval::Bool(false);
    }
    Zval::Long(unsafe { ffi::sqlite3_column_type(stmt, col) } as i64)
}

fn result_fetch_array(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let mode = opt_long(vm, args, 0, BOTH);
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let Some(r) = result_checked(vm, &o) else {
        return Zval::Null;
    };
    let _g = r.db.enter(vm);
    let stmt = r.stmt.stmt.get();
    match unsafe { ffi::sqlite3_step(stmt) } {
        ffi::SQLITE_ROW => {
            // a discarded row is not fetched
            if vm.frame().flags & crate::vm::fflags::RESULT_UNUSED != 0 {
                return Zval::Bool(false);
            }
            if r.column_count.get() == -1 {
                r.column_count
                    .set(unsafe { ffi::sqlite3_column_count(stmt) } as i64);
            }
            let n = r.column_count.get() as c_int;
            if mode & 1 != 0 && r.column_names.borrow().is_none() {
                fill_column_names(&r, n);
            }
            let mut a = ZArray::new();
            fetch_one(&r.db, vm, &r, n, mode, &mut a);
            Zval::arr(a)
        }
        ffi::SQLITE_DONE => Zval::Bool(false),
        _ => {
            let h = unsafe { ffi::sqlite3_db_handle(stmt) };
            db_error(
                vm,
                &r.db,
                unsafe { ffi::sqlite3_errcode(h) },
                &with_prefix(b"Unable to execute statement: ", &errmsg(h)),
            );
            Zval::Bool(false)
        }
    }
}

fn result_fetch_all(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let mode = opt_long(vm, args, 0, BOTH);
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let Some(r) = result_checked(vm, &o) else {
        return Zval::Null;
    };
    let _g = r.db.enter(vm);
    let stmt = r.stmt.stmt.get();
    let nb = unsafe { ffi::sqlite3_column_count(stmt) };
    if mode & 1 != 0 && r.column_names.borrow().is_none() {
        fill_column_names(&r, nb);
    }
    r.column_count.set(nb as i64);
    let mut out = ZArray::new();
    loop {
        match unsafe { ffi::sqlite3_step(stmt) } {
            ffi::SQLITE_ROW => {
                let mut row = ZArray::new();
                fetch_one(&r.db, vm, &r, nb, mode, &mut row);
                out.push(Zval::arr(row));
            }
            ffi::SQLITE_DONE => break,
            _ => {
                if vm.exception.is_none() {
                    let h = unsafe { ffi::sqlite3_db_handle(stmt) };
                    db_error(
                        vm,
                        &r.db,
                        unsafe { ffi::sqlite3_errcode(h) },
                        &with_prefix(b"Unable to execute statement: ", &errmsg(h)),
                    );
                }
                return Zval::Bool(false);
            }
        }
    }
    Zval::arr(out)
}

fn result_reset(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let Some(r) = result_checked(vm, &o) else {
        return Zval::Null;
    };
    clear_column_names(&r);
    Zval::Bool(unsafe { ffi::sqlite3_reset(r.stmt.stmt.get()) } == ffi::SQLITE_OK)
}

fn result_finalize(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let Some(r) = result_checked(vm, &o) else {
        return Zval::Null;
    };
    clear_column_names(&r);
    if r.is_prepared_statement {
        unsafe { ffi::sqlite3_reset(r.stmt.stmt.get()) };
    } else {
        // dropping the internal statement from the free list finalizes it
        let me = Rc::as_ptr(&r.stmt);
        r.db.free_list
            .borrow_mut()
            .retain(|w| !std::ptr::eq(w.as_ptr(), me));
        if r.stmt.initialised.get() {
            unsafe { ffi::sqlite3_finalize(r.stmt.stmt.get()) };
            r.stmt.initialised.set(false);
        }
    }
    Zval::Bool(true)
}

// ---- the blob stream (`php_stream_sqlite3_ops`) ------------------------------

pub struct BlobStream {
    blob: *mut ffi::sqlite3_blob,
    pos: usize,
    size: usize,
    flags: c_int,
}

impl Drop for BlobStream {
    fn drop(&mut self) {
        if !self.blob.is_null() {
            unsafe { ffi::sqlite3_blob_close(self.blob) };
            self.blob = std::ptr::null_mut();
        }
    }
}

impl BlobStream {
    /// A freshly opened blob handle as stream state.
    pub(crate) fn new(blob: *mut ffi::sqlite3_blob, flags: c_int) -> BlobStream {
        let size = unsafe { ffi::sqlite3_blob_bytes(blob) }.max(0) as usize;
        BlobStream {
            blob,
            pos: 0,
            size,
            flags,
        }
    }

    /// `php_sqlite3_stream_write`: None is the op's -1.
    pub fn write(&mut self, data: &[u8], vm: &mut Vm) -> Option<usize> {
        if self.flags & ffi::SQLITE_OPEN_READONLY != 0 {
            let f = vm.current_function_name();
            vm.warn(format!(
                "{f}(): Can't write to blob stream: is open as read only"
            ));
            return None;
        }
        if self.pos + data.len() > self.size {
            let f = vm.current_function_name();
            vm.warn(format!(
                "{f}(): It is not possible to increase the size of a BLOB"
            ));
            return None;
        }
        let rc = unsafe {
            ffi::sqlite3_blob_write(
                self.blob,
                data.as_ptr() as *const c_void,
                data.len() as c_int,
                self.pos as c_int,
            )
        };
        if rc != ffi::SQLITE_OK {
            return None;
        }
        if self.pos + data.len() >= self.size {
            // the op saturates at the end; the eof flag comes from the caller
            self.pos = self.size;
        } else {
            self.pos += data.len();
        }
        Some(data.len())
    }

    /// `php_sqlite3_stream_read`: a request that reaches the end is clamped
    /// and flags eof, even when it also returns bytes.
    pub fn read_into(&mut self, buf: &mut [u8]) -> std::io::Result<(usize, bool)> {
        let mut count = buf.len();
        let mut eof = false;
        if self.pos + count >= self.size {
            count = self.size.saturating_sub(self.pos);
            eof = true;
        }
        if count > 0 {
            let rc = unsafe {
                ffi::sqlite3_blob_read(
                    self.blob,
                    buf.as_mut_ptr() as *mut c_void,
                    count as c_int,
                    self.pos as c_int,
                )
            };
            if rc != ffi::SQLITE_OK {
                return Err(std::io::Error::from_raw_os_error(libc::EIO));
            }
            self.pos += count;
        }
        Ok((count, eof))
    }

    /// `php_sqlite3_stream_seek`: a failed seek still clamps the position and
    /// reports -1 as the new stream position.
    pub fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
        let (ok, new) = match pos {
            SeekFrom::Start(o) => {
                if o > self.size as u64 {
                    (false, self.size)
                } else {
                    (true, o as usize)
                }
            }
            SeekFrom::Current(d) => {
                if d < 0 {
                    if self.pos < d.unsigned_abs() as usize {
                        (false, 0)
                    } else {
                        (true, self.pos - d.unsigned_abs() as usize)
                    }
                } else if self.pos + d as usize > self.size {
                    (false, self.size)
                } else {
                    (true, self.pos + d as usize)
                }
            }
            SeekFrom::End(d) => {
                if d > 0 {
                    (false, self.size)
                } else if (self.size as i64) < -d {
                    (false, 0)
                } else {
                    (true, (self.size as i64 + d) as usize)
                }
            }
        };
        self.pos = new;
        if ok {
            Ok(new as u64)
        } else {
            Err(std::io::Error::from_raw_os_error(libc::ESPIPE))
        }
    }

    /// New stream position after a seek (the op's `*newoffs`).
    pub fn position(&self) -> i64 {
        self.pos as i64
    }
}

// ---- class tables ------------------------------------------------------------

pub static SQLITE3: BuiltinClass = BuiltinClass {
    name: "sqlite3",
    methods: &[
        ("__construct", open_db),
        ("open", open_db),
        ("close", close_db),
        ("version", version),
        ("lastinsertrowid", last_insert_rowid),
        ("lasterrorcode", last_error_code),
        ("lastextendederrorcode", last_extended_error_code),
        ("lasterrormsg", last_error_msg),
        ("changes", changes),
        ("busytimeout", busy_timeout),
        ("loadextension", load_extension),
        ("backup", backup),
        ("escapestring", escape_string),
        ("prepare", prepare),
        ("exec", exec),
        ("query", query),
        ("querysingle", query_single),
        ("createfunction", create_function),
        ("createaggregate", create_aggregate),
        ("createcollation", create_collation),
        ("openblob", open_blob),
        ("enableexceptions", enable_exceptions),
        ("enableextendedresultcodes", enable_extended_result_codes),
        ("setauthorizer", set_authorizer),
    ],
    create: Some(create_db),
    no_new: false,
    no_clone: true,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

pub static SQLITE3_STMT: BuiltinClass = BuiltinClass {
    name: "sqlite3stmt",
    methods: &[
        ("bindparam", stmt_bind),
        ("bindvalue", stmt_bind),
        ("clear", stmt_clear),
        ("close", stmt_close),
        ("execute", stmt_execute),
        ("getsql", stmt_get_sql),
        ("paramcount", stmt_param_count),
        ("readonly", stmt_read_only),
        ("reset", stmt_reset),
        ("busy", stmt_busy),
        ("explain", stmt_explain),
        ("setexplain", stmt_set_explain),
    ],
    create: Some(create_stmt),
    no_new: false,
    no_clone: true,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

pub static SQLITE3_RESULT: BuiltinClass = BuiltinClass {
    name: "sqlite3result",
    methods: &[
        ("numcolumns", result_num_columns),
        ("columnname", result_column_name),
        ("columntype", result_column_type),
        ("fetcharray", result_fetch_array),
        ("fetchall", result_fetch_all),
        ("reset", result_reset),
        ("finalize", result_finalize),
    ],
    create: Some(create_result),
    no_new: false,
    no_clone: true,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

impl crate::object::NativeData for DbObj {
    fn trace(&self, visit: &mut dyn FnMut(&crate::zval::Zval)) {
        let d = &self.shared;
        if let Some(v) = d.authorizer.borrow().as_ref() {
            visit(v);
        }
        for cb in d.funcs.borrow().iter() {
            for v in [&cb.func, &cb.fini].into_iter().flatten() {
                visit(v);
            }
        }
        for cb in d.collations.borrow().iter() {
            visit(&cb.cmp);
        }
    }
}

impl crate::object::NativeData for StmtObj {
    // ext/sqlite3/sqlite3.c: statement uses zend_std_get_gc.
    fn gc_trace(&self, _: &mut dyn FnMut(&crate::zval::Zval)) {}

    fn trace(&self, visit: &mut dyn FnMut(&crate::zval::Zval)) {
        self.shared.trace(visit);
    }
}

impl crate::object::NativeData for StmtShared {
    fn trace(&self, visit: &mut dyn FnMut(&crate::zval::Zval)) {
        if let Some(o) = self.db_obj.borrow().as_ref() {
            visit(&Zval::Obj(o.clone()));
        }
        for p in self.bound.borrow().iter() {
            visit(&p.value);
        }
    }
}

impl crate::object::NativeData for ResultObj {
    // ext/sqlite3/sqlite3.c: result uses zend_std_get_gc.
    fn gc_trace(&self, _: &mut dyn FnMut(&crate::zval::Zval)) {}

    fn trace(&self, visit: &mut dyn FnMut(&crate::zval::Zval)) {
        if let Some(o) = &self.shared.stmt_obj {
            visit(&Zval::Obj(o.clone()));
        } else {
            self.shared.stmt.trace(visit);
        }
    }
}
