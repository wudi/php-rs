//! ext/pdo (`ext/pdo/pdo_dbh.c`, `pdo_stmt.c`) plus the `PdoDriver` boundary.
//!
//! The driver interface mirrors `pdo_dbh_methods`/`pdo_stmt_methods`: a driver
//! owns the connection and prepared statements, this module owns the Zend
//! surface (ZPP-shaped argument handling, fetch modes, error modes). Drivers
//! are `Rc<dyn PdoDriver>` stored in the PDO object's native state; the sqlite
//! one lives in `pdo_sqlite.rs` over the same `libsqlite3-sys` bindings as
//! `sqlite3.rs`.

#![forbid(unsafe_code)]

use crate::args::Arguments as CallArgs;
use crate::array::ArrayHandle;
use std::any::Any;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

use super::{BuiltinClass, arg, has_arg, this_obj};
use crate::array::{Key, ZArray};
use crate::class::ClassEntry;
use crate::func::FuncRef;
use crate::object::{Extra, WeakZObj, ZObj};
use crate::vm::Vm;
use crate::vm::errors::{EX_CODE, set_ex_prop};
use crate::zval::{ZStr, Zval};

pub static FUNCS: &[crate::builtins::signatures::Function] =
    &[php_function!("PDO", pdo_drivers() -> array)];

// ---- constants mirroring php_pdo_driver.h ------------------------------------

/// `enum pdo_fetch_type` plus `PDO_FETCH_FLAGS`.
pub mod fetch {
    pub const USE_DEFAULT: i64 = 0;
    pub const LAZY: i64 = 1;
    pub const ASSOC: i64 = 2;
    pub const NUM: i64 = 3;
    pub const BOTH: i64 = 4;
    pub const OBJ: i64 = 5;
    pub const BOUND: i64 = 6;
    pub const COLUMN: i64 = 7;
    pub const CLASS: i64 = 8;
    pub const INTO: i64 = 9;
    pub const FUNC: i64 = 10;
    pub const NAMED: i64 = 11;
    pub const KEY_PAIR: i64 = 12;

    pub const GROUP: i64 = 1 << 5;
    pub const UNIQUE: i64 = 1 << 6;
    pub const CLASSTYPE: i64 = 1 << 7;
    pub const PROPS_LATE: i64 = 1 << 8;
    pub const SERIALIZE: i64 = 1 << 9;
    pub const FLAGS: i64 = 0xFFFFFFF0u32 as i64;
    pub const FIRST_INVALID: i64 = 1 << 10;
}

/// `enum pdo_param_type`.
pub mod param {
    pub const NULL: i64 = 0;
    pub const INT: i64 = 1;
    pub const STR: i64 = 2;
    pub const LOB: i64 = 3;
    pub const STMT: i64 = 4;
    pub const BOOL: i64 = 5;
    pub const INPUT_OUTPUT: i64 = 1 << 31;
}

pub mod attr {
    pub const AUTOCOMMIT: i64 = 0;
    pub const PREFETCH: i64 = 1;
    pub const TIMEOUT: i64 = 2;
    pub const ERRMODE: i64 = 3;
    pub const SERVER_VERSION: i64 = 4;
    pub const CLIENT_VERSION: i64 = 5;
    pub const SERVER_INFO: i64 = 6;
    pub const CONNECTION_STATUS: i64 = 7;
    pub const CASE: i64 = 8;
    pub const CURSOR: i64 = 10;
    pub const ORACLE_NULLS: i64 = 11;
    pub const PERSISTENT: i64 = 12;
    pub const STATEMENT_CLASS: i64 = 13;
    pub const FETCH_TABLE_NAMES: i64 = 14;
    pub const FETCH_CATALOG_NAMES: i64 = 15;
    pub const DRIVER_NAME: i64 = 16;
    pub const STRINGIFY_FETCHES: i64 = 17;
    pub const MAX_COLUMN_LEN: i64 = 18;
    pub const DEFAULT_FETCH_MODE: i64 = 19;
    pub const EMULATE_PREPARES: i64 = 20;
    pub const DEFAULT_STR_PARAM: i64 = 21;
    pub const DRIVER_SPECIFIC: i64 = 1000;
}

pub mod errmode {
    pub const SILENT: i64 = 0;
    pub const WARNING: i64 = 1;
    pub const EXCEPTION: i64 = 2;
}

pub mod nulls {
    pub const NATURAL: i64 = 0;
    pub const EMPTY_STRING: i64 = 1;
    pub const TO_STRING: i64 = 2;
}

pub const ERR_NONE: &[u8] = b"00000";

// ---- SQLSTATE descriptions (ext/pdo/pdo_sqlstate.c) --------------------------

static SQLSTATE: &[(&[u8], &str)] = &include!("pdo_sqlstate.rs");

fn sqlstate_desc(code: &[u8]) -> Option<&'static str> {
    SQLSTATE.iter().find(|(c, _)| *c == code).map(|(_, d)| *d)
}

// ---- driver boundary ---------------------------------------------------------

/// A bound parameter (`struct pdo_bound_param_data`). `value` keeps the
/// reference for `bindParam`, as Zend does with `ZVAL_COPY`.
#[derive(Clone)]
pub struct BoundParam {
    pub paramno: i64,
    pub name: Option<Vec<u8>>,
    pub is_param: bool,
    pub param_type: i64,
    /// `bindParam` `$maxLength`. Zero means the driver picks the size.
    pub max_value_len: i64,
    pub value: Zval,
    pub driver_params: Zval,
}

/// `pdo_dbh_methods`: one connection. Errors are reported through the shared
/// `Db` (sqlstate) and `fetch_err`.
pub trait PdoDriver: crate::object::NativeData {
    fn driver_name(&self) -> &'static str;
    fn prepare(&self, vm: &mut Vm, sql: &[u8], st: &Stmt) -> bool;
    /// `doer`: rows affected, or None on error (already reported).
    fn do_query(&self, vm: &mut Vm, sql: &[u8]) -> Option<i64>;
    fn last_insert_id(&self, name: Option<&[u8]>) -> Option<Vec<u8>>;
    fn quote(&self, vm: &mut Vm, s: &[u8], typ: i64) -> Option<Vec<u8>>;
    fn begin(&self, vm: &mut Vm) -> bool;
    fn commit(&self, vm: &mut Vm) -> bool;
    fn rollback(&self, vm: &mut Vm) -> bool;
    fn in_transaction(&self) -> bool;
    /// `methods->check_liveness`: false discards a cached `ATTR_PERSISTENT`
    /// handle; a driver without the method always passes.
    fn check_liveness(&self) -> bool {
        true
    }
    /// `pdo_dbh_free_storage`: a persistent handle whose last PHP object is
    /// being destroyed rolls back an open transaction. There is no VM here to
    /// report a failed rollback to, and php ignores it too.
    fn rollback_on_close(&self) {}
    /// `pdo_dbh_free_storage` also closes the driver's connection. Zend frees
    /// the dbh even when a PDOStatement object is still alive from a cycle;
    /// without this, a worker thread leaks one server connection per request.
    /// Required rather than defaulted: a new driver that forgets it would
    /// silently reintroduce the leak.
    fn close_connection(&self);
    /// Release request-owned callbacks on a cached connection without closing
    /// the persistent native handle. Required for every driver.
    fn request_shutdown(&self);
    fn get_attribute(&self, vm: &mut Vm, attr: i64) -> Option<Zval>;
    /// false = attribute unsupported (the caller reports it).
    fn set_attribute(&self, vm: &mut Vm, attr: i64, v: &Zval) -> bool;
    /// `fetch_err`: (native code, message) when the last operation failed.
    fn fetch_err(&self) -> Option<(i64, Vec<u8>)>;
    /// `supports_placeholders`: drivers that leave it NONE have their query
    /// rewritten here (`pdo_parse_params`), which is what `ATTR_EMULATE_PREPARES`
    /// reports.
    fn placeholder_mode(&self) -> i64 {
        placeholder::BOTH
    }
    /// `ATTR_EMULATE_PREPARES` on a statement. Normally this follows
    /// `placeholder_mode`, but pgsql emulates with its own scanner, so it
    /// reports its per-connection flag while leaving `placeholder_mode` at BOTH
    /// to keep the generic rewriter out of the query.
    fn emulates_prepares(&self) -> bool {
        self.placeholder_mode() == placeholder::NONE
    }
    /// `fetch_err`'s array form (`dblib_fetch_error` appends up to five items).
    /// Returns false when there is nothing to report.
    fn fill_error_info(&self, _st: Option<&Stmt>, info: &mut ZArray) -> bool {
        let Some((code, msg)) = self.fetch_err() else {
            return false;
        };
        info.push(Zval::Long(code));
        info.push(Zval::Str(ZStr::new(msg)));
        true
    }
    fn as_any(&self) -> &dyn Any;
}

/// `PDO_PLACEHOLDER_*` (php_pdo_driver.h).
pub mod placeholder {
    pub const NONE: i64 = 0;
    pub const NAMED: i64 = 1;
    pub const POSITIONAL: i64 = 2;
    pub const BOTH: i64 = NAMED | POSITIONAL;
}

/// `pdo_stmt_methods`: one prepared statement.
pub trait PdoStmt: crate::object::NativeData {
    fn execute(&self, vm: &mut Vm, st: &Stmt) -> bool;
    /// `fetcher` + `get_col`: the whole row, materialized.
    fn fetch(&self, vm: &mut Vm, st: &Stmt) -> Option<Vec<Zval>>;
    /// `describer` for column `col`: its name.
    fn describe(&self, col: usize) -> Option<ZStr>;
    /// `pdo_column_data.maxlen`, reported as `getColumnMeta()["len"]`.
    fn describe_maxlen(&self, _col: usize) -> i64 {
        -1
    }
    /// `pdo_column_data.precision`, reported as `getColumnMeta()["precision"]`.
    fn describe_precision(&self, _col: usize) -> i64 {
        0
    }
    fn column_count(&self) -> i64;
    fn row_count(&self) -> i64;
    fn close_cursor(&self);
    /// True when the statement keeps its own error info (pdo_mysql's
    /// `S->einfo`), so the connection's must not stand in for it.
    fn owns_err(&self) -> bool {
        false
    }
    /// The statement's own `(native code, message)`.
    fn fetch_err(&self) -> Option<(i64, Vec<u8>)> {
        None
    }
    /// `cursor_closer` with the statement in hand: `false` when draining the
    /// remaining rowsets failed, so `closeCursor()` reports the error and
    /// returns false (pdo_mysql). The default keeps `close_cursor`'s answer.
    fn close_cursor_checked(&self, _st: &Stmt) -> bool {
        self.close_cursor();
        true
    }
    fn column_meta(&self, vm: &mut Vm, st: &Stmt, col: usize) -> Option<ZArray>;
    /// `next_rowset` is registered: `nextRowset()` is supported.
    fn has_next_rowset(&self) -> bool {
        false
    }
    /// `pdo_stmt_do_next_rowset`: advance to the next result set.
    fn next_rowset(&self, _vm: &mut Vm, _st: &Stmt) -> bool {
        false
    }
    fn get_attribute(&self, vm: &mut Vm, attr: i64) -> Option<Zval>;
    fn set_attribute(&self, vm: &mut Vm, attr: i64, v: &Zval) -> bool;
    /// `get_attribute` with the statement in hand: a driver that must report
    /// an error (pgsql's `ATTR_RESULT_MEMORY_SIZE` on an unexecuted statement)
    /// overrides this. The default forwards to `get_attribute`.
    fn stmt_get_attribute(&self, vm: &mut Vm, attr: i64, _st: &Stmt) -> Option<Zval> {
        self.get_attribute(vm, attr)
    }
    /// `methods->get_attribute`/`set_attribute`: a driver with neither answers
    /// only the generic attributes, and reports its own message.
    fn has_attribute_methods(&self) -> bool {
        true
    }
    fn as_any(&self) -> &dyn Any;
    /// `get_col`'s OID-as-large-object branch: a LOB stream for column `col`.
    fn fetch_lob(&self, _vm: &mut Vm, _st: &Stmt, _col: usize) -> Option<Zval> {
        None
    }
    /// `PDO_PARAM_EVT_NORMALIZE`: map a parameter name onto its position and
    /// reject one the query does not define. Called as the parameter is
    /// registered, which is when the reference dispatches it.
    fn normalize_param(&self, _vm: &mut Vm, _st: &Stmt, _p: &mut BoundParam) -> bool {
        true
    }
    /// Per-statement `ATTR_EMULATE_PREPARES` answer. `stmt->supports_placeholders`
    /// lives on the statement, so a driver whose emulation is chosen per
    /// prepare (pgsql's options, scroll cursors) answers here; None defers to
    /// the connection driver's `emulates_prepares`.
    fn emulate_override(&self) -> Option<bool> {
        None
    }
    /// `PDO_PARAM_EVT_EXEC_PRE`: a chance to rewrite bound values before the
    /// driver binds them (pdo_mysql's PDO::PARAM_LOB stream conversion).
    fn exec_pre(&self, _vm: &mut Vm, _st: &Stmt) -> bool {
        true
    }
}

// ---- per-connection state ----------------------------------------------------

/// Column data filled by `pdo_stmt_describe_columns`.
pub struct Column {
    pub name: ZStr,
}

pub struct Db {
    pub driver: RefCell<Option<Rc<dyn PdoDriver>>>,
    /// `dbh->error_code`: "" before any error, "00000" after a clear.
    pub error_code: RefCell<Vec<u8>>,
    pub error_mode: Cell<i64>,
    pub desired_case: Cell<i64>,
    pub oracle_nulls: Cell<i64>,
    pub default_fetch_type: Cell<i64>,
    pub stringify: Cell<bool>,
    pub is_persistent: Cell<bool>,
    pub in_txn: Cell<bool>,
    /// `dbh->auto_commit`, written by `PDO::ATTR_AUTOCOMMIT`
    pub auto_commit: Cell<bool>,
    /// `dbh->def_stmt_ce` and `def_stmt_ctor_args`
    pub def_stmt: RefCell<Option<Rc<ClassEntry>>>,
    pub def_stmt_ctor_args: RefCell<Option<Zval>>,
    /// `dbh->query_stmt`: the statement whose error the db reports
    pub query_stmt: RefCell<Option<ZObj>>,
}

impl Db {
    pub fn new() -> Rc<Db> {
        Rc::new(Db {
            driver: RefCell::new(None),
            error_code: RefCell::new(Vec::new()),
            error_mode: Cell::new(errmode::EXCEPTION),
            desired_case: Cell::new(0),
            oracle_nulls: Cell::new(nulls::NATURAL),
            default_fetch_type: Cell::new(fetch::BOTH),
            stringify: Cell::new(false),
            is_persistent: Cell::new(false),
            in_txn: Cell::new(false),
            auto_commit: Cell::new(true),
            def_stmt: RefCell::new(None),
            def_stmt_ctor_args: RefCell::new(None),
            query_stmt: RefCell::new(None),
        })
    }

    pub(crate) fn driver(&self) -> Option<Rc<dyn PdoDriver>> {
        self.driver.borrow().clone()
    }

    fn clear_err(&self) {
        self.error_code.borrow_mut().clear();
        self.error_code.borrow_mut().extend_from_slice(ERR_NONE);
        *self.query_stmt.borrow_mut() = None;
    }

    fn has_error(&self) -> bool {
        self.error_code.borrow().as_slice() != ERR_NONE
    }

    fn set_code(&self, code: &[u8]) {
        let mut c = self.error_code.borrow_mut();
        c.clear();
        c.extend_from_slice(code);
    }

    fn in_transaction(&self) -> bool {
        match self.driver() {
            Some(d) => d.in_transaction(),
            None => self.in_txn.get(),
        }
    }
}

impl Drop for Db {
    fn drop(&mut self) {
        // A PDOStatement can keep `Rc<Db>` alive in a reference cycle that the
        // collector has not run yet. Zend's `pdo_dbh_free_storage` closes the
        // connection when the dbh is freed, not when the driver object is.
        if let Some(d) = self.driver.borrow().as_ref() {
            d.close_connection();
        }
    }
}

/// `php_pdo_dbh_fetch_object`.
pub struct DbObj {
    pub d: Rc<Db>,
}

impl Drop for DbObj {
    fn drop(&mut self) {
        // the persistent list's reference is the `<= 2` other one; statements
        // share the `Db` too, but php counts only PDO objects, so a live
        // statement here only makes us skip a rollback php would do
        if self.d.is_persistent.get()
            && Rc::strong_count(&self.d) <= 2
            && let Some(d) = self.d.driver()
            && d.in_transaction()
        {
            d.rollback_on_close();
            self.d.in_txn.set(false);
            crate::pdo_pool::record_txn_rollback();
        }
    }
}

type BoundParameterMap = Vec<(Vec<u8>, i64)>;

/// `php_pdo_stmt_fetch_object`: the statement state. `driver` is None for an
/// object that was never prepared by a PDO connection.
pub struct Stmt {
    pub db: Rc<Db>,
    pub driver: RefCell<Option<Rc<dyn PdoStmt>>>,
    pub query_string: RefCell<Vec<u8>>,
    pub active_query: RefCell<Option<Vec<u8>>>,
    pub executed: Cell<bool>,
    pub row_count: Cell<i64>,
    pub column_count: Cell<i64>,
    pub columns: RefCell<Vec<Column>>,
    pub params: RefCell<Vec<BoundParam>>,
    pub bound_columns: RefCell<Vec<BoundParam>>,
    pub fetch: RefCell<FetchCfg>,
    pub default_fetch_type: Cell<i64>,
    /// `stmt->error_code`
    pub error_code: RefCell<Vec<u8>>,
    /// the current row, for `get_col` (FETCH_LAZY/PDORow and bound columns)
    pub current: RefCell<Option<Vec<Zval>>>,
    /// `stmt->lazy_object_ref`
    pub lazy_row: RefCell<Option<WeakZObj>>,
    /// the statement object itself (the PDORow's back pointer)
    pub stmt_obj: RefCell<Option<WeakZObj>>,
    /// `stmt->database_object_handle`: keeps the PDO object alive
    pub db_obj: RefCell<Option<ZObj>>,
    pub in_fetch: Cell<bool>,
    /// Set while the driver is executing or stepping a statement so a SQL
    /// callback (e.g. SQLite collation/UDF) cannot re-enter closeCursor/execute/fetch.
    pub in_execute: Cell<bool>,
    /// `stmt->in_param_event`: set while `dispatch_param_event` runs so a
    /// parameter `__toString()` cannot rebind/re-execute mid-FOREACH.
    pub in_param_event: Cell<bool>,
    /// `stmt->bound_param_map`: `:name` -> position, filled by
    /// `pdo_parse_params`. Present means the query uses the `?` style.
    pub bound_param_map: RefCell<Option<BoundParameterMap>>,
    /// `pdo_parse_params` failed and already reported: `execute` returns false
    /// without raising the error a second time, as Zend's early return does
    pub parse_failed: Cell<bool>,
    /// the `driver_options` array `prepare()` was given (pgsql reads its
    /// cursor/prefetch/emulation options from it)
    pub driver_options: RefCell<Option<ZArray>>,
}

/// `stmt->fetch` (the `pdo_fetch` union plus the column).
#[derive(Clone, Default)]
pub struct FetchCfg {
    pub column: i64,
    pub cls: Option<Rc<ClassEntry>>,
    pub ctor_args: Option<Zval>,
    pub into: Option<ZObj>,
    pub func: Option<Zval>,
    pub func_call: Option<crate::vm::Call>,
}

/// A per-call fetch override must not replace setFetchMode's persistent payload.
struct FetchRestore(Rc<Stmt>, Option<FetchCfg>);
impl Drop for FetchRestore {
    fn drop(&mut self) {
        let saved = self.1.take().unwrap();
        // Release callback/constructor objects after releasing the RefCell borrow:
        // their destructors may re-enter the statement.
        let temporary = std::mem::replace(&mut *self.0.fetch.borrow_mut(), saved);
        drop(temporary);
    }
}
fn save_fetch_config(st: &Rc<Stmt>) -> FetchRestore {
    FetchRestore(st.clone(), Some(st.fetch.borrow().clone()))
}

impl Stmt {
    pub fn new(db: Rc<Db>) -> Rc<Stmt> {
        Rc::new(Stmt {
            db,
            driver: RefCell::new(None),
            query_string: RefCell::new(Vec::new()),
            active_query: RefCell::new(None),
            executed: Cell::new(false),
            row_count: Cell::new(0),
            column_count: Cell::new(0),
            columns: RefCell::new(Vec::new()),
            params: RefCell::new(Vec::new()),
            bound_columns: RefCell::new(Vec::new()),
            fetch: RefCell::new(FetchCfg::default()),
            default_fetch_type: Cell::new(fetch::BOTH),
            error_code: RefCell::new(Vec::new()),
            current: RefCell::new(None),
            lazy_row: RefCell::new(None),
            stmt_obj: RefCell::new(None),
            db_obj: RefCell::new(None),
            in_fetch: Cell::new(false),
            in_execute: Cell::new(false),
            in_param_event: Cell::new(false),
            bound_param_map: RefCell::new(None),
            parse_failed: Cell::new(false),
            driver_options: RefCell::new(None),
        })
    }

    fn clear_err(&self) {
        let mut c = self.error_code.borrow_mut();
        c.clear();
        c.extend_from_slice(ERR_NONE);
    }

    pub(crate) fn driver(&self) -> Option<Rc<dyn PdoStmt>> {
        self.driver.borrow().clone()
    }

    /// `pdo_stmt_disallow_reentrant_param_event`.
    pub fn disallow_reentrant_param_event(&self, vm: &mut Vm) -> bool {
        if self.in_param_event.get() {
            vm.throw_error(
                "Error",
                "Cannot modify a PDOStatement while parameter hooks are running",
            );
            return false;
        }
        true
    }
}

impl Drop for Stmt {
    fn drop(&mut self) {
        self.lazy_row.get_mut().take();
    }
}

pub struct StmtObj {
    pub s: Rc<Stmt>,
}

/// State of a `PDORow` (`pdo_row_t`): the statement whose current row it
/// shows. The row object holds no values; `row_prop_read` calls `fetch_value`
/// on the statement, as Zend does.
pub struct RowObj {
    pub stmt: Option<ZObj>,
}

/// State of the `InternalIterator` returned by `PDOStatement::getIterator()`.
pub struct PdoIterData {
    pub stmt: Option<ZObj>,
    key: i64,
    ahead: Option<Zval>,
    rewound: bool,
}

fn db_of(o: &ZObj) -> Option<Rc<Db>> {
    o.native::<DbObj, _>(|d| d.d.clone())
}

fn stmt_of(o: &ZObj) -> Option<Rc<Stmt>> {
    o.native::<Option<StmtObj>, _>(|s| s.as_ref().map(|s| s.s.clone()))
        .flatten()
}

// `EG(persistent_list)`: `ATTR_PERSISTENT` connections, keyed as
// `PDO:DBH:DSN=<dsn>:<user>:<password>[:<user key>]` (pdo_dbh.c).
// Wrapped in `ThreadPdoPool` with process-wide atomic telemetry, idle/lifetime
// eviction, per-worker LRU bounds, and generation-based cross-worker clear.

pub(crate) struct PooledDbInfo {
    pub driver: &'static str,
    pub dsn: Vec<u8>,
    pub age_ms: u64,
    pub idle_ms: u64,
    pub uses: u64,
    pub in_use: bool,
}

struct PooledDb {
    db: Rc<Db>,
    driver_name: &'static str,
    sanitized_dsn: Vec<u8>,
    created_at: std::time::Instant,
    last_used_at: std::time::Instant,
    use_count: u64,
}

impl PooledDb {
    #[inline]
    fn is_idle(&self) -> bool {
        Rc::strong_count(&self.db) == 1
    }

    #[inline]
    fn is_expired(&self, now: std::time::Instant, cfg: crate::pdo_pool::PdoPoolConfig) -> bool {
        if cfg.idle_timeout_ms > 0
            && now.duration_since(self.last_used_at).as_millis() as u64 >= cfg.idle_timeout_ms
        {
            return true;
        }
        if cfg.max_lifetime_ms > 0
            && now.duration_since(self.created_at).as_millis() as u64 >= cfg.max_lifetime_ms
        {
            return true;
        }
        false
    }
}

struct ThreadPdoPool {
    entries: std::collections::HashMap<Vec<u8>, PooledDb>,
    clear_gen: u64,
}

impl ThreadPdoPool {
    fn new() -> Self {
        Self {
            entries: std::collections::HashMap::new(),
            clear_gen: crate::pdo_pool::clear_generation(),
        }
    }
}

impl Drop for ThreadPdoPool {
    fn drop(&mut self) {
        let _pause = crate::mem::pause();
        let n = self.entries.len();
        for (_, entry) in self.entries.drain() {
            if let Some(d) = entry.db.driver() {
                d.close_connection();
            }
        }
        if n > 0 {
            crate::pdo_pool::record_close(n);
        }
    }
}

thread_local! {
    static PERSISTENT: RefCell<ThreadPdoPool> = RefCell::new(ThreadPdoPool::new());
    /// Non-persistent dbh handles created by this request. A PDOStatement can
    /// keep `Rc<Db>` in a cycle the collector has not run, so request teardown
    /// closes these explicitly instead of waiting for `Db::drop`.
    static REQUEST_DBS: RefCell<Vec<std::rc::Weak<Db>>> = const { RefCell::new(Vec::new()) };
}

fn detach_or_close_pooled(entry: PooledDb) {
    if entry.is_idle() {
        if let Some(d) = entry.db.driver() {
            d.close_connection();
        }
    } else {
        // Still referenced by a live PDO object in the current request: stop
        // treating it as persistent so request teardown closes it cleanly.
        entry.db.is_persistent.set(false);
        REQUEST_DBS.with(|d| d.borrow_mut().push(Rc::downgrade(&entry.db)));
    }
}

fn sync_clear_generation() {
    let target_gen = crate::pdo_pool::clear_generation();
    let drained: Vec<PooledDb> = {
        let _pause = crate::mem::pause();
        PERSISTENT.with(|p| {
            let mut pool = p.borrow_mut();
            if pool.clear_gen == target_gen {
                return Vec::new();
            }
            pool.clear_gen = target_gen;
            pool.entries.drain().map(|(_, v)| v).collect()
        })
    };
    let n = drained.len();
    if n > 0 {
        for entry in drained {
            detach_or_close_pooled(entry);
        }
        crate::pdo_pool::record_close(n);
        crate::pdo_pool::record_clear(n);
    }
}

pub(crate) fn worker_persistent_count() -> usize {
    PERSISTENT.with(|p| p.borrow().entries.len())
}

pub(crate) fn list_worker_persistent() -> Vec<PooledDbInfo> {
    sync_clear_generation();
    let now = std::time::Instant::now();
    PERSISTENT.with(|p| {
        let pool = p.borrow();
        let mut items: Vec<PooledDbInfo> = pool
            .entries
            .values()
            .map(|e| PooledDbInfo {
                driver: e.driver_name,
                dsn: e.sanitized_dsn.clone(),
                age_ms: now.duration_since(e.created_at).as_millis() as u64,
                idle_ms: now.duration_since(e.last_used_at).as_millis() as u64,
                uses: e.use_count,
                in_use: !e.is_idle(),
            })
            .collect();
        items.sort_by(|a, b| a.dsn.cmp(&b.dsn));
        items
    })
}

pub(crate) fn evict_worker_idle(max_idle_ms: u64) -> usize {
    sync_clear_generation();
    let now = std::time::Instant::now();
    let evicted: Vec<PooledDb> = {
        let _pause = crate::mem::pause();
        PERSISTENT.with(|p| {
            let mut pool = p.borrow_mut();
            let mut keys = Vec::new();
            for (k, e) in &pool.entries {
                if e.is_idle()
                    && now.duration_since(e.last_used_at).as_millis() as u64 >= max_idle_ms
                {
                    keys.push(k.clone());
                }
            }
            keys.into_iter()
                .filter_map(|k| pool.entries.remove(&k))
                .collect()
        })
    };
    let n = evicted.len();
    for entry in evicted {
        detach_or_close_pooled(entry);
    }
    if n > 0 {
        crate::pdo_pool::record_close(n);
        crate::pdo_pool::record_idle_eviction(n);
    }
    n
}

pub(crate) fn clear_worker_persistent(new_gen: Option<u64>) -> usize {
    let drained: Vec<PooledDb> = {
        let _pause = crate::mem::pause();
        PERSISTENT.with(|p| {
            let mut pool = p.borrow_mut();
            if let Some(g) = new_gen {
                pool.clear_gen = g;
            }
            pool.entries.drain().map(|(_, v)| v).collect()
        })
    };
    let n = drained.len();
    for entry in drained {
        detach_or_close_pooled(entry);
    }
    if n > 0 {
        crate::pdo_pool::record_close(n);
        crate::pdo_pool::record_clear(n);
    }
    n
}

fn sweep_expired_idle() {
    let cfg = crate::pdo_pool::config();
    if cfg.idle_timeout_ms == 0 && cfg.max_lifetime_ms == 0 {
        return;
    }
    let now = std::time::Instant::now();
    let evicted: Vec<PooledDb> = {
        let _pause = crate::mem::pause();
        PERSISTENT.with(|p| {
            let mut pool = p.borrow_mut();
            let mut keys = Vec::new();
            for (k, e) in &pool.entries {
                if e.is_idle() && e.is_expired(now, cfg) {
                    keys.push(k.clone());
                }
            }
            keys.into_iter()
                .filter_map(|k| pool.entries.remove(&k))
                .collect()
        })
    };
    let n = evicted.len();
    for entry in evicted {
        detach_or_close_pooled(entry);
    }
    if n > 0 {
        crate::pdo_pool::record_close(n);
        crate::pdo_pool::record_idle_eviction(n);
    }
}

/// `php_request_shutdown`: Zend frees the dbh (and its connection) even when
/// userland still references the PDO object from a static property or a cycle.
pub fn close_request_connections() {
    let dbs = REQUEST_DBS.with(|d| std::mem::take(&mut *d.borrow_mut()));
    for w in dbs {
        let Some(db) = w.upgrade() else { continue };
        if let Some(d) = db.driver()
            && !db.is_persistent.get()
        {
            d.close_connection();
        }
    }
    // A persistent connection may survive, never its request's PHP objects,
    // callbacks, statement class or transaction. Do not hold the pool borrow
    // while dropping values (their destructors may re-enter PDO).
    let cached: Vec<_> =
        PERSISTENT.with(|p| p.borrow().entries.values().map(|e| e.db.clone()).collect());
    for db in cached {
        db.query_stmt.borrow_mut().take();
        db.def_stmt_ctor_args.borrow_mut().take();
        db.def_stmt.borrow_mut().take();
        if let Some(driver) = db.driver() {
            driver.request_shutdown();
            if driver.in_transaction() {
                driver.rollback_on_close();
                crate::pdo_pool::record_txn_rollback();
            }
        }
        db.in_txn.set(false);
    }
    sync_clear_generation();
    sweep_expired_idle();
}

// ---- error reporting (ext/pdo/pdo_dbh.c) --------------------------------------

/// `pdo_throw_exception`: errorInfo `[sqlstate, errcode, msg]`, int code.
#[cfg(any(
    feature = "ext-pdo-pgsql",
    feature = "ext-sqlite3",
    feature = "ext-pdo-sqlite",
    feature = "ext-mysqli",
    feature = "ext-pdo-mysql"
))]
pub(crate) fn throw_pdo_exception(vm: &mut Vm, sqlstate: &[u8], errcode: i64, msg: &[u8]) {
    let text = format!(
        "SQLSTATE[{}] [{}] {}",
        String::from_utf8_lossy(sqlstate),
        errcode,
        String::from_utf8_lossy(msg)
    );
    let ex = vm.new_exception(b"PDOException", text.as_bytes(), errcode);
    let mut info = ZArray::new();
    info.push(Zval::Str(ZStr::from_slice(sqlstate)));
    info.push(Zval::Long(errcode));
    info.push(Zval::Str(ZStr::from_slice(msg)));
    set_error_info(&ex, Zval::arr(info));
    vm.throw(ex);
}

fn new_pdo_exception(vm: &mut Vm, message: &str, code: Zval, info: Option<Zval>) -> ZObj {
    let ex = vm.new_exception(b"PDOException", message.as_bytes(), 0);
    set_ex_prop(&ex, EX_CODE, code);
    if let Some(i) = info {
        set_error_info(&ex, i);
    }
    ex
}

/// `PDOException::$errorInfo` slot: the declared property after Exception's.
fn set_error_info(ex: &ZObj, v: Zval) {
    let ce = ex.ce();
    if let Some(slot) = ce
        .props
        .keys()
        .position(|k| k.as_bytes().eq_ignore_ascii_case(b"errorInfo"))
    {
        set_ex_prop(ex, slot, v);
    }
}

/// `pdo_raise_impl_error`.
pub(super) fn raise_impl_error(
    vm: &mut Vm,
    db: &Rc<Db>,
    st: Option<&Stmt>,
    sqlstate: &[u8],
    supp: Option<&str>,
) {
    match st {
        Some(s) => {
            let mut c = s.error_code.borrow_mut();
            c.clear();
            c.extend_from_slice(sqlstate);
        }
        None => db.set_code(sqlstate),
    }
    let desc = sqlstate_desc(sqlstate).unwrap_or("<<Unknown error>>");
    let state = String::from_utf8_lossy(sqlstate);
    let message = match supp {
        Some(s) => format!("SQLSTATE[{state}]: {desc}: {s}"),
        None => format!("SQLSTATE[{state}]: {desc}"),
    };
    if db.error_mode.get() != errmode::EXCEPTION {
        // `php_error_docref`: the active function name prefixes the message
        vm.warn(format!("{}(): {message}", vm.current_function_name()));
        return;
    }
    let mut info = ZArray::new();
    info.push(Zval::Str(ZStr::from_slice(sqlstate)));
    info.push(Zval::Long(0));
    let ex = new_pdo_exception(
        vm,
        &message,
        Zval::Str(ZStr::from_slice(sqlstate)),
        Some(Zval::arr(info)),
    );
    vm.throw(ex);
}

/// `pdo_handle_error`: the driver-reported failure, from the dbh or a stmt.
pub fn handle_error(vm: &mut Vm, db: &Rc<Db>, st: Option<&Rc<Stmt>>) {
    let code = match st {
        Some(s) => s.error_code.borrow().clone(),
        None => db.error_code.borrow().clone(),
    };
    handle_error_with(vm, db, code, st.map(|s| &**s));
}

/// `PDO_HANDLE_STMT_ERR` for a driver that holds only the inner `Stmt`.
pub fn handle_error_stmt(vm: &mut Vm, db: &Rc<Db>, st: &Stmt) {
    let code = st.error_code.borrow().clone();
    handle_error_with(vm, db, code, Some(st));
}

fn handle_error_with(vm: &mut Vm, db: &Rc<Db>, code: Vec<u8>, st: Option<&Stmt>) {
    let mode = db.error_mode.get();
    if mode == errmode::SILENT {
        return;
    }
    let desc = sqlstate_desc(&code).unwrap_or("<<Unknown error>>");
    let fetched = db.driver();
    let mut info = ZArray::new();
    info.push(Zval::Str(ZStr::from_slice(&code)));
    let mut native_code = 0;
    let mut supp: Option<Vec<u8>> = None;
    if let Some(d) = &fetched {
        let mut extra = ZArray::new();
        if d.fill_error_info(st, &mut extra) {
            // `add_next_index_*` from fetch_err: the native code and message
            // come first, then whatever else the driver appends
            if let Some(v) = extra.get_int(0) {
                native_code = crate::vm::ops::to_long(&v.deref());
            }
            let s_entry = extra.get_int(1);
            if let Some(Zval::Str(s)) = s_entry.as_deref() {
                supp = Some(s.as_bytes().to_vec());
            }
            for (_, v) in extra.iter() {
                info.push(v.clone());
            }
        }
    }
    let state = String::from_utf8_lossy(&code);
    let message = match (&supp, native_code) {
        (Some(m), n) if n != 0 => format!(
            "SQLSTATE[{state}]: {desc}: {n} {}",
            String::from_utf8_lossy(m)
        ),
        (Some(m), _) => format!("SQLSTATE[{state}]: {desc}: {}", String::from_utf8_lossy(m)),
        (None, _) => format!("SQLSTATE[{state}]: {desc}"),
    };
    if mode == errmode::WARNING {
        vm.warn(format!("{}(): {message}", vm.current_function_name()));
        return;
    }
    if vm.exception.is_none() {
        let ex = new_pdo_exception(
            vm,
            &message,
            Zval::Str(ZStr::from_slice(&code)),
            Some(Zval::arr(info)),
        );
        vm.throw(ex);
    }
}

fn handle_dbh_err(vm: &mut Vm, db: &Rc<Db>) {
    if db.has_error() {
        handle_error(vm, db, None);
    }
}

fn handle_stmt_err(vm: &mut Vm, st: &Rc<Stmt>) {
    if st.error_code.borrow().as_slice() != ERR_NONE {
        handle_error(vm, &st.db, Some(st));
    }
}

// ---- object plumbing ---------------------------------------------------------

pub fn create_db(_vm: &mut Vm, _ce: &Rc<ClassEntry>) -> Extra {
    Extra::Native(Box::new(DbObj { d: Db::new() }))
}

fn create_stmt(_vm: &mut Vm, _ce: &Rc<ClassEntry>) -> Extra {
    // `new PDOStatement` leaves the statement uninitialized (no dbh); the
    // state is only ever installed by PDO::prepare()/query()
    Extra::Native(Box::new(None::<StmtObj>))
}

fn create_row(_vm: &mut Vm, _ce: &Rc<ClassEntry>) -> Extra {
    Extra::Native(Box::new(RowObj { stmt: None }))
}

fn this_db(vm: &mut Vm) -> Option<(ZObj, Rc<Db>)> {
    let o = this_obj(vm)?;
    let d = db_of(&o)?;
    Some((o, d))
}

fn this_stmt(vm: &mut Vm) -> Option<(ZObj, Rc<Stmt>)> {
    let o = this_obj(vm)?;
    match stmt_of(&o) {
        Some(s) => Some((o, s)),
        None => {
            let name = o.ce().name.to_string_lossy();
            vm.throw_error("Error", format!("{name} object is uninitialized"));
            None
        }
    }
}

/// `PDO_CONSTRUCT_CHECK`.
fn construct_check(vm: &mut Vm, o: &ZObj, db: &Rc<Db>) -> bool {
    if db.driver.borrow().is_some() {
        return true;
    }
    let name = o.ce().name.to_string_lossy();
    vm.throw_error("Error", format!("{name} object is uninitialized"));
    false
}

/// `php_pdo_stmt_set_column_count`: a changed count discards the description
/// so the next fetch re-describes the columns.
pub fn set_column_count(st: &Stmt, n: i64) {
    if !st.columns.borrow().is_empty() && st.column_count.get() != n {
        st.columns.borrow_mut().clear();
    }
    st.column_count.set(n);
}

/// `PHP_STMT_GET_OBJ`: an uninitialized statement object.
fn stmt_get_obj(vm: &mut Vm) -> Option<(ZObj, Rc<Stmt>)> {
    let (o, s) = this_stmt(vm)?;
    if s.driver.borrow().is_none() {
        let name = o.ce().name.to_string_lossy();
        vm.throw_error("Error", format!("{name} object is uninitialized"));
        return None;
    }
    Some((o, s))
}

fn new_stmt_object(
    vm: &mut Vm,
    ce: &Rc<ClassEntry>,
    db: &Rc<Db>,
    db_obj: &ZObj,
    query: &[u8],
    driver_options: Option<ZArray>,
) -> Option<ZObj> {
    let o = vm.instantiate(ce)?;
    let s = Rc::new(Stmt {
        db: db.clone(),
        driver: RefCell::new(None),
        query_string: RefCell::new(query.to_vec()),
        active_query: RefCell::new(None),
        executed: Cell::new(false),
        row_count: Cell::new(0),
        column_count: Cell::new(0),
        columns: RefCell::new(Vec::new()),
        params: RefCell::new(Vec::new()),
        bound_columns: RefCell::new(Vec::new()),
        fetch: RefCell::new(FetchCfg::default()),
        default_fetch_type: Cell::new(db.default_fetch_type.get()),
        error_code: RefCell::new(Vec::new()),
        current: RefCell::new(None),
        lazy_row: RefCell::new(None),
        stmt_obj: RefCell::new(None),
        db_obj: RefCell::new(None),
        in_fetch: Cell::new(false),
        in_execute: Cell::new(false),
        in_param_event: Cell::new(false),
        bound_param_map: RefCell::new(None),
        parse_failed: Cell::new(false),
        driver_options: RefCell::new(driver_options),
    });
    *s.db_obj.borrow_mut() = Some(db_obj.clone());
    *s.stmt_obj.borrow_mut() = Some(o.downgrade());
    o.native::<Option<StmtObj>, _>(|slot| *slot = Some(StmtObj { s }))?;
    Some(o)
}

// ---- PDO::__construct / connect ----------------------------------------------

/// `pdo_attr_lval` for an options array key.
fn attr_lval(options: Option<&ZArray>, idx: i64, def: i64) -> i64 {
    match options.and_then(|o| o.get_int(idx)) {
        Some(v) => crate::vm::ops::to_long(&v.deref()),
        None => def,
    }
}

/// `create_driver_specific_pdo_object`. `driver_name` is one the registry in
/// `construct_driver` accepted, so its specific class always resolves.
fn create_driver_specific(
    vm: &mut Vm,
    driver_name: &str,
    called: &Rc<ClassEntry>,
    creating: bool,
) -> Option<Rc<ClassEntry>> {
    let pdo = vm.find_class_noload(b"pdo")?;
    let specific: Option<Rc<ClassEntry>> = match driver_name {
        "sqlite" => vm.find_class_noload(b"pdo\\sqlite"),
        "dblib" => vm.find_class_noload(b"pdo\\dblib"),
        "pgsql" => vm.find_class_noload(b"pdo\\pgsql"),
        "mysql" => vm.find_class_noload(b"pdo\\mysql"),
        "odbc" => vm.find_class_noload(b"pdo\\odbc"),
        _ => None,
    };
    // `ce_based_on_called_object`: the called scope, when it is one of the
    // driver-specific classes (any driver, not just the DSN's).
    let called_specific = if Rc::ptr_eq(called, &pdo) {
        None
    } else {
        [
            b"pdo\\sqlite".as_slice(),
            b"pdo\\dblib".as_slice(),
            b"pdo\\pgsql".as_slice(),
            b"pdo\\mysql".as_slice(),
            b"pdo\\odbc".as_slice(),
        ]
        .iter()
        .filter_map(|lc| vm.find_class_noload(lc))
        .find(|ce| called.instance_of(ce))
        .map(|_| called.clone())
    };
    let method = if creating { "connect" } else { "__construct" };
    let is_pdo = Rc::ptr_eq(called, &pdo);
    let wrong_driver = |vm: &mut Vm| -> Option<Rc<ClassEntry>> {
        let msg = format!(
            "{}::{method}() cannot be used for connecting to the \"{driver_name}\" driver, either call {}::{method}() or PDO::{method}() instead",
            called.name.to_string_lossy(),
            specific
                .as_ref()
                .map(|s| s.name.to_string_lossy())
                .unwrap_or_default()
        );
        let ex = vm.new_exception(b"PDOException", msg.as_bytes(), 0);
        vm.throw(ex);
        None
    };
    if let Some(cc) = called_specific {
        let Some(sp) = specific.as_ref() else {
            return wrong_driver(vm);
        };
        if !cc.instance_of(sp) {
            return wrong_driver(vm);
        }
        // a driver-specific implementation is instantiated as the called class
        return if creating {
            Some(cc)
        } else {
            Some(called.clone())
        };
    }
    // a non-driver-specific PDO subclass: legacy constructor behaviour
    if !is_pdo && !creating {
        return Some(called.clone());
    }
    if let Some(sp) = specific.as_ref() {
        if !is_pdo {
            return wrong_driver(vm);
        }
        if creating {
            return Some(sp.clone());
        }
    }
    Some(called.clone())
}

type OpenFn =
    fn(&mut Vm, &Rc<Db>, &[u8], &Option<Vec<u8>>, &Option<Vec<u8>>, Option<&ZArray>) -> bool;

fn driver_open(_vm: &Vm, name: &str) -> Option<OpenFn> {
    match name {
        #[cfg(feature = "ext-pdo-sqlite")]
        "sqlite" if _vm.extension_registry().builtin_enabled(b"pdo_sqlite") => {
            Some(super::pdo_sqlite::open)
        }
        #[cfg(feature = "ext-pdo-dblib")]
        "dblib" if _vm.extension_registry().builtin_enabled(b"pdo_dblib") => {
            Some(super::pdo_dblib::open)
        }
        #[cfg(feature = "ext-pdo-pgsql")]
        "pgsql" if _vm.extension_registry().builtin_enabled(b"pdo_pgsql") => {
            Some(super::pdo_pgsql::open)
        }
        #[cfg(feature = "ext-pdo-mysql")]
        "mysql" if _vm.extension_registry().builtin_enabled(b"pdo_mysql") => {
            Some(super::pdo_mysql::open)
        }
        #[cfg(feature = "ext-pdo-odbc")]
        "odbc" if _vm.extension_registry().builtin_enabled(b"PDO_ODBC") => {
            Some(super::pdo_odbc::open)
        }
        #[cfg(all(not(target_os = "wasi"), feature = "ext-pdo-sqlsrv"))]
        "sqlsrv" if _vm.extension_registry().find(b"pdo_sqlsrv").is_some() => {
            Some(super::sqlsrv::pdo_driver::open)
        }
        _ => None,
    }
}

/// `php_pdo_internal_construct_driver`.
fn construct_driver(vm: &mut Vm, args: &CallArgs, creating: bool) -> Option<ZObj> {
    let called = vm
        .frames
        .last()
        .and_then(|f| f.called_scope.clone())
        .or_else(|| vm.find_class_noload(b"pdo"))?;
    let dsn = vm.zval_to_bytes_silent(&arg(args, 0));
    let mut data_source = dsn;
    let colon = data_source.iter().position(|&b| b == b':');
    let mut colon = match colon {
        Some(c) => c,
        None => {
            let key = format!("pdo.dsn.{}", String::from_utf8_lossy(&data_source));
            let alt = key.clone();
            match vm.ini.get(key.as_bytes()).map(|s| s.as_bytes().to_vec()) {
                Some(v) if !v.is_empty() => {
                    data_source = v;
                    match data_source.iter().position(|&b| b == b':') {
                        Some(c) => c,
                        None => {
                            vm.arg_error(
                                "PDOException",
                                1,
                                &format!("invalid data source name (via INI: {alt})"),
                            );
                            return None;
                        }
                    }
                }
                _ => {
                    vm.arg_error("PDOException", 1, "must be a valid data source name");
                    return None;
                }
            }
        }
    };
    if data_source.starts_with(b"uri:") {
        vm.deprecated("Looking up the DSN from a URI is deprecated due to possible security concerns with DSNs coming from remote URIs");
        if vm.exception.is_some() {
            return None;
        }
        let uri = &data_source[4..];
        // `dsn_from_uri` opens the URI through PHP's streams (so `file://`
        // and the other wrappers work) and `php_stream_get_line` takes the
        // first line, newline included, into a 512-byte buffer
        match crate::builtins::streams::open_for_read(vm, uri, "PDO::__construct")
            .map(|d| {
                let n = d
                    .iter()
                    .position(|&b| b == b'\n')
                    .map_or(d.len(), |p| p + 1);
                d[..n.min(511)].to_vec()
            })
            .filter(|d| !d.is_empty())
        {
            Some(line) => {
                data_source = line;
                match data_source.iter().position(|&b| b == b':') {
                    Some(c) => colon = c,
                    None => {
                        vm.arg_error(
                            "PDOException",
                            1,
                            "must be a valid data source name (via URI)",
                        );
                        return None;
                    }
                }
            }
            None => {
                vm.arg_error("PDOException", 1, "must be a valid data source URI");
                return None;
            }
        }
    }
    let driver_name = String::from_utf8_lossy(&data_source[..colon]).to_string();
    let Some(open) = driver_open(vm, &driver_name) else {
        let ex = vm.new_exception(b"PDOException", b"could not find driver", 0);
        vm.throw(ex);
        return None;
    };
    let ce = create_driver_specific(vm, &driver_name, &called, creating)?;
    if vm.exception.is_some() {
        return None;
    }
    let obj = if creating {
        vm.instantiate(&ce)?
    } else {
        this_obj(vm)?
    };
    let mut db = db_of(&obj)?;
    // constructor options
    let username = if has_arg(args, 1) && !arg(args, 1).is_null() {
        Some(vm.zval_to_bytes_silent(&arg(args, 1)))
    } else {
        None
    };
    let password = if has_arg(args, 2) && !arg(args, 2).is_null() {
        Some(vm.zval_to_bytes_silent(&arg(args, 2)))
    } else {
        None
    };
    let options: Option<ZArray> = match arg(args, 3).deref() {
        Zval::Arr(a) => Some((*a).clone()),
        _ => None,
    };
    // `php_pdo_internal_construct_driver`: a persistent handle is looked up
    // before the driver's factory runs; the key uses the constructor's own
    // user/password, not the DSN's
    let mut key: Option<Vec<u8>> = None;
    if let Some(opts) = &options
        && let Some(p) = opts.query_int(attr::PERSISTENT, Zval::deref)
    {
        // a non-empty, non-numeric string is a user-chosen key suffix
        let suffix = match &p {
            Zval::Str(s)
                if !s.as_bytes().is_empty()
                    && crate::vm::ops::is_numeric_str(s.as_bytes(), false).is_none() =>
            {
                Some(s.as_bytes().to_vec())
            }
            _ => None,
        };
        if suffix.is_some() || crate::vm::ops::truthy(&p) {
            let mut k = b"PDO:DBH:DSN=".to_vec();
            k.extend_from_slice(&data_source);
            k.push(b':');
            k.extend_from_slice(username.as_deref().unwrap_or_default());
            k.push(b':');
            k.extend_from_slice(password.as_deref().unwrap_or_default());
            if let Some(sfx) = suffix {
                k.push(b':');
                k.extend_from_slice(&sfx);
            }
            db.is_persistent.set(true);
            key = Some(k);
        }
    }
    let mut fresh = true;
    if let Some(k) = &key {
        sync_clear_generation();
        let cfg = crate::pdo_pool::config();
        let now = std::time::Instant::now();
        let mut expired_entry: Option<PooledDb> = None;
        let cached = PERSISTENT.with(|p| {
            let mut pool = p.borrow_mut();
            if let Some(e) = pool.entries.get(k) {
                if e.is_idle() && e.is_expired(now, cfg) {
                    let _pause = crate::mem::pause();
                    expired_entry = pool.entries.remove(k);
                    return None;
                }
                return Some(e.db.clone());
            }
            None
        });
        if let Some(exp) = expired_entry {
            detach_or_close_pooled(exp);
            crate::pdo_pool::record_close(1);
            crate::pdo_pool::record_idle_eviction(1);
        }
        if let Some(cached) = cached {
            // `check_liveness`: a handle whose server side went away is
            // dropped and the factory runs again
            if cached.driver().is_none_or(|d| d.check_liveness()) {
                PERSISTENT.with(|p| {
                    if let Some(e) = p.borrow_mut().entries.get_mut(k) {
                        e.last_used_at = now;
                        e.use_count = e.use_count.saturating_add(1);
                    }
                });
                crate::pdo_pool::record_hit();
                obj.native::<DbObj, _>(|d| d.d = cached.clone());
                db = cached;
                fresh = false;
            } else {
                let removed = {
                    let _pause = crate::mem::pause();
                    PERSISTENT.with(|p| p.borrow_mut().entries.remove(k))
                };
                if let Some(dead) = removed {
                    detach_or_close_pooled(dead);
                    crate::pdo_pool::record_close(1);
                }
                crate::pdo_pool::record_liveness_failure();
            }
        }
    }
    if fresh {
        db.default_fetch_type.set(fetch::BOTH);
    }
    db.error_mode.set(attr_lval(
        options.as_ref(),
        attr::ERRMODE,
        errmode::EXCEPTION,
    ));
    let source = data_source[colon + 1..].to_vec();
    if fresh {
        let old_mode = db.error_mode.get();
        // a constructor error is thrown even in ERRMODE_WARNING
        db.error_mode.set(errmode::EXCEPTION);
        let ok = open(vm, &db, &source, &username, &password, options.as_ref());
        db.error_mode.set(old_mode);
        if !ok {
            return None;
        }
        if key.is_none() {
            REQUEST_DBS.with(|d| d.borrow_mut().push(std::rc::Rc::downgrade(&db)));
        }
        if let Some(k) = key {
            let cfg = crate::pdo_pool::config();
            let now = std::time::Instant::now();
            let driver_name = db.driver().map_or("unknown", |d| d.driver_name());
            let mut lru_evicted: Vec<PooledDb> = Vec::new();
            let replaced = {
                let _pause = crate::mem::pause();
                PERSISTENT.with(|p| {
                    let mut pool = p.borrow_mut();
                    if cfg.max_per_worker > 0 && !pool.entries.contains_key(&k) {
                        while pool.entries.len() >= cfg.max_per_worker {
                            let victim_key = pool
                                .entries
                                .iter()
                                .filter(|(_, e)| e.is_idle())
                                .min_by_key(|(_, e)| e.last_used_at)
                                .map(|(vk, _)| vk.clone());
                            let Some(vk) = victim_key else { break };
                            if let Some(victim) = pool.entries.remove(&vk) {
                                lru_evicted.push(victim);
                            }
                        }
                    }
                    pool.entries.insert(
                        k,
                        PooledDb {
                            db: db.clone(),
                            driver_name,
                            sanitized_dsn: data_source.clone(),
                            created_at: now,
                            last_used_at: now,
                            use_count: 1,
                        },
                    )
                })
            };
            let evicted_n = lru_evicted.len();
            for victim in lru_evicted {
                detach_or_close_pooled(victim);
            }
            if evicted_n > 0 {
                crate::pdo_pool::record_close(evicted_n);
                crate::pdo_pool::record_lru_eviction(evicted_n);
            }
            if let Some(old) = replaced {
                detach_or_close_pooled(old);
            } else {
                crate::pdo_pool::record_open();
            }
            crate::pdo_pool::record_miss();
        }
    }
    // numeric option keys are applied after the connection exists
    if let Some(opts) = &options {
        for (k, v) in opts.iter() {
            if let Key::Int(_) = &*k
                && let Key::Int(i) = &*k
            {
                if let Zval::Long(_) = v.deref() {}
                let _ = i;
            }
        }
    }
    if let Some(opts) = &options {
        for (k, v) in opts.iter() {
            let Key::Int(idx) = &*k else { continue };
            let idx = *idx;
            set_db_attribute(vm, &db, idx, &v.deref(), 4);
            if vm.exception.is_some() {
                return None;
            }
        }
    }
    Some(obj)
}

fn pdo_construct(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    if construct_driver(vm, args, false).is_some() {
        return Zval::Null;
    }
    Zval::Null
}

fn pdo_connect(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    match construct_driver(vm, args, true) {
        Some(o) => Zval::Obj(o),
        None => Zval::Null,
    }
}

// ---- attributes --------------------------------------------------------------

/// `pdo_get_long_param`: long/true/false/numeric string, else TypeError.
fn long_param(vm: &mut Vm, v: &Zval, argno: usize) -> Option<i64> {
    match v.deref() {
        Zval::Long(l) => Some(l),
        Zval::Bool(b) => Some(b as i64),
        Zval::Str(s) => match crate::vm::ops::is_numeric_str(&s, false) {
            Some(_) => Some(crate::vm::ops::to_long(&Zval::Str(s))),
            None => {
                // `pdo_get_long_param` uses `zend_type_error`, not the
                // argument-prefixed helper
                let _ = argno;
                vm.type_error(format!(
                    "Attribute value must be of type int for selected attribute, {} given",
                    v.deref().value_name()
                ));
                None
            }
        },
        _ => {
            let _ = argno;
            vm.type_error(format!(
                "Attribute value must be of type int for selected attribute, {} given",
                v.deref().value_name()
            ));
            None
        }
    }
}

fn bool_param(vm: &mut Vm, v: &Zval, argno: usize) -> Option<bool> {
    match v.deref() {
        Zval::Bool(b) => Some(b),
        Zval::Long(l) => Some(l != 0),
        other => {
            let _ = argno;
            vm.type_error(format!(
                "Attribute value must be of type bool for selected attribute, {} given",
                other.value_name()
            ));
            None
        }
    }
}

/// `pdo_dbh_attribute_set`.
fn set_db_attribute(vm: &mut Vm, db: &Rc<Db>, attrno: i64, value: &Zval, argno: usize) -> bool {
    match attrno {
        attr::ERRMODE => {
            let Some(l) = long_param(vm, value, argno) else {
                return false;
            };
            if !(errmode::SILENT..=errmode::EXCEPTION).contains(&l) {
                vm.arg_value_error(
                    argno,
                    "Error mode must be one of the PDO::ERRMODE_* constants",
                );
                return false;
            }
            db.error_mode.set(l);
            true
        }
        attr::CASE => {
            let Some(l) = long_param(vm, value, argno) else {
                return false;
            };
            if !(0..=2).contains(&l) {
                vm.arg_value_error(
                    argno,
                    "Case folding mode must be one of the PDO::CASE_* constants",
                );
                return false;
            }
            db.desired_case.set(l);
            true
        }
        attr::ORACLE_NULLS => {
            let Some(l) = long_param(vm, value, argno) else {
                return false;
            };
            if !(nulls::NATURAL..=nulls::TO_STRING).contains(&l) {
                vm.arg_value_error(
                    argno,
                    "PDO::ATTR_ORACLE_NULLS must be one of the PDO::NULL_* constants",
                );
                return false;
            }
            db.oracle_nulls.set(l);
            true
        }
        attr::DEFAULT_FETCH_MODE => {
            let l = match value.deref() {
                Zval::Arr(a) => {
                    if let Some(first) = a.get_int(0)
                        && let Zval::Long(f) = first.deref()
                        && (f == fetch::INTO || f == fetch::CLASS)
                    {
                        vm.arg_value_error(argno, "PDO::FETCH_INTO and PDO::FETCH_CLASS cannot be set as the default fetch mode");
                        return false;
                    }
                    crate::vm::ops::to_long(&value.deref())
                }
                _ => match long_param(vm, value, argno) {
                    Some(l) => l,
                    None => return false,
                },
            };
            if l == fetch::USE_DEFAULT {
                vm.arg_value_error(
                    argno,
                    "Fetch mode must be a bitmask of PDO::FETCH_* constants",
                );
                return false;
            }
            db.default_fetch_type.set(l);
            true
        }
        attr::STRINGIFY_FETCHES => {
            let Some(b) = bool_param(vm, value, argno) else {
                return false;
            };
            db.stringify.set(b);
            if let Some(d) = db.driver() {
                d.set_attribute(vm, attrno, value);
            }
            true
        }
        attr::STATEMENT_CLASS => {
            if db.is_persistent.get() {
                raise_impl_error(
                    vm,
                    db,
                    None,
                    b"HY000",
                    Some("PDO::ATTR_STATEMENT_CLASS cannot be used with persistent PDO instances"),
                );
                return false;
            }
            let Zval::Arr(a) = value.deref() else {
                vm.arg_type_error(
                    argno,
                    &format!(
                        "PDO::ATTR_STATEMENT_CLASS value must be of type array, {} given",
                        value.deref().value_name()
                    ),
                );
                return false;
            };
            let Some(item) = a.get_int(0) else {
                vm.arg_value_error(
                    argno,
                    "PDO::ATTR_STATEMENT_CLASS value must be an array with the format array(classname, constructor_args)",
                );
                return false;
            };
            // `zend_argument_type_error(value_arg_num, ...)`: the message
            // carries the argument prefix
            let type_err = |vm: &mut Vm, msg: &str| {
                vm.arg_type_error(argno, msg);
            };
            let Zval::Str(name) = item.deref() else {
                type_err(vm, "PDO::ATTR_STATEMENT_CLASS class must be a valid class");
                return false;
            };
            let Some(pce) = vm.find_class(name.as_bytes()) else {
                type_err(vm, "PDO::ATTR_STATEMENT_CLASS class must be a valid class");
                return false;
            };
            let Some(base) = vm.find_class_noload(b"pdostatement") else {
                return false;
            };
            if !pce.instance_of(&base) {
                type_err(
                    vm,
                    "PDO::ATTR_STATEMENT_CLASS class must be derived from PDOStatement",
                );
                return false;
            }
            if let Some(ctor) = &pce.magic.ctor
                && ctor.flags & crate::func::acc::PPP_MASK == crate::func::acc::PUBLIC
            {
                type_err(
                    vm,
                    "User-supplied statement class cannot have a public constructor",
                );
                return false;
            }
            let mut args_val = None;
            if let Some(item) = a.get_int(1) {
                if let Zval::Arr(_) = item.deref() {
                    args_val = Some(item.clone());
                } else {
                    vm.arg_type_error(
                        argno,
                        &format!(
                            "PDO::ATTR_STATEMENT_CLASS constructor_args must be of type ?array, {} given",
                            item.deref().value_name()
                        ),
                    );
                    return false;
                }
            }
            *db.def_stmt.borrow_mut() = Some(pce);
            *db.def_stmt_ctor_args.borrow_mut() = args_val;
            true
        }
        _ => {
            let Some(d) = db.driver() else {
                raise_impl_error(
                    vm,
                    db,
                    None,
                    b"IM001",
                    Some("driver does not support setting attributes"),
                );
                handle_dbh_err(vm, db);
                return false;
            };
            db.clear_err();
            if d.set_attribute(vm, attrno, value) {
                return true;
            }
            handle_dbh_err(vm, db);
            false
        }
    }
}

fn set_attribute(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((o, db)) = this_db(vm) else {
        return Zval::Null;
    };
    let attrno = crate::vm::ops::to_long(&arg(args, 0).deref());
    let value = arg(args, 1);
    db.clear_err();
    if !construct_check(vm, &o, &db) {
        return Zval::Null;
    }
    Zval::Bool(set_db_attribute(vm, &db, attrno, &value, 2))
}

fn get_attribute(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((o, db)) = this_db(vm) else {
        return Zval::Null;
    };
    let attrno = crate::vm::ops::to_long(&arg(args, 0).deref());
    db.clear_err();
    if !construct_check(vm, &o, &db) {
        return Zval::Null;
    }
    match attrno {
        attr::PERSISTENT => Zval::Bool(db.is_persistent.get()),
        attr::CASE => Zval::Long(db.desired_case.get()),
        attr::ORACLE_NULLS => Zval::Long(db.oracle_nulls.get()),
        attr::ERRMODE => Zval::Long(db.error_mode.get()),
        attr::DRIVER_NAME => match db.driver() {
            Some(d) => Zval::Str(ZStr::from(d.driver_name())),
            None => Zval::Null,
        },
        attr::STATEMENT_CLASS => {
            let mut a = ZArray::new();
            // pdo_dbh.c:1030 uses `dbh->def_stmt_ce`, which defaults to
            // PDOStatement even when ATTR_STATEMENT_CLASS was never set
            match db.def_stmt.borrow().clone() {
                Some(ce) => {
                    a.push(Zval::Str(ce.name.clone()));
                }
                None => {
                    a.push(Zval::Str(ZStr::from("PDOStatement")));
                }
            }
            if let Some(args) = db.def_stmt_ctor_args.borrow().clone() {
                a.push(args);
            }
            Zval::arr(a)
        }
        attr::DEFAULT_FETCH_MODE => Zval::Long(db.default_fetch_type.get()),
        attr::STRINGIFY_FETCHES => Zval::Bool(db.stringify.get()),
        _ => {
            let Some(d) = db.driver() else {
                return Zval::Null;
            };
            if let Some(v) = d.get_attribute(vm, attrno) {
                return v;
            }
            raise_impl_error(
                vm,
                &db,
                None,
                b"IM001",
                Some("driver does not support that attribute"),
            );
            // `RETURN_FALSE`: the raise already set the code and, in warning
            // mode, emitted the warning; a further `PDO_HANDLE_DBH_ERR` would
            // report it a second time
            Zval::Bool(false)
        }
    }
}

// ---- prepare / query / exec ---------------------------------------------------

/// `pdo_stmt_construct`: write `queryString`, then call a user statement
/// class's constructor with the configured arguments.
fn stmt_construct(vm: &mut Vm, st: &ZObj, s: &Rc<Stmt>, ctor_args: Option<&Zval>) {
    let name = ZStr::from("queryString");
    let qs = Zval::Str(ZStr::from_slice(&s.query_string.borrow()));
    let ce = st.ce().clone();
    vm.write_property_scoped(st, &name, qs, Some(&ce), false);
    if let Some(ctor) = &ce.magic.ctor {
        let ctor = ctor.clone();
        call_fetch_constructor(vm, st, ctor, ctor_args.cloned());
    }
}

fn call_fetch_constructor(vm: &mut Vm, obj: &ZObj, ctor: FuncRef, args: Option<Zval>) {
    let args = match args.map(|a| a.deref()) {
        Some(Zval::Arr(a)) => a,
        _ => ArrayHandle::new(ZArray::new()),
    };
    vm.call_method_func_named(obj.clone(), ctor, &args);
}

fn prepare(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((db_obj, db)) = this_db(vm) else {
        return Zval::Null;
    };
    if !construct_check(vm, &db_obj, &db) {
        return Zval::Null;
    }
    let statement = vm.zval_to_bytes_silent(&arg(args, 0));
    if statement.is_empty() {
        vm.arg_value_error(1, "must not be empty");
        return Zval::Null;
    }
    db.clear_err();
    let options: Option<ZArray> = match arg(args, 1).deref() {
        Zval::Arr(a) => Some((*a).clone()),
        _ => None,
    };
    let default_ce = || vm.find_class_noload(b"pdostatement");
    let mut ctor_args: Option<Zval> = None;
    let dbstmt_ce = match options
        .as_ref()
        .and_then(|o| o.get_int(attr::STATEMENT_CLASS))
    {
        Some(value) => {
            let Zval::Arr(a) = value.deref() else {
                vm.type_error(format!(
                    "PDO::ATTR_STATEMENT_CLASS value must be of type array, {} given",
                    value.deref().value_name()
                ));
                return Zval::Null;
            };
            let Some(item) = a.get_int(0) else {
                vm.value_error(
                    "PDO::ATTR_STATEMENT_CLASS value must be an array with the format array(classname, constructor_args)",
                );
                return Zval::Null;
            };
            let Zval::Str(name) = item.deref() else {
                vm.type_error("PDO::ATTR_STATEMENT_CLASS class must be a valid class");
                return Zval::Null;
            };
            let Some(pce) = vm.find_class(name.as_bytes()) else {
                vm.type_error("PDO::ATTR_STATEMENT_CLASS class must be a valid class");
                return Zval::Null;
            };
            let Some(base) = vm.find_class_noload(b"pdostatement") else {
                return Zval::Null;
            };
            if !pce.instance_of(&base) {
                vm.type_error("PDO::ATTR_STATEMENT_CLASS class must be derived from PDOStatement");
                return Zval::Null;
            }
            if let Some(ctor) = &pce.magic.ctor
                && ctor.flags & crate::func::acc::PPP_MASK == crate::func::acc::PUBLIC
            {
                vm.type_error("User-supplied statement class cannot have a public constructor");
                return Zval::Null;
            }
            if let Some(item) = a.get_int(1) {
                if let Zval::Arr(_) = item.deref() {
                    ctor_args = Some(item.clone());
                } else {
                    vm.type_error(format!(
                        "PDO::ATTR_STATEMENT_CLASS constructor_args must be of type ?array, {} given",
                        item.deref().value_name()
                    ));
                    return Zval::Null;
                }
            }
            Some(pce)
        }
        None => {
            ctor_args = db.def_stmt_ctor_args.borrow().clone();
            db.def_stmt.borrow().clone().or_else(default_ce)
        }
    };
    let Some(dbstmt_ce) = dbstmt_ce else {
        return Zval::Null;
    };
    if ctor_args.is_some() && dbstmt_ce.magic.ctor.is_none() {
        vm.plain_error("User-supplied statement does not accept constructor arguments");
        return Zval::Null;
    }
    let Some(stmt_obj) = new_stmt_object(vm, &dbstmt_ce, &db, &db_obj, &statement, options) else {
        if vm.exception.is_none() {
            vm.plain_error("Cannot instantiate user-supplied statement class");
        }
        return Zval::Null;
    };
    let Some(st) = stmt_of(&stmt_obj) else {
        return Zval::Null;
    };
    let Some(driver) = db.driver() else {
        return Zval::Null;
    };
    if driver.prepare(vm, &statement, &st) {
        stmt_construct(vm, &stmt_obj, &st, ctor_args.as_ref());
        return Zval::Obj(stmt_obj);
    }
    handle_dbh_err(vm, &db);
    Zval::Bool(false)
}

fn query(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((db_obj, db)) = this_db(vm) else {
        return Zval::Null;
    };
    if !construct_check(vm, &db_obj, &db) {
        return Zval::Null;
    }
    let statement = vm.zval_to_bytes_silent(&arg(args, 0));
    if statement.is_empty() {
        vm.arg_value_error(1, "must not be empty");
        return Zval::Null;
    }
    db.clear_err();
    let Some(base) = db
        .def_stmt
        .borrow()
        .clone()
        .or_else(|| vm.find_class_noload(b"pdostatement"))
    else {
        return Zval::Null;
    };
    let ctor_args = {
        let d = db.def_stmt_ctor_args.borrow();
        if db.def_stmt.borrow().is_some() {
            d.clone()
        } else {
            None
        }
    };
    if ctor_args.is_some() && base.magic.ctor.is_none() {
        vm.plain_error("User-supplied statement does not accept constructor arguments");
        return Zval::Null;
    }
    let Some(stmt_obj) = new_stmt_object(vm, &base, &db, &db_obj, &statement, None) else {
        if vm.exception.is_none() {
            vm.plain_error("Cannot instantiate user-supplied statement class");
        }
        return Zval::Null;
    };
    let Some(st) = stmt_of(&stmt_obj) else {
        return Zval::Null;
    };
    let Some(driver) = db.driver() else {
        return Zval::Null;
    };
    if !driver.prepare(vm, &statement, &st) {
        handle_dbh_err(vm, &db);
        return Zval::Bool(false);
    }
    st.clear_err();
    let mode_is_null = !has_arg(args, 1) || arg(args, 1).is_null();
    if !mode_is_null {
        let mode = crate::vm::ops::to_long(&arg(args, 1).deref());
        let idx = 2.min(args.len());
        let rest = &mut args.slice(idx..);
        if !setup_fetch_mode(vm, &st, mode, 2, rest) {
            return Zval::Null;
        }
    }
    st.clear_err();
    let Some(sd) = st.driver() else {
        return Zval::Null;
    };
    let ok = sd.execute(vm, &st);
    if ok {
        let mut ret = true;
        if !st.executed.get() {
            if st.columns.borrow().is_empty() {
                ret = describe_columns(vm, &st);
            }
            st.executed.set(true);
        }
        if ret {
            // `pdo_stmt_construct` calls the class constructor
            stmt_construct(vm, &stmt_obj, &st, ctor_args.as_ref());
            return Zval::Obj(stmt_obj);
        }
    }
    *db.query_stmt.borrow_mut() = Some(stmt_obj);
    handle_stmt_err(vm, &st);
    Zval::Bool(false)
}

fn exec(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((o, db)) = this_db(vm) else {
        return Zval::Null;
    };
    if !construct_check(vm, &o, &db) {
        return Zval::Null;
    }
    let sql = vm.zval_to_bytes_silent(&arg(args, 0));
    if sql.is_empty() {
        vm.arg_value_error(1, "must not be empty");
        return Zval::Null;
    }
    db.clear_err();
    let Some(d) = db.driver() else {
        return Zval::Null;
    };
    match d.do_query(vm, &sql) {
        Some(n) => Zval::Long(n),
        None => {
            handle_dbh_err(vm, &db);
            Zval::Bool(false)
        }
    }
}

fn quote(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((o, db)) = this_db(vm) else {
        return Zval::Null;
    };
    if !construct_check(vm, &o, &db) {
        return Zval::Null;
    }
    let s = vm.zval_to_bytes_silent(&arg(args, 0));
    let typ = if has_arg(args, 1) {
        crate::vm::ops::to_long(&arg(args, 1).deref())
    } else {
        param::STR
    };
    let Some(d) = db.driver() else {
        return Zval::Null;
    };
    match d.quote(vm, &s, typ) {
        Some(q) => Zval::Str(ZStr::new(q)),
        None => Zval::Bool(false),
    }
}

fn last_insert_id(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((o, db)) = this_db(vm) else {
        return Zval::Null;
    };
    if !construct_check(vm, &o, &db) {
        return Zval::Null;
    }
    db.clear_err();
    let name = if has_arg(args, 0) && !arg(args, 0).is_null() {
        Some(vm.zval_to_bytes_silent(&arg(args, 0)))
    } else {
        None
    };
    let Some(d) = db.driver() else {
        return Zval::Null;
    };
    match d.last_insert_id(name.as_deref()) {
        Some(v) => Zval::Str(ZStr::new(v)),
        None => {
            handle_dbh_err(vm, &db);
            Zval::Bool(false)
        }
    }
}

fn begin_transaction(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some((o, db)) = this_db(vm) else {
        return Zval::Null;
    };
    if !construct_check(vm, &o, &db) {
        return Zval::Null;
    }
    if db.in_transaction() {
        let ex = vm.new_exception(
            b"PDOException",
            b"There is already an active transaction",
            0,
        );
        vm.throw(ex);
        return Zval::Null;
    }
    let Some(d) = db.driver() else {
        return Zval::Null;
    };
    if d.begin(vm) {
        db.in_txn.set(true);
        return Zval::Bool(true);
    }
    handle_dbh_err(vm, &db);
    Zval::Bool(false)
}

fn commit(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some((o, db)) = this_db(vm) else {
        return Zval::Null;
    };
    if !construct_check(vm, &o, &db) {
        return Zval::Null;
    }
    if !db.in_transaction() {
        let ex = vm.new_exception(b"PDOException", b"There is no active transaction", 0);
        vm.throw(ex);
        return Zval::Null;
    }
    let Some(d) = db.driver() else {
        return Zval::Null;
    };
    if d.commit(vm) {
        db.in_txn.set(false);
        return Zval::Bool(true);
    }
    handle_dbh_err(vm, &db);
    Zval::Bool(false)
}

fn roll_back(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some((o, db)) = this_db(vm) else {
        return Zval::Null;
    };
    if !construct_check(vm, &o, &db) {
        return Zval::Null;
    }
    if !db.in_transaction() {
        let ex = vm.new_exception(b"PDOException", b"There is no active transaction", 0);
        vm.throw(ex);
        return Zval::Null;
    }
    let Some(d) = db.driver() else {
        return Zval::Null;
    };
    if d.rollback(vm) {
        db.in_txn.set(false);
        return Zval::Bool(true);
    }
    handle_dbh_err(vm, &db);
    Zval::Bool(false)
}

fn in_transaction(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some((o, db)) = this_db(vm) else {
        return Zval::Null;
    };
    if !construct_check(vm, &o, &db) {
        return Zval::Null;
    }
    Zval::Bool(db.in_transaction())
}

fn error_code(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some((o, db)) = this_db(vm) else {
        return Zval::Null;
    };
    if !construct_check(vm, &o, &db) {
        return Zval::Null;
    }
    if let Some(q) = db.query_stmt.borrow().as_ref().and_then(stmt_of) {
        return Zval::Str(ZStr::from_slice(&q.error_code.borrow()));
    }
    let code = db.error_code.borrow().clone();
    if code.is_empty() {
        return Zval::Null;
    }
    Zval::Str(ZStr::from_slice(&code))
}

fn error_info(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some((o, db)) = this_db(vm) else {
        return Zval::Null;
    };
    if !construct_check(vm, &o, &db) {
        return Zval::Null;
    }
    let query_stmt = db.query_stmt.borrow().clone();
    let q = query_stmt.as_ref().and_then(stmt_of);
    let code = match &q {
        Some(q) => q.error_code.borrow().clone(),
        None => db.error_code.borrow().clone(),
    };
    let mut a = ZArray::new();
    a.push(Zval::Str(ZStr::from_slice(&code)));
    if code.as_slice() != ERR_NONE {
        // `fetch_err(dbh, dbh->query_stmt, ...)`: a statement that keeps its
        // own info (pdo_mysql's `S->einfo`) answers from it alone, otherwise
        // the connection's driver fills the array
        let stmt = query_stmt.as_ref().and_then(stmt_of);
        let mut info = ZArray::new();
        let filled = match stmt
            .as_ref()
            .and_then(|s| s.driver())
            .filter(|d| d.owns_err())
        {
            Some(d) => d.fetch_err().map(|(c, m)| {
                info.push(Zval::Long(c));
                info.push(Zval::Str(ZStr::new(m)));
                true
            }),
            None => db
                .driver()
                .map(|d| d.fill_error_info(stmt.as_deref(), &mut info)),
        };
        if filled == Some(true) {
            for (_, v) in info.iter() {
                a.push(v.clone());
            }
        }
    }
    while a.len() < 3 {
        a.push(Zval::Null);
    }
    Zval::arr(a)
}

fn get_available_drivers(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let mut a = ZArray::new();
    // Driver registration follows module registration order.
    for (module, driver) in [
        ("pdo_dblib", "dblib"),
        ("pdo_mysql", "mysql"),
        ("PDO_ODBC", "odbc"),
        ("pdo_pgsql", "pgsql"),
        ("pdo_sqlite", "sqlite"),
    ] {
        if vm.extension_registry().builtin_enabled(module.as_bytes()) {
            a.push(Zval::from(driver));
        }
    }
    #[cfg(all(not(target_os = "wasi"), feature = "ext-pdo-sqlsrv"))]
    if vm.extension_registry().find(b"pdo_sqlsrv").is_some() {
        a.push(Zval::from("sqlsrv"));
    }
    Zval::arr(a)
}

fn pdo_drivers(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    get_available_drivers(vm, args)
}

// ---- PDOStatement -------------------------------------------------------------

// ---- emulated prepares (ext/pdo/pdo_sql_parser.re) ---------------------------

#[derive(Clone, Copy, PartialEq)]
enum ScanTok {
    Text,
    Bind,
    BindPos,
}

/// One placeholder found by `default_scanner`.
struct Placeholder {
    pos: usize,
    len: usize,
    bindno: i64,
    quoted: Option<Vec<u8>>,
}

fn is_alnum_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric()
}

/// `SPECIALS = [:?"'/-]`
fn is_special(b: u8) -> bool {
    matches!(b, b':' | b'?' | b'"' | b'\'' | b'/' | b'-')
}

/// The re2c rules of `default_scanner`, applying longest-match with the
/// declaration order breaking ties.
fn next_token(s: &[u8], i: usize) -> (usize, ScanTok) {
    let n = s.len();
    let mut best = (0usize, 0u8, ScanTok::Text);
    let mut offer = |len: usize, prio: u8, tok: ScanTok| {
        if len > 0 && (len > best.0 || (len == best.0 && prio < best.1)) {
            best = (len, prio, tok);
        }
    };
    // 1/2: quoted strings, where a doubled quote escapes itself
    if s[i] == b'"' || s[i] == b'\'' {
        let q = s[i];
        let prio = if q == b'"' { 1 } else { 2 };
        let mut j = i + 1;
        while j < n {
            if s[j] == q {
                if j + 1 < n && s[j + 1] == q {
                    j += 2;
                    continue;
                }
                offer(j + 1 - i, prio, ScanTok::Text);
                break;
            }
            j += 1;
        }
    }
    // 3: MULTICHAR
    if s[i] == b':' || s[i] == b'?' {
        let mut j = i;
        while j < n && s[j] == s[i] {
            j += 1;
        }
        if j - i >= 2 {
            offer(j - i, 3, ScanTok::Text);
        }
    }
    // 4: BINDCHR
    if s[i] == b':' && i + 1 < n && (is_alnum_byte(s[i + 1]) || s[i + 1] == b'_') {
        let mut j = i + 1;
        while j < n && (is_alnum_byte(s[j]) || s[j] == b'_') {
            j += 1;
        }
        offer(j - i, 4, ScanTok::Bind);
    }
    // 5: QUESTION
    if s[i] == b'?' {
        offer(1, 5, ScanTok::BindPos);
    }
    // 6: SPECIALS (`.`, as in the re2c rule, also skips a lone special)
    if is_special(s[i]) {
        offer(1, 6, ScanTok::Text);
    }
    // 7: COMMENTS
    if s[i] == b'/'
        && i + 1 < n
        && s[i + 1] == b'*'
        && let Some(off) = s[i + 2..].windows(2).position(|w| w == b"*/")
    {
        offer(i + 2 + off + 2 - i, 7, ScanTok::Text);
    }
    if s[i] == b'-' && i + 1 < n && s[i + 1] == b'-' {
        let j = s[i..].iter().position(|&c| c == b'\n').map_or(n, |p| i + p);
        offer(j - i, 7, ScanTok::Text);
    }
    // 8: (ANYNOEOF\SPECIALS)+
    if !is_special(s[i]) {
        let mut j = i;
        while j < n && !is_special(s[j]) {
            j += 1;
        }
        offer(j - i, 8, ScanTok::Text);
    }
    (best.0.max(1), best.2)
}

/// Phase 1 of `pdo_parse_params`: the placeholders in `query` and the
/// `PDO_PLACEHOLDER_*` kinds they use.
fn scan_placeholders(query: &[u8]) -> (Vec<Placeholder>, i64) {
    let mut placeholders: Vec<Placeholder> = Vec::new();
    let mut query_type = 0i64;
    let mut i = 0;
    while i < query.len() {
        let start = i;
        let (len, tok) = next_token(query, i);
        i += len;
        match tok {
            ScanTok::Bind => {
                // `foo:bar` in a `::`-style construct is not a parameter
                if start > 0 && is_alnum_byte(query[start - 1]) {
                    continue;
                }
                query_type |= placeholder::NAMED;
            }
            ScanTok::BindPos => query_type |= placeholder::POSITIONAL,
            ScanTok::Text => continue,
        }
        placeholders.push(Placeholder {
            pos: start,
            len,
            bindno: placeholders.len() as i64,
            quoted: None,
        });
    }
    (placeholders, query_type)
}

/// `pdo_parse_params` for a driver with `PDO_PLACEHOLDER_NONE` and a quoter.
/// `Ok(None)` means nothing changed (`active_query_string` stays a copy of the
/// query); `Err(())` means the error was already reported.
fn parse_params(
    vm: &mut Vm,
    st: &Rc<Stmt>,
    d: &Rc<dyn PdoDriver>,
    query: &[u8],
) -> Result<Option<Vec<u8>>, ()> {
    let (mut placeholders, query_type) = scan_placeholders(query);
    let bindno = placeholders.len() as i64;
    if query_type == placeholder::NAMED | placeholder::POSITIONAL {
        raise_impl_error(
            vm,
            &st.db,
            Some(st),
            b"HY093",
            Some("mixed named and positional parameters"),
        );
        return Err(());
    }
    let params = st.params.borrow().clone();
    if bindno != params.len() as i64 {
        // a named parameter bound once and used several times is fine as long
        // as every occurrence has a binding
        let all_bound = query_type != placeholder::POSITIONAL
            && bindno > params.len() as i64
            && placeholders.iter().all(|p| {
                params
                    .iter()
                    .any(|b| b.name.as_deref() == Some(&query[p.pos..p.pos + p.len]))
            });
        if !all_bound {
            raise_impl_error(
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
    let mut total = query.len();
    for p in placeholders.iter_mut() {
        let param = if query_type == placeholder::POSITIONAL {
            params.iter().find(|b| b.paramno == p.bindno)
        } else {
            params
                .iter()
                .find(|b| b.name.as_deref() == Some(&query[p.pos..p.pos + p.len]))
        };
        let Some(param) = param else {
            raise_impl_error(
                vm,
                &st.db,
                Some(st),
                b"HY093",
                Some("parameter was not defined"),
            );
            return Err(());
        };
        let value = match &param.value {
            Zval::Ref(r) => r.get(),
            v => v.clone(),
        };
        let is_lob_stream =
            param.param_type & 0xff == param::LOB && matches!(value, Zval::Resource(_));
        let quoted = if is_lob_stream {
            let Zval::Resource(res) = &value else {
                unreachable!()
            };
            let Some(mut stream) = crate::resource::stream_of_resource(vm, res) else {
                raise_impl_error(
                    vm,
                    &st.db,
                    Some(st),
                    b"HY105",
                    Some("Expected a stream resource"),
                );
                return Err(());
            };
            let mut buf = Vec::new();
            while let Some(chunk) = stream.read_some(8192, vm) {
                if chunk.is_empty() {
                    break;
                }
                buf.extend_from_slice(&chunk);
            }
            drop(stream);
            d.quote(vm, &buf, param.param_type)
        } else {
            let ty = if value.is_null() {
                param::NULL
            } else {
                param.param_type
            };
            match ty {
                param::BOOL => Some(if crate::vm::ops::truthy(&value) {
                    b"1".to_vec()
                } else {
                    b"0".to_vec()
                }),
                param::INT => Some(crate::vm::ops::long_to_bytes(crate::vm::ops::to_long(
                    &value,
                ))),
                param::NULL => Some(b"NULL".to_vec()),
                _ => {
                    let Some(buf) = vm.to_zstr(&value) else {
                        return Err(());
                    };
                    d.quote(vm, buf.as_bytes(), param.param_type)
                }
            }
        };
        let Some(q) = quoted else {
            // the quoter reported through the connection's error code
            let code = st.db.error_code.borrow().clone();
            let mut c = st.error_code.borrow_mut();
            c.clear();
            c.extend_from_slice(&code);
            return Err(());
        };
        total += q.len();
        p.quoted = Some(q);
    }
    let mut out = Vec::with_capacity(total);
    let mut ptr = 0;
    for p in &placeholders {
        out.extend_from_slice(&query[ptr..p.pos]);
        match &p.quoted {
            Some(q) => out.extend_from_slice(q),
            None => out.extend_from_slice(&query[p.pos..p.pos + p.len]),
        }
        ptr = p.pos + p.len;
    }
    out.extend_from_slice(&query[ptr..]);
    Ok(Some(out))
}

/// `describe_columns` succeeds even for a statement whose result set has no
/// columns (0 iterations).
fn describe_columns(vm: &mut Vm, st: &Rc<Stmt>) -> bool {
    let Some(d) = st.driver() else {
        return false;
    };
    let n = st.column_count.get();
    let mut cols = Vec::with_capacity(n.max(0) as usize);
    for i in 0..n {
        match d.describe(i as usize) {
            Some(mut name) => {
                match st.db.desired_case.get() {
                    // sqlite's native case is natural: PDO_CASE_UPPER is 1
                    1 => name = ZStr::from_slice(&name.as_bytes().to_ascii_uppercase()),
                    2 => name = ZStr::from_slice(&name.as_bytes().to_ascii_lowercase()),
                    _ => {}
                }
                cols.push(Column { name });
            }
            None => return false,
        }
    }
    for (i, col) in cols.iter().enumerate() {
        if let Some(p) = st
            .bound_columns
            .borrow_mut()
            .iter_mut()
            .find(|p| p.name.as_deref() == Some(col.name.as_bytes()))
        {
            p.paramno = i as i64;
        }
    }
    *st.columns.borrow_mut() = cols;
    let _ = vm;
    true
}

/// `fetch_value`: get_col + ORACLE_NULLS + stringify + type override.
fn fetch_value(vm: &mut Vm, st: &Rc<Stmt>, colno: i64, type_override: Option<i64>) -> Zval {
    if colno < 0 {
        vm.value_error("Column index must be greater than or equal to 0");
        return Zval::Null;
    }
    let count = st.column_count.get();
    if colno >= count {
        vm.value_error("Invalid column index");
        return Zval::Null;
    }
    let raw = st
        .current
        .borrow()
        .as_ref()
        .and_then(|r| r.get(colno as usize).cloned())
        .unwrap_or(Zval::Null);
    let mut dest = raw;
    // `get_col`: an OID column of a pgsql result becomes a LOB stream when the
    // column was bound as one
    if type_override == Some(param::LOB)
        && let Some(v) = st
            .driver()
            .and_then(|d| d.fetch_lob(vm, st, colno as usize))
    {
        dest = v;
    }
    if let Zval::Str(s) = &dest
        && s.as_bytes().is_empty()
        && st.db.oracle_nulls.get() == nulls::EMPTY_STRING
    {
        dest = Zval::Null;
    }
    let mut over = type_override;
    if st.db.stringify.get() {
        over = Some(param::STR);
    }
    if let Some(t) = over
        && !dest.is_null()
    {
        dest = match t {
            param::INT => Zval::Long(vm.to_long_cast(&dest)),
            param::BOOL => Zval::Bool(crate::vm::ops::truthy(&dest)),
            param::STR => match dest {
                Zval::Bool(false) => Zval::from("0"),
                Zval::Bool(true) => Zval::from("1"),
                Zval::Double(_) | Zval::Long(_) => match vm.to_zstr(&dest) {
                    Some(s) => Zval::Str(s),
                    None => Zval::empty_str(),
                },
                Zval::Str(s) => Zval::Str(s),
                Zval::Null => Zval::Null,
                // a LOB stream turns back into a string when
                // stringify_fetches is on
                Zval::Resource(r) => {
                    if let Some(mut s) = crate::resource::stream_of_resource(vm, &r) {
                        let mut data = Vec::new();
                        while let Some(chunk) = s.read_some(8192, vm) {
                            if chunk.is_empty() {
                                break;
                            }
                            data.extend_from_slice(&chunk);
                        }
                        Zval::Str(ZStr::new(data))
                    } else {
                        Zval::empty_str()
                    }
                }
                _ => match vm.to_zstr(&dest) {
                    Some(s) => Zval::Str(s),
                    None => Zval::empty_str(),
                },
            },
            param::NULL => Zval::Null,
            // pdo_stmt.c:584: PARAM_LOB hands a string back as a read-only
            // memory stream (only a string: other types pass through)
            param::LOB => match dest {
                Zval::Str(s) => {
                    let o = super::streams::Opened::new(
                        crate::resource::StreamData::Memory {
                            buf: s.as_bytes().to_vec(),
                            pos: 0,
                            smax: usize::MAX,
                            spill: None,
                        },
                        None,
                        "MEMORY",
                        b"rb",
                    );
                    let st = o.into_stream(vm, b"", true, false, "PDO");
                    crate::resource::make_resource(vm, crate::resource::ResourceKind::Stream(st))
                }
                _ => dest,
            },
            _ => dest,
        };
    }
    if dest.is_null() && st.db.oracle_nulls.get() == nulls::TO_STRING {
        dest = Zval::empty_str();
    }
    dest
}

/// `do_fetch_common`: fetch the next row unless already pre-fetched, then
/// refresh the bound column variables.
fn do_fetch_common(vm: &mut Vm, st: &Rc<Stmt>) -> bool {
    if st.in_execute.get() {
        vm.throw_error(
            "Error",
            "Cannot fetch from a PDOStatement while it is executing",
        );
        return false;
    }
    if !st.executed.get() {
        return false;
    }
    let Some(d) = st.driver() else {
        return false;
    };
    struct ExecGuard<'a>(&'a Cell<bool>);
    impl Drop for ExecGuard<'_> {
        fn drop(&mut self) {
            self.0.set(false);
        }
    }
    st.in_execute.set(true);
    let _guard = ExecGuard(&st.in_execute);
    let row = match d.fetch(vm, st) {
        Some(r) => r,
        None => return false,
    };
    drop(_guard);
    st.column_count
        .set(st.column_count.get().max(row.len() as i64));
    *st.current.borrow_mut() = Some(row);
    if st.columns.borrow().is_empty() && !describe_columns(vm, st) {
        return false;
    }
    let cols = st.bound_columns.borrow().clone();
    for p in &cols {
        if p.paramno >= 0
            && let Zval::Ref(r) = &p.value
        {
            let v = fetch_value(vm, st, p.paramno, Some(p.param_type));
            r.set(v);
        }
    }
    true
}

fn column_name(st: &Rc<Stmt>, i: usize) -> ZStr {
    st.columns
        .borrow()
        .get(i)
        .map(|c| c.name.clone())
        .unwrap_or_else(ZStr::empty)
}

/// `do_fetch`. `group_key` collects the GROUP key when fetching all.
fn do_fetch(
    vm: &mut Vm,
    st: &Rc<Stmt>,
    how: i64,
    group_key: Option<&mut Option<Zval>>,
) -> Option<Zval> {
    let how = if how == fetch::USE_DEFAULT {
        st.default_fetch_type.get()
    } else {
        how
    };
    let flags = how & fetch::FLAGS;
    let how = how & !fetch::FLAGS;
    if !do_fetch_common(vm, st) {
        return None;
    }
    if how == fetch::BOUND {
        return Some(Zval::Bool(true));
    }
    if how == fetch::LAZY {
        return Some(lazy_row(vm, st));
    }
    let mut column_index = 0usize;
    let count = st.column_count.get().max(0) as usize;
    let mut group_key = group_key;
    if how == fetch::COLUMN {
        let cfg = st.fetch.borrow();
        let mut colno = cfg.column;
        drop(cfg);
        if flags & (fetch::GROUP | fetch::UNIQUE) != 0 && st.fetch.borrow().column == -1 {
            colno = 1;
        }
        if colno < 0 {
            vm.value_error("Column index must be greater than or equal to 0");
            return None;
        }
        if colno >= st.column_count.get() {
            vm.value_error("Invalid column index");
            return None;
        }
        let val = if flags == fetch::GROUP && st.fetch.borrow().column == -1 {
            fetch_value(vm, st, 1, None)
        } else if flags == fetch::GROUP && colno != 0 {
            fetch_value(vm, st, 0, None)
        } else {
            fetch_value(vm, st, colno, None)
        };
        if let Some(g) = group_key.as_mut() {
            let gv = if flags == fetch::GROUP && st.fetch.borrow().column > 0 {
                fetch_value(vm, st, colno, None)
            } else {
                fetch_value(vm, st, 0, None)
            };
            **g = Some(Zval::Str(vm.to_zstr(&gv).unwrap_or_else(ZStr::empty)));
        }
        return Some(val);
    }
    st.in_fetch.set(true);
    let mut ce: Option<Rc<ClassEntry>> = None;
    let mut ret: Zval;
    let mut func_params: Vec<Zval> = Vec::new();
    match how {
        fetch::ASSOC | fetch::BOTH | fetch::NUM | fetch::NAMED | fetch::USE_DEFAULT => {
            ret = Zval::arr(ZArray::new())
        }
        fetch::OBJ => {
            ret = Zval::Obj(vm.new_stdclass());
        }
        fetch::CLASS => {
            ce = st.fetch.borrow().cls.clone();
            if flags & fetch::CLASSTYPE != 0 {
                let v = fetch_value(vm, st, column_index as i64, None);
                column_index += 1;
                if let Zval::Str(s) = &v {
                    ce = vm.find_class(s.as_bytes());
                }
                if ce.is_none() {
                    ce = vm.find_class_noload(b"stdclass");
                }
            } else if ce.is_none() {
                raise_impl_error(
                    vm,
                    &st.db,
                    Some(st),
                    b"HY000",
                    Some("No fetch class specified"),
                );
                st.in_fetch.set(false);
                return None;
            }
            let Some(class) = ce.clone() else {
                st.in_fetch.set(false);
                return None;
            };
            // `PDO_FETCH_SERIALIZE`: the first column is the serialized
            // payload, handed to `ce->unserialize` (which calls the object's
            // own `unserialize` for a `Serializable` class), and no property
            // is built up from it
            if flags & fetch::SERIALIZE != 0 {
                let payload = fetch_value(vm, st, column_index as i64, None);
                column_index += 1;
                let bytes = match &payload {
                    Zval::Str(s) => s.as_bytes().to_vec(),
                    _ => Vec::new(),
                };
                let obj = if super::serialize::is_serializable_impl(&class) {
                    vm.instantiate(&class).and_then(|o| {
                        let f = class.methods.get(b"unserialize".as_slice()).cloned()?;
                        vm.call_method_func(o.clone(), f, vec![Zval::Str(ZStr::new(bytes))]);
                        Some(o)
                    })
                } else {
                    match super::serialize::unserialize_with_options(
                        vm,
                        &bytes,
                        Some(&ArrayHandle::new({
                            let mut a = ZArray::new();
                            a.push(Zval::Str(class.name.clone()));
                            a
                        })),
                        "PDOStatement::fetch",
                    ) {
                        Zval::Obj(o) => Some(o),
                        _ => None,
                    }
                };
                let Some(o) = obj else {
                    raise_impl_error(
                        vm,
                        &st.db,
                        Some(st),
                        b"HY000",
                        Some("cannot unserialize class"),
                    );
                    st.in_fetch.set(false);
                    return None;
                };
                // the rest of the row is still consumed
                while (column_index as i64) < st.column_count.get() {
                    fetch_value(vm, st, column_index as i64, None);
                    column_index += 1;
                }
                st.in_fetch.set(false);
                return Some(Zval::Obj(o));
            }
            let ctor_args = st.fetch.borrow().ctor_args.clone();
            // Directory's public constructor is forbidden, but object_init_ex
            // (as used by PDO) may allocate its uninitialized internal object.
            let allocated = if class.name.as_bytes().eq_ignore_ascii_case(b"Directory") {
                Some(vm.instantiate_raw(&class))
            } else {
                vm.instantiate(&class)
            };
            let Some(o) = allocated else {
                st.in_fetch.set(false);
                return None;
            };
            if class.magic.ctor.is_some() && flags & fetch::PROPS_LATE != 0 {
                let ctor = class.magic.ctor.clone().unwrap();
                call_fetch_constructor(vm, &o, ctor, ctor_args);
            }
            ret = Zval::Obj(o);
        }
        fetch::INTO => match st.fetch.borrow().into.clone() {
            Some(o) => {
                ret = Zval::Obj(o);
                ce = None;
            }
            None => {
                raise_impl_error(
                    vm,
                    &st.db,
                    Some(st),
                    b"HY000",
                    Some("No fetch-into object specified."),
                );
                st.in_fetch.set(false);
                return None;
            }
        },
        fetch::FUNC => {
            if st.fetch.borrow().func.is_none() {
                raise_impl_error(
                    vm,
                    &st.db,
                    Some(st),
                    b"HY000",
                    Some("No fetch function specified"),
                );
                st.in_fetch.set(false);
                return None;
            }
            ret = Zval::arr(ZArray::new());
        }
        _ => {
            ret = Zval::Null;
        }
    }
    if let Some(g) = group_key.as_mut() {
        let v = fetch_value(vm, st, column_index as i64, None);
        **g = Some(Zval::Str(vm.to_zstr(&v).unwrap_or_else(ZStr::empty)));
        column_index += 1;
    }
    let _ = ce;
    let into_scope = matches!(how, fetch::INTO);
    for i in column_index..count {
        let val = fetch_value(vm, st, i as i64, None);
        let name = column_name(st, i);
        match how {
            fetch::ASSOC => {
                if let Zval::Arr(a) = &mut ret {
                    ArrayHandle::make_mut(a).set(Key::from_zstr(&name), val);
                }
            }
            fetch::BOTH | fetch::USE_DEFAULT => {
                if let Zval::Arr(a) = &mut ret {
                    let a = ArrayHandle::make_mut(a);
                    a.set(Key::from_zstr(&name), val.clone());
                    if a.get_int(i as i64).is_none() {
                        a.set(Key::Int(i as i64), val);
                    }
                }
            }
            fetch::NAMED => {
                if let Zval::Arr(a) = &mut ret {
                    let a = ArrayHandle::make_mut(a);
                    let key = Key::from_zstr(&name);
                    match a.query(&key, Zval::clone) {
                        None => {
                            a.set(key, val);
                        }
                        Some(Zval::Arr(existing)) => {
                            let mut cur = (*existing).clone();
                            cur.push(val);
                            a.set(key, Zval::arr(cur));
                        }
                        Some(other) => {
                            let mut cur = ZArray::new();
                            cur.push(other);
                            cur.push(val);
                            a.set(key, Zval::arr(cur));
                        }
                    }
                }
            }
            fetch::NUM => {
                if let Zval::Arr(a) = &mut ret {
                    ArrayHandle::make_mut(a).push(val);
                }
            }
            fetch::CLASS | fetch::OBJ | fetch::INTO => {
                if let Zval::Obj(o) = &ret {
                    let scope = if into_scope {
                        None
                    } else {
                        Some(o.ce().clone())
                    };
                    vm.write_property_scoped(o, &name, val, scope.as_ref(), false);
                }
            }
            fetch::FUNC => func_params.push(val),
            _ => {}
        }
    }
    match how {
        fetch::CLASS => {
            let class = ce.clone().or_else(|| match &ret {
                Zval::Obj(o) => Some(o.ce().clone()),
                _ => None,
            });
            let props_late = flags & (fetch::PROPS_LATE | fetch::SERIALIZE) != 0;
            if let Some(class) = class
                && let Some(ctor) = class.magic.ctor.clone()
                && !props_late
            {
                let o = match &ret {
                    Zval::Obj(o) => o.clone(),
                    _ => unreachable!(),
                };
                let ctor_args = st.fetch.borrow().ctor_args.clone();
                call_fetch_constructor(vm, &o, ctor, ctor_args);
            }
        }
        fetch::FUNC => {
            let call = st.fetch.borrow().func_call.clone();
            if let Some(call) = call {
                ret = vm.invoke_call(call, func_params).unwrap_or(Zval::Null);
            }
        }
        _ => {}
    }
    st.in_fetch.set(false);
    Some(ret)
}

/// `pdo_get_lazy_object`: one PDORow per statement, reused.
fn lazy_row(vm: &mut Vm, st: &Rc<Stmt>) -> Zval {
    let existing = st
        .lazy_row
        .borrow()
        .as_ref()
        .and_then(WeakZObj::upgrade)
        .map(ZObj::from_rc);
    if let Some(o) = existing {
        return Zval::Obj(o);
    }
    let Some(ce) = vm.find_class_noload(b"pdorow") else {
        return Zval::Bool(false);
    };
    let o = vm.instantiate_raw(&ce);
    let stmt_obj = st
        .stmt_obj
        .borrow()
        .as_ref()
        .and_then(|w| w.upgrade())
        .map(ZObj::from_rc);
    o.native::<RowObj, _>(|r| r.stmt = stmt_obj);
    *st.lazy_row.borrow_mut() = Some(o.downgrade());
    Zval::Obj(o)
}

fn stmt_fetch(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_o, st)) = stmt_get_obj(vm) else {
        return Zval::Null;
    };
    st.clear_err();
    let how = if has_arg(args, 0) {
        crate::vm::ops::to_long(&arg(args, 0).deref())
    } else {
        fetch::USE_DEFAULT
    };
    if !verify_fetch_mode(vm, st.default_fetch_type.get(), how, 1, false) {
        return Zval::Null;
    }
    if how & !fetch::FLAGS == fetch::KEY_PAIR {
        let mut pair = ZArray::new();
        if !key_pair_fetch(vm, &st, &mut pair) {
            handle_stmt_err(vm, &st);
            return Zval::Bool(false);
        }
        return Zval::arr(pair);
    }
    match do_fetch(vm, &st, how, None) {
        Some(v) => v,
        None => {
            handle_stmt_err(vm, &st);
            Zval::Bool(false)
        }
    }
}

fn key_pair_fetch(vm: &mut Vm, st: &Rc<Stmt>, out: &mut ZArray) -> bool {
    if !do_fetch_common(vm, st) {
        return false;
    }
    if st.column_count.get() != 2 {
        raise_impl_error(
            vm,
            &st.db,
            Some(st),
            b"HY000",
            Some(
                "PDO::FETCH_KEY_PAIR fetch mode requires the result set to contain exactly 2 columns.",
            ),
        );
        return false;
    }
    let key = fetch_value(vm, st, 0, None);
    let val = fetch_value(vm, st, 1, None);
    let k = match &key {
        Zval::Long(l) => Key::Int(*l),
        Zval::Str(s) => Key::from_zstr(s),
        _ => Key::from_zstr(&vm.to_zstr(&key).unwrap_or_else(ZStr::empty)),
    };
    out.set(k, val);
    true
}

fn fetch_column(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_o, st)) = stmt_get_obj(vm) else {
        return Zval::Null;
    };
    st.clear_err();
    if !do_fetch_common(vm, &st) {
        handle_stmt_err(vm, &st);
        return Zval::Bool(false);
    }
    let col = if has_arg(args, 0) {
        crate::vm::ops::to_long(&arg(args, 0).deref())
    } else {
        0
    };
    fetch_value(vm, &st, col, None)
}

fn fetch_all(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_o, st)) = stmt_get_obj(vm) else {
        return Zval::Null;
    };
    let _restore = save_fetch_config(&st);
    st.clear_err();
    let how = if has_arg(args, 0) {
        crate::vm::ops::to_long(&arg(args, 0).deref())
    } else {
        fetch::USE_DEFAULT
    };
    let rest: &mut CallArgs = if args.len() > 1 {
        &mut args.slice(1..)
    } else {
        &mut CallArgs::new()
    };
    if !verify_fetch_mode(vm, st.default_fetch_type.get(), how, 1, true) {
        return Zval::Null;
    }
    let mode = how & !fetch::FLAGS;
    let flags = how & fetch::FLAGS;
    // arguments of the fetch mode; `fetchAll(PDO::FETCH_COLUMN)` may omit the
    // column (pdo_stmt.c:1260)
    let want = match mode {
        fetch::COLUMN => (0, 1),
        fetch::CLASS => (0, 2),
        fetch::INTO => (1, 1),
        fetch::FUNC => (1, 1),
        _ => (0, 0),
    };
    let n = rest.len();
    if n < want.0 || n > want.1 {
        let fname = vm.current_function_name();
        let text = if want.0 == want.1 {
            format!(
                "{fname}() expects exactly {} argument{} for PDO::FETCH_{}, {n} given",
                want.0,
                if want.0 == 1 { "" } else { "s" },
                mode_name(mode)
            )
        } else {
            format!(
                "{fname}() expects at most {} argument{} for the fetch mode provided, {n} given",
                want.1,
                if want.1 == 1 { "" } else { "s" }
            )
        };
        vm.throw_error("ArgumentCountError", text);
        return Zval::Null;
    }
    if mode == fetch::COLUMN {
        match rest.first() {
            Some(v) => {
                let Zval::Long(l) = v.deref() else {
                    vm.arg_type_error(2, "must be of type int for the fetch mode provided");
                    return Zval::Null;
                };
                if l < 0 {
                    vm.arg_value_error(2, "must be greater than or equal to 0");
                    return Zval::Null;
                }
                st.fetch.borrow_mut().column = l;
            }
            None => {
                st.fetch.borrow_mut().column = if flags & (fetch::GROUP | fetch::UNIQUE) != 0 {
                    -1
                } else {
                    0
                };
            }
        }
    } else if mode == fetch::CLASS && rest.is_empty() {
        // no class name: stdClass (pdo_stmt.c:1231)
        let mut cfg = st.fetch.borrow_mut();
        cfg.cls = vm.find_class_noload(b"stdclass");
        cfg.ctor_args = None;
    } else {
        // fetchAll does not change the statement's default fetch mode
        let saved = st.default_fetch_type.get();
        if !setup_fetch_mode_values(vm, &st, mode, rest, 1) {
            return Zval::Null;
        }
        st.default_fetch_type.set(saved);
    }
    let mut out = ZArray::new();
    // a default fetch mode's flags/grouping apply to fetchAll (pdo_stmt.c:1296)
    let mut how = how;
    let mut flags = flags;
    let mut mode = mode;
    if mode == fetch::USE_DEFAULT {
        flags |= st.default_fetch_type.get() & fetch::FLAGS;
        mode = st.default_fetch_type.get() & !fetch::FLAGS;
        how = mode | flags;
    }
    if mode == fetch::KEY_PAIR {
        while key_pair_fetch(vm, &st, &mut out) {}
        handle_stmt_err(vm, &st);
        return Zval::arr(out);
    }
    let grouping = flags & (fetch::GROUP | fetch::UNIQUE) != 0;
    loop {
        let mut group_key: Option<Zval> = None;
        // only grouping fetches reserve a column for the key (pdo_stmt.c:1318)
        let row = do_fetch(
            vm,
            &st,
            how,
            if grouping { Some(&mut group_key) } else { None },
        );
        let Some(row) = row else {
            if st.error_code.borrow().as_slice() != ERR_NONE {
                handle_stmt_err(vm, &st);
            }
            break;
        };
        if grouping {
            let key = group_key
                .and_then(|k| vm.to_zstr(&k))
                .unwrap_or_else(ZStr::empty);
            if flags & fetch::UNIQUE != 0 {
                out.set(Key::from_zstr(&key), row);
            } else {
                let slot = out.query(&Key::from_zstr(&key), Zval::clone);
                match slot {
                    Some(Zval::Arr(a)) => {
                        let mut a = (*a).clone();
                        a.push(row);
                        out.set(Key::from_zstr(&key), Zval::arr(a));
                    }
                    _ => {
                        let mut a = ZArray::new();
                        a.push(row);
                        out.set(Key::from_zstr(&key), Zval::arr(a));
                    }
                }
            }
        } else {
            out.push(row);
        }
    }
    Zval::arr(out)
}

fn mode_name(mode: i64) -> &'static str {
    match mode {
        fetch::COLUMN => "COLUMN",
        fetch::CLASS => "CLASS",
        fetch::INTO => "INTO",
        fetch::FUNC => "FUNC",
        _ => "",
    }
}

fn fetch_object(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_o, st)) = stmt_get_obj(vm) else {
        return Zval::Null;
    };
    let _restore = save_fetch_config(&st);
    st.clear_err();
    let class = if has_arg(args, 0) && !arg(args, 0).is_null() {
        Some(vm.zval_to_bytes_silent(&arg(args, 0)))
    } else {
        Some(b"stdClass".to_vec())
    };
    // `ZEND_NUM_ARGS()` reports how many arguments the caller supplied.
    let nargs = vm.frames.last().map(|f| f.num_args as usize).unwrap_or(0);
    let ctor_args: Option<Zval> = if nargs > 1 && !arg(args, 1).is_null() {
        Some(arg(args, 1))
    } else {
        None
    };
    // `Z_PARAM_CLASS_OR_NULL`: a class name that does not exist is a TypeError
    let ce = match class.and_then(|c| vm.find_class(&c)) {
        Some(ce) => ce,
        None => {
            let given =
                String::from_utf8_lossy(&vm.zval_to_bytes_silent(&arg(args, 0))).into_owned();
            vm.type_error(format!(
                "PDOStatement::fetchObject(): Argument #1 ($class) must be a valid class name, {given} given"
            ));
            return Zval::Null;
        }
    };
    if matches!(ctor_args.as_ref().map(Zval::deref), Some(Zval::Arr(a)) if !a.is_empty())
        && ce.magic.ctor.is_none()
    {
        vm.arg_value_error(
            2,
            "must be empty when class provided in argument #1 ($class) does not have a constructor",
        );
        return Zval::Null;
    }
    {
        let mut cfg = st.fetch.borrow_mut();
        cfg.cls = Some(ce.clone());
        cfg.ctor_args = ctor_args;
        cfg.into = None;
        cfg.func = None;
        cfg.column = -1;
    }
    let r = do_fetch(vm, &st, fetch::CLASS, None);
    if r.is_none() {
        handle_stmt_err(vm, &st);
        return Zval::Bool(false);
    }
    r.unwrap()
}

fn row_count(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some((_o, st)) = stmt_get_obj(vm) else {
        return Zval::Null;
    };
    Zval::Long(st.row_count.get())
}

fn column_count(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some((_o, st)) = stmt_get_obj(vm) else {
        return Zval::Null;
    };
    let Some(d) = st.driver() else {
        return Zval::Long(0);
    };
    Zval::Long(d.column_count())
}

fn stmt_error_code(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some((_o, st)) = stmt_get_obj(vm) else {
        return Zval::Null;
    };
    let code = st.error_code.borrow().clone();
    if code.is_empty() {
        return Zval::Null;
    }
    Zval::Str(ZStr::from_slice(&code))
}

fn stmt_error_info(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some((_o, st)) = stmt_get_obj(vm) else {
        return Zval::Null;
    };
    let code = st.error_code.borrow().clone();
    let mut a = ZArray::new();
    a.push(Zval::Str(ZStr::from_slice(&code)));
    if code.as_slice() != ERR_NONE {
        // `stmt->dbh->methods->fetch_err(dbh, stmt, ...)`: a statement that
        // keeps its own info answers from it alone
        let mut info = ZArray::new();
        let filled = match st.driver().filter(|d| d.owns_err()) {
            Some(d) => d.fetch_err().map(|(c, m)| {
                info.push(Zval::Long(c));
                info.push(Zval::Str(ZStr::new(m)));
                true
            }),
            None => st
                .db
                .driver()
                .map(|d| d.fill_error_info(Some(&st), &mut info)),
        };
        if filled == Some(true) {
            for (_, v) in info.iter() {
                a.push(v.clone());
            }
        }
    }
    while a.len() < 3 {
        a.push(Zval::Null);
    }
    Zval::arr(a)
}

fn stmt_set_attribute(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_o, st)) = stmt_get_obj(vm) else {
        return Zval::Null;
    };
    let attrno = crate::vm::ops::to_long(&arg(args, 0).deref());
    let value = arg(args, 1);
    let Some(d) = st.driver() else {
        return Zval::Bool(false);
    };
    if !d.has_attribute_methods() {
        raise_impl_error(
            vm,
            &st.db,
            Some(&st),
            b"IM001",
            Some("This driver doesn't support setting attributes"),
        );
        return Zval::Bool(false);
    }
    st.clear_err();
    if d.set_attribute(vm, attrno, &value) {
        return Zval::Bool(true);
    }
    raise_impl_error(
        vm,
        &st.db,
        Some(&st),
        b"IM001",
        Some("This driver doesn't support setting attributes"),
    );
    handle_stmt_err(vm, &st);
    Zval::Bool(false)
}

fn stmt_get_attribute(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_o, st)) = stmt_get_obj(vm) else {
        return Zval::Null;
    };
    let attrno = crate::vm::ops::to_long(&arg(args, 0).deref());
    let Some(d) = st.driver() else {
        return Zval::Null;
    };
    // `generic_stmt_attr_get`
    let generic = |attrno: i64| -> Option<Zval> {
        if attrno == attr::EMULATE_PREPARES {
            let v = d
                .emulate_override()
                .unwrap_or_else(|| st.db.driver().is_some_and(|c| c.emulates_prepares()));
            return Some(Zval::Bool(v));
        }
        None
    };
    if !d.has_attribute_methods() {
        if let Some(v) = generic(attrno) {
            return v;
        }
        raise_impl_error(
            vm,
            &st.db,
            Some(&st),
            b"IM001",
            Some("This driver doesn't support getting attributes"),
        );
        return Zval::Bool(false);
    }
    st.clear_err();
    if let Some(v) = d.stmt_get_attribute(vm, attrno, &st) {
        return v;
    }
    if let Some(v) = generic(attrno) {
        return v;
    }
    raise_impl_error(
        vm,
        &st.db,
        Some(&st),
        b"IM001",
        Some("driver doesn't support getting that attribute"),
    );
    handle_stmt_err(vm, &st);
    Zval::Null
}

fn get_column_meta(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_o, st)) = stmt_get_obj(vm) else {
        return Zval::Null;
    };
    let colno = crate::vm::ops::to_long(&arg(args, 0).deref());
    if colno < 0 {
        vm.arg_value_error(1, "must be greater than or equal to 0");
        return Zval::Null;
    }
    let Some(d) = st.driver() else {
        return Zval::Bool(false);
    };
    st.clear_err();
    let Some(mut meta) = d.column_meta(vm, &st, colno as usize) else {
        // the driver's get_column_meta returns FAILURE: a plain false
        handle_stmt_err(vm, &st);
        return Zval::Bool(false);
    };
    if st.columns.borrow().is_empty() || colno >= st.column_count.get() {
        raise_impl_error(
            vm,
            &st.db,
            Some(&st),
            b"07009",
            Some("invalid column index"),
        );
        handle_stmt_err(vm, &st);
        return Zval::Bool(false);
    }
    let name = column_name(&st, colno as usize);
    let len = d.describe_maxlen(colno as usize);
    meta.set(Key::from("name"), Zval::Str(name));
    meta.set(Key::from("len"), Zval::Long(len));
    meta.set(
        Key::from("precision"),
        Zval::Long(d.describe_precision(colno as usize)),
    );
    Zval::arr(meta)
}

fn next_rowset(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some((_o, st)) = stmt_get_obj(vm) else {
        return Zval::Null;
    };
    let Some(d) = st.driver() else {
        return Zval::Bool(false);
    };
    if !d.has_next_rowset() {
        raise_impl_error(
            vm,
            &st.db,
            Some(&st),
            b"IM001",
            Some("driver does not support multiple rowsets"),
        );
        handle_stmt_err(vm, &st);
        return Zval::Bool(false);
    }
    st.clear_err();
    // `pdo_stmt_do_next_rowset`: reset the description, then advance
    if !d.next_rowset(vm, &st) {
        st.executed.set(false);
        handle_stmt_err(vm, &st);
        return Zval::Bool(false);
    }
    st.columns.borrow_mut().clear();
    if !describe_columns(vm, &st) {
        handle_stmt_err(vm, &st);
        return Zval::Bool(false);
    }
    Zval::Bool(true)
}

fn close_cursor(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some((_o, st)) = stmt_get_obj(vm) else {
        return Zval::Null;
    };
    if !st.disallow_reentrant_param_event(vm) {
        return Zval::Null;
    }
    if st.in_execute.get() {
        vm.throw_error(
            "Error",
            "Cannot close the cursor of a PDOStatement while it is executing",
        );
        return Zval::Bool(false);
    }
    st.clear_err();
    let ok = match st.driver() {
        Some(d) => d.close_cursor_checked(&st),
        None => true,
    };
    if !ok {
        handle_stmt_err(vm, &st);
        return Zval::Bool(false);
    }
    st.executed.set(false);
    Zval::Bool(true)
}

fn debug_dump_params(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some((_o, st)) = stmt_get_obj(vm) else {
        return Zval::Null;
    };
    let mut out = Vec::new();
    let q = st.query_string.borrow().clone();
    out.extend_from_slice(format!("SQL: [{}] ", q.len()).as_bytes());
    out.extend_from_slice(&q);
    out.push(b'\n');
    if let Some(a) = st.active_query.borrow().clone()
        && a != q
    {
        out.extend_from_slice(format!("Sent SQL: [{}] ", a.len()).as_bytes());
        out.extend_from_slice(&a);
        out.push(b'\n');
    }
    let params = st.params.borrow().clone();
    out.extend_from_slice(format!("Params:  {}\n", params.len()).as_bytes());
    for p in &params {
        match &p.name {
            Some(n) => {
                out.extend_from_slice(format!("Key: Name: [{}] ", n.len()).as_bytes());
                out.extend_from_slice(n);
                out.push(b'\n');
            }
            None => {
                out.extend_from_slice(format!("Key: Position #{}:\n", p.paramno).as_bytes());
            }
        }
        let val = match p.value.deref() {
            Zval::Ref(r) => r.get(),
            v => v,
        };
        let _ = &val;
        out.extend_from_slice(format!("paramno={}\n", p.paramno).as_bytes());
        let name = p.name.clone().unwrap_or_default();
        out.extend_from_slice(format!("name=[{}] \"", name.len()).as_bytes());
        out.extend_from_slice(&name);
        out.extend_from_slice(b"\"\n");
        out.extend_from_slice(format!("is_param={}\n", p.is_param as i64).as_bytes());
        out.extend_from_slice(format!("param_type={}\n", p.param_type).as_bytes());
    }
    vm.echo_bytes(&out);
    Zval::Null
}

// ---- fetch mode setup ---------------------------------------------------------

/// `pdo_verify_fetch_mode`.
fn verify_fetch_mode(
    vm: &mut Vm,
    default_mode_and_flags: i64,
    mode_and_flags: i64,
    argno: usize,
    fetch_all: bool,
) -> bool {
    if !(0..fetch::FIRST_INVALID).contains(&mode_and_flags) {
        vm.arg_value_error(argno, "must be a bitmask of PDO::FETCH_* constants");
        return false;
    }
    let mut flags = mode_and_flags & fetch::FLAGS;
    let mut mode = mode_and_flags & !fetch::FLAGS;
    if mode == fetch::USE_DEFAULT {
        flags = default_mode_and_flags & fetch::FLAGS;
        mode = default_mode_and_flags & !fetch::FLAGS;
    }
    if flags != 0 {
        let has_class_flags =
            flags & (fetch::CLASSTYPE | fetch::PROPS_LATE | fetch::SERIALIZE) != 0;
        if has_class_flags && mode != fetch::CLASS {
            vm.arg_value_error(
                argno,
                "cannot use PDO::FETCH_CLASSTYPE, PDO::FETCH_PROPS_LATE, or PDO::FETCH_SERIALIZE fetch flags with a fetch mode other than PDO::FETCH_CLASS",
            );
            return false;
        }
        if flags & fetch::SERIALIZE != 0 && mode == fetch::CLASS {
            // `php_error_docref`: the active function name prefixes the message
            let name = vm.current_function_name();
            vm.deprecated(format!(
                "{name}(): The PDO::FETCH_SERIALIZE mode is deprecated"
            ));
        }
    }
    if !fetch_all {
        if mode == fetch::FUNC {
            vm.arg_value_error(
                argno,
                "PDO::FETCH_FUNC can only be used with PDOStatement::fetchAll()",
            );
            return false;
        }
        if mode == fetch::LAZY && flags != 0 {
            // LAZY accepts no flags
        }
    } else {
        if mode == fetch::LAZY {
            vm.arg_value_error(
                argno,
                "PDO::FETCH_LAZY cannot be used with PDOStatement::fetchAll()",
            );
            return false;
        }
        if mode == fetch::INTO {
            vm.arg_value_error(
                argno,
                "PDO::FETCH_INTO cannot be used with PDOStatement::fetchAll()",
            );
            return false;
        }
    }
    if !(fetch::LAZY..=fetch::KEY_PAIR).contains(&mode) {
        vm.arg_value_error(argno, "must be a bitmask of PDO::FETCH_* constants");
        return false;
    }
    true
}

/// `setFetchMode`'s `pdo_stmt_setup_fetch_mode`, with the mode as a value.
fn setup_fetch_mode(
    vm: &mut Vm,
    st: &Rc<Stmt>,
    mode: i64,
    argno: usize,
    rest: &mut CallArgs,
) -> bool {
    if st.in_fetch.get() {
        vm.plain_error("Cannot change default fetch mode while fetching");
        return false;
    }
    if !verify_fetch_mode(vm, st.default_fetch_type.get(), mode, argno, false) {
        return false;
    }
    let base = mode & !fetch::FLAGS;
    let (min, max) = match base {
        fetch::COLUMN | fetch::INTO => (1, 1),
        fetch::CLASS if mode & fetch::CLASSTYPE == 0 => (1, 2),
        _ => (0, 0),
    };
    if rest.len() < min || rest.len() > max {
        let (kind, n) = if min == max {
            ("exactly", min)
        } else if rest.len() < min {
            ("at least", min)
        } else {
            ("at most", max)
        };
        vm.throw_error(
            "ArgumentCountError",
            format!(
                "{}() expects {kind} {} arguments for the fetch mode provided, {} given",
                vm.current_function_name(),
                argno + n,
                argno + rest.len()
            ),
        );
        return false;
    }
    if base == fetch::CLASS && mode & fetch::CLASSTYPE != 0 {
        *st.fetch.borrow_mut() = FetchCfg::default();
        st.default_fetch_type.set(mode);
        return true;
    }
    setup_fetch_mode_values(vm, st, mode, rest, argno)
}

/// Apply a verified fetch mode's arguments.
fn setup_fetch_mode_values(
    vm: &mut Vm,
    st: &Rc<Stmt>,
    mode: i64,
    rest: &mut CallArgs,
    argno: usize,
) -> bool {
    let mut cfg = FetchCfg::default();
    match mode & !fetch::FLAGS {
        fetch::COLUMN => {
            let Some(Zval::Long(col)) = rest.first().map(|value| value.deref()) else {
                let given = rest.first().map(|v| v.type_name()).unwrap_or("null");
                vm.arg_type_error(argno + 1, &format!("must be of type int, {given} given"));
                return false;
            };
            if col < 0 {
                vm.arg_value_error(argno + 1, "must be greater than or equal to 0");
                return false;
            }
            cfg.column = col;
        }
        fetch::CLASS => {
            let Some(Zval::Str(name)) = rest.first().map(|value| value.deref()) else {
                let given = rest.first().map(|v| v.type_name()).unwrap_or("null");
                vm.arg_type_error(argno + 1, &format!("must be of type string, {given} given"));
                return false;
            };
            let Some(ce) = vm.find_class(name.as_bytes()) else {
                vm.arg_type_error(argno + 1, "must be a valid class");
                return false;
            };
            if let Some(v) = rest.get(1) {
                match v.deref() {
                    Zval::Null => {}
                    Zval::Arr(a) if a.is_empty() => {}
                    Zval::Arr(_) => {
                        if ce.magic.ctor.is_none() {
                            vm.arg_value_error(
                                argno + 2,
                                &format!(
                                    "must be empty when class provided in argument #{} ($class) does not have a constructor",
                                    argno + 1
                                ),
                            );
                            return false;
                        }
                        cfg.ctor_args = Some(v.clone());
                    }
                    _ => {
                        vm.arg_type_error(
                            argno + 2,
                            &format!("must be of type ?array, {} given", v.type_name()),
                        );
                        return false;
                    }
                }
            }
            cfg.cls = Some(ce);
        }
        fetch::INTO => {
            let Some(Zval::Obj(o)) = rest.first().map(|value| value.deref()) else {
                let given = rest.first().map(|v| v.type_name()).unwrap_or("null");
                vm.arg_type_error(argno + 1, &format!("must be of type object, {given} given"));
                return false;
            };
            cfg.into = Some(o);
        }
        fetch::FUNC => {
            if (*rest.at(0)).is_null() {
                vm.arg_type_error(2, "must be a callable, null given");
                return false;
            }
            if !vm.is_callable_ex(&rest.at(0), None, true) {
                let reason = super::funcs::validate_reason(vm, &rest.at(0), 2)
                    .unwrap_or_else(|| "no array or string given".into());
                vm.type_error(reason);
                return false;
            }
            let fi = vm.caller_frame_idx();
            cfg.func_call = vm.callable_to_call(fi, &(*rest.at(0)).deref(), false);
            if cfg.func_call.is_none() {
                return false;
            }
            cfg.func = Some((*rest.at(0)).clone());
        }
        fetch::USE_DEFAULT => return true,
        _ => {}
    }
    *st.fetch.borrow_mut() = cfg;
    st.default_fetch_type.set(mode);
    true
}

fn set_fetch_mode(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_o, st)) = stmt_get_obj(vm) else {
        return Zval::Null;
    };
    let mode = crate::vm::ops::to_long(&arg(args, 0).deref());
    let rest: &mut CallArgs = if args.len() > 1 {
        &mut args.slice(1..)
    } else {
        &mut CallArgs::new()
    };
    if !setup_fetch_mode(vm, &st, mode, 1, rest) {
        return Zval::Null;
    }
    Zval::Bool(true)
}

// ---- bindParam / bindValue / bindColumn ---------------------------------------

/// `really_register_bound_param`.
fn register_bound_param(vm: &mut Vm, st: &Rc<Stmt>, mut p: BoundParam, is_param: bool) -> bool {
    // PARAM_STR coercion of a non-null value in place
    let mut value = p.value.clone();
    let target = match &value {
        Zval::Ref(r) => r.get(),
        v => v.clone(),
    };
    if p.param_type & 0xff == param::STR && !target.is_null() {
        if let Some(s) = vm.to_zstr(&target) {
            if let Zval::Ref(r) = &value {
                r.set(Zval::Str(s));
            } else {
                value = Zval::Str(s);
            }
        }
    } else if p.param_type & 0xff == param::INT {
        if let Zval::Bool(b) = target {
            let l = Zval::Long(b as i64);
            if let Zval::Ref(r) = &value {
                r.set(l);
            } else {
                value = l;
            }
        }
    } else if p.param_type & 0xff == param::BOOL
        && let Zval::Long(l) = target
    {
        let b = Zval::Bool(l != 0);
        if let Zval::Ref(r) = &value {
            r.set(b);
        } else {
            value = b;
        }
    }
    p.value = value;
    p.is_param = is_param;
    if !is_param && let Some(n) = p.name.clone() {
        let cols = st.columns.borrow();
        if !cols.is_empty() {
            match cols.iter().position(|c| c.name.as_bytes() == n.as_slice()) {
                Some(i) => p.paramno = i as i64,
                None => {
                    raise_impl_error(
                        vm,
                        &st.db,
                        Some(st),
                        b"HY000",
                        Some(&format!(
                            "Did not find column name '{}' in the defined columns; it will not be bound",
                            String::from_utf8_lossy(&n)
                        )),
                    );
                    return false;
                }
            }
        }
    }
    if is_param {
        if let Some(n) = &mut p.name
            && n.first() != Some(&b':')
        {
            let mut v = Vec::with_capacity(n.len() + 1);
            v.push(b':');
            v.extend_from_slice(n);
            *n = v;
        }
        // `rewrite_name_to_position` + PDO_PARAM_EVT_NORMALIZE/ALLOC: a driver
        // maps the name onto its placeholder number and may reject it.
        if let Some(d) = st.driver()
            && !d.normalize_param(vm, st, &mut p)
        {
            return false;
        }
    }
    // `rewrite_name_to_position`: once the query has a bound-param map (it was
    // rewritten from `:name` to `?`), a named parameter takes its position
    // from the map, and a `:name` that does not occur in the query is rejected
    // here rather than at execute time
    if is_param && st.bound_param_map.borrow().is_some() {
        let map = st.bound_param_map.borrow().clone().unwrap_or_default();
        match &p.name {
            Some(n) => match map.iter().find(|(m, _)| m == n) {
                Some((_, pos)) => {
                    if p.paramno >= 0 && map.iter().filter(|(m, _)| m == n).count() > 1 {
                        raise_impl_error(
                            vm,
                            &st.db,
                            Some(st),
                            b"IM001",
                            Some(
                                "PDO refuses to handle repeating the same :named parameter for multiple positions with this driver, as it might be unsafe to do so.  Consider using a separate name for each parameter instead",
                            ),
                        );
                        return false;
                    }
                    p.paramno = *pos;
                }
                None => {
                    raise_impl_error(
                        vm,
                        &st.db,
                        Some(st),
                        b"HY093",
                        Some("parameter was not defined"),
                    );
                    return false;
                }
            },
            None => match map.iter().find(|(_, pos)| *pos == p.paramno) {
                Some((name, _)) => p.name = Some(name.clone()),
                None => {
                    raise_impl_error(
                        vm,
                        &st.db,
                        Some(st),
                        b"HY093",
                        Some("parameter was not defined"),
                    );
                    return false;
                }
            },
        }
    }
    let list = if is_param {
        &st.params
    } else {
        &st.bound_columns
    };
    let mut list = list.borrow_mut();
    match &p.name {
        Some(n) => {
            if let Some(pos) = list
                .iter()
                .position(|x| x.name.as_deref() == Some(n.as_slice()))
            {
                list.remove(pos);
            }
            if p.paramno >= 0 {
                list.retain(|x| x.paramno != p.paramno || x.name.is_some());
            }
            list.push(p);
        }
        None => {
            if let Some(pos) = list.iter().position(|x| x.paramno == p.paramno) {
                list.remove(pos);
            }
            list.push(p);
        }
    }
    true
}

fn register_bound_param_fn(vm: &mut Vm, args: &mut CallArgs, is_param: bool) -> Zval {
    let Some((_o, st)) = stmt_get_obj(vm) else {
        return Zval::Null;
    };
    if !st.disallow_reentrant_param_event(vm) {
        return Zval::Null;
    }
    let (paramno, name) = match arg(args, 0).deref() {
        Zval::Str(s) => {
            if s.as_bytes().is_empty() {
                vm.arg_value_error(1, "must not be empty");
                return Zval::Null;
            }
            (-1, Some(s.as_bytes().to_vec()))
        }
        Zval::Long(l) => {
            if l <= 0 {
                vm.arg_value_error(1, "must be greater than or equal to 1");
                return Zval::Null;
            }
            (l - 1, None)
        }
        _ => (-1, None),
    };
    // bindParam's variable stays a reference; bindValue's is a plain value
    let value = args.get(1).as_deref().cloned().unwrap_or(Zval::Null);
    let param_type = if has_arg(args, 2) {
        crate::vm::ops::to_long(&arg(args, 2).deref())
    } else {
        param::STR
    };
    let max_value_len = if has_arg(args, 3) {
        crate::vm::ops::to_long(&arg(args, 3).deref())
    } else {
        0
    };
    let p = BoundParam {
        paramno,
        name,
        is_param,
        param_type,
        max_value_len,
        value,
        driver_params: arg(args, 4),
    };
    Zval::Bool(register_bound_param(vm, &st, p, is_param))
}

fn bind_param(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    register_bound_param_fn(vm, args, true)
}

fn bind_value(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    register_bound_param_fn(vm, args, true)
}

fn bind_column(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    register_bound_param_fn(vm, args, false)
}

fn execute(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_o, st)) = stmt_get_obj(vm) else {
        return Zval::Null;
    };
    if !st.disallow_reentrant_param_event(vm) {
        return Zval::Null;
    }
    if st.in_execute.get() {
        vm.throw_error(
            "Error",
            "Cannot execute a PDOStatement while it is executing",
        );
        return Zval::Bool(false);
    }
    if st.executed.get() {
        if let Some(d) = st.driver() {
            d.close_cursor();
        }
        st.executed.set(false);
    }
    st.clear_err();
    if has_arg(args, 0) && !arg(args, 0).is_null() {
        let Zval::Arr(a) = arg(args, 0).deref() else {
            return Zval::Null;
        };
        st.params.borrow_mut().clear();
        for (k, v) in a.iter() {
            let (paramno, name) = match &*k {
                Key::Str(s) => (-1, Some(s.as_bytes().to_vec())),
                Key::Int(i) => (*i, None),
            };
            let p = BoundParam {
                paramno,
                name,
                is_param: true,
                param_type: param::STR,
                max_value_len: 0,
                value: v.clone(),
                driver_params: Zval::Null,
            };
            if !register_bound_param(vm, &st, p, true) {
                return Zval::Bool(false);
            }
        }
    }
    let Some(d) = st.driver() else {
        return Zval::Null;
    };
    st.parse_failed.set(false);
    let driver = st.db.driver();
    if driver
        .as_ref()
        .is_some_and(|d| d.placeholder_mode() == placeholder::NONE)
    {
        // `PDO_PLACEHOLDER_NONE`: expand and quote the bound values here.
        // `active_query_string` is left set for debugDumpParams().
        let query = st.query_string.borrow().clone();
        st.active_query.borrow_mut().take();
        match parse_params(vm, &st, driver.as_ref().unwrap(), &query) {
            Ok(Some(q)) => *st.active_query.borrow_mut() = Some(q),
            Ok(None) => *st.active_query.borrow_mut() = Some(query),
            Err(()) => {
                handle_stmt_err(vm, &st);
                return Zval::Bool(false);
            }
        }
    }
    struct ExecGuard<'a>(&'a Cell<bool>);
    impl Drop for ExecGuard<'_> {
        fn drop(&mut self) {
            self.0.set(false);
        }
    }
    st.in_execute.set(true);
    let _exec_guard = ExecGuard(&st.in_execute);
    let ok = if d.exec_pre(vm, &st) {
        d.execute(vm, &st)
    } else {
        false
    };
    drop(_exec_guard);
    if st.parse_failed.get() {
        return Zval::Bool(false);
    }
    if ok {
        let mut ret = true;
        if !st.executed.get() {
            if st.columns.borrow().is_empty() {
                ret = describe_columns(vm, &st);
            }
            st.executed.set(true);
        }
        return Zval::Bool(ret);
    }
    handle_stmt_err(vm, &st);
    Zval::Bool(false)
}

// ---- iteration ---------------------------------------------------------------

/// `zend_create_internal_iterator_zval` for a PDOStatement.
fn get_iterator(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some((o, _st)) = this_stmt(vm) else {
        return Zval::Null;
    };
    let Some(ce) = vm.find_class_noload(b"internaliterator") else {
        return Zval::Null;
    };
    let wrapper = crate::object::IterHandle::take();
    let ahead = iter_fetch(vm, &o);
    let state = PdoIterData {
        stmt: Some(o),
        key: if ahead.is_some() { 0 } else { -1 },
        ahead,
        rewound: false,
    };
    if !ce.defaults_ready.get() {
        vm.init_class_defaults(&ce);
    }
    let props = ce.defaults.borrow().clone();
    Zval::Obj(ZObj::new(
        ce,
        props,
        Extra::Native(Box::new((state, wrapper))),
    ))
}

pub fn uses_native_iterator(ce: &ClassEntry) -> bool {
    (ce.lcname.as_bytes() == b"pdostatement" || ce.is_subclass_of_name(b"pdostatement"))
        && !ce
            .methods
            .get(b"getiterator".as_slice())
            .is_some_and(|f| f.is_user())
}

/// PDO's native iterator fetches without a PHP method call frame.
pub fn iter_fetch(vm: &mut Vm, obj: &ZObj) -> Option<Zval> {
    let Some(st) = stmt_of(obj) else {
        vm.plain_error(format!(
            "{} object is uninitialized",
            obj.class_name().c_str()
        ));
        return None;
    };
    let row = do_fetch(vm, &st, fetch::USE_DEFAULT, None);
    if row.is_none() {
        handle_stmt_err(vm, &st);
    }
    row
}

/// Is this the `InternalIterator` handed out by `PDOStatement::getIterator()`?
pub fn is_pdo_iter(o: &ZObj) -> bool {
    match &*o.extra.borrow() {
        Extra::Native(b) => b.is::<(PdoIterData, crate::object::IterHandle)>(),
        _ => false,
    }
}

/// Frame-free iterator methods, like `date_period_it_*`.
pub fn iter_call(vm: &mut Vm, o: &ZObj, name: &[u8]) -> Option<Zval> {
    let state = |f: &mut dyn FnMut(&mut PdoIterData)| {
        o.native::<(PdoIterData, crate::object::IterHandle), _>(|(d, _)| f(d))
            .is_some()
    };
    match name {
        b"rewind" => {
            // pdo_stmt_iter has no rewind handler: the pre-fetched row stays
            state(&mut |d| d.rewound = true);
            Some(Zval::Null)
        }
        b"valid" => {
            let valid = o
                .native::<(PdoIterData, crate::object::IterHandle), _>(|(d, _)| d.ahead.is_some())
                .unwrap_or(false);
            Some(Zval::Bool(valid))
        }
        b"current" => {
            let v = o
                .native::<(PdoIterData, crate::object::IterHandle), _>(|(d, _)| d.ahead.clone())
                .flatten();
            Some(v.unwrap_or(Zval::Bool(false)))
        }
        b"key" => {
            let key = o
                .native::<(PdoIterData, crate::object::IterHandle), _>(|(d, _)| d.key)
                .unwrap_or(-1);
            Some(if key < 0 { Zval::Null } else { Zval::Long(key) })
        }
        b"next" => {
            let old = o
                .native::<(PdoIterData, crate::object::IterHandle), _>(|(d, _)| d.ahead.take())
                .flatten();
            drop(old);
            let Some(stmt_obj) = o
                .native::<(PdoIterData, crate::object::IterHandle), _>(|(d, _)| d.stmt.clone())
                .flatten()
            else {
                return Some(Zval::Null);
            };
            let Some(st) = stmt_of(&stmt_obj) else {
                return Some(Zval::Null);
            };
            match do_fetch(vm, &st, fetch::USE_DEFAULT, None) {
                Some(v) => {
                    o.native::<(PdoIterData, crate::object::IterHandle), _>(|(d, _)| {
                        d.ahead = Some(v);
                        d.key += 1;
                    });
                }
                None => {
                    handle_stmt_err(vm, &st);
                    o.native::<(PdoIterData, crate::object::IterHandle), _>(|(d, _)| {
                        d.ahead = None;
                        d.key = -1;
                    });
                }
            }
            Some(Zval::Null)
        }
        _ => None,
    }
}

// ---- PDORow handlers ----------------------------------------------------------

fn row_of(o: &ZObj) -> Option<ZObj> {
    o.native::<RowObj, _>(|r| r.stmt.clone()).flatten()
}

fn row_read(vm: &mut Vm, o: &ZObj, name: &ZStr, is: bool) -> Option<Zval> {
    let stmt_obj = row_of(o)?;
    let st = stmt_of(&stmt_obj)?;
    if name.as_bytes() == b"queryString" {
        return Some(
            stmt_obj
                .props
                .borrow()
                .first()
                .cloned()
                .unwrap_or(Zval::Null),
        );
    }
    if let Some(i) = crate::array::numeric_key(name.as_bytes()) {
        if i >= 0 && i < st.column_count.get() {
            return Some(fetch_value(vm, &st, i, None));
        }
        return Some(Zval::Null);
    }
    let cols = st.columns.borrow();
    if let Some(i) = cols
        .iter()
        .position(|c| c.name.as_bytes() == name.as_bytes())
    {
        drop(cols);
        return Some(fetch_value(vm, &st, i as i64, None));
    }
    let _ = is;
    Some(Zval::Null)
}

pub fn read_property(vm: &mut Vm, o: &ZObj, name: &ZStr, is: bool) -> Option<Zval> {
    if o.ce().lcname.as_bytes() != b"pdorow" {
        return None;
    }
    Some(row_read(vm, o, name, is).unwrap_or(Zval::Null))
}

pub fn write_property(vm: &mut Vm, o: &ZObj, name: &ZStr, _v: &Zval) -> Option<Option<Zval>> {
    let lc = o.ce().lcname.as_bytes();
    if lc == b"pdorow" {
        vm.plain_error("Cannot write to PDORow property");
        return Some(None);
    }
    if (lc == b"pdostatement" || o.ce().is_subclass_of_name(b"pdostatement"))
        && name.as_bytes() == b"queryString"
        && !o.props.borrow()[0].is_undef()
    {
        vm.plain_error("Property queryString is read only");
        return Some(None);
    }
    None
}

pub fn unset_property(vm: &mut Vm, o: &ZObj, name: &ZStr) -> bool {
    let lc = o.ce().lcname.as_bytes();
    if lc == b"pdorow" {
        vm.plain_error("Cannot unset PDORow property");
        return true;
    }
    if (lc == b"pdostatement" || o.ce().is_subclass_of_name(b"pdostatement"))
        && name.as_bytes() == b"queryString"
    {
        vm.plain_error("Property queryString is read only");
        return true;
    }
    false
}

pub fn property_exists(vm: &mut Vm, o: &ZObj, name: &ZStr) -> Option<bool> {
    let _ = vm;
    if o.ce().lcname.as_bytes() != b"pdorow" {
        return None;
    }
    let stmt_obj = row_of(o)?;
    let st = stmt_of(&stmt_obj)?;
    if name.as_bytes() == b"queryString" {
        return Some(true);
    }
    if let Some(i) = crate::array::numeric_key(name.as_bytes()) {
        return Some(i >= 0 && i < st.column_count.get());
    }
    Some(
        st.columns
            .borrow()
            .iter()
            .any(|c| c.name.as_bytes() == name.as_bytes()),
    )
}

pub fn isset_property(vm: &mut Vm, o: &ZObj, name: &ZStr, empty: bool) -> Option<bool> {
    if o.ce().lcname.as_bytes() != b"pdorow" {
        return None;
    }
    let stmt_obj = row_of(o)?;
    let st = stmt_of(&stmt_obj)?;
    let val = if name.as_bytes() == b"queryString" {
        stmt_obj
            .props
            .borrow()
            .first()
            .cloned()
            .unwrap_or(Zval::Null)
    } else {
        let slot = match crate::array::numeric_key(name.as_bytes()) {
            Some(i) if i >= 0 && i < st.column_count.get() => Some(i as usize),
            Some(_) => None,
            None => st
                .columns
                .borrow()
                .iter()
                .position(|c| c.name.as_bytes() == name.as_bytes()),
        };
        match slot {
            Some(i) => fetch_value(vm, &st, i as i64, None),
            // a missing column is "not set" and therefore "empty"
            None => return Some(empty),
        }
    };
    let _ = vm;
    Some(if empty {
        !crate::vm::ops::truthy(&val)
    } else {
        !val.is_null()
    })
}

pub fn object_properties(vm: &mut Vm, o: &ZObj, for_debug: bool) -> Option<ZArray> {
    if o.ce().lcname.as_bytes() != b"pdorow" || !for_debug {
        return None;
    }
    let stmt_obj = row_of(o)?;
    let st = stmt_of(&stmt_obj)?;
    let mut out =
        stmt_obj
            .props
            .borrow()
            .iter()
            .enumerate()
            .fold(ZArray::new(), |mut acc, (i, v)| {
                if let Some(info) = stmt_obj.ce().slots.get(i) {
                    acc.set(Key::Str(info.name.clone()), v.clone());
                }
                acc
            });
    let n = st.column_count.get().max(0) as usize;
    for i in 0..n {
        let name = column_name(&st, i);
        if name.as_bytes() == b"queryString" {
            continue;
        }
        out.set(Key::from_zstr(&name), fetch_value(vm, &st, i as i64, None));
    }
    let _ = vm;
    Some(out)
}

pub fn dim_read(vm: &mut Vm, o: &ZObj, d: &Zval, is: bool) -> Option<Zval> {
    if o.ce().lcname.as_bytes() != b"pdorow" {
        return None;
    }
    let stmt_obj = row_of(o)?;
    let st = stmt_of(&stmt_obj)?;
    match d.deref() {
        Zval::Long(l) => {
            if l >= 0 && l < st.column_count.get() {
                Some(fetch_value(vm, &st, l, None))
            } else {
                Some(Zval::Null)
            }
        }
        other => match vm.to_zstr(&other) {
            Some(s) => row_read(vm, o, &s, is),
            None => Some(Zval::Null),
        },
    }
}

pub fn dim_write(vm: &mut Vm, o: &ZObj, d: Option<&Zval>) -> bool {
    if o.ce().lcname.as_bytes() != b"pdorow" {
        return false;
    }
    if d.is_none() {
        vm.plain_error("Cannot append to PDORow offset");
    } else {
        vm.plain_error("Cannot write to PDORow offset");
    }
    true
}

pub fn dim_isset(vm: &mut Vm, o: &ZObj, d: &Zval, empty: bool) -> Option<bool> {
    if o.ce().lcname.as_bytes() != b"pdorow" {
        return None;
    }
    let value = dim_read(vm, o, d, true)?;
    Some(if empty {
        !crate::vm::ops::truthy(&value)
    } else {
        !value.is_null()
    })
}

pub fn dim_unset(vm: &mut Vm, o: &ZObj) -> bool {
    if o.ce().lcname.as_bytes() != b"pdorow" {
        return false;
    }
    vm.plain_error("Cannot unset PDORow offset");
    true
}

/// `new PDORow` throws PDOException, but the class has no constructor.
pub fn ctor_refusal(vm: &mut Vm, ce: &Rc<ClassEntry>) -> bool {
    if ce.lcname.as_bytes() != b"pdorow" {
        return false;
    }
    let ex = vm.new_exception(b"PDOException", b"You may not create a PDORow manually", 0);
    vm.throw(ex);
    true
}

/// `zend_objects_not_comparable`: PDO, PDOStatement and PDORow all install it.
pub fn not_comparable(o: &ZObj) -> bool {
    let lc = o.ce().lcname.as_bytes();
    [b"pdo".as_slice(), b"pdostatement", b"pdorow"]
        .iter()
        .any(|n| lc == *n || o.ce().is_subclass_of_name(n))
}

// ---- GC ----------------------------------------------------------------------

impl Db {
    pub fn for_each_zval(&self, f: &mut dyn FnMut(&Zval)) {
        if let Some(driver) = self.driver.borrow().as_ref() {
            driver.trace(f);
        }
        if let Some(v) = self.def_stmt_ctor_args.borrow().as_ref() {
            f(v);
        }
        if let Some(v) = self.query_stmt.borrow().as_ref() {
            f(&Zval::Obj(v.clone()));
        }
    }
}

impl Stmt {
    pub fn for_each_zval(&self, f: &mut dyn FnMut(&Zval)) {
        if let Some(driver) = self.driver.borrow().as_ref() {
            driver.trace(f);
        }
        if let Some(v) = self.db_obj.borrow().as_ref() {
            f(&Zval::Obj(v.clone()));
        }
        for p in self.params.borrow().iter() {
            f(&p.value);
            f(&p.driver_params);
        }
        for p in self.bound_columns.borrow().iter() {
            f(&p.value);
            f(&p.driver_params);
        }
        let cfg = self.fetch.borrow();
        if let Some(v) = &cfg.ctor_args {
            f(v);
        }
        if let Some(o) = &cfg.into {
            f(&Zval::Obj(o.clone()));
        }
        if let Some(v) = &cfg.func {
            f(v);
        }
        if let Some(call) = &cfg.func_call {
            if let Some(o) = &call.this {
                f(&Zval::Obj(o.clone()));
            }
            if let Some(o) = &call.closure {
                f(&Zval::Obj(o.clone()));
            }
        }
        if let Some(row) = self.current.borrow().as_ref() {
            for v in row {
                f(v);
            }
        }
    }
}

impl RowObj {
    pub fn for_each_zval(&self, f: &mut dyn FnMut(&Zval)) {
        if let Some(o) = &self.stmt {
            f(&Zval::Obj(o.clone()));
        }
    }
}

impl PdoIterData {
    pub fn for_each_zval(&self, f: &mut dyn FnMut(&Zval)) {
        if let Some(s) = &self.stmt {
            f(&Zval::Obj(s.clone()));
        }
        if let Some(v) = &self.ahead {
            f(v);
        }
    }
}

pub fn iter_for_each(o: &ZObj, f: &mut dyn FnMut(&Zval)) {
    let _ = o.native::<(PdoIterData, crate::object::IterHandle), _>(|(d, _)| d.for_each_zval(f));
}

// ---- deprecated PDO::sqlite* aliases -----------------------------------------
//
// The PDO declarations carry `#[\Deprecated]` on the methods that reuse
// the `Pdo\Sqlite` handlers.

#[cfg(feature = "ext-pdo-sqlite")]
fn sqlite_create_function(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    super::pdo_sqlite::create_function(vm, args)
}

#[cfg(feature = "ext-pdo-sqlite")]
fn sqlite_create_aggregate(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    super::pdo_sqlite::create_aggregate(vm, args)
}

#[cfg(feature = "ext-pdo-sqlite")]
fn sqlite_create_collation(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    super::pdo_sqlite::create_collation(vm, args)
}

// ---- deprecated PDO::pgsql* aliases -----------------------------------------
//
// Same shape as the sqlite ones: `pdo_hash_methods` injects the pgsql
// driver's `PDO_PGSql_Ext` methods on a pgsql connection only; here they are
// declared on PDO and use the `Pdo\Pgsql` handlers.

#[cfg(feature = "ext-pdo-pgsql")]
fn pgsql_copy_from_array(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    super::pdo_pgsql::copy_from_array(vm, args)
}

#[cfg(feature = "ext-pdo-pgsql")]
fn pgsql_copy_from_file(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    super::pdo_pgsql::copy_from_file(vm, args)
}

#[cfg(feature = "ext-pdo-pgsql")]
fn pgsql_copy_to_array(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    super::pdo_pgsql::copy_to_array(vm, args)
}

#[cfg(feature = "ext-pdo-pgsql")]
fn pgsql_copy_to_file(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    super::pdo_pgsql::copy_to_file(vm, args)
}

#[cfg(feature = "ext-pdo-pgsql")]
fn pgsql_lob_create(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    super::pdo_pgsql::lob_create(vm, args)
}

#[cfg(feature = "ext-pdo-pgsql")]
fn pgsql_lob_open(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    super::pdo_pgsql::lob_open(vm, args)
}

#[cfg(feature = "ext-pdo-pgsql")]
fn pgsql_lob_unlink(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    super::pdo_pgsql::lob_unlink(vm, args)
}

#[cfg(feature = "ext-pdo-pgsql")]
fn pgsql_get_notify(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    super::pdo_pgsql::get_notify(vm, args)
}

#[cfg(feature = "ext-pdo-pgsql")]
fn pgsql_get_pid(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    super::pdo_pgsql::get_pid(vm, args)
}

/// Legacy PDO constants are installed by each driver, not PDO itself.
pub fn constant_module(name: &[u8]) -> Option<&'static str> {
    [
        (b"DBLIB_".as_slice(), "pdo_dblib"),
        (b"PGSQL_".as_slice(), "pdo_pgsql"),
        (b"MYSQL_".as_slice(), "pdo_mysql"),
        (b"ODBC_".as_slice(), "PDO_ODBC"),
        (b"SQLITE_".as_slice(), "pdo_sqlite"),
        (b"SQLSRV_".as_slice(), "pdo_sqlsrv"),
    ]
    .into_iter()
    .find_map(|(prefix, module)| name.starts_with(prefix).then_some(module))
}

// ---- driver-specific methods (`pdo_hash_methods`) -----------------------------

/// The legacy methods a driver adds to each *connection object* rather than to
/// the `PDO` class, so `get_class_methods()` never lists them.
fn driver_method_names(driver: &str) -> &'static [&'static [u8]] {
    match driver {
        "sqlite" => &[
            b"sqlitecreatefunction",
            b"sqlitecreateaggregate",
            b"sqlitecreatecollation",
        ],
        "pgsql" => &[
            b"pgsqlcopyfromarray",
            b"pgsqlcopyfromfile",
            b"pgsqlcopytoarray",
            b"pgsqlcopytofile",
            b"pgsqllobcreate",
            b"pgsqllobopen",
            b"pgsqllobunlink",
            b"pgsqlgetnotify",
            b"pgsqlgetpid",
        ],
        _ => &[],
    }
}

thread_local! {
    /// PDO driver method declarations saved at class load. Each PDO handle
    /// receives its own copy.
    static DRIVER_METHODS: RefCell<Vec<FuncRef>> = const { RefCell::new(Vec::new()) };
}

/// Split the driver-specific methods out of the `PDO` class table (they are
/// only reachable through `get_method` on a connected object).
pub fn split_instance_methods(lc: &[u8], methods: &mut Vec<FuncRef>) {
    if lc != b"pdo" {
        return;
    }
    let mut kept = Vec::with_capacity(methods.len());
    let mut taken = Vec::new();
    for m in methods.drain(..) {
        let known = ["sqlite", "pgsql"].iter().any(|d| {
            driver_method_names(d)
                .iter()
                .any(|n| n.eq_ignore_ascii_case(m.name.as_bytes()))
        });
        if known { taken.push(m) } else { kept.push(m) }
    }
    *methods = kept;
    DRIVER_METHODS.with(|d| *d.borrow_mut() = taken);
}

/// `dbh_method_get`: the driver methods of this connection, if the object has
/// one and the driver owns `name`.
pub fn driver_method(vm: &mut Vm, o: &ZObj, name: &[u8]) -> Option<FuncRef> {
    let db = o.native::<DbObj, _>(|d| d.d.clone())?;
    let driver = db.driver()?;
    let lc = name.to_ascii_lowercase();
    if !driver_method_names(driver.driver_name()).contains(&lc.as_slice()) {
        return None;
    }
    // php builds these functions with `scope = pdo_dbh_ce`, which is what the
    // deprecation message reads ("Method PDO::sqliteCreateFunction()"); the
    // declarations existed before the class was linked, so bind the copy here
    let pdo = vm.find_class_noload(b"pdo");
    DRIVER_METHODS.with(|m| {
        let mut m = m.borrow_mut();
        let f = m
            .iter_mut()
            .find(|f| f.name.as_bytes().eq_ignore_ascii_case(name))?;
        if let Some(pdo) = pdo {
            FuncRef::make_mut(f).scope = Some(pdo.id);
        }
        Some(f.clone())
    })
}

// ---- class registration -------------------------------------------------------

pub static PDO: BuiltinClass = BuiltinClass {
    name: "pdo",
    methods: &[
        ("__construct", pdo_construct),
        ("connect", pdo_connect),
        ("begintransaction", begin_transaction),
        ("commit", commit),
        ("errorcode", error_code),
        ("errorinfo", error_info),
        ("exec", exec),
        ("getattribute", get_attribute),
        ("getavailabledrivers", get_available_drivers),
        ("intransaction", in_transaction),
        ("lastinsertid", last_insert_id),
        ("prepare", prepare),
        ("query", query),
        ("quote", quote),
        ("rollback", roll_back),
        ("setattribute", set_attribute),
        #[cfg(feature = "ext-pdo-sqlite")]
        ("sqlitecreatefunction", sqlite_create_function),
        #[cfg(feature = "ext-pdo-sqlite")]
        ("sqlitecreateaggregate", sqlite_create_aggregate),
        #[cfg(feature = "ext-pdo-sqlite")]
        ("sqlitecreatecollation", sqlite_create_collation),
        #[cfg(feature = "ext-pdo-pgsql")]
        ("pgsqlcopyfromarray", pgsql_copy_from_array),
        #[cfg(feature = "ext-pdo-pgsql")]
        ("pgsqlcopyfromfile", pgsql_copy_from_file),
        #[cfg(feature = "ext-pdo-pgsql")]
        ("pgsqlcopytoarray", pgsql_copy_to_array),
        #[cfg(feature = "ext-pdo-pgsql")]
        ("pgsqlcopytofile", pgsql_copy_to_file),
        #[cfg(feature = "ext-pdo-pgsql")]
        ("pgsqllobcreate", pgsql_lob_create),
        #[cfg(feature = "ext-pdo-pgsql")]
        ("pgsqllobopen", pgsql_lob_open),
        #[cfg(feature = "ext-pdo-pgsql")]
        ("pgsqllobunlink", pgsql_lob_unlink),
        #[cfg(feature = "ext-pdo-pgsql")]
        ("pgsqlgetnotify", pgsql_get_notify),
        #[cfg(feature = "ext-pdo-pgsql")]
        ("pgsqlgetpid", pgsql_get_pid),
    ],
    create: Some(create_db),
    no_new: false,
    no_clone: true,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

pub static PDO_STATEMENT: BuiltinClass = BuiltinClass {
    name: "pdostatement",
    methods: &[
        ("bindcolumn", bind_column),
        ("bindparam", bind_param),
        ("bindvalue", bind_value),
        ("closecursor", close_cursor),
        ("columncount", column_count),
        ("debugdumpparams", debug_dump_params),
        ("errorcode", stmt_error_code),
        ("errorinfo", stmt_error_info),
        ("execute", execute),
        ("fetch", stmt_fetch),
        ("fetchall", fetch_all),
        ("fetchcolumn", fetch_column),
        ("fetchobject", fetch_object),
        ("getattribute", stmt_get_attribute),
        ("getcolumnmeta", get_column_meta),
        ("getiterator", get_iterator),
        ("nextrowset", next_rowset),
        ("rowcount", row_count),
        ("setattribute", stmt_set_attribute),
        ("setfetchmode", set_fetch_mode),
    ],
    create: Some(create_stmt),
    no_new: false,
    no_clone: true,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

pub static PDO_ROW: BuiltinClass = BuiltinClass {
    name: "pdorow",
    methods: &[],
    create: Some(create_row),
    no_new: false,
    no_clone: true,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

impl crate::object::NativeData for RowObj {
    fn trace(&self, visit: &mut dyn FnMut(&crate::zval::Zval)) {
        self.for_each_zval(visit);
    }
}

impl crate::object::NativeData for PdoIterData {
    fn trace(&self, visit: &mut dyn FnMut(&crate::zval::Zval)) {
        self.for_each_zval(visit);
    }
}

impl crate::object::NativeData for DbObj {
    fn trace(&self, visit: &mut dyn FnMut(&crate::zval::Zval)) {
        self.d.for_each_zval(visit);
    }
}

impl crate::object::NativeData for StmtObj {
    fn trace(&self, visit: &mut dyn FnMut(&crate::zval::Zval)) {
        self.s.for_each_zval(visit);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The bind tokens `default_scanner` finds, and the kinds they imply.
    fn binds(q: &str) -> (Vec<String>, i64) {
        let bytes = q.as_bytes();
        let (mut out, mut kind) = (Vec::new(), 0i64);
        let mut i = 0;
        while i < bytes.len() {
            let start = i;
            let (len, tok) = next_token(bytes, i);
            i += len;
            match tok {
                ScanTok::Bind if start > 0 && is_alnum_byte(bytes[start - 1]) => {}
                ScanTok::Bind => {
                    kind |= placeholder::NAMED;
                    out.push(q[start..i].to_string());
                }
                ScanTok::BindPos => {
                    kind |= placeholder::POSITIONAL;
                    out.push(q[start..i].to_string());
                }
                ScanTok::Text => {}
            }
        }
        (out, kind)
    }

    fn names(q: &str) -> Vec<String> {
        binds(q).0
    }

    #[test]
    fn scanner_finds_binds() {
        assert_eq!(names("SELECT :value"), [":value"]);
        assert_eq!(binds("SELECT :a, :b").1, placeholder::NAMED);
        assert_eq!(binds("SELECT ?, ?").1, placeholder::POSITIONAL);
        // quoted text, comments and doubled quotes hide a placeholder
        assert!(names("SELECT ':no'").is_empty());
        assert!(names("SELECT 'it''s :no'").is_empty());
        assert!(names("SELECT /* :no */ 1").is_empty());
        assert!(names("SELECT 1 -- ? trailing").is_empty());
        // `::` and `??` are multichar text, not placeholders
        assert!(names("a::b").is_empty());
        assert!(names("a??b").is_empty());
        // a colon inside a word keeps it text, as the `isalnum` lookback does
        assert!(names("x1:a ").is_empty());
        // a `/` starting no comment is one skipped special
        assert_eq!(names("a / :b"), [":b"]);
        // an unterminated block comment is two specials, so the bind survives
        assert_eq!(names("/* :x"), [":x"]);
    }

    struct CountingDriver(Rc<std::cell::Cell<usize>>);

    impl crate::object::NativeData for CountingDriver {
        fn trace(&self, _: &mut dyn FnMut(&Zval)) {}
    }

    impl PdoDriver for CountingDriver {
        fn request_shutdown(&self) {}
        fn driver_name(&self) -> &'static str {
            "test"
        }
        fn prepare(&self, _: &mut Vm, _: &[u8], _: &Stmt) -> bool {
            unimplemented!()
        }
        fn do_query(&self, _: &mut Vm, _: &[u8]) -> Option<i64> {
            unimplemented!()
        }
        fn last_insert_id(&self, _: Option<&[u8]>) -> Option<Vec<u8>> {
            unimplemented!()
        }
        fn quote(&self, _: &mut Vm, _: &[u8], _: i64) -> Option<Vec<u8>> {
            unimplemented!()
        }
        fn begin(&self, _: &mut Vm) -> bool {
            unimplemented!()
        }
        fn commit(&self, _: &mut Vm) -> bool {
            unimplemented!()
        }
        fn rollback(&self, _: &mut Vm) -> bool {
            unimplemented!()
        }
        fn in_transaction(&self) -> bool {
            false
        }
        fn get_attribute(&self, _: &mut Vm, _: i64) -> Option<Zval> {
            unimplemented!()
        }
        fn set_attribute(&self, _: &mut Vm, _: i64, _: &Zval) -> bool {
            unimplemented!()
        }
        fn fetch_err(&self) -> Option<(i64, Vec<u8>)> {
            None
        }
        fn as_any(&self) -> &dyn Any {
            self
        }
        fn close_connection(&self) {
            self.0.set(self.0.get() + 1);
        }
    }

    /// Request teardown closes a non-persistent dbh even when a PDOStatement
    /// cycle still holds `Rc<Db>`; persistent handles stay open.
    #[test]
    fn request_teardown_closes_non_persistent_connections() {
        let closes = Rc::new(std::cell::Cell::new(0));
        let plain = Db::new();
        plain
            .driver
            .replace(Some(Rc::new(CountingDriver(closes.clone()))));
        let persistent = Db::new();
        persistent.is_persistent.set(true);
        persistent
            .driver
            .replace(Some(Rc::new(CountingDriver(closes.clone()))));
        REQUEST_DBS
            .with(|d| *d.borrow_mut() = vec![Rc::downgrade(&plain), Rc::downgrade(&persistent)]);
        close_request_connections();
        assert_eq!(closes.get(), 1);
        assert!(REQUEST_DBS.with(|d| d.borrow().is_empty()));
    }
}
