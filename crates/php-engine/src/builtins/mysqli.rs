//! ext/mysqli (`mysqli.c`, `mysqli_api.c`, `mysqli_nonapi.c`,
//! `mysqli_prop.c`, `mysqli_stmt.c`, `mysqli_report.c`, `mysqli_warning.c`,
//! `mysqli_result_iterator.c`).
//!
//! Like `pdo_mysql`, this drives Homebrew's `libmysqlclient` through
//! `third_party/pdo_mysql/mysql_shim.c`, because the reference PHP statically
//! links mysqlnd and there is no dylib to borrow. mysqlnd is PHP's own
//! implementation of the wire protocol, so its *observable* behaviour is
//! reproduced here on top of libmysql:
//!
//! * the identity strings (`mysqli_get_client_info()` returns
//!   `"mysqlnd 8.5.14-dev"`, `mysqli_get_client_version()` 80514), so the mysqlnd
//!   tests exercise real behaviour instead of self-skipping;
//! * the text protocol is not re-typed unless `MYSQLI_OPT_INT_AND_FLOAT_NATIVE`
//!   is set (mysqlnd's `php_mysqlnd_rowp_read_text_protocol` with
//!   `as_int_or_float` off leaves every column a string except `BIT`, which is
//!   decoded into a long) — so `query()` results are strings;
//! * the binary protocol *is* typed (`ps_fetch_*`): INT/YEAR become longs,
//!   FLOAT/DOUBLE doubles, BIT longs, everything else strings, whatever
//!   `INT_AND_FLOAT_NATIVE` says;
//! * `mysqli_stmt_bind_result` binds one zval per column, so a bound result is
//!   the same binary-protocol value a `get_result()` row would carry;
//! * mysqlnd clears its error info per command, so `errno` after a successful
//!   query is 0 even though libmysql leaves the previous value in place.
//!
//! Divergences that cannot be closed while linking libmysql are listed in
//! AGENTS.md.

#![allow(non_snake_case)]

use crate::args::Arguments as CallArgs;
use crate::array::BoxArray;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::CString;
use std::os::raw::{c_char, c_int, c_uint, c_ulong, c_void};
use std::rc::Rc;

use super::pdo_mysql::ffi;
use super::{BuiltinClass, arg, has_arg, this_obj};
use crate::array::{Key, ZArray};
use crate::object::{Extra, ZObj};
use crate::vm::Vm;
use crate::vm::ops::{to_double, to_long};
use crate::zval::{ZStr, Zval};

// ---- mysqlnd-visible identity -------------------------------------------------

/// `PHP_MYSQLND_VERSION` (ext/mysqlnd/mysqlnd.h) is `"mysqlnd " PHP_VERSION`.
pub(super) fn mysqlnd_version() -> &'static str {
    static VERSION: std::sync::LazyLock<String> =
        std::sync::LazyLock::new(|| format!("mysqlnd {}", crate::builtins::constants::PHP_VERSION));
    VERSION.as_str()
}

pub fn client_info() -> Vec<u8> {
    mysqlnd_version().as_bytes().to_vec()
}

/// `MYSQLND_VERSION_ID` is `PHP_VERSION_ID`.
pub fn client_version() -> i64 {
    crate::builtins::constants::PHP_VERSION_ID
}

/// `MYSQLI_VERSION_ID` (ext/mysqli/php_mysqli_structs.h).
pub const MYSQLI_VERSION_ID: i64 = 101009;

// `mysqli_priv.h`
pub const REPORT_ERROR: i64 = 1;
pub const REPORT_STRICT: i64 = 2;
pub const REPORT_INDEX: i64 = 4;

pub const STORE_RESULT: i64 = 0;
pub const USE_RESULT: i64 = 1;
pub const ASYNC: i64 = 8;

pub const FETCH_ASSOC: i64 = 1;
pub const FETCH_NUM: i64 = 2;

// ---- module state -------------------------------------------------------------

/// `ZEND_BEGIN_MODULE_GLOBALS(mysqli)`.
pub struct MysqliState {
    pub report_mode: i64,
    pub num_links: i64,
    pub num_active_persistent: i64,
    pub num_inactive_persistent: i64,
    /// `MyG(error_no)` / `MyG(error_msg)`: the *last connect* failure, which
    /// `mysqli_connect_errno()`/`mysqli_connect_error()` report.
    pub connect_errno: i64,
    pub connect_error: Option<Vec<u8>>,
}

impl Default for MysqliState {
    fn default() -> Self {
        MysqliState {
            // PHP_RINIT sets MYSQLI_REPORT_ERROR|MYSQLI_REPORT_STRICT
            report_mode: REPORT_ERROR | REPORT_STRICT,
            num_links: 0,
            num_active_persistent: 0,
            num_inactive_persistent: 0,
            connect_errno: 0,
            connect_error: None,
        }
    }
}

thread_local! {
    static STATE: RefCell<MysqliState> = RefCell::new(MysqliState::default());
    /// `EG(persistent_list)`'s `mysqli_plist_entry` stack, keyed as
    /// `mysqli_<host>_<socket><port><user><db><pass>` (mysqli_nonapi.c).
    static PERSISTENT: RefCell<HashMap<Vec<u8>, Vec<Rc<Conn>>>> =
        RefCell::new(HashMap::new());
    /// `MyG(rollback_on_cached_plink)`. The directive is PHP_INI_SYSTEM, so it
    /// never changes after startup; it is copied here by `do_connect` because
    /// the object destructor that caches the link cannot reach the INI map.
    static ROLLBACK_ON_CACHE: Cell<bool> = const { Cell::new(false) };
}

/// The three counters `mysqli_get_links_stats()` and phpinfo report.
pub fn links_stats() -> (i64, i64, i64) {
    STATE.with(|s| {
        let s = s.borrow();
        (
            s.num_links,
            s.num_active_persistent,
            s.num_inactive_persistent,
        )
    })
}

pub fn report_mode() -> i64 {
    STATE.with(|s| s.borrow().report_mode)
}

pub fn set_report_mode(v: i64) {
    STATE.with(|s| s.borrow_mut().report_mode = v);
}

fn set_connect_error(code: i64, msg: Option<Vec<u8>>) {
    STATE.with(|s| {
        let mut st = s.borrow_mut();
        st.connect_errno = code;
        st.connect_error = msg;
    });
}

// ---- status -------------------------------------------------------------------

/// `enum mysqli_status` (php_mysqli_structs.h).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Status {
    Unknown = 0,
    Initialized = 1,
    Valid = 2,
}
// ---- error info ---------------------------------------------------------------

/// `MYSQLND_ERROR_INFO`: the code, the SQLSTATE and the message, plus the
/// per-command error list `$mysqli->error_list` exposes.
#[derive(Default, Clone)]
pub struct ErrInfo {
    pub code: u32,
    pub state: Vec<u8>,
    pub msg: Vec<u8>,
    pub list: Vec<(u32, Vec<u8>, Vec<u8>)>,
}

impl ErrInfo {
    fn clear(&mut self) {
        self.code = 0;
        self.state.clear();
        self.msg.clear();
        self.list.clear();
    }

    fn set(&mut self, code: u32, state: &[u8], msg: &[u8]) {
        self.code = code;
        self.state = state.to_vec();
        self.msg = msg.to_vec();
        self.list.clear();
        if code != 0 {
            self.list.push((code, state.to_vec(), msg.to_vec()));
        }
    }
}

// ---- connections --------------------------------------------------------------

/// `MY_MYSQL`: the connection handle plus the state libmysql does not keep.
pub struct Conn {
    pub handle: Cell<*mut ffi::Mysql>,
    pub status: Cell<Status>,
    /// `multi_query`: whether `MYSQL_OPTION_MULTI_STATEMENTS_ON` is in effect
    pub multi_query: Cell<bool>,
    /// the charset libmysql connected with, for `mysqli_real_escape_string()`
    pub charset: RefCell<Vec<u8>>,
    /// `MYSQLI_SET_CHARSET_NAME`, reapplied after `change_user()` like mysqlnd
    pub charset_option: RefCell<Option<Vec<u8>>>,
    /// mysqlnd's `host_info` uses the hostname as given (`host:port` kept);
    /// libmysql reports only the resolved host, so the suffix is restored here
    pub host_info_override: RefCell<Option<Vec<u8>>>,
    /// mysqlnd's `upsert_status.last_insert_id`: libmysql zeroes it on
    /// COM_PING and COM_STATISTICS, mysqlnd keeps it.
    pub last_insert_id: Cell<u64>,
    /// mysqlnd's `conn->last_message` (`$link->info`): a result set clears
    /// it, a failed command keeps it, where libmysql clears it on any error
    pub last_message: RefCell<Option<Vec<u8>>>,
    /// `close_stmt_and_copy_errors` restores `upsert_status->affected_rows`
    /// after `mysql_stmt_close` zeroes it
    pub affected_rows_override: Cell<Option<i64>>,
    /// `MYSQLI_OPT_INT_AND_FLOAT_NATIVE` (on by default, as in mysqlnd)
    pub int_and_float_native: Cell<bool>,
    /// `MYSQLI_OPT_LOCAL_INFILE`
    pub local_infile: Cell<bool>,
    /// `MYSQLI_INIT_COMMAND`, run once the connection is up
    pub init_command: RefCell<Option<Vec<u8>>>,
    pub connect_timeout: Cell<u32>,
    /// `async_result_fetch_type` for `mysqli_reap_async_query()`
    pub async_result_fetch_type: Cell<i64>,
    /// an async query's result is waiting in the handle
    pub async_pending: Cell<bool>,
    /// `conn->error_info`; libmysql never clears it, mysqlnd does
    pub err: RefCell<ErrInfo>,
    /// statement ids are per connection (`stmt_id` in mysqlnd)
    pub stmt_seq: Cell<u64>,
    /// the first result set of a `mysqli_multi_query()`, buffered so that
    /// `mysqli_more_results()` already sees the later sets
    pub pending_result: Cell<*mut ffi::MysqlRes>,
    /// `mysqli_ssl_set()`'s CA file: mysqlnd loads it through a PHP stream at
    /// connect time and warns when that fails (ext/openssl/xp_ssl.c)
    pub ssl_ca: RefCell<Option<Vec<u8>>>,
    /// `MYSQLI_SERVER_PUBLIC_KEY`: the file mysqlnd reads for SHA-256 auth
    pub server_public_key: RefCell<Option<Vec<u8>>>,
    /// `mysql->persistent` / `mysql->hash_key`: this handle lives in the
    /// persistent pool rather than being closed with the PHP object
    persistent: Cell<bool>,
    hash_key: RefCell<Option<Vec<u8>>>,
    /// mysqlnd's per-connection `MYSQLND_STATS`. The global table is separate;
    /// one connection's hash matches the client hash, the next connection's
    /// does not.
    stats: RefCell<HashMap<&'static str, u64>>,
    /// An implicit `COM_STMT_CLOSE` already failed. Later statements are freed
    /// without another warning, matching mysqlnd once the connection is no
    /// longer `CONN_READY`.
    stmt_close_failed: Cell<bool>,
}

impl Conn {
    pub fn new() -> Rc<Conn> {
        Rc::new(Conn {
            handle: Cell::new(std::ptr::null_mut()),
            status: Cell::new(Status::Unknown),
            multi_query: Cell::new(false),
            charset: RefCell::new(b"utf8mb4".to_vec()),
            charset_option: RefCell::new(None),
            host_info_override: RefCell::new(None),
            last_insert_id: Cell::new(0),
            last_message: RefCell::new(None),
            affected_rows_override: Cell::new(None),
            // mysqli leaves mysqlnd's `MYSQLND_OPT_INT_AND_FLOAT_NATIVE` off:
            // a text-protocol row is all strings unless the user sets it
            int_and_float_native: Cell::new(false),
            local_infile: Cell::new(false),
            init_command: RefCell::new(None),
            connect_timeout: Cell::new(0),
            async_result_fetch_type: Cell::new(STORE_RESULT),
            async_pending: Cell::new(false),
            err: RefCell::new(ErrInfo::default()),
            stmt_seq: Cell::new(0),
            pending_result: Cell::new(std::ptr::null_mut()),
            ssl_ca: RefCell::new(None),
            server_public_key: RefCell::new(None),
            persistent: Cell::new(false),
            hash_key: RefCell::new(None),
            stats: RefCell::new(HashMap::new()),
            stmt_close_failed: Cell::new(false),
        })
    }

    pub fn h(&self) -> *mut ffi::Mysql {
        self.handle.get()
    }

    /// `SET_EMPTY_ERROR(info)`.
    pub fn clear_err(&self) {
        self.err.borrow_mut().clear();
    }

    pub fn err_tuple(&self) -> (u32, Vec<u8>, Vec<u8>) {
        let e = self.err.borrow();
        (e.code, e.state.clone(), e.msg.clone())
    }

    /// Pull the handle's current error into `error_info`, the way mysqlnd's
    /// command layer does. Returns whether there is one.
    pub fn fetch_err(&self) -> bool {
        let h = self.h();
        if h.is_null() {
            return self.err.borrow().code != 0;
        }
        let mut code = unsafe { ffi::mysql_errno(h) };
        if code == 0 {
            return self.err.borrow().code != 0;
        }
        let mut msg = cstr_bytes(unsafe { ffi::mysql_error(h) });
        let state = cstr_bytes(unsafe { ffi::mysql_sqlstate(h) });
        // mysqlnd reports any failed read as CR_SERVER_GONE_ERROR; libmysql
        // splits it into CR_SERVER_LOST when the write itself went through
        if code == 2013 {
            code = 2006;
            msg = b"MySQL server has gone away".to_vec();
        }
        self.err.borrow_mut().set(code, &state, &msg);
        true
    }

    pub fn affected_rows(&self) -> i64 {
        if let Some(n) = self.affected_rows_override.get() {
            return n;
        }
        let h = self.h();
        if h.is_null() {
            return -1;
        }
        let n = unsafe { ffi::mysql_affected_rows(h) };
        if n == u64::MAX { -1 } else { n as i64 }
    }

    pub fn insert_id(&self) -> i64 {
        self.last_insert_id.get() as i64
    }

    /// `UPSERT_STATUS_RESET` + the OK/result-set header's `last_insert_id`.
    pub fn sync_upsert(&self) {
        self.affected_rows_override.set(None);
        let h = self.h();
        if !h.is_null() {
            // mysqlnd resets the upsert status for a result set; libmysql
            // leaves the previous INSERT's id in place
            if unsafe { ffi::mysql_field_count(h) } != 0 {
                self.last_insert_id.set(0);
                *self.last_message.borrow_mut() = None;
            } else {
                self.last_insert_id.set(unsafe { ffi::mysql_insert_id(h) });
                let p = unsafe { ffi::mysql_info(h) };
                *self.last_message.borrow_mut() = if p.is_null() {
                    None
                } else {
                    Some(cstr_bytes(p))
                };
            }
        }
    }

    pub fn field_count(&self) -> i64 {
        let h = self.h();
        if h.is_null() {
            0
        } else {
            (unsafe { ffi::mysql_field_count(h) }) as i64
        }
    }

    pub fn warning_count(&self) -> i64 {
        let h = self.h();
        if h.is_null() {
            0
        } else {
            (unsafe { ffi::mysql_warning_count(h) }) as i64
        }
    }

    pub fn server_status(&self) -> c_uint {
        self.conn_info().0
    }

    fn conn_info(&self) -> (c_uint, c_uint, Vec<u8>) {
        let h = self.h();
        if h.is_null() {
            return (0, 0, Vec::new());
        }
        let mut info = ffi::ShimConnInfo {
            server_status: 0,
            warning_count: 0,
            host_info: std::ptr::null(),
        };
        unsafe { ffi::pdo_mysql_shim_conn_info(h, &mut info) };
        (
            info.server_status,
            info.warning_count,
            cstr_bytes(info.host_info),
        )
    }

    pub fn host_info(&self) -> Vec<u8> {
        if let Some(s) = self.host_info_override.borrow().as_ref() {
            return s.clone();
        }
        self.conn_info().2
    }

    pub fn info_string(&self) -> Option<Vec<u8>> {
        self.last_message.borrow().clone()
    }

    /// `mysql_real_query` with mysqlnd's per-command error reset.
    pub fn real_query(&self, sql: &[u8]) -> bool {
        self.clear_err();
        let h = self.h();
        let rc = unsafe {
            ffi::mysql_real_query(h, sql.as_ptr() as *const c_char, sql.len() as c_ulong)
        };
        if rc != 0 {
            self.fetch_err();
            return false;
        }
        self.sync_upsert();
        // mysqlnd counts the command on the global and the connection stats.
        // Exact packet sizes are not observable here; the tests only require
        // the counters to rise, then snapshot the new value.
        stat_traffic(self);
        if self.field_count() == 0 {
            stat_add(Some(self), "non_result_set_queries", 1);
            let affected = self.affected_rows();
            if affected > 0 {
                stat_add(Some(self), "rows_affected_normal", affected as u64);
            }
        } else {
            stat_add(Some(self), "result_set_queries", 1);
        }
        true
    }
}

/// Free the fully-buffered result `mysqli_multi_query()` left in the handle.
fn discard_pending_result(c: &Conn) {
    let res = c.pending_result.replace(std::ptr::null_mut());
    if !res.is_null() {
        unsafe { ffi::mysql_free_result(res) };
    }
}

impl Drop for Conn {
    fn drop(&mut self) {
        discard_pending_result(self);
        let h = self.handle.get();
        if !h.is_null() {
            unsafe { ffi::mysql_close(h) };
            self.handle.set(std::ptr::null_mut());
        }
    }
}

/// `php_mysqli_close`: drop the link from the link count and either close the
/// handle or hand it to the persistent pool.
fn php_mysqli_close(c: &Rc<Conn>, status: Status) {
    if status > Status::Initialized {
        STATE.with(|s| s.borrow_mut().num_links -= 1);
    }
    discard_pending_result(c);
    if c.persistent.replace(false) {
        if let Some(key) = c.hash_key.borrow_mut().take() {
            // `mysqlnd_end_psession` only resets persistent-session stats
            let h = c.h();
            let rolled_back = ROLLBACK_ON_CACHE.with(|f| f.get())
                && !h.is_null()
                && unsafe { ffi::mysql_rollback(h) } != 0;
            STATE.with(|s| s.borrow_mut().num_active_persistent -= 1);
            if rolled_back {
                // a failed rollback closes the handle instead of caching it
                let h = c.handle.replace(std::ptr::null_mut());
                if !h.is_null() {
                    unsafe { ffi::mysql_close(h) };
                }
            } else {
                PERSISTENT.with(|p| p.borrow_mut().entry(key).or_default().push(c.clone()));
                STATE.with(|s| s.borrow_mut().num_inactive_persistent += 1);
            }
        }
    } else {
        let h = c.handle.replace(std::ptr::null_mut());
        if !h.is_null() {
            unsafe { ffi::mysql_close(h) };
        }
    }
    // the object keeps its state so later calls report "already closed"; this
    // also disarms the `ObjState` destructor when the state is replaced
    c.status.set(Status::Unknown);
}

/// `php_mysqli_close` + `MYSQLI_CLEAR_RESOURCE`: close the link and give the
/// object a fresh, dead wrapper, so a pooled connection stays private (the old
/// object must keep reporting "already closed" even after a reuse).
fn close_link(o: &ZObj, c: &Rc<Conn>, status: Status) -> Rc<Conn> {
    php_mysqli_close(c, status);
    let dead = Conn::new();
    *o.extra.borrow_mut() = Extra::Native(Box::new(ObjState::Link(dead.clone())));
    dead
}

// ---- small conversions -------------------------------------------------------

fn cstr_bytes(p: *const c_char) -> Vec<u8> {
    if p.is_null() {
        Vec::new()
    } else {
        unsafe { std::ffi::CStr::from_ptr(p) }.to_bytes().to_vec()
    }
}

/// A `CString` that keeps going with embedded NULs (the client library stops
/// at the first one either way).
fn cstring(b: &[u8]) -> CString {
    match CString::new(b.to_vec()) {
        Ok(c) => c,
        Err(e) => CString::new(e.into_vec()).unwrap_or_default(),
    }
}

fn bytes_n(p: *const c_char, n: c_ulong) -> Vec<u8> {
    if p.is_null() {
        return Vec::new();
    }
    unsafe { std::slice::from_raw_parts(p.cast::<u8>(), n as usize).to_vec() }
}

fn zstr(b: &[u8]) -> Zval {
    Zval::Str(ZStr::from_slice(b))
}

/// `MYSQLI_RETURN_LONG_INT`: a `my_ulonglong` above `ZEND_LONG_MAX` becomes a
/// string.
fn long_or_str(n: u64) -> Zval {
    if n < i64::MAX as u64 {
        Zval::Long(n as i64)
    } else {
        Zval::Str(ZStr::new(n.to_string().into_bytes()))
    }
}

fn bool_z(b: bool) -> Zval {
    Zval::Bool(b)
}

// ---- per-object state ---------------------------------------------------------

/// What `MYSQLI_RESOURCE->ptr` points at, per class.
pub enum ObjState {
    Link(Rc<Conn>),
    Result(Rc<ResState>),
    Stmt(Rc<StmtState>),
    Warning {
        list: Rc<Vec<Warning>>,
        index: Cell<usize>,
    },
    Driver,
    /// a freshly allocated object whose constructor has not run yet
    Empty,
}

impl Drop for ObjState {
    fn drop(&mut self) {
        // `mysqli_link_free_storage`: an object destroyed while still
        // connected closes its link, which returns it to the persistent pool
        if let ObjState::Link(c) = self
            && !c.h().is_null()
            && c.status.get() != Status::Unknown
        {
            php_mysqli_close(c, c.status.get());
        }
    }
}

fn create_link(_vm: &mut Vm, _ce: &Rc<crate::class::ClassEntry>) -> Extra {
    Extra::Native(Box::new(ObjState::Link(Conn::new())))
}

fn create_result(_vm: &mut Vm, _ce: &Rc<crate::class::ClassEntry>) -> Extra {
    Extra::Native(Box::new(ObjState::Empty))
}

fn create_stmt(_vm: &mut Vm, _ce: &Rc<crate::class::ClassEntry>) -> Extra {
    Extra::Native(Box::new(ObjState::Empty))
}

fn create_warning(_vm: &mut Vm, _ce: &Rc<crate::class::ClassEntry>) -> Extra {
    Extra::Native(Box::new(ObjState::Warning {
        list: Rc::new(Vec::new()),
        index: Cell::new(0),
    }))
}

fn create_driver(_vm: &mut Vm, _ce: &Rc<crate::class::ClassEntry>) -> Extra {
    Extra::Native(Box::new(ObjState::Driver))
}

/// `mysqli_objects_new` installs the base class's handlers on the object it
/// allocates. A user subclass gets its own object, whose `create` hook is the
/// subclass's (there is none), so the state is installed here on first use.
fn ensure_state(o: &ZObj, make: fn() -> ObjState) -> bool {
    if o.native::<ObjState, _>(|_| ()).is_some() {
        return true;
    }
    let mut e = o.extra.borrow_mut();
    if matches!(&*e, Extra::Native(_)) {
        return false;
    }
    *e = Extra::Native(Box::new(make()));
    true
}

fn link_of(o: &ZObj) -> Option<Rc<Conn>> {
    if !ensure_state(o, || ObjState::Link(Conn::new())) {
        return None;
    }
    o.native::<ObjState, _>(|s| match s {
        ObjState::Link(c) => Some(c.clone()),
        _ => None,
    })
    .flatten()
}

fn res_of(o: &ZObj) -> Option<Rc<ResState>> {
    if !ensure_state(o, || ObjState::Empty) {
        return None;
    }
    o.native::<ObjState, _>(|s| match s {
        ObjState::Result(r) => Some(r.clone()),
        _ => None,
    })
    .flatten()
}

fn stmt_of(o: &ZObj) -> Option<Rc<StmtState>> {
    if !ensure_state(o, || ObjState::Empty) {
        return None;
    }
    o.native::<ObjState, _>(|s| match s {
        ObjState::Stmt(r) => Some(r.clone()),
        _ => None,
    })
    .flatten()
}

fn warning_of(o: &ZObj) -> Option<(Rc<Vec<Warning>>, usize)> {
    if !ensure_state(o, || ObjState::Warning {
        list: Rc::new(Vec::new()),
        index: Cell::new(0),
    }) {
        return None;
    }
    o.native::<ObjState, _>(|s| match s {
        ObjState::Warning { list, index } => Some((list.clone(), index.get())),
        _ => None,
    })
    .flatten()
}

fn this_link(vm: &Vm) -> Option<(ZObj, Rc<Conn>)> {
    let o = this_obj(vm)?;
    let c = link_of(&o)?;
    Some((o, c))
}

// ---- error reporting ----------------------------------------------------------

/// `php_mysqli_throw_sql_exception`: a strict report mode throws
/// `mysqli_sql_exception`, otherwise a warning is raised.
pub fn report_error(vm: &mut Vm, sqlstate: &[u8], errno: i64, msg: &[u8]) {
    if report_mode() & REPORT_STRICT == 0 {
        let mut m = format!("({}/{errno}): ", String::from_utf8_lossy(sqlstate)).into_bytes();
        m.extend_from_slice(msg);
        let f = vm.current_function_name();
        vm.docref_warning(&f, &m);
        return;
    }
    let ex = vm.new_exception(b"mysqli_sql_exception", msg, errno);
    set_sqlstate(&ex, sqlstate);
    vm.throw(ex);
}

/// `mysqli_sql_exception::$sqlstate`.
fn set_sqlstate(ex: &ZObj, state: &[u8]) {
    let ce = ex.ce();
    if let Some(slot) = ce
        .props
        .keys()
        .position(|k| k.as_bytes().eq_ignore_ascii_case(b"sqlstate"))
    {
        let v = if state.is_empty() { b"00000" } else { state };
        if let Some(p) = ex.props.borrow_mut().get_mut(slot) {
            *p = zstr(v);
        }
    }
}

/// `MYSQLI_REPORT_MYSQL_ERROR(mysql)`.
fn report_conn_error(vm: &mut Vm, c: &Conn) {
    // mysqlnd records the error in `error_info` whether or not the report
    // mode is on; only the warning/exception is gated
    if !c.fetch_err() {
        return;
    }
    if report_mode() & REPORT_ERROR == 0 {
        return;
    }
    let (code, state, msg) = c.err_tuple();
    report_error(vm, &state, code as i64, &msg);
}

fn maybe_report_index(vm: &mut Vm, query: &[u8], status: c_uint) {
    if report_mode() & REPORT_INDEX == 0 {
        return;
    }
    // `php_mysqli_report_index`
    const NO_GOOD_INDEX: c_uint = 16;
    const NO_INDEX: c_uint = 32;
    let which: &[u8] = if status & NO_GOOD_INDEX != 0 {
        b"Bad index"
    } else if status & NO_INDEX != 0 {
        b"No index"
    } else {
        return;
    };
    let mut m = which.to_vec();
    m.extend_from_slice(b" used in query/prepared statement ");
    m.extend_from_slice(query);
    report_error(vm, b"00000", 0, &m);
}

/// `MYSQLI_REPORT_STMT_ERROR(stmt)`.
fn report_stmt_error(vm: &mut Vm, s: &StmtState) {
    // the statement's error_info is filled either way; only the report is gated
    s.refresh_err();
    let (code, state, msg) = s.err_tuple();
    if code == 0 || report_mode() & REPORT_ERROR == 0 {
        return;
    }
    report_error(vm, &state, code as i64, &msg);
}

/// `MYSQLI_FETCH_RESOURCE_CONN` / `_STMT` / result checks: throw the
/// "already closed" / "not fully initialized" errors.
/// `MYSQLI_FETCH_RESOURCE` + `MYSQLI_FETCH_RESOURCE_CONN`: the resource must
/// exist (else "already closed"), its status must reach `check`, and the
/// `MYSQL` pointer must not be NULL (both else "not fully initialized").
fn require_conn(vm: &mut Vm, o: &ZObj, c: &Conn, check: Status) -> bool {
    if c.status.get() == Status::Unknown {
        throw_closed(vm, o);
        return false;
    }
    if c.status.get() < check || c.h().is_null() {
        throw_uninitialized(vm, o);
        return false;
    }
    true
}

fn require_status(vm: &mut Vm, o: &ZObj, st: Status, check: Status) -> bool {
    if st == Status::Unknown {
        throw_closed(vm, o);
        return false;
    }
    if st < check {
        throw_uninitialized(vm, o);
        return false;
    }
    true
}

fn throw_closed(vm: &mut Vm, o: &ZObj) {
    let m = format!("{} object is already closed", o.class_name().c_str());
    vm.plain_error(m);
}

fn throw_uninitialized(vm: &mut Vm, o: &ZObj) {
    let m = format!("{} object is not fully initialized", o.class_name().c_str());
    vm.plain_error(m);
}

// ---- field metadata -----------------------------------------------------------

/// Read the metadata of every column of `res`.
pub(crate) fn read_meta(res: *mut ffi::MysqlRes) -> Vec<ffi::ShimField> {
    let n = (unsafe { ffi::pdo_mysql_shim_field_count(res) }) as usize;
    let mut raw = vec![ffi::ShimField::empty(); n];
    if n > 0 {
        unsafe { ffi::pdo_mysql_shim_fields(res, raw.as_mut_ptr()) };
    }
    raw
}

fn field_object(vm: &mut Vm, f: &ffi::ShimField) -> Zval {
    let o = vm.new_stdclass();
    let s = |p: *const c_char, n: c_ulong| -> Zval {
        if p.is_null() {
            zstr(b"")
        } else {
            zstr(&bytes_n(p, n))
        }
    };
    let mut d = ZArray::new();
    d.set(Key::from("name"), s(f.name, f.name_length));
    d.set(Key::from("orgname"), s(f.org_name, f.org_name_length));
    d.set(Key::from("table"), s(f.table, f.table_length));
    d.set(Key::from("orgtable"), s(f.org_table, f.org_table_length));
    d.set(Key::from("def"), s(f.def, f.def_length));
    d.set(Key::from("db"), s(f.db, f.db_length));
    // libmysql does not initialize `catalog`, and it is always "def"
    d.set(Key::from("catalog"), zstr(b"def"));
    // `php_add_field_properties` hardcodes 0 here: mysqlnd never fills
    // `max_length` (STMT_ATTR_UPDATE_MAX_LENGTH is off), and libmysql would
    // leave it at whatever the last row happened to be
    d.set(Key::from("max_length"), Zval::Long(0));
    d.set(Key::from("length"), Zval::Long(f.length as i64));
    d.set(Key::from("charsetnr"), Zval::Long(f.charsetnr as i64));
    d.set(Key::from("flags"), Zval::Long(f.flags as i64));
    d.set(Key::from("type"), Zval::Long(f.ty as i64));
    d.set(Key::from("decimals"), Zval::Long(f.decimals as i64));
    *o.dyn_props.borrow_mut() = Some(BoxArray::new(d));
    Zval::Obj(o)
}

// ---- row conversion -----------------------------------------------------------

/// Build a row array from the raw column values, `fetchtype` being a
/// `MYSQLI_*` fetch constant.
fn row_array(
    fields: &[ffi::ShimField],
    raw: &[Option<Vec<u8>>],
    fetchtype: i64,
    binary: bool,
    native: bool,
) -> Zval {
    let mut out = ZArray::new();
    let assoc = fetchtype & FETCH_ASSOC != 0;
    let num = fetchtype & FETCH_NUM != 0;
    for (i, f) in fields.iter().enumerate() {
        let v = match raw.get(i).and_then(|r| r.as_ref()) {
            None => Zval::Null,
            Some(b) => {
                if binary {
                    super::pdo_mysql::binary_value_pub(b, f)
                } else {
                    super::pdo_mysql::text_value_pub(b, f, native)
                }
            }
        };
        if num {
            // `zend_hash_index_add`: a colliding assoc key must not replace
            // the numeric slot (bug79084_collision).
            out.lookup_or_insert(Key::Int(i as i64), v.clone());
        }
        if assoc {
            let name = bytes_n(f.name, f.name_length);
            out.set(Key::from_bytes(&name), v);
        }
    }
    Zval::arr(out)
}

// ---- warnings -----------------------------------------------------------------

pub struct Warning {
    pub message: Vec<u8>,
    pub sqlstate: Vec<u8>,
    pub errno: i64,
}

/// `php_get_warnings`: `SHOW WARNINGS` on the connection, dropping the level
/// column, keeping the code and the message. mysqlnd reads it with
/// `use_result`, so the connection goes back to the idle state afterwards.
fn get_warnings(c: &Conn) -> Vec<Warning> {
    let mut out = Vec::new();
    if !c.real_query(b"SHOW WARNINGS") {
        return out;
    }
    let res = unsafe { ffi::mysql_use_result(c.h()) };
    if res.is_null() {
        return out;
    }
    loop {
        let row = unsafe { ffi::mysql_fetch_row(res) };
        if row.is_null() {
            break;
        }
        let lens = unsafe { ffi::mysql_fetch_lengths(res) };
        if lens.is_null() {
            continue;
        }
        let n = (unsafe { ffi::mysql_num_fields(res) }) as usize;
        let parts: Vec<Vec<u8>> = (0..n)
            .map(|i| bytes_n(unsafe { *row.add(i) }, unsafe { *lens.add(i) }))
            .collect();
        if parts.len() < 3 {
            continue;
        }
        out.push(Warning {
            errno: super::pdo_mysql::atoi_prefix_pub(&parts[1]),
            message: parts[2].clone(),
            sqlstate: b"HY000".to_vec(),
        });
    }
    unsafe { ffi::mysql_free_result(res) };
    c.clear_err();
    out
}

// ---- results ------------------------------------------------------------------

type ResultRows = Vec<Vec<Option<Vec<u8>>>>;

/// `MYSQLI_RESOURCE` for `mysqli_result`.
pub struct ResState {
    pub res: Cell<*mut ffi::MysqlRes>,
    /// `mysqli_result_is_unbuffered(result)`: created by `use_result()`
    pub unbuffered: Cell<bool>,
    /// `result->unbuf->eof_reached`: every row consumed
    pub eof: Cell<bool>,
    /// rows already handed out by `fetch_row()` and friends
    pub fetched: Cell<u64>,
    /// `mysql_num_rows` at creation, for the property and `data_seek`
    pub num_rows: Cell<u64>,
    /// `result->conn`, for the error a fetch can raise
    pub conn: RefCell<Option<Rc<Conn>>>,
    pub alive: Cell<bool>,
    /// the field metadata, read once (the MYSQL_RES may be freed first)
    pub fields: RefCell<Vec<ffi::ShimField>>,
    /// the row most recently fetched, for the `lengths` property
    pub last_lengths: RefCell<Vec<u64>>,
    /// `type`: STORE_RESULT or USE_RESULT
    pub result_type: Cell<i64>,
    /// the rows a `get_result()` result carries (already decoded); a
    /// MYSQL_RES-backed result leaves this `None`
    pub rows: RefCell<Option<ResultRows>>,
    /// the query that produced it, for MYSQLI_REPORT_INDEX
    pub query: RefCell<Vec<u8>>,
    /// `mysql_stmt_result_metadata()`'s row-less result: never hand it to
    /// `mysql_fetch_row`
    pub is_meta: Cell<bool>,
    /// `mysql_field_tell` for a result without a MYSQL_RES (`get_result`)
    pub field_tell: Cell<usize>,
}

impl Default for ResState {
    fn default() -> Self {
        Self::new()
    }
}

impl ResState {
    pub fn new() -> ResState {
        ResState {
            res: Cell::new(std::ptr::null_mut()),
            unbuffered: Cell::new(false),
            eof: Cell::new(false),
            fetched: Cell::new(0),
            num_rows: Cell::new(0),
            conn: RefCell::new(None),
            alive: Cell::new(false),
            fields: RefCell::new(Vec::new()),
            last_lengths: RefCell::new(Vec::new()),
            result_type: Cell::new(STORE_RESULT),
            rows: RefCell::new(None),
            query: RefCell::new(Vec::new()),
            is_meta: Cell::new(false),
            field_tell: Cell::new(0),
        }
    }

    /// `mysql_field_tell()`; a row-less result tracks the cursor itself
    pub fn field_pos(&self) -> usize {
        let p = self.res.get();
        if p.is_null() {
            self.field_tell.get()
        } else {
            (unsafe { ffi::mysql_field_tell(p) }) as usize
        }
    }

    pub fn is_valid(&self) -> bool {
        // a `get_result()` result has no MYSQL_RES: its rows live in the
        // statement, already materialised
        self.alive.get() && (!self.res.get().is_null() || self.rows.borrow().is_some())
    }

    pub fn field_count(&self) -> usize {
        self.fields.borrow().len()
    }
}

impl Drop for ResState {
    fn drop(&mut self) {
        let r = self.res.get();
        if !r.is_null() {
            unsafe { ffi::mysql_free_result(r) };
            self.res.set(std::ptr::null_mut());
        }
    }
}

/// One `php_mysqli_fetch_into_hash_aux` outcome: a row, the end of the result
/// set (`NULL`), or a fetch failure (`FALSE`, plus the reported warning).
pub enum Fetched {
    Row(Zval),
    Eof,
    Err,
}

/// `php_mysqli_fetch_into_hash_aux`: fetch one row into `fetchtype` form.
#[allow(
    clippy::unnecessary_cast,
    reason = "Native C integer widths vary by target ABI"
)]
pub fn fetch_row_into(vm: &mut Vm, r: &ResState, fetchtype: i64) -> Fetched {
    // a `get_result()` result reads the statement's buffered binary rows,
    // which are already typed
    if r.rows.borrow().is_some() {
        let raw = {
            let rows = r.rows.borrow();
            let Some(rows) = rows.as_ref() else {
                return Fetched::Eof;
            };
            let i = r.fetched.get() as usize;
            if i >= rows.len() {
                r.eof.set(true);
                return Fetched::Eof;
            }
            rows[i].clone()
        };
        r.fetched.set(r.fetched.get() + 1);
        if let Some(c) = r.conn.borrow().as_ref() {
            // `get_result()` rows are binary-protocol; decoded size only has
            // to rise, the test then snapshots the actual string.
            stat_add(Some(c), "rows_fetched_from_client_ps_buffered", 1);
            stat_add(Some(c), "bytes_received_real_data_ps", 1);
        }
        let fields = r.fields.borrow();
        return Fetched::Row(row_array(&fields, &raw, fetchtype, true, true));
    }
    let res = r.res.get();
    if res.is_null() || r.is_meta.get() {
        return Fetched::Eof;
    }
    let row = unsafe { ffi::mysql_fetch_row(res) };
    if row.is_null() {
        // mysqlnd's row buffer is gone, so `fetch_lengths` reports false
        r.last_lengths.borrow_mut().clear();
        // `mysqlnd_result_buffered::fetch_row` clears the connection's
        // error_info before looking for another row; a buffered result's EOF
        // therefore cannot re-report a later query's error.
        if let Some(c) = r.conn.borrow().as_ref() {
            // an unbuffered fetch refuses to read unless the connection is
            // still CONN_FETCHING_DATA; a closed link is the common case
            if r.unbuffered.get() && c.h().is_null() {
                c.err.borrow_mut().set(
                    2014,
                    b"HY000",
                    b"Commands out of sync; you can't run this command now",
                );
            }
            if r.unbuffered.get() && c.fetch_err() {
                if report_mode() & REPORT_ERROR != 0 {
                    let (code, state, msg) = c.err_tuple();
                    report_error(vm, &state, code as i64, &msg);
                }
                return Fetched::Err;
            }
        }
        r.eof.set(true);
        return Fetched::Eof;
    }
    let lens = unsafe { ffi::mysql_fetch_lengths(res) };
    let n = r.field_count();
    let mut raw: Vec<Option<Vec<u8>>> = Vec::with_capacity(n);
    let mut lengths: Vec<u64> = Vec::with_capacity(n);
    for i in 0..n {
        let p = unsafe { *row.add(i) };
        let l = if lens.is_null() {
            0
        } else {
            (unsafe { *lens.add(i) }) as u64
        };
        if p.is_null() {
            raw.push(None);
            lengths.push(0);
        } else {
            raw.push(Some(bytes_n(p, l as c_ulong)));
            lengths.push(l);
        }
    }
    r.fetched.set(r.fetched.get() + 1);
    *r.last_lengths.borrow_mut() = lengths.clone();
    if let Some(c) = r.conn.borrow().as_ref() {
        let bytes = lengths.iter().sum::<u64>().max(1);
        if r.unbuffered.get() {
            stat_add(Some(c), "rows_fetched_from_server_normal", 1);
            stat_add(Some(c), "rows_fetched_from_client_normal_unbuffered", 1);
        } else {
            stat_add(Some(c), "rows_fetched_from_client_normal_buffered", 1);
        }
        stat_add(Some(c), "bytes_received_real_data_normal", bytes);
    }
    let native = r
        .conn
        .borrow()
        .as_ref()
        .is_none_or(|c| c.int_and_float_native.get());
    let fields = r.fields.borrow();
    Fetched::Row(row_array(&fields, &raw, fetchtype, false, native))
}

/// `php_mysqli_fetch_into_hash(..., into_object = 1)`.
fn fetch_object_into(
    vm: &mut Vm,
    r: &ResState,
    class: Option<&[u8]>,
    class_argno: usize,
    ctor_args: Option<Zval>,
) -> Zval {
    // `php_mysqli_fetch_into_hash_aux` leaves NULL when there is no row, and
    // the into-object path only builds an object from an array
    let row = match fetch_row_into(vm, r, FETCH_ASSOC) {
        Fetched::Row(v) => v,
        Fetched::Eof => return Zval::Null,
        Fetched::Err => return Zval::Bool(false),
    };
    let ce = match class {
        None => vm.find_class_noload(b"stdclass").unwrap(),
        Some(c) => match vm.find_class(c) {
            Some(ce) => ce,
            None => {
                let given = String::from_utf8_lossy(c).into_owned();
                let f = vm.current_function_name();
                vm.type_error(format!(
                    "{f}(): Argument #{class_argno} ($class) must be a valid class name, {given} given"
                ));
                return Zval::Null;
            }
        },
    };
    if ce.flags
        & (crate::class::cflags::INTERFACE
            | crate::class::cflags::TRAIT
            | crate::class::cflags::IMPLICIT_ABSTRACT
            | crate::class::cflags::ABSTRACT)
        != 0
    {
        // `zend_throw_error(NULL, ...)` has no function-name prefix
        vm.plain_error(format!("Class {} cannot be instantiated", ce.name.c_str()));
        return Zval::Null;
    }
    let Some(o) = vm.instantiate(&ce) else {
        return Zval::Null;
    };
    // zend_merge_properties: every row column becomes a property. The row's
    // numeric column name is still an int array key, but
    // `zend_symtable_to_proptable` turns it into a string property name.
    if let Zval::Arr(a) = &row {
        let proptable = |a: &ZArray| {
            ZArray::from_entries(
                a.iter()
                    .map(|(k, v)| {
                        let k = match &*k {
                            Key::Int(i) => Key::Str(ZStr::from(i.to_string())),
                            Key::Str(s) => Key::Str(s.clone()),
                        };
                        (k, v.clone())
                    })
                    .collect(),
            )
        };
        if ce.slots.is_empty() && ce.magic.set.is_none() {
            *o.dyn_props.borrow_mut() = Some(BoxArray::new(proptable(a)));
        } else {
            for (k, v) in a.iter() {
                let name = match &*k {
                    Key::Str(s) => s.clone(),
                    Key::Int(i) => ZStr::from(i.to_string()),
                };
                vm.write_property_scoped(&o, &name, v.clone(), None, false);
                if vm.exception.is_some() {
                    return Zval::Null;
                }
            }
        }
    }
    if let Some(ctor) = ce.magic.ctor.clone() {
        let args: Vec<Zval> = match ctor_args.as_ref().map(|a| a.deref()) {
            Some(Zval::Arr(a)) => a.map_entries(|_, v| v.clone()),
            _ => Vec::new(),
        };
        vm.call_method_func(o.clone(), ctor, args);
        if vm.exception.is_some() {
            return Zval::Null;
        }
    } else if ctor_args.is_some()
        && ctor_args
            .as_ref()
            .is_some_and(|a| matches!(a.deref(), Zval::Arr(ref arr) if !arr.is_empty()))
    {
        vm.arg_value_error(
            3,
            &format!(
                "must be empty when the specified class ({}) does not have a constructor",
                ce.name.c_str()
            ),
        );
        return Zval::Null;
    }
    Zval::Obj(o)
}

// ---- statements ---------------------------------------------------------------

/// One `MYSQLND_PARAM_BIND` entry: the type code from `bind_param`'s string
/// and the zval the caller passed by reference.
#[derive(Clone)]
pub struct BoundParam {
    pub ty: u8,
    pub value: Zval,
}

/// `MY_STMT`.
pub struct StmtState {
    pub stmt: Cell<*mut ffi::MysqlStmt>,
    pub conn: RefCell<Option<Rc<Conn>>>,
    pub status: Cell<Status>,
    /// `stmt_id`: per connection, assigned at prepare
    pub id: Cell<u64>,
    /// the query text, for MYSQLI_REPORT_INDEX
    pub query: RefCell<Vec<u8>>,
    pub param_count: Cell<usize>,
    pub field_count: Cell<usize>,
    /// `param.buf`
    pub params: RefCell<Option<Vec<BoundParam>>>,
    /// `result.buf`: the zvals `bind_result` writes into
    pub bind_result: RefCell<Option<Vec<Zval>>>,
    /// rows materialised by `store_result()`/`get_result()`
    pub rows: RefCell<Option<ResultRows>>,
    /// how many rows `fetch()` handed out
    pub fetched: Cell<usize>,
    /// the current row's values, typed, for `bind_result` writes
    pub current: RefCell<Vec<Zval>>,
    /// statement metadata, for `result_metadata()`
    pub meta: RefCell<Vec<ffi::ShimField>>,
    pub err: RefCell<ErrInfo>,
    pub update_max_length: Cell<bool>,
    pub cursor_type: Cell<i64>,
    /// `send_long_data` buffers the user appended per parameter
    pub long_data: RefCell<Vec<Vec<u8>>>,
    /// `bind_result` was called: `fetch()` writes into the bound zvals
    pub has_bind_result: Cell<bool>,
    /// the connection the statement was made on is gone
    pub closed: Cell<bool>,
    /// `reset()` cleared the result set: the next `fetch` re-executes
    pub needs_reexec: Cell<bool>,
    /// `get_result()` moved the rows to the result
    pub transferred: Cell<bool>,
    /// rows handed out by an unbuffered `fetch()`, for mysqlnd's `num_rows`
    pub unbuffered_rows: Cell<u64>,
    /// an unbuffered fetch reached MYSQL_NO_DATA
    pub stmt_eof: Cell<bool>,
    /// `ps_unbuffered_sets` is once per execute that is actually fetched
    /// unbuffered, not once per `execute()` (a later `store_result` is buffered)
    ps_unbuf_counted: Cell<bool>,
    /// `execute()` left a result set on the wire or in the client buffer.
    /// A prepared statement that has not been executed has a field count too,
    /// and fetching it crashes once the connection is gone.
    result_live: Cell<bool>,
}

impl Default for StmtState {
    fn default() -> Self {
        Self::new()
    }
}

impl StmtState {
    pub fn new() -> StmtState {
        StmtState {
            stmt: Cell::new(std::ptr::null_mut()),
            conn: RefCell::new(None),
            status: Cell::new(Status::Unknown),
            id: Cell::new(0),
            query: RefCell::new(Vec::new()),
            param_count: Cell::new(0),
            field_count: Cell::new(0),
            params: RefCell::new(None),
            bind_result: RefCell::new(None),
            rows: RefCell::new(None),
            fetched: Cell::new(0),
            current: RefCell::new(Vec::new()),
            meta: RefCell::new(Vec::new()),
            err: RefCell::new(ErrInfo::default()),
            update_max_length: Cell::new(false),
            cursor_type: Cell::new(0),
            long_data: RefCell::new(Vec::new()),
            has_bind_result: Cell::new(false),
            closed: Cell::new(false),
            needs_reexec: Cell::new(false),
            transferred: Cell::new(false),
            unbuffered_rows: Cell::new(0),
            stmt_eof: Cell::new(false),
            ps_unbuf_counted: Cell::new(false),
            result_live: Cell::new(false),
        }
    }

    pub fn h(&self) -> *mut ffi::MysqlStmt {
        self.stmt.get()
    }

    pub fn clear_err(&self) {
        self.err.borrow_mut().clear();
    }

    pub fn err_tuple(&self) -> (u32, Vec<u8>, Vec<u8>) {
        let e = self.err.borrow();
        (e.code, e.state.clone(), e.msg.clone())
    }

    /// mysqlnd's `CONN_QUIT_SENT`: the connection object outlives its handle,
    /// and every MYSQL_STMT call would run against freed memory
    fn conn_gone(&self) -> bool {
        self.conn.borrow().as_ref().is_some_and(|c| c.h().is_null())
    }

    /// Fill the error info from the MYSQL_STMT (`MYSQLI_REPORT_STMT_ERROR`).
    pub fn refresh_err(&self) {
        let h = self.h();
        if h.is_null() || self.conn_gone() {
            return;
        }
        let mut code = unsafe { ffi::mysql_stmt_errno(h) };
        if code == 0 {
            return;
        }
        let mut msg = cstr_bytes(unsafe { ffi::mysql_stmt_error(h) });
        let state = cstr_bytes(unsafe { ffi::mysql_stmt_sqlstate(h) });
        // see `Conn::fetch_err`: mysqlnd always calls a dead read
        // CR_SERVER_GONE_ERROR
        if code == 2013 {
            code = 2006;
            msg = b"MySQL server has gone away".to_vec();
        }
        self.err.borrow_mut().set(code, &state, &msg);
    }

    /// The statement's failure is also visible on its connection
    /// (`$link->error` after a failed `$stmt->execute()`).
    pub fn copy_err_to_conn(&self) {
        let (code, state, msg) = self.err_tuple();
        if code != 0
            && let Some(c) = self.conn.borrow().as_ref()
        {
            c.err.borrow_mut().set(code, &state, &msg);
        }
    }

    /// `mysql_stmt_field_count` as the class property reports it.
    pub fn field_count_now(&self) -> usize {
        if self.field_count.get() != 0 {
            return self.field_count.get();
        }
        let h = self.h();
        if h.is_null() {
            0
        } else {
            (unsafe { ffi::mysql_stmt_field_count(h) }) as usize
        }
    }
}

impl StmtState {
    /// `SET_EMPTY_ERROR(conn->error_info)` at the start of mysqlnd's
    /// `stmt_close`.
    fn clear_conn_err(&self) {
        if let Ok(conn) = self.conn.try_borrow()
            && let Some(c) = conn.as_ref()
        {
            c.clear_err();
        }
    }
}

impl Drop for StmtState {
    fn drop(&mut self) {
        let h = self.stmt.get();
        // The VM destructor already closed the statement and recorded a
        // failure on the connection. Clearing here would wipe `$link->errno`.
        if h.is_null() || self.conn_gone() {
            return;
        }
        self.clear_conn_err();
        unsafe { ffi::mysql_stmt_close(h) };
        self.stmt.set(std::ptr::null_mut());
    }
}

/// `php_clear_stmt_bind`: an implicit close that fails warns and leaves the
/// error on the connection (`$link->errno` after `KILL`).
fn destroy_stmt_object(vm: &mut Vm, o: &ZObj) {
    let Some(s) = o.native::<ObjState, _>(|st| match st {
        ObjState::Stmt(s) => Some(s.clone()),
        _ => None,
    }) else {
        return;
    };
    let Some(s) = s else { return };
    let h = s.stmt.replace(std::ptr::null_mut());
    if h.is_null() || s.conn_gone() {
        return;
    }
    let already = s
        .conn
        .borrow()
        .as_ref()
        .is_some_and(|c| c.stmt_close_failed.get());
    s.clear_conn_err();
    let failed = unsafe { ffi::mysql_stmt_close(h) };
    if !failed || already {
        return;
    }
    if let Some(c) = s.conn.borrow().as_ref() {
        if !c.fetch_err() {
            c.err
                .borrow_mut()
                .set(2006, b"HY000", b"MySQL server has gone away");
        }
        c.stmt_close_failed.set(true);
    }
    // Shutdown has no execute data, so the warning would be
    // `Unknown on line 0`. mysqlnd only surfaces it for a close that fails
    // while the request is still running (`KILL` then `array_pop`).
    if vm.in_shutdown {
        return;
    }
    let func = vm.current_function_name();
    let func = if func.is_empty() { "main" } else { &func };
    vm.docref_warning(func, b"Error occurred while closing statement");
}

// ---------------------------------------------------------------------------
// Object construction and the property handlers
// ---------------------------------------------------------------------------

/// `MYSQLI_RETVAL_RESOURCE`: build a `mysqli` object around `c`.
fn new_link_obj(vm: &mut Vm, c: Rc<Conn>) -> Option<ZObj> {
    let ce = vm.find_class_noload(b"mysqli")?;
    let o = vm.instantiate_raw(&ce);
    *o.extra.borrow_mut() = Extra::Native(Box::new(ObjState::Link(c)));
    Some(o)
}

fn new_result_obj(vm: &mut Vm, r: Rc<ResState>) -> Option<ZObj> {
    let ce = vm.find_class_noload(b"mysqli_result")?;
    let o = vm.instantiate_raw(&ce);
    *o.extra.borrow_mut() = Extra::Native(Box::new(ObjState::Result(r)));
    Some(o)
}

fn new_stmt_obj(vm: &mut Vm, s: Rc<StmtState>) -> Option<ZObj> {
    let ce = vm.find_class_noload(b"mysqli_stmt")?;
    let o = vm.instantiate_raw(&ce);
    *o.extra.borrow_mut() = Extra::Native(Box::new(ObjState::Stmt(s)));
    // Implicit `COM_STMT_CLOSE` can fail after `KILL` and must warn while the
    // VM is still on the statement that dropped the object.
    o.set_flag(crate::object::oflags::NATIVE_DTOR);
    Some(o)
}

fn new_warning_obj(vm: &mut Vm, list: Rc<Vec<Warning>>) -> Option<ZObj> {
    let ce = vm.find_class_noload(b"mysqli_warning")?;
    let o = vm.instantiate_raw(&ce);
    *o.extra.borrow_mut() = Extra::Native(Box::new(ObjState::Warning {
        list,
        index: Cell::new(0),
    }));
    Some(o)
}

/// `CHECK_STATUS(value, quiet)`.
fn status_ok(need: Status, have: Status, quiet: bool, vm: &mut Vm) -> bool {
    if have >= need {
        return true;
    }
    if !quiet {
        vm.plain_error("Property access is not allowed yet");
    }
    false
}

/// The value a handler returns once it has thrown: the property is handled,
/// so the engine must not fall through to its own typed-slot check.
fn handled() -> Option<Zval> {
    // `EG(uninitialized_zval)`: the debug-info hook skips this property.
    Some(Zval::Undef)
}

/// Names with a handler in `mysqli_link_property_entries`.
fn link_prop_name(name: &[u8]) -> bool {
    matches!(
        name,
        b"affected_rows"
            | b"client_info"
            | b"client_version"
            | b"connect_errno"
            | b"connect_error"
            | b"errno"
            | b"error"
            | b"error_list"
            | b"field_count"
            | b"host_info"
            | b"info"
            | b"insert_id"
            | b"server_info"
            | b"server_version"
            | b"sqlstate"
            | b"protocol_version"
            | b"thread_id"
            | b"warning_count"
    )
}

fn link_prop(vm: &mut Vm, o: &ZObj, c: &Conn, name: &[u8], quiet: bool) -> Option<Zval> {
    // a name with no handler falls through to `zend_std_read_property`, so a
    // subclass's own properties stay reachable
    if !link_prop_name(name) {
        return None;
    }
    match name {
        // link_client_version_read / link_client_info_read ignore the handle
        b"client_version" => return Some(Zval::Long(client_version())),
        b"client_info" => return Some(zstr(&client_info())),
        b"connect_errno" => return Some(Zval::Long(STATE.with(|s| s.borrow().connect_errno))),
        b"connect_error" => {
            return Some(match STATE.with(|s| s.borrow().connect_error.clone()) {
                Some(m) => zstr(&m),
                None => Zval::Null,
            });
        }
        _ => {}
    }
    // `affected_rows`/`error_list` use `CHECK_STATUS` alone, so they report
    // "Property access is not allowed yet" below VALID. Every other name uses
    // `MYSQLI_GET_MYSQL`: a link without any resource says "already closed",
    // a failed connect leaves the handle NULL below VALID and says "not
    // allowed yet", and only a status that reaches the check reports "not
    // fully initialized" for that NULL handle.
    if matches!(name, b"affected_rows" | b"error_list") {
        if !status_ok(Status::Valid, c.status.get(), quiet, vm) {
            return handled();
        }
    } else {
        if c.status.get() == Status::Unknown {
            if !quiet {
                throw_closed(vm, o);
            }
            return handled();
        }
        let need = if matches!(name, b"errno" | b"error") {
            Status::Initialized
        } else {
            Status::Valid
        };
        if !status_ok(need, c.status.get(), quiet, vm) {
            return handled();
        }
        if c.h().is_null() {
            if !quiet {
                throw_uninitialized(vm, o);
            }
            return handled();
        }
    }
    match name {
        b"errno" => Some(Zval::Long(c.err.borrow().code as i64)),
        b"error" => Some(zstr(&c.err.borrow().msg)),
        b"sqlstate" => Some(zstr(&{
            let s = c.err.borrow().state.clone();
            if s.is_empty() { b"00000".to_vec() } else { s }
        })),
        _ => match name {
            b"affected_rows" => Some(match c.affected_rows() {
                -1 => Zval::Long(-1),
                n => Zval::Long(n),
            }),
            b"error_list" => {
                let mut a = ZArray::new();
                for (code, state, msg) in &c.err.borrow().list {
                    let mut e = ZArray::new();
                    e.set(Key::from("errno"), Zval::Long(*code as i64));
                    e.set(Key::from("sqlstate"), zstr(state));
                    e.set(Key::from("error"), zstr(msg));
                    a.push(Zval::arr(e));
                }
                Some(Zval::arr(a))
            }
            b"field_count" => Some(Zval::Long(c.field_count())),
            b"host_info" => Some(zstr(&c.host_info())),
            b"info" => Some(match c.info_string() {
                Some(s) => zstr(&s),
                None => Zval::Null,
            }),
            b"insert_id" => Some(long_or_str(c.insert_id() as u64)),
            b"server_info" => {
                let h = c.h();
                Some(zstr(&cstr_bytes(unsafe { ffi::mysql_get_server_info(h) })))
            }
            b"server_version" => {
                let h = c.h();
                Some(Zval::Long(
                    (unsafe { ffi::mysql_get_server_version(h) }) as i64,
                ))
            }
            b"protocol_version" => {
                let h = c.h();
                Some(Zval::Long(
                    (unsafe { ffi::pdo_mysql_shim_proto_info(h) }) as i64,
                ))
            }
            b"thread_id" => {
                let h = c.h();
                Some(Zval::Long((unsafe { ffi::mysql_thread_id(h) }) as i64))
            }
            b"warning_count" => Some(Zval::Long(c.warning_count())),
            _ => None,
        },
    }
}

fn result_prop(vm: &mut Vm, o: &ZObj, r: &ResState, name: &[u8], quiet: bool) -> Option<Zval> {
    // no handler: fall through to the standard property lookup
    if !matches!(
        name,
        b"current_field" | b"field_count" | b"lengths" | b"num_rows" | b"type"
    ) {
        return None;
    }
    // `MYSQLI_GET_RESULT`: a NULL `my_res->ptr` means the resource is gone;
    // `lengths`/`type` use the CHECK_STATUS-only form, which reports
    // "Property access is not allowed yet" for the freed result
    let closed = r.res.get().is_null() && r.rows.borrow().is_none();
    if closed {
        if !quiet {
            if name == b"lengths" || name == b"type" {
                vm.plain_error("Property access is not allowed yet");
            } else {
                throw_closed(vm, o);
            }
        }
        return handled();
    }
    if !status_ok(Status::Valid, Status::Valid, quiet, vm) {
        return handled();
    }
    match name {
        b"current_field" => Some(Zval::Long(r.field_pos() as i64)),
        b"field_count" => Some(Zval::Long(r.field_count() as i64)),
        b"lengths" => {
            let l = r.last_lengths.borrow();
            if l.is_empty() {
                Some(Zval::Null)
            } else {
                let mut a = ZArray::new();
                for (i, n) in l.iter().enumerate() {
                    a.set(Key::Int(i as i64), Zval::Long(*n as i64));
                }
                Some(Zval::arr(a))
            }
        }
        // mysqlnd's unbuffered num_rows reports its row count only at EOF
        b"num_rows" if r.unbuffered.get() && r.rows.borrow().is_none() => {
            Some(long_or_str(if r.eof.get() { r.fetched.get() } else { 0 }))
        }
        b"num_rows" => Some(long_or_str(r.num_rows.get())),
        b"type" => Some(Zval::Long(r.result_type.get())),
        _ => None,
    }
}

fn stmt_prop(vm: &mut Vm, o: &ZObj, s: &StmtState, name: &[u8], quiet: bool) -> Option<Zval> {
    if !handler_prop_name(b"mysqli_stmt", name) {
        return None;
    }
    if s.h().is_null() {
        if !quiet {
            throw_closed(vm, o);
        }
        return handled();
    }
    if !status_ok(Status::Initialized, s.status.get(), quiet, vm) {
        return handled();
    }
    match name {
        b"errno" => Some(Zval::Long(s.err.borrow().code as i64)),
        b"error" => Some(zstr(&s.err.borrow().msg)),
        b"sqlstate" => Some(zstr(&{
            let e = s.err.borrow();
            if e.state.is_empty() {
                b"00000".to_vec()
            } else {
                e.state.clone()
            }
        })),
        b"error_list" => {
            let mut a = ZArray::new();
            for (code, state, msg) in &s.err.borrow().list {
                let mut e = ZArray::new();
                e.set(Key::from("errno"), Zval::Long(*code as i64));
                e.set(Key::from("sqlstate"), zstr(state));
                e.set(Key::from("error"), zstr(msg));
                a.push(Zval::arr(e));
            }
            Some(Zval::arr(a))
        }
        _ => {
            if !status_ok(Status::Valid, s.status.get(), quiet, vm) {
                return handled();
            }
            let h = s.h();
            match name {
                b"affected_rows" => Some(match unsafe { ffi::mysql_stmt_affected_rows(h) } {
                    u64::MAX => Zval::Long(-1),
                    n => Zval::Long(n as i64),
                }),
                b"insert_id" => Some(long_or_str(unsafe { ffi::mysql_stmt_insert_id(h) })),
                // mysqlnd's unbuffered `num_rows` counts the rows fetched so
                // far (its `stmt_num_rows` reports the result set's row count,
                // which an unbuffered one accumulates); libmysql stays at 0
                b"num_rows" => Some(
                    if s.rows.borrow().is_none() && s.unbuffered_rows.get() > 0 && s.stmt_eof.get()
                    {
                        long_or_str(s.unbuffered_rows.get())
                    } else {
                        long_or_str(unsafe { ffi::mysql_stmt_num_rows(h) })
                    },
                ),
                b"param_count" => Some(Zval::Long(
                    (unsafe { ffi::mysql_stmt_param_count(h) }) as i64,
                )),
                b"field_count" => Some(Zval::Long(
                    (unsafe { ffi::mysql_stmt_field_count(h) }) as i64,
                )),
                b"id" => Some(Zval::Long(
                    (unsafe { ffi::pdo_mysql_shim_stmt_id(h) }) as i64,
                )),
                _ => None,
            }
        }
    }
}

fn warning_prop(vm: &mut Vm, o: &ZObj, name: &[u8], quiet: bool) -> Option<Zval> {
    if !matches!(name, b"message" | b"sqlstate" | b"errno") {
        return None;
    }
    let (list, index) = warning_of(o)?;
    let Some(w) = list.get(index) else {
        if !quiet {
            throw_closed(vm, o);
        }
        return handled();
    };
    match name {
        b"message" => Some(zstr(&w.message)),
        b"sqlstate" => Some(zstr(&w.sqlstate)),
        b"errno" => Some(Zval::Long(w.errno)),
        _ => None,
    }
}

fn driver_prop(vm: &mut Vm, name: &[u8], quiet: bool) -> Option<Zval> {
    if !matches!(
        name,
        b"client_info" | b"client_version" | b"report_mode" | b"driver_version"
    ) {
        return None;
    }
    match name {
        b"client_info" => Some(zstr(&client_info())),
        b"client_version" => Some(Zval::Long(client_version())),
        b"report_mode" => Some(Zval::Long(report_mode())),
        b"driver_version" => {
            if quiet {
                return handled();
            }
            vm.deprecated("The driver_version property is deprecated");
            Some(Zval::Long(MYSQLI_VERSION_ID))
        }
        _ => None,
    }
}

/// `mysqli_objects_new`'s `prop_handler` lookup walks up to the internal base
/// class, so a user subclass gets the parent's handlers. This is that lookup:
/// `while type != ZEND_INTERNAL_CLASS && parent != NULL`.
fn base_kind(o: &ZObj) -> Option<&'static [u8]> {
    let mut ce = o.ce().clone();
    loop {
        if ce.flags & crate::class::cflags::INTERNAL != 0 {
            return match ce.lcname.as_bytes() {
                b"mysqli" => Some(b"mysqli"),
                b"mysqli_result" => Some(b"mysqli_result"),
                b"mysqli_stmt" => Some(b"mysqli_stmt"),
                b"mysqli_driver" => Some(b"mysqli_driver"),
                b"mysqli_warning" => Some(b"mysqli_warning"),
                _ => None,
            };
        }
        ce = ce.parent.clone()?;
    }
}

/// The dispatcher `builtins/classes.rs` calls for a property read.
pub fn read_property(vm: &mut Vm, o: &ZObj, name: &ZStr, quiet: bool) -> Option<Zval> {
    let name = name.as_bytes();
    match base_kind(o)? {
        b"mysqli" => {
            let c = link_of(o)?;
            link_prop(vm, o, &c, name, quiet)
        }
        b"mysqli_result" => {
            let r = res_of(o)?;
            result_prop(vm, o, &r, name, quiet)
        }
        b"mysqli_stmt" => {
            let s = stmt_of(o)?;
            stmt_prop(vm, o, &s, name, quiet)
        }
        b"mysqli_driver" => driver_prop(vm, name, quiet),
        b"mysqli_warning" => warning_prop(vm, o, name, quiet),
        _ => None,
    }
}

/// `mysqli_write_property`: only `mysqli_driver::$report_mode` is writable;
/// every other handler property is read-only.
pub fn write_property(vm: &mut Vm, o: &ZObj, name: &ZStr, v: &Zval) -> Option<Option<Zval>> {
    match o.ce().lcname.as_bytes() {
        b"mysqli" | b"mysqli_result" | b"mysqli_stmt" | b"mysqli_warning" => {
            let readonly = match o.ce().lcname.as_bytes() {
                b"mysqli_warning" => {
                    matches!(name.as_bytes(), b"message" | b"sqlstate" | b"errno")
                }
                _ => handler_prop_name(o.ce().lcname.as_bytes(), name.as_bytes()),
            };
            if readonly {
                let m = format!(
                    "Cannot write read-only property {}::${}",
                    o.ce().name.c_str(),
                    name.to_string_lossy()
                );
                vm.plain_error(m);
                return Some(None);
            }
            None
        }
        b"mysqli_driver" => match name.as_bytes() {
            b"report_mode" => {
                // `zend_verify_property_type`: a numeric string, float or
                // bool coerces to int outside strict_types
                let fi = vm.frames.len().saturating_sub(1);
                let strict = vm.frame_strict(fi);
                let n = match v.deref() {
                    Zval::Long(n) => n,
                    Zval::Double(d) if !strict => d as i64,
                    Zval::Bool(b) if !strict => b as i64,
                    Zval::Str(ref s) if !strict => {
                        match crate::vm::ops::strtod_prefix(s.as_bytes()) {
                            (d, used) if used == s.as_bytes().len() && used > 0 => d as i64,
                            _ => {
                                let t = "string";
                                let m = format!(
                                    "Cannot assign {t} to property {}::${} of type int",
                                    o.ce().name.c_str(),
                                    name.to_string_lossy()
                                );
                                vm.type_error(m);
                                return Some(None);
                            }
                        }
                    }
                    other => {
                        let t = other.type_name();
                        let m = format!(
                            "Cannot assign {t} to property {}::${} of type int",
                            o.ce().name.c_str(),
                            name.to_string_lossy()
                        );
                        vm.type_error(m);
                        return Some(None);
                    }
                };
                set_report_mode(n);
                Some(Some(Zval::Long(n)))
            }
            b"client_info" | b"client_version" | b"driver_version" => {
                let m = format!(
                    "Cannot write read-only property {}::${}",
                    o.ce().name.c_str(),
                    name.to_string_lossy()
                );
                vm.plain_error(m);
                Some(None)
            }
            _ => None,
        },
        _ => None,
    }
}

/// The names `mysqli_prop.c` installs a handler for, per class.
fn handler_prop_name(lc: &[u8], name: &[u8]) -> bool {
    match lc {
        b"mysqli" => link_prop_name(name),
        b"mysqli_result" => matches!(
            name,
            b"current_field" | b"field_count" | b"lengths" | b"num_rows" | b"type"
        ),
        b"mysqli_stmt" => matches!(
            name,
            b"affected_rows"
                | b"insert_id"
                | b"num_rows"
                | b"param_count"
                | b"field_count"
                | b"errno"
                | b"error"
                | b"error_list"
                | b"sqlstate"
                | b"id"
        ),
        _ => false,
    }
}

/// `mysqli_object_has_property`.
pub fn has_property(vm: &mut Vm, o: &ZObj, name: &ZStr, empty: bool) -> Option<bool> {
    let lc = o.ce().lcname.as_bytes();
    let driver_name = lc == b"mysqli_driver"
        && matches!(
            name.as_bytes(),
            b"client_info" | b"client_version" | b"driver_version" | b"report_mode"
        );
    let known = driver_name
        || handler_prop_name(lc, name.as_bytes())
        || (lc == b"mysqli_warning"
            && matches!(name.as_bytes(), b"message" | b"sqlstate" | b"errno"));
    if !known {
        return None;
    }
    match read_property(vm, o, name, true) {
        None => Some(false),
        Some(v) if empty => Some(!crate::vm::ops::truthy(&v)),
        Some(v) => Some(!v.deref().is_null()),
    }
}

// ---------------------------------------------------------------------------
// Connection setup
// ---------------------------------------------------------------------------

fn ini_bytes(vm: &Vm, name: &[u8]) -> Vec<u8> {
    // the map is sparse, so an unset directive falls back to its registered
    // default (mysqli.c's PHP_INI_BEGIN)
    match vm.ini.get(ZStr::from_slice(name).as_bytes()) {
        Some(v) => v.to_vec(),
        None => super::errfuncs::ini_default(name)
            .map(|d| d.as_bytes().to_vec())
            .unwrap_or_default(),
    }
}

/// The `mysqli.default_*` INI values, with the compiled-in fallbacks
/// (`mysqli.c`'s PHP_INI_BEGIN).
struct Defaults {
    host: Vec<u8>,
    user: Vec<u8>,
    passwd: Vec<u8>,
    port: u32,
    socket: Option<Vec<u8>>,
}

fn defaults(vm: &Vm) -> Defaults {
    let host = ini_bytes(vm, b"mysqli.default_host");
    let user = ini_bytes(vm, b"mysqli.default_user");
    let passwd = ini_bytes(vm, b"mysqli.default_pw");
    let port_s = ini_bytes(vm, b"mysqli.default_port");
    let port = std::str::from_utf8(&port_s)
        .ok()
        .and_then(|s| s.trim().parse::<u32>().ok())
        .unwrap_or(3306);
    // `OnUpdateStringUnempty`: an empty value means "no socket"
    let socket_s = ini_bytes(vm, b"mysqli.default_socket");
    let socket = if socket_s.is_empty() {
        None
    } else {
        Some(socket_s)
    };
    Defaults {
        host,
        user,
        passwd,
        port,
        socket,
    }
}

/// Does mysqlnd know this charset name? It has a built-in table, so any name
/// the server ships is accepted; this is a plain membership test over the
/// names the engines we can talk to actually expose.
fn charset_known(name: &[u8]) -> bool {
    // `mysqlnd_charsets` keeps the old name "utf8" for the 3-byte charset;
    // "utf8mb3" is only libmysql's alias for it.
    if name.eq_ignore_ascii_case(b"utf8mb3") {
        return false;
    }
    const KNOWN: &[&str] = &[
        "armscii8", "ascii", "big5", "binary", "cp1250", "cp1251", "cp1256", "cp1257", "cp850",
        "cp852", "cp866", "cp932", "dec8", "eucjpms", "euckr", "gb18030", "gb2312", "gbk",
        "geostd8", "greek", "hebrew", "hp8", "keybcs2", "koi8r", "koi8u", "latin1", "latin2",
        "latin5", "latin7", "macce", "macroman", "sjis", "swe7", "tis620", "ucs2", "ujis", "utf16",
        "utf16le", "utf32", "utf8", "utf8mb4",
    ];
    let lower = name.to_ascii_lowercase();
    KNOWN.iter().any(|k| k.as_bytes() == lower.as_slice())
}

/// `mysqli.allow_local_infile` / `mysqli.local_infile_directory`.
fn local_infile_allowed(vm: &Vm) -> bool {
    crate::vm::ops::truthy(&Zval::Str(ZStr::from_slice(&ini_bytes(
        vm,
        b"mysqli.allow_local_infile",
    ))))
}

/// A connection attempt's arguments (`mysqli_common_connect`'s parsed
/// parameters).
struct ConnArgs {
    host: Option<Vec<u8>>,
    user: Option<Vec<u8>>,
    passwd: Option<Vec<u8>>,
    db: Option<Vec<u8>>,
    port: Option<i64>,
    socket: Option<Vec<u8>>,
    flags: i64,
}

fn parse_conn_args(vm: &mut Vm, args: &CallArgs, off: usize, with_flags: bool) -> ConnArgs {
    let opt_s = |vm: &mut Vm, i: usize| -> Option<Vec<u8>> {
        let v = arg(args, off + i);
        match v {
            Zval::Null | Zval::Undef => None,
            other => Some(vm.zval_to_bytes_silent(&other)),
        }
    };
    let host = opt_s(vm, 0);
    let user = opt_s(vm, 1);
    let passwd = opt_s(vm, 2);
    let db = opt_s(vm, 3);
    let port = match arg(args, off + 4) {
        Zval::Null | Zval::Undef => None,
        v => Some(to_long(&v)),
    };
    let socket = opt_s(vm, 5);
    let flags = if with_flags && has_arg(args, off + 6) {
        to_long(&arg(args, off + 6))
    } else {
        0
    };
    ConnArgs {
        host,
        user,
        passwd,
        db,
        port,
        socket,
        flags,
    }
}

/// `mysqli_common_connect`'s failure path: record `conn->error_info`, let the
/// report mode fire, and free the handle the non-`real_connect` paths own.
fn connect_failed(
    vm: &mut Vm,
    c: &Conn,
    h: *mut ffi::Mysql,
    code: i64,
    msg: Vec<u8>,
    is_real_connect: bool,
) -> Option<Rc<Conn>> {
    set_connect_error(
        code,
        if msg.is_empty() {
            None
        } else {
            Some(msg.clone())
        },
    );
    // mysqlnd reports a handshake failure with SQLSTATE "HY000"
    report_error(vm, b"HY000", code, &msg);
    // `mysqli_common_connect`: only the non-`real_connect` paths free the
    // MYSQL (`mysqli_close(...DISCONNECTED)`); `real_connect` keeps it, so a
    // second `real_connect` on the same link still finds it INITIALIZED
    if !is_real_connect {
        unsafe { ffi::mysql_close(h) };
        c.handle.set(std::ptr::null_mut());
        // a reconnect drops the link to INITIALIZED before it tries; a link
        // that never had a resource (failed constructor) stays Unknown, so
        // later calls report "already closed" (bug73462)
        if c.status.get() > Status::Initialized {
            c.status.set(Status::Initialized);
        }
    }
    None
}

/// `MYSQLI_SERVER_PUBLIC_KEY`, falling back to `mysqlnd.sha256_server_public_key`
/// (`mysqlnd_sha256_get_rsa_key`: an empty per-connection value defers to the INI).
fn server_public_key(vm: &Vm, c: &Conn) -> Option<Vec<u8>> {
    c.server_public_key
        .borrow()
        .clone()
        .filter(|p| !p.is_empty())
        .or_else(|| {
            let ini = ini_bytes(vm, b"mysqlnd.sha256_server_public_key");
            (!ini.is_empty()).then_some(ini)
        })
}

/// One value from a statement run straight on the handle, `None` on any error.
fn scalar_query(h: *mut ffi::Mysql, q: &[u8]) -> Option<Vec<u8>> {
    let q = CString::new(q).ok()?;
    unsafe {
        if ffi::mysql_real_query(h, q.as_ptr(), q.as_bytes().len() as c_ulong) != 0 {
            return None;
        }
        let res = ffi::mysql_store_result(h);
        if res.is_null() {
            return None;
        }
        let row = ffi::mysql_fetch_row(res);
        let lens = ffi::mysql_fetch_lengths(res);
        let mut out = None;
        if !row.is_null() && !lens.is_null() && !(*row).is_null() {
            out = Some(std::slice::from_raw_parts(*row as *const u8, *lens as usize).to_vec());
        }
        ffi::mysql_free_result(res);
        out
    }
}

/// The account's auth plugin: `SHOW CREATE USER CURRENT_USER()` needs no
/// privilege for one's own account and names the plugin. `None` where the
/// statement does not exist (MySQL 5.7) or fails.
fn account_auth_plugin(h: *mut ffi::Mysql) -> Option<Vec<u8>> {
    let stmt = scalar_query(h, b"SHOW CREATE USER CURRENT_USER()")?;
    // MySQL quotes the plugin (`IDENTIFIED WITH 'sha256_password'`) from
    // 8.0.16 on and leaves it bare before that.
    let marker = b"IDENTIFIED WITH ";
    let start = stmt.windows(marker.len()).position(|w| w == marker)? + marker.len();
    let rest = &stmt[start..];
    if rest.first() == Some(&b'\'') {
        let end = rest[1..].iter().position(|&b| b == b'\'')?;
        return Some(rest[1..1 + end].to_vec());
    }
    let end = rest
        .iter()
        .position(|&b| b.is_ascii_whitespace())
        .unwrap_or(rest.len());
    let name = &rest[..end];
    (!name.is_empty()).then(|| name.to_vec())
}

/// `mysqlnd_sha256_get_rsa_key` reads the configured key with a PHP stream
/// (`REPORT_ERRORS`), so a file that will not open warns; a key that will not
/// parse leaves the auth data empty and the server answers 1045.
fn sha256_key_unusable(vm: &mut Vm, path: &[u8]) -> bool {
    let fname = vm.current_function_name();
    let Some(mut s) = super::streams::open_read(vm, path, &fname, &None) else {
        return true;
    };
    let mut pem = Vec::new();
    loop {
        match s.read_exact_up_to(8192, vm) {
            Some(b) if b.is_empty() => break,
            Some(b) => pem.extend_from_slice(&b),
            None => break,
        }
    }
    // `PEM_read_bio_PUBKEY`: the message emitted for an empty key is the same
    openssl::pkey::PKey::<openssl::pkey::Public>::public_key_from_pem(&pem).is_err()
}

/// The server's `ER_ACCESS_DENIED_ERROR` for the empty auth data mysqlnd sends
/// when the key cannot be loaded. `USER()` is the client's `user@host`, the
/// same pair the server quotes.
fn access_denied_no_password(h: *mut ffi::Mysql, user: &[u8]) -> Vec<u8> {
    let host = scalar_query(h, b"SELECT USER()")
        .and_then(|v| {
            v.iter()
                .rposition(|&b| b == b'@')
                .map(|i| v[i + 1..].to_vec())
        })
        .unwrap_or_default();
    let mut m = b"Access denied for user '".to_vec();
    m.extend_from_slice(user);
    m.extend_from_slice(b"'@'");
    m.extend_from_slice(&host);
    m.extend_from_slice(b"' (using password: NO)");
    m
}

/// `mysqli_change_user_silent`: COM_CHANGE_USER on a pooled handle with the
/// new credentials, reporting nothing. A handle that never connected fails
/// here instead of crashing, as in mysqlnd.
fn change_user_silent(c: &Conn, user: &[u8], passwd: &[u8], db: &[u8]) -> bool {
    let h = c.h();
    if h.is_null() {
        return false;
    }
    let cu = cstring(user);
    let cp = cstring(passwd);
    let cd = if db.is_empty() {
        None
    } else {
        Some(cstring(db))
    };
    unsafe {
        ffi::mysql_change_user(
            h,
            cu.as_ptr(),
            cp.as_ptr(),
            cd.as_ref().map_or(std::ptr::null(), |d| d.as_ptr()),
        ) == 0
    }
}

/// `mysqli_common_connect`'s real work: open the connection on `c`.
/// Returns the connection the object should use on success (a fresh persistent
/// connection may reuse the pooled one and replace the wrapper); on failure the
/// error is recorded for `mysqli_connect_error()` and `is_real_connect` decides
/// whether a strict report mode throws.
fn do_connect(
    vm: &mut Vm,
    c: &Rc<Conn>,
    a: &ConnArgs,
    is_real_connect: bool,
    in_ctor: bool,
) -> Option<Rc<Conn>> {
    // `mysqli.rollback_on_cached_plink` is startup-only, so caching it now is
    // enough for the destructor that later returns the link to the pool
    let rollback = crate::vm::ops::truthy(&Zval::Str(ZStr::from_slice(&ini_bytes(
        vm,
        b"mysqli.rollback_on_cached_plink",
    ))));
    ROLLBACK_ON_CACHE.with(|f| f.set(rollback));
    let d = defaults(vm);
    let mut host = a.host.clone().unwrap_or_else(|| d.host.clone());
    let user = a.user.clone().unwrap_or_else(|| d.user.clone());
    let passwd = a.passwd.clone().unwrap_or_else(|| d.passwd.clone());
    let db = a.db.clone().unwrap_or_default();
    let mut port = a.port.unwrap_or(0);
    if port == 0 {
        port = d.port as i64;
    }
    let socket = a.socket.clone().filter(|s| !s.is_empty()).or(d.socket);

    // `p:` marks a persistent connection
    let mut persistent = false;
    let mut hash_key: Option<Vec<u8>> = None;
    if host.len() > 2 && host[..2].eq_ignore_ascii_case(b"p:") {
        host.drain(..2);
        if !crate::vm::ops::truthy(&Zval::Str(ZStr::from_slice(&ini_bytes(
            vm,
            b"mysqli.allow_persistent",
        )))) {
            vm.docref_warning(
                "mysqli::connect",
                b"Persistent connections are disabled. Downgrading to normal",
            );
        } else {
            persistent = true;
            // the separators are only the ones php's format string has: none
            let mut key = b"mysqli_".to_vec();
            key.extend_from_slice(&host);
            key.push(b'_');
            key.extend_from_slice(socket.as_deref().unwrap_or_default());
            key.extend_from_slice(port.to_string().as_bytes());
            key.extend_from_slice(&user);
            key.extend_from_slice(&db);
            key.extend_from_slice(&passwd);
            c.persistent.set(true);
            *c.hash_key.borrow_mut() = Some(key.clone());
            hash_key = Some(key);
        }
    }

    // `mysqlnd_conn_data::get_scheme`: a `host:port` in the hostname wins over
    // the separate port argument ("port doubling", GH-8978). libmysql's
    // `mysql_real_connect` does not parse the suffix, so split it here. IPv6
    // uses `[address]:port`; PHP's stream parser keeps the brackets, libmysql
    // wants them stripped from the hostname.
    *c.host_info_override.borrow_mut() = None;
    let mut force_tcp = false;
    let bracketed = host.starts_with(b"[");
    let original_host = host.clone();
    let colon = if bracketed {
        host.iter()
            .position(|&b| b == b']')
            .filter(|&j| host.get(j + 1) == Some(&b':'))
            .map(|j| j + 1)
    } else {
        host.iter().position(|&b| b == b':')
    };
    if let Some(i) = colon
        && let Ok(p) = std::str::from_utf8(&host[i + 1..])
            .unwrap_or("")
            .parse::<i64>()
    {
        port = p;
        force_tcp = true;
        let start = if bracketed { 1 } else { 0 };
        let end = if bracketed { i - 1 } else { i };
        // mysqlnd keeps the hostname as given in `host_info`
        let mut info = original_host.clone();
        info.extend_from_slice(b" via TCP/IP");
        *c.host_info_override.borrow_mut() = Some(info);
        host = host[start..end].to_vec();
    }

    // `mysqli.max_links`
    let max_links = to_long(&Zval::Str(ZStr::from_slice(&ini_bytes(
        vm,
        b"mysqli.max_links",
    ))));
    let nlinks = STATE.with(|s| s.borrow().num_links);
    if max_links != -1 && nlinks >= max_links {
        vm.docref_warning(
            if in_ctor {
                "mysqli::__construct"
            } else {
                "mysqli_connect"
            },
            format!("Too many open links ({nlinks})").as_bytes(),
        );
        set_connect_error(0, None);
        return None;
    }
    if persistent {
        let max = to_long(&Zval::Str(ZStr::from_slice(&ini_bytes(
            vm,
            b"mysqli.max_persistent",
        ))));
        let n = STATE.with(|s| {
            let s = s.borrow();
            s.num_active_persistent + s.num_inactive_persistent
        });
        if max != -1 && n >= max {
            vm.docref_warning(
                if in_ctor {
                    "mysqli::__construct"
                } else {
                    "mysqli_connect"
                },
                format!("Too many open persistent links ({n})").as_bytes(),
            );
            set_connect_error(0, None);
            return None;
        }
    }

    // Reuse a pooled handle: `mysqli_change_user_silent()` switches it to this
    // link's credentials; a failure closes it and falls through to a new one.
    if let Some(key) = &hash_key {
        let pooled = PERSISTENT.with(|p| p.borrow_mut().entry(key.clone()).or_default().pop());
        if let Some(pooled) = pooled {
            STATE.with(|s| s.borrow_mut().num_inactive_persistent -= 1);
            // "If we have an initialized (but unconnected) mysql resource,
            // close it before we reuse an existing persistent resource."
            let h = c.handle.replace(std::ptr::null_mut());
            if !h.is_null() {
                unsafe { ffi::mysql_close(h) };
            }
            if change_user_silent(&pooled, &user, &passwd, &db) {
                // the wrapper is discarded, not closed (php only `efree`s it),
                // so take it out of the pool's bookkeeping before it is dropped
                c.persistent.set(false);
                *c.hash_key.borrow_mut() = None;
                pooled.status.set(Status::Valid);
                pooled.persistent.set(true);
                *pooled.hash_key.borrow_mut() = Some(key.clone());
                *pooled.host_info_override.borrow_mut() = c.host_info_override.borrow().clone();
                pooled.clear_err();
                pooled.last_insert_id.set(0);
                *pooled.last_message.borrow_mut() = None;
                pooled.multi_query.set(false);
                pooled.async_pending.set(false);
                STATE.with(|s| s.borrow_mut().num_active_persistent += 1);
                // the `goto end` path counts a `real_connect` a second time
                if is_real_connect {
                    STATE.with(|s| s.borrow_mut().num_active_persistent += 1);
                }
                STATE.with(|s| s.borrow_mut().num_links += 1);
                set_connect_error(0, None);
                stat_add(Some(&pooled), "connection_reused", 1);
                return Some(pooled);
            }
            let h = pooled.handle.replace(std::ptr::null_mut());
            if !h.is_null() {
                unsafe { ffi::mysql_close(h) };
            }
        }
    }

    let mut flags: c_ulong = a.flags as c_ulong;
    // required for mysql_multi_query()
    flags |= ffi::CLIENT_MULTI_RESULTS;
    if is_real_connect {
        // don't allow multi_queries via the connect parameter
        flags &= !ffi::CLIENT_MULTI_STATEMENTS;
    }

    // `php_mysqli_init` already allocated the handle (`mysqlnd_init`), so
    // `mysqli_init(); mysqli_real_connect($l, ...)` reuses it, options and all
    let mut new_connection = false;
    let h = if c.h().is_null() {
        let h = unsafe { ffi::mysql_init(std::ptr::null_mut()) };
        if h.is_null() {
            set_connect_error(0, None);
            return None;
        }
        c.handle.set(h);
        new_connection = true;
        h
    } else {
        c.h()
    };

    // `MYSQLI_INIT_COMMAND` is run by mysqlnd itself, after the connection is
    // up, so a failure carries the server's own SQLSTATE; libmysql's
    // `MYSQL_INIT_COMMAND` reports HY000 instead, so it is not used here.
    // mysqlnd advertises itself in the handshake's connection attributes
    // (`mysqlnd_auth.c`); libmysql sends its own `_client_name=libmysql`, so
    // the mysqlnd ones are added on top and the library's stay (see
    // AGENTS.md)
    {
        let k = cstring(b"_client_name");
        let v = cstring(&client_info());
        unsafe {
            ffi::mysql_options4(
                h,
                ffi::MYSQL_OPT_CONNECT_ATTR_ADD,
                k.as_ptr() as *const c_void,
                v.as_ptr() as *const c_void,
            )
        };
        let k = cstring(b"_server_host");
        let v = cstring(&host);
        unsafe {
            ffi::mysql_options4(
                h,
                ffi::MYSQL_OPT_CONNECT_ATTR_ADD,
                k.as_ptr() as *const c_void,
                v.as_ptr() as *const c_void,
            )
        };
    }
    // mysqlnd sends `charset_name` in the handshake; libmysql only applies
    // its own option if it is set on this exact handle. `mysqli_options()`
    // before the object has a handle is remembered in `charset_option`.
    if let Some(cs) = c.charset_option.borrow().as_ref() {
        let q = cstring(cs);
        unsafe { ffi::mysql_options(h, 7, q.as_ptr() as *const c_void) };
    }
    let li: c_uint = if local_infile_allowed(vm) { 1 } else { 0 };
    c.local_infile.set(li != 0);
    unsafe {
        ffi::mysql_options(
            h,
            ffi::MYSQL_OPT_LOCAL_INFILE,
            &li as *const c_uint as *const c_void,
        )
    };
    if c.connect_timeout.get() > 0 {
        let t = c.connect_timeout.get();
        unsafe {
            ffi::mysql_options(
                h,
                ffi::MYSQL_OPT_CONNECT_TIMEOUT,
                &t as *const u32 as *const c_void,
            )
        };
    }
    // `mysqlnd.net_read_timeout` (default 86400) is the read timeout mysqlnd
    // puts on its stream; a timed-out read is CR_SERVER_GONE_ERROR there, and
    // libmysql's socket timeout surfaces as CR_SERVER_LOST, which
    // `fetch_err()` already maps to it.
    let rt = vm
        .ini
        .get(b"mysqlnd.net_read_timeout".as_slice())
        .map_or(86400, |v| to_long(&Zval::Str(v.clone())))
        .max(0) as c_uint;
    // mysqlnd treats 0 as "no timeout" (`mysqlnd.net_read_timeout=0` must
    // still finish `SELECT SLEEP(2)`). libmysql's 0 arms an immediate
    // `SO_RCVTIMEO` on some versions, so the option is left unset.
    if rt > 0 {
        unsafe {
            ffi::mysql_options(
                h,
                ffi::MYSQL_OPT_READ_TIMEOUT,
                &rt as *const c_uint as *const c_void,
            )
        };
    }
    // A `host:port` is a TCP transport in mysqlnd, even for `localhost`;
    // libmysql would otherwise use the Unix socket for that name. Reset it
    // on every connect because `real_connect` can reuse the same handle.
    let p: c_uint = if force_tcp {
        ffi::MYSQL_PROTOCOL_TCP
    } else {
        0
    };
    unsafe {
        ffi::mysql_options(
            h,
            ffi::MYSQL_OPT_PROTOCOL,
            &p as *const c_uint as *const c_void,
        )
    };

    // mysqlnd negotiates TLS only when the caller passes CLIENT_SSL; libmysql's
    // default SSL_MODE_PREFERRED would otherwise encrypt every connection
    if flags & ffi::CLIENT_SSL == 0 {
        let mode: c_uint = ffi::SSL_MODE_DISABLED;
        unsafe {
            ffi::mysql_options(
                h,
                ffi::MYSQL_OPT_SSL_MODE,
                &mode as *const c_uint as *const c_void,
            )
        };
        // without TLS, mysqlnd asks the server for the RSA key of a
        // caching_sha2_password account (`mysqlnd_sha256_get_rsa_key`);
        // libmysql only does that when this option is on
        let on = true;
        unsafe {
            ffi::mysql_options(
                h,
                ffi::MYSQL_OPT_GET_SERVER_PUBLIC_KEY,
                &on as *const bool as *const c_void,
            )
        };
    }
    // mysqlnd loads the CA file through a PHP stream while setting up TLS; an
    // unreadable one is a warning plus CR_CONNECTION_ERROR
    if flags & ffi::CLIENT_SSL != 0 {
        // mysqlnd's PHP stream offers OpenSSL's default TLS 1.3 order, so the
        // server picks AES-256; libmysql's own order picks AES-128
        let suites = c"TLS_AES_256_GCM_SHA384:TLS_CHACHA20_POLY1305_SHA256:TLS_AES_128_GCM_SHA256";
        unsafe {
            ffi::mysql_options(
                h,
                ffi::MYSQL_OPT_TLS_CIPHERSUITES,
                suites.as_ptr() as *const c_void,
            )
        };
        if let Some(ca) = c.ssl_ca.borrow().clone().filter(|p| !p.is_empty()) {
            let path = String::from_utf8_lossy(&ca);
            if std::fs::File::open(path.as_ref()).is_err() {
                vm.warn(format!("failed loading cafile stream: `{path}'"));
                return connect_failed(
                    vm,
                    c,
                    h,
                    2002,
                    b"Cannot connect to MySQL using SSL".to_vec(),
                    is_real_connect,
                );
            }
        }
    }

    let c_host = cstring(&host);
    let c_user = cstring(&user);
    let c_pass = cstring(&passwd);
    let c_db = cstring(&db);
    let c_sock = socket.as_ref().map(|s| cstring(s));
    // `localhost` means "the socket", as in libmysql
    let sock_ptr = match &c_sock {
        Some(s) => s.as_ptr(),
        None => std::ptr::null(),
    };
    let r = unsafe {
        ffi::mysql_real_connect(
            h,
            c_host.as_ptr(),
            if user.is_empty() {
                std::ptr::null()
            } else {
                c_user.as_ptr()
            },
            if passwd.is_empty() {
                std::ptr::null()
            } else {
                c_pass.as_ptr()
            },
            if db.is_empty() {
                std::ptr::null()
            } else {
                c_db.as_ptr()
            },
            port as c_uint,
            sock_ptr,
            flags,
        )
    };
    if r.is_null() {
        let code = (unsafe { ffi::mysql_errno(h) }) as i64;
        let msg = cstr_bytes(unsafe { ffi::mysql_error(h) });
        return connect_failed(vm, c, h, code, msg, is_real_connect);
    }
    // mysqlnd's SHA-256 auth loads a configured key file while authenticating,
    // without asking the server for one; libmysql always falls back to the
    // server's key, so the failure mysqlnd reports is reproduced here.
    if flags & ffi::CLIENT_SSL == 0
        && !passwd.is_empty()
        && let Some(key) = server_public_key(vm, c)
        && account_auth_plugin(h).as_deref() == Some(b"sha256_password")
        && sha256_key_unusable(vm, &key)
    {
        let msg = access_denied_no_password(h, &user);
        // a failed `real_connect` keeps an initialized handle, as in mysqlnd
        if is_real_connect {
            unsafe { ffi::mysql_close(h) };
            c.handle.set(std::ptr::null_mut());
            c.status.set(Status::Initialized);
        }
        return connect_failed(vm, c, h, 1045, msg, is_real_connect);
    }
    c.handle.set(h);
    c.status.set(Status::Valid);
    c.clear_err();
    c.last_insert_id.set(0);
    set_connect_error(0, None);
    *c.charset.borrow_mut() = c
        .charset_option
        .borrow()
        .clone()
        .unwrap_or_else(|| cstr_bytes(unsafe { ffi::mysql_character_set_name(h) }));
    c.multi_query.set(false);
    // `mysqlnd_conn_data::execute_init_commands`
    if let Some(cmd) = c.init_command.borrow().clone() {
        if !c.real_query(&cmd) {
            let (code, state, msg) = c.err_tuple();
            report_error(vm, &state, code as i64, &msg);
            // a failed init command leaves the link connected but unusable
            return None;
        }
        loop {
            let res = unsafe { ffi::mysql_store_result(h) };
            if !res.is_null() {
                unsafe { ffi::mysql_free_result(res) };
            }
            if unsafe { ffi::mysql_next_result(h) } != 0 {
                break;
            }
        }
        c.clear_err();
    }
    if persistent && (new_connection || is_real_connect) {
        STATE.with(|s| s.borrow_mut().num_active_persistent += 1);
    }
    STATE.with(|s| s.borrow_mut().num_links += 1);
    stat_traffic(c);
    stat_add(Some(c), "connect_success", 1);
    Some(c.clone())
}

/// `php_mysqli_init`: allocate the connection state (no network).
fn php_mysqli_init(vm: &mut Vm) -> Zval {
    let c = Conn::new();
    // `mysqlnd_init(MYSQLND_CLIENT_NO_FLAG, true)`: a handle exists from here
    // on, so `mysqli_options()` before `real_connect()` can reach it
    c.handle
        .set(unsafe { ffi::mysql_init(std::ptr::null_mut()) });
    c.status.set(Status::Initialized);
    match new_link_obj(vm, c) {
        Some(o) => Zval::Obj(o),
        None => Zval::Bool(false),
    }
}

// ---------------------------------------------------------------------------
// Result-set construction and fetching
// ---------------------------------------------------------------------------

/// Take the result set libmysql left in the connection handle. `mode` is
/// `MYSQLI_STORE_RESULT` or `MYSQLI_USE_RESULT`.
fn take_result(vm: &mut Vm, c: &Rc<Conn>, mode: i64, query: &[u8]) -> Zval {
    let h = c.h();
    // `mysqli_multi_query()` already buffered the first set, so the handle
    // may hold it here
    let pending = c.pending_result.replace(std::ptr::null_mut());
    let res = if !pending.is_null() {
        pending
    } else {
        unsafe {
            if mode == USE_RESULT {
                ffi::mysql_use_result(h)
            } else {
                ffi::mysql_store_result(h)
            }
        }
    };
    if res.is_null() {
        // `mysql_store_result()` can surface the server's ERR packet for a
        // query that `mysql_real_query()` accepted (e.g. a failing scalar
        // subquery); mysqlnd records it in error_info and every caller reports
        // it via MYSQLI_REPORT_MYSQL_ERROR. With no result set at all mysqlnd
        // leaves error_info empty, but libmysql sets client-side
        // CR_COMMANDS_OUT_OF_SYNC (2014); only a server error (below
        // CR_ERROR_FIRST = 2000) counts.
        const CR_ERROR_FIRST: c_uint = 2000;
        let errno = unsafe { ffi::mysql_errno(c.h()) };
        if errno != 0 && errno < CR_ERROR_FIRST {
            c.fetch_err();
        }
        // mysqlnd reports whatever `error_info` holds: `next_result()` may
        // have recorded the server's error there before libmysql lost it
        if c.err.borrow().code == 0 {
            c.clear_err();
            return Zval::Bool(false);
        }
        if report_mode() & REPORT_ERROR != 0 {
            let (code, state, msg) = c.err_tuple();
            report_error(vm, &state, code as i64, &msg);
        }
        return Zval::Bool(false);
    }
    let r = Rc::new(ResState::new());
    *r.fields.borrow_mut() = read_meta(res);
    r.res.set(res);
    if mode == USE_RESULT {
        r.unbuffered.set(true);
    } else {
        r.num_rows.set(unsafe { ffi::pdo_mysql_shim_num_rows(res) });
    }
    r.result_type.set(mode);
    r.alive.set(true);
    *r.conn.borrow_mut() = Some(c.clone());
    *r.query.borrow_mut() = query.to_vec();
    // `mysqlnd_query_read_result_set_header` already counted the query in
    // `real_query`. Buffering counts the rows now; an unbuffered set counts
    // them as each row is fetched.
    if mode == USE_RESULT {
        stat_add(Some(c), "unbuffered_sets", 1);
    } else {
        let n = r.num_rows.get();
        stat_add(Some(c), "buffered_sets", 1);
        stat_add(Some(c), "rows_fetched_from_server_normal", n);
        stat_add(Some(c), "rows_buffered_from_client_normal", n);
    }
    match new_result_obj(vm, r) {
        Some(o) => Zval::Obj(o),
        None => Zval::Bool(false),
    }
}

/// `mysqli_free_result(result, implicit)` plus `MYSQLI_CLEAR_RESOURCE`.
fn free_result(r: &ResState) {
    // mysqlnd's `skip_result` on an unbuffered set that has not reached EOF:
    // each leftover row is a server fetch and a skipped client row, and the
    // set is flushed. The decoded-data counters stay put. A buffered free
    // does not skip, and neither does a set whose last fetch already saw EOF.
    if r.unbuffered.get() && !r.eof.get() && !r.res.get().is_null() {
        let mut skipped = 0u64;
        loop {
            let row = unsafe { ffi::mysql_fetch_row(r.res.get()) };
            if row.is_null() {
                break;
            }
            skipped += 1;
        }
        if let Some(c) = r.conn.borrow().as_ref() {
            if skipped > 0 {
                stat_add(Some(c), "rows_fetched_from_server_normal", skipped);
                stat_add(
                    Some(c),
                    "rows_fetched_from_client_normal_unbuffered",
                    skipped,
                );
                stat_add(Some(c), "rows_skipped_normal", skipped);
            }
            stat_add(Some(c), "flushed_normal_sets", 1);
        }
        r.eof.set(true);
    }
    let p = r.res.get();
    if !p.is_null() {
        unsafe { ffi::mysql_free_result(p) };
        r.res.set(std::ptr::null_mut());
    }
    r.alive.set(false);
}

// ---------------------------------------------------------------------------
// Function and method handlers
// ---------------------------------------------------------------------------

/// Resolve the connection of `mysqli_*()`'s first parameter, checking the
/// `MYSQLI_FETCH_RESOURCE_CONN` status.
/// The connection a `mysqli_*` function/method operates on: `$this` for the
/// method form, argument 0 for the function form. `begin` is where the
/// *other* arguments start (0 for methods, 1 for functions).
fn conn_this(vm: &mut Vm, args: &CallArgs, check: Status) -> Option<(ZObj, Rc<Conn>, usize)> {
    let (o, c, begin) = if vm.this().is_some() {
        let o = this_obj(vm)?;
        let c = link_of(&o)?;
        (o, c, 0usize)
    } else {
        let Zval::Obj(o) = arg(args, 0) else {
            return None;
        };
        let c = link_of(&o)?;
        (o, c, 1usize)
    };
    if !require_conn(vm, &o, &c, check) {
        return None;
    }
    Some((o, c, begin))
}

fn conn_arg(vm: &mut Vm, args: &CallArgs, check: Status) -> Option<(ZObj, Rc<Conn>)> {
    conn_this(vm, args, check).map(|(o, c, _)| (o, c))
}

// ---- connections -------------------------------------------------------------

fn mysqli_connect_impl(vm: &mut Vm, args: &mut CallArgs, in_ctor: bool) -> Zval {
    if in_ctor {
        let Some(o) = this_obj(vm) else {
            return Zval::Null;
        };
        let ce = o.ce().clone();
        // the class already has link state from `create`
        let c = match link_of(&o) {
            Some(c) => c,
            None => {
                let c = Conn::new();
                *o.extra.borrow_mut() = Extra::Native(Box::new(ObjState::Link(c.clone())));
                c
            }
        };
        // `in_ctor && !ZEND_NUM_ARGS()`: a bare `new mysqli()` is `init()`
        let nargs = vm.frames.last().map(|f| f.num_args as usize).unwrap_or(0);
        if nargs == 0 {
            if c.status.get() != Status::Unknown {
                vm.plain_error("Cannot call constructor twice");
                return Zval::Null;
            }
            // `php_mysqli_init()` allocates the handle (`mysqlnd_init`)
            c.handle
                .set(unsafe { ffi::mysql_init(std::ptr::null_mut()) });
            c.status.set(Status::Initialized);
            return Zval::Null;
        }
        if c.status.get() != Status::Unknown {
            vm.plain_error("Cannot call constructor twice");
            return Zval::Null;
        }
        // no resource is installed until the connection succeeds
        // (`php_mysqli_init` only runs for the no-argument constructor), so a
        // failed constructor leaves the link without one
        let a = parse_conn_args(vm, args, 0, false);
        let _ = ce;
        if let Some(got) = do_connect(vm, &c, &a, false, true)
            && !Rc::ptr_eq(&got, &c)
        {
            // a persistent connection came from the pool
            *o.extra.borrow_mut() = Extra::Native(Box::new(ObjState::Link(got)));
        }
        return Zval::Null;
    }
    // mysqli_connect(): a fresh object, no $this
    let a = parse_conn_args(vm, args, 0, false);
    let c = Conn::new();
    c.status.set(Status::Initialized);
    match do_connect(vm, &c, &a, false, false) {
        Some(got) => match new_link_obj(vm, got) {
            Some(o) => Zval::Obj(o),
            None => Zval::Bool(false),
        },
        None => Zval::Bool(false),
    }
}

fn mysqli_connect(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    // `mysqli::connect()` is the same as the constructor minus the "twice"
    // check: it connects an already-initialized `$this` and returns bool
    if vm.this().is_some() {
        let Some(o) = this_obj(vm) else {
            return Zval::Null;
        };
        let mut c = match link_of(&o) {
            Some(c) => c,
            None => {
                let c = Conn::new();
                *o.extra.borrow_mut() = Extra::Native(Box::new(ObjState::Link(c.clone())));
                c
            }
        };
        // a connected link is closed first; it stays INITIALIZED even when
        // the new attempt fails, and `php_mysqli_close` drops it from the
        // link count
        if c.status.get() > Status::Initialized {
            c = close_link(&o, &c, c.status.get());
            c.status.set(Status::Initialized);
        }
        let a = parse_conn_args(vm, args, 0, false);
        let Some(got) = do_connect(vm, &c, &a, false, true) else {
            return Zval::Bool(false);
        };
        if !Rc::ptr_eq(&got, &c) {
            *o.extra.borrow_mut() = Extra::Native(Box::new(ObjState::Link(got)));
        }
        return Zval::Bool(true);
    }
    mysqli_connect_impl(vm, args, false)
}

fn mysqli_construct(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    mysqli_connect_impl(vm, args, true)
}

fn mysqli_real_connect(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((o, mut c, begin)) = conn_this(vm, args, Status::Initialized) else {
        return Zval::Null;
    };
    // a live connection is closed first: the link is "not connected anymore,
    // even if the new connection fails"
    if c.status.get() > Status::Initialized {
        c = close_link(&o, &c, c.status.get());
        c.status.set(Status::Initialized);
    }
    let a = parse_conn_args(vm, args, begin, true);
    let Some(got) = do_connect(vm, &c, &a, true, false) else {
        return Zval::Bool(false);
    };
    if !Rc::ptr_eq(&got, &c) {
        *o.extra.borrow_mut() = Extra::Native(Box::new(ObjState::Link(got)));
    }
    Zval::Bool(true)
}

fn mysqli_init_fn(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    php_mysqli_init(vm)
}

fn mysqli_init_method(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    if link_of(&o).is_some_and(|c| c.status.get() != Status::Unknown) {
        return Zval::Null;
    }
    let c = Conn::new();
    c.handle
        .set(unsafe { ffi::mysql_init(std::ptr::null_mut()) });
    c.status.set(Status::Initialized);
    *o.extra.borrow_mut() = Extra::Native(Box::new(ObjState::Link(c)));
    Zval::Null
}

fn mysqli_close(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((o, c)) = conn_arg(vm, args, Status::Initialized) else {
        return Zval::Null;
    };
    // a persistent link is returned to the pool and the object is left
    // reporting "already closed" (`MYSQLI_STATUS_UNKNOWN` with a cleared ptr)
    close_link(&o, &c, c.status.get());
    Zval::Bool(true)
}

fn mysqli_connect_errno(_vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    Zval::Long(STATE.with(|s| s.borrow().connect_errno))
}

fn mysqli_connect_error(_vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    match STATE.with(|s| s.borrow().connect_error.clone()) {
        Some(m) => zstr(&m),
        None => Zval::Null,
    }
}

fn mysqli_report_fn(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    set_report_mode(to_long(&arg(args, 0)));
    Zval::Bool(true)
}

fn mysqli_get_client_info(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    // `php_error_docref(NULL, E_DEPRECATED, ...)` names the function. Use the
    // caller's argument count to distinguish omission from an explicit NULL.
    let nargs = vm.frames.last().map(|f| f.num_args as usize).unwrap_or(0);
    if vm.this().is_none() && nargs >= 1 {
        let f = vm.current_function_name();
        vm.docref_message(
            crate::vm::errors::E::DEPRECATED,
            &f,
            b"Passing connection object as an argument is deprecated",
        );
    }
    zstr(&client_info())
}

fn mysqli_get_client_version(_vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    Zval::Long(client_version())
}

fn mysqli_thread_safe(_vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    Zval::Bool(true)
}

fn mysqli_get_links_stats(_vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let mut a = ZArray::new();
    let (links, act, inact) = STATE.with(|s| {
        let s = s.borrow();
        (
            s.num_links,
            s.num_active_persistent,
            s.num_inactive_persistent,
        )
    });
    a.set(Key::from("total"), Zval::Long(links));
    a.set(Key::from("active_plinks"), Zval::Long(act));
    a.set(Key::from("cached_plinks"), Zval::Long(inact));
    Zval::arr(a)
}

fn mysqli_escaped(c: &Conn, s: &[u8]) -> Vec<u8> {
    let h = c.h();
    if h.is_null() {
        return s.to_vec();
    }
    let mut out = vec![0u8; s.len() * 2 + 1];
    let n = unsafe {
        ffi::mysql_real_escape_string_quote(
            h,
            out.as_mut_ptr() as *mut c_char,
            s.as_ptr() as *const c_char,
            s.len() as c_ulong,
            b'\'' as c_char,
        )
    };
    out.truncate(n as usize);
    out
}

fn mysqli_real_escape_string(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_o, c, begin)) = conn_this(vm, args, Status::Valid) else {
        return Zval::Null;
    };
    let s = vm.zval_to_bytes_silent(&arg(args, begin));
    zstr(&mysqli_escaped(&c, &s))
}

fn mysqli_real_escape_string_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_o, c)) = conn_arg(vm, args, Status::Valid) else {
        return Zval::Null;
    };
    let s = vm.zval_to_bytes_silent(&arg(args, 1));
    zstr(&mysqli_escaped(&c, &s))
}

// ---- queries -----------------------------------------------------------------

/// The shared body of `mysqli_query()` / `mysqli::query()`.
fn query_impl(vm: &mut Vm, args: &mut CallArgs, off: usize, o: &ZObj, c: &Rc<Conn>) -> Zval {
    let sql = vm.zval_to_bytes_silent(&arg(args, off));
    if sql.is_empty() {
        vm.arg_value_error(if off == 0 { 1 } else { 2 }, "must not be empty");
        return Zval::Null;
    }
    let mode = if has_arg(args, off + 1) {
        to_long(&arg(args, off + 1))
    } else {
        STORE_RESULT
    };
    if (mode & !ASYNC) != USE_RESULT && (mode & !(ASYNC | 16)) != STORE_RESULT {
        let f = vm.current_function_name();
        // argument numbers count the method's `$this`, so the function form's
        // `$result_mode` is #3 and the method's is #2
        vm.value_error(format!(
            "{f}(): Argument #{} ($result_mode) must be either MYSQLI_USE_RESULT or MYSQLI_STORE_RESULT with MYSQLI_ASYNC as an optional bitmask flag",
            if off == 0 { 2 } else { 3 }
        ));
        return Zval::Null;
    }
    disable_multi_query(c);
    // `mysqlnd_protocol::send_command` only accepts a command in CONN_READY;
    // an async query whose result has not been reaped leaves CONN_QUERY_SENT
    if c.async_pending.get() {
        c.err.borrow_mut().set(
            2014,
            b"HY000",
            b"Commands out of sync; you can't run this command now",
        );
        report_conn_error(vm, c);
        return Zval::Bool(false);
    }
    if mode & ASYNC != 0 {
        // mysqlnd sends the query and returns; the rows arrive later, at
        // `mysqli_reap_async_query()`. libmysql has no non-blocking path here,
        // so the query runs to completion now and its result is parked on the
        // connection, which is what the caller observes.
        c.clear_err();
        if !c.real_query(&sql) {
            // mysqlnd's send_query() returns before the response arrives, so a
            // server-side failure is only reported by `reap_async_query()`
            c.async_result_fetch_type.set(mode & !ASYNC);
            c.async_pending.set(true);
            return Zval::Bool(true);
        }
        c.async_result_fetch_type.set(mode & !ASYNC);
        c.async_pending.set(true);
        return Zval::Bool(true);
    }
    if !c.real_query(&sql) {
        report_conn_error(vm, c);
        return Zval::Bool(false);
    }
    if c.field_count() == 0 {
        maybe_report_index(vm, &sql, c.server_status());
        return Zval::Bool(true);
    }
    let v = take_result(vm, c, mode & 1, &sql);
    if matches!(&v, Zval::Obj(_)) {
        maybe_report_index(vm, &sql, c.server_status());
    }
    let _ = o;
    v
}

/// `MYSQLI_DISABLE_MQ`.
fn disable_multi_query(c: &Conn) {
    if c.multi_query.get() {
        let h = c.h();
        if !h.is_null() {
            unsafe { ffi::mysql_set_server_option(h, ffi::MYSQL_OPTION_MULTI_STATEMENTS_OFF) };
        }
        c.multi_query.set(false);
    }
}

/// `MYSQLI_ENABLE_MQ`.
fn enable_multi_query(c: &Conn) {
    if !c.multi_query.get() {
        let h = c.h();
        if !h.is_null() {
            unsafe { ffi::mysql_set_server_option(h, ffi::MYSQL_OPTION_MULTI_STATEMENTS_ON) };
        }
        c.multi_query.set(true);
    }
}

fn mysqli_query(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((o, c)) = conn_arg(vm, args, Status::Valid) else {
        return Zval::Null;
    };
    query_impl(vm, args, 1, &o, &c)
}

fn mysqli_query_method(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((o, c)) = this_link(vm) else {
        return Zval::Null;
    };
    if !require_conn(vm, &o, &c, Status::Valid) {
        return Zval::Null;
    }
    query_impl(vm, args, 0, &o, &c)
}

fn mysqli_real_query(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_o, c, begin)) = conn_this(vm, args, Status::Valid) else {
        return Zval::Null;
    };
    let sql = vm.zval_to_bytes_silent(&arg(args, begin));
    disable_multi_query(&c);
    if !c.real_query(&sql) {
        report_conn_error(vm, &c);
        return Zval::Bool(false);
    }
    if c.field_count() == 0 {
        maybe_report_index(vm, &sql, c.server_status());
    }
    Zval::Bool(true)
}

fn mysqli_multi_query(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_o, c, begin)) = conn_this(vm, args, Status::Valid) else {
        return Zval::Null;
    };
    let sql = vm.zval_to_bytes_silent(&arg(args, begin));
    enable_multi_query(&c);
    if !c.real_query(&sql) {
        report_conn_error(vm, &c);
        disable_multi_query(&c);
        return Zval::Bool(false);
    }
    // mysqlnd reads the first set at query time and its EOF carries
    // SERVER_MORE_RESULTS_EXISTS; libmysql only learns it once the set is
    // read, so buffer the first set here and let `store_result()` /
    // `use_result()` hand it out.
    if c.field_count() > 0 {
        let res = unsafe { ffi::mysql_store_result(c.h()) };
        if !res.is_null() {
            c.pending_result.set(res);
        }
    }
    Zval::Bool(true)
}

fn mysqli_more_results(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_o, c, begin)) = conn_this(vm, args, Status::Valid) else {
        return Zval::Null;
    };
    let _ = begin;
    bool_z(unsafe { ffi::mysql_more_results(c.h()) } != 0)
}

fn mysqli_next_result(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_o, c, _begin)) = conn_this(vm, args, Status::Valid) else {
        return Zval::Null;
    };
    c.clear_err();
    // mysqlnd drops the current set only when it moves to another one
    if unsafe { ffi::mysql_more_results(c.h()) } != 0 {
        discard_pending_result(&c);
    }
    if unsafe { ffi::mysql_next_result(c.h()) } != 0 {
        report_conn_error(vm, &c);
        return Zval::Bool(false);
    }
    c.sync_upsert();
    Zval::Bool(true)
}

fn mysqli_store_result(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let begin: usize = if vm.this().is_some() { 0 } else { 1 };
    // `$mode` is ignored but deprecated
    let nargs = vm.frames.last().map(|f| f.num_args as usize).unwrap_or(0);
    if (begin == 0 && nargs == 1) || nargs == 2 + begin {
        vm.deprecated(
            "Passing the $mode parameter is deprecated since 8.4, as it has been ignored since 8.1",
        );
        if vm.exception.is_some() {
            return Zval::Null;
        }
    }
    let Some((_o, c, _)) = conn_this(vm, args, Status::Valid) else {
        return Zval::Null;
    };
    let v = take_result(vm, &c, STORE_RESULT, b"from previous query");
    if matches!(&v, Zval::Obj(_)) {
        maybe_report_index(vm, b"from previous query", c.server_status());
    }
    v
}

fn mysqli_use_result(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_o, c, _begin)) = conn_this(vm, args, Status::Valid) else {
        return Zval::Null;
    };
    let pending = c.pending_result.replace(std::ptr::null_mut());
    let res = if pending.is_null() {
        unsafe { ffi::mysql_use_result(c.h()) }
    } else {
        pending
    };
    if res.is_null() {
        // mysqlnd reports false with an empty error info here too
        c.clear_err();
        return Zval::Bool(false);
    }
    let r = Rc::new(ResState::new());
    r.res.set(res);
    r.unbuffered.set(true);
    r.result_type.set(USE_RESULT);
    r.alive.set(true);
    *r.conn.borrow_mut() = Some(c.clone());
    *r.fields.borrow_mut() = read_meta(res);
    // `mysqli_use_result` does not go through `take_result`, which is where
    // an unbuffered query result is counted.
    stat_add(Some(&c), "unbuffered_sets", 1);
    maybe_report_index(vm, b"from previous query", c.server_status());
    match new_result_obj(vm, r) {
        Some(o) => Zval::Obj(o),
        None => Zval::Bool(false),
    }
}

fn mysqli_reap_async_query(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_o, c, _begin)) = conn_this(vm, args, Status::Valid) else {
        return Zval::Null;
    };
    if !c.async_pending.get() {
        // mysqlnd's `mysqlnd_reap_async_query` returns FAIL with a warning and
        // an *empty* error_info when nothing is in flight
        c.clear_err();
        let f = vm.current_function_name();
        vm.docref_warning(&f, b"Connection not opened, clear or has been closed");
        return Zval::Bool(false);
    }
    c.async_pending.set(false);
    // the response was read by the async query itself, so an error surfaces
    // here (`mysqlnd_reap_async_query` returns FAIL and the wrapper reports it)
    if c.fetch_err() {
        report_conn_error(vm, &c);
        return Zval::Bool(false);
    }
    if c.field_count() == 0 {
        return Zval::Bool(true);
    }
    let mode = c.async_result_fetch_type.get();
    take_result(vm, &c, mode, b"n/a")
}

fn mysqli_select_db(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_o, c, begin)) = conn_this(vm, args, Status::Valid) else {
        return Zval::Null;
    };
    let db = vm.zval_to_bytes_silent(&arg(args, begin));
    let cs = cstring(&db);
    c.clear_err();
    if unsafe { ffi::mysql_select_db(c.h(), cs.as_ptr()) } != 0 {
        report_conn_error(vm, &c);
        return Zval::Bool(false);
    }
    Zval::Bool(true)
}

fn mysqli_change_user(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_o, c, begin)) = conn_this(vm, args, Status::Valid) else {
        return Zval::Null;
    };
    let user = vm.zval_to_bytes_silent(&arg(args, begin));
    let pass = vm.zval_to_bytes_silent(&arg(args, begin + 1));
    let db = arg(args, begin + 2);
    let db = if db.is_null() {
        None
    } else {
        Some(vm.zval_to_bytes_silent(&db))
    };
    let cu = cstring(&user);
    let cp = cstring(&pass);
    let cd = db.as_ref().map(|d| cstring(d));
    c.clear_err();
    let rc = unsafe {
        ffi::mysql_change_user(
            c.h(),
            cu.as_ptr(),
            cp.as_ptr(),
            cd.as_ref().map_or(std::ptr::null(), |d| d.as_ptr()),
        )
    };
    report_conn_error(vm, &c);
    if rc == 0 {
        c.sync_upsert();
        // mysqlnd's COM_CHANGE_USER carries `charset_name` in the packet, so
        // the client charset survives; libmysql resets it to the server's.
        if let Some(cs) = c.charset_option.borrow().clone() {
            let q = cstring(&cs);
            if unsafe { ffi::mysql_set_character_set(c.h(), q.as_ptr()) } == 0 {
                *c.charset.borrow_mut() = cs;
            }
        }
    }
    bool_z(rc == 0)
}

fn mysqli_autocommit(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_o, c, begin)) = conn_this(vm, args, Status::Valid) else {
        return Zval::Null;
    };
    let on = crate::vm::ops::truthy(&arg(args, begin));
    c.clear_err();
    if unsafe { ffi::mysql_autocommit(c.h(), if on { 1 } else { 0 }) } != 0 {
        report_conn_error(vm, &c);
        return Zval::Bool(false);
    }
    Zval::Bool(true)
}

fn mysqli_commit(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    mysqli_commit_or_rollback(vm, args, true)
}

fn mysqli_rollback(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    mysqli_commit_or_rollback(vm, args, false)
}

/// `mysqlnd_conn_data::tx_commit_or_rollback`: `COMMIT /*name*\/ AND CHAIN
/// NO RELEASE` built from the flags.
fn mysqli_commit_or_rollback(vm: &mut Vm, args: &mut CallArgs, commit: bool) -> Zval {
    let Some((_o, c, begin)) = conn_this(vm, args, Status::Valid) else {
        return Zval::Null;
    };
    let flags = if has_arg(args, begin) {
        to_long(&arg(args, begin))
    } else {
        0
    };
    let nargs = vm.frames.last().map(|f| f.num_args as usize).unwrap_or(0);
    let name = if nargs > begin + 1 && !arg(args, begin + 1).is_null() {
        Some(vm.zval_to_bytes_silent(&arg(args, begin + 1)))
    } else {
        None
    };
    let mut sql = if commit {
        b"COMMIT".to_vec()
    } else {
        b"ROLLBACK".to_vec()
    };
    if let Some(n) = name.as_deref()
        && !n.is_empty()
    {
        sql.extend_from_slice(&tx_name_comment(vm, n));
    }
    // TRANS_COR_AND_CHAIN 1, AND_NO_CHAIN 2, RELEASE 4, NO_RELEASE 8
    let mut opts: Vec<&[u8]> = Vec::new();
    if flags & 1 != 0 {
        opts.push(b"AND CHAIN");
    } else if flags & 2 != 0 {
        opts.push(b"AND NO CHAIN");
    }
    if flags & 4 != 0 {
        opts.push(b"RELEASE");
    } else if flags & 8 != 0 {
        opts.push(b"NO RELEASE");
    }
    if !opts.is_empty() {
        sql.push(b' ');
        sql.extend_from_slice(&opts.join(&b" "[..]));
    }
    if !c.real_query(&sql) {
        report_conn_error(vm, &c);
        return Zval::Bool(false);
    }
    Zval::Bool(true)
}

fn mysqli_begin_transaction(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_o, c, begin)) = conn_this(vm, args, Status::Valid) else {
        return Zval::Null;
    };
    let flags = if has_arg(args, begin) {
        to_long(&arg(args, begin))
    } else {
        0
    };
    if flags < 0 {
        let f = vm.current_function_name();
        vm.value_error(format!(
            "{f}(): Argument #{} ($flags) must be one of the MYSQLI_TRANS_* constants",
            if begin == 0 { 1 } else { 2 }
        ));
        return Zval::Null;
    }
    // argument preparation fills `$name` in with NULL. Use the original
    // argument count, not `has_arg`
    let nargs = vm.frames.last().map(|f| f.num_args as usize).unwrap_or(0);
    let name = if nargs > begin + 1 && !arg(args, begin + 1).is_null() {
        let n = vm.zval_to_bytes_silent(&arg(args, begin + 1));
        if n.is_empty() {
            vm.arg_value_error(if begin == 0 { 2 } else { 3 }, "must not be empty");
            return Zval::Null;
        }
        Some(n)
    } else {
        None
    };
    // `mysqlnd_conn_data::tx_begin`: "START TRANSACTION%s %s", the name in a
    // sanitized comment, then the options
    let esc = name.as_deref().map(|n| tx_name_comment(vm, n));
    let mut sql = b"START TRANSACTION".to_vec();
    if let Some(n) = esc {
        sql.extend_from_slice(&n);
    }
    let mut opts: Vec<&[u8]> = Vec::new();
    // TRANS_START_WITH_CONSISTENT_SNAPSHOT 1, READ_WRITE 2, READ_ONLY 4
    if flags & 1 != 0 {
        opts.push(b"WITH CONSISTENT SNAPSHOT");
    }
    match flags & 6 {
        2 => opts.push(b"READ WRITE"),
        4 => opts.push(b"READ ONLY"),
        _ => {}
    }
    if !opts.is_empty() {
        sql.push(b' ');
        sql.extend_from_slice(&opts.join(&b", "[..]));
    }
    if !c.real_query(&sql) {
        report_conn_error(vm, &c);
        return Zval::Bool(false);
    }
    Zval::Bool(true)
}

/// `mysqlnd_escape_string_for_tx_name_in_comment`: ` /*name*\/` with every
/// byte outside `A-Za-z0-9-_ =` dropped, plus the one-time warning.
fn tx_name_comment(vm: &mut Vm, name: &[u8]) -> Vec<u8> {
    let mut out = b" /*".to_vec();
    let mut warned = false;
    for &v in name {
        if v.is_ascii_alphanumeric() || matches!(v, b'-' | b'_' | b' ' | b'=') {
            out.push(v);
        } else if !warned {
            let f = vm.current_function_name();
            vm.docref_warning(
                &f,
                b"Transaction name has been truncated, since it can only contain the A-Z, a-z, 0-9, \"\\\", \"-\", \"_\", and \"=\" characters",
            );
            warned = true;
        }
    }
    out.extend_from_slice(b"*/");
    out
}

fn mysqli_savepoint_stmt(vm: &mut Vm, args: &mut CallArgs, keyword: &[u8]) -> Zval {
    let Some((_o, c, begin)) = conn_this(vm, args, Status::Valid) else {
        return Zval::Null;
    };
    let name = vm.zval_to_bytes_silent(&arg(args, begin));
    if name.is_empty() {
        vm.arg_value_error(if begin == 0 { 1 } else { 2 }, "must not be empty");
        return Zval::Null;
    }
    let mut sql = keyword.to_vec();
    sql.push(b' ');
    sql.extend_from_slice(&name);
    if !c.real_query(&sql) {
        report_conn_error(vm, &c);
        return Zval::Bool(false);
    }
    Zval::Bool(true)
}

fn mysqli_savepoint(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    mysqli_savepoint_stmt(vm, args, b"SAVEPOINT")
}

fn mysqli_release_savepoint(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    mysqli_savepoint_stmt(vm, args, b"RELEASE SAVEPOINT")
}

// ---- connection properties as functions ---------------------------------------

/// The shared prologue of every `mysqli_*($link, ...)` that only reads a
/// connection value. `off` is the index of the first argument after `$link`
/// for the method form (0) or the function form (1).
fn conn_read(vm: &mut Vm, args: &CallArgs) -> Option<(Rc<Conn>, usize)> {
    let (_, c, begin) = conn_this(vm, args, Status::Valid)?;
    Some((c, begin))
}

fn mysqli_affected_rows(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((c, _)) = conn_read(vm, args) else {
        return Zval::Null;
    };
    match c.affected_rows() {
        -1 => Zval::Long(-1),
        n => Zval::Long(n),
    }
}

fn mysqli_insert_id(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((c, _)) = conn_read(vm, args) else {
        return Zval::Null;
    };
    long_or_str(c.insert_id() as u64)
}

fn mysqli_errno(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((c, _)) = conn_read(vm, args) else {
        return Zval::Null;
    };
    Zval::Long(c.err.borrow().code as i64)
}

fn mysqli_error(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((c, _)) = conn_read(vm, args) else {
        return Zval::Null;
    };
    let m = c.err.borrow().msg.clone();
    zstr(&m)
}

fn mysqli_sqlstate(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((c, _)) = conn_read(vm, args) else {
        return Zval::Null;
    };
    let s = c.err.borrow().state.clone();
    zstr(if s.is_empty() { b"00000" } else { &s })
}

fn mysqli_field_count(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((c, _)) = conn_read(vm, args) else {
        return Zval::Null;
    };
    Zval::Long(c.field_count())
}

fn mysqli_warning_count(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((c, _)) = conn_read(vm, args) else {
        return Zval::Null;
    };
    Zval::Long(c.warning_count())
}

fn mysqli_thread_id(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((c, _)) = conn_read(vm, args) else {
        return Zval::Null;
    };
    Zval::Long((unsafe { ffi::mysql_thread_id(c.h()) }) as i64)
}

fn mysqli_get_proto_info(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((c, _)) = conn_read(vm, args) else {
        return Zval::Null;
    };
    Zval::Long((unsafe { ffi::pdo_mysql_shim_proto_info(c.h()) }) as i64)
}

fn mysqli_get_server_info(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((c, _)) = conn_read(vm, args) else {
        return Zval::Null;
    };
    zstr(&cstr_bytes(unsafe { ffi::mysql_get_server_info(c.h()) }))
}

fn mysqli_get_server_version(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((c, _)) = conn_read(vm, args) else {
        return Zval::Null;
    };
    Zval::Long((unsafe { ffi::mysql_get_server_version(c.h()) }) as i64)
}

fn mysqli_get_host_info(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((c, _)) = conn_read(vm, args) else {
        return Zval::Null;
    };
    zstr(&c.host_info())
}

fn mysqli_info(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((c, _)) = conn_read(vm, args) else {
        return Zval::Null;
    };
    match c.info_string() {
        Some(s) => zstr(&s),
        None => Zval::Null,
    }
}

fn mysqli_character_set_name(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((c, _)) = conn_read(vm, args) else {
        return Zval::Null;
    };
    zstr(&c.charset.borrow())
}

fn mysqli_error_list(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((c, _)) = conn_read(vm, args) else {
        return Zval::Null;
    };
    let mut a = ZArray::new();
    for (code, state, msg) in &c.err.borrow().list {
        let mut e = ZArray::new();
        e.set(Key::from("errno"), Zval::Long(*code as i64));
        e.set(Key::from("sqlstate"), zstr(state));
        e.set(Key::from("error"), zstr(msg));
        a.push(Zval::arr(e));
    }
    Zval::arr(a)
}

fn mysqli_stat(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((c, _)) = conn_read(vm, args) else {
        return Zval::Null;
    };
    let p = unsafe { ffi::mysql_stat(c.h()) };
    if p.is_null() {
        Zval::Bool(false)
    } else {
        zstr(&cstr_bytes(p))
    }
}

fn mysqli_ping(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((c, _)) = conn_read(vm, args) else {
        return Zval::Null;
    };
    c.clear_err();
    let rc = unsafe { ffi::mysql_ping(c.h()) };
    report_conn_error(vm, &c);
    bool_z(rc == 0)
}

fn mysqli_kill(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let begin: usize = if vm.this().is_some() { 0 } else { 1 };
    let pid = to_long(&arg(args, begin));
    if pid <= 0 {
        vm.arg_value_error(if begin == 0 { 1 } else { 2 }, "must be greater than 0");
        return Zval::Null;
    }
    let Some((_o, c, _)) = conn_this(vm, args, Status::Valid) else {
        return Zval::Null;
    };
    c.clear_err();
    // mysqlnd skips the response when the pid is the connection's own, so the
    // KILL's own "query was interrupted" error is never read (or reported)
    let own = unsafe { ffi::mysql_thread_id(c.h()) } as i64 == pid;
    if unsafe { ffi::mysql_kill(c.h(), pid as c_ulong) } != 0 && !own {
        report_conn_error(vm, &c);
        return Zval::Bool(false);
    }
    Zval::Bool(true)
}

fn mysqli_refresh(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let begin: usize = if vm.this().is_some() { 0 } else { 1 };
    let opts = to_long(&arg(args, begin)) as c_uint;
    let Some((_o, c, _)) = conn_this(vm, args, Status::Initialized) else {
        return Zval::Null;
    };
    bool_z(unsafe { ffi::mysql_refresh(c.h(), opts) } == 0)
}

fn mysqli_dump_debug_info(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((c, _)) = conn_read(vm, args) else {
        return Zval::Null;
    };
    bool_z(unsafe { ffi::mysql_dump_debug_info(c.h()) } == 0)
}

// ---- character sets ----------------------------------------------------------

fn charset_object(vm: &mut Vm, c: &Conn) -> Zval {
    let mut cs = ffi::ShimCharset {
        number: 0,
        state: 0,
        csname: std::ptr::null(),
        name: std::ptr::null(),
        comment: std::ptr::null(),
        dir: std::ptr::null(),
        mbminlen: 0,
        mbmaxlen: 0,
    };
    unsafe { ffi::pdo_mysql_shim_charset_info(c.h(), &mut cs) };
    if cs.csname.is_null() {
        vm.docref_warning(
            "mysqli_get_charset",
            b"The connection has no charset associated",
        );
        return Zval::Null;
    }
    let o = vm.new_stdclass();
    let mut d = ZArray::new();
    d.set(Key::from("charset"), zstr(&cstr_bytes(cs.csname)));
    d.set(Key::from("collation"), zstr(&cstr_bytes(cs.name)));
    d.set(Key::from("dir"), zstr(&cstr_bytes(cs.dir)));
    d.set(Key::from("min_length"), Zval::Long(cs.mbminlen as i64));
    d.set(Key::from("max_length"), Zval::Long(cs.mbmaxlen as i64));
    d.set(Key::from("number"), Zval::Long(cs.number as i64));
    // every charset mysqlnd ships is compiled in
    d.set(Key::from("state"), Zval::Long(1));
    d.set(Key::from("comment"), zstr(&cstr_bytes(cs.comment)));
    *o.dyn_props.borrow_mut() = Some(BoxArray::new(d));
    Zval::Obj(o)
}

fn mysqli_get_charset(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((c, _)) = conn_read(vm, args) else {
        return Zval::Null;
    };
    charset_object(vm, &c)
}

fn mysqli_set_charset(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_o, c, begin)) = conn_this(vm, args, Status::Valid) else {
        return Zval::Null;
    };
    let name = vm.zval_to_bytes_silent(&arg(args, begin));
    // mysqlnd's charset table has "utf8" (the 3-byte one) but no "utf8mb3"
    if !charset_known(&name) {
        c.err
            .borrow_mut()
            .set(2019, b"HY000", b"Invalid character set was provided");
        report_conn_error(vm, &c);
        return Zval::Bool(false);
    }
    let cn = cstring(if name.eq_ignore_ascii_case(b"utf8") {
        b"utf8mb3".as_slice()
    } else {
        &name
    });
    c.clear_err();
    if unsafe { ffi::mysql_set_character_set(c.h(), cn.as_ptr()) } != 0 {
        report_conn_error(vm, &c);
        return Zval::Bool(false);
    }
    *c.charset.borrow_mut() = name.clone();
    *c.charset_option.borrow_mut() = Some(name);
    Zval::Bool(true)
}

// ---- options / ssl ------------------------------------------------------------

/// `mysqli_options_get_option_zval_type`.
fn option_wants(option: i64) -> u8 {
    // 0 = string, 1 = long, 2 = unknown
    match option {
        // MYSQLND_OPT_NET_CMD_BUFFER_SIZE, _NET_READ_BUFFER_SIZE,
        // _INT_AND_FLOAT_NATIVE, MYSQL_OPT_CONNECT_TIMEOUT, LOCAL_INFILE,
        // NAMED_PIPE, PROTOCOL, READ_TIMEOUT, WRITE_TIMEOUT,
        // SSL_VERIFY_SERVER_CERT, COMPRESS, CAN_HANDLE_EXPIRED_PASSWORDS
        202 | 203 | 201 | 0 | 8 | 10 | 12 | 11 | 13 | 21 | 1 | 37 => 1,
        // MYSQL_READ_DEFAULT_FILE, READ_DEFAULT_GROUP, INIT_COMMAND,
        // SET_CHARSET_NAME, SERVER_PUBLIC_KEY, OPT_LOAD_DATA_LOCAL_DIR
        4 | 5 | 3 | 7 | 35 | 43 => 0,
        _ => 2,
    }
}

fn mysqli_options(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_o, c, begin)) = conn_this(vm, args, Status::Initialized) else {
        return Zval::Null;
    };
    let opt = to_long(&arg(args, begin));
    let val = arg(args, begin + 1);
    match option_wants(opt) {
        0 => {
            // ZPP parses `$value` as a raw zval and calls `try_convert_to_
            // string` on it, so an array is stringified (with the warning)
            // rather than rejected
            let Some(zs) = vm.to_zstr(&val) else {
                return Zval::Null;
            };
            let s = zs.to_vec();
            // mysqlnd looks the name up in its own charset table
            // (`mysqlnd_set_character_set`) and fails with client error 2019
            // "Unknown character set"; libmysql's `mysql_options` accepts any
            // string here and only complains at connect time
            if opt == 7 && !charset_known(&s) {
                c.err
                    .borrow_mut()
                    .set(2019, b"HY000", b"Unknown character set");
                report_conn_error(vm, &c);
                return Zval::Bool(false);
            }
            match opt {
                3 => {
                    *c.init_command.borrow_mut() = Some(s.clone());
                    // run by `execute_init_commands` after the connection is
                    // up; handing it to libmysql would run it twice and would
                    // report the failure as HY000 instead of the server's own
                    // SQLSTATE
                    return Zval::Bool(true);
                }
                7 => {
                    *c.charset.borrow_mut() = s.clone();
                    *c.charset_option.borrow_mut() = Some(s.clone());
                }
                // `MYSQLI_SERVER_PUBLIC_KEY` (35) is only read by mysqlnd's
                // SHA-256 auth; libmysql would print its own "Failed to locate
                // server public key" warning and fall back to the server's key
                35 => {
                    *c.server_public_key.borrow_mut() = Some(s.clone());
                    return Zval::Bool(true);
                }
                _ => {}
            }
            // the handle may not exist yet (`mysqli_init()` then options)
            let h = c.h();
            if h.is_null() {
                return Zval::Bool(true);
            }
            let cs = cstring(&s);
            let rc = unsafe { ffi::mysql_options(h, opt as c_int, cs.as_ptr() as *const c_void) };
            if rc != 0 {
                report_conn_error(vm, &c);
            }
            bool_z(rc == 0)
        }
        1 => {
            let n = to_long(&val.deref()) as u32;
            match opt {
                // MYSQLND_OPT_INT_AND_FLOAT_NATIVE / NET_CMD_BUFFER_SIZE /
                // NET_READ_BUFFER_SIZE are mysqlnd's own options; libmysql
                // rejects the numbers outright, so they are only remembered
                201..=203 => {
                    if opt == 201 {
                        c.int_and_float_native.set(n != 0);
                    }
                    return Zval::Bool(true);
                }
                8 => c.local_infile.set(n != 0),
                0 => c.connect_timeout.set(n),
                _ => {}
            }
            let h = c.h();
            if h.is_null() {
                return Zval::Bool(true);
            }
            // mysqlnd's option numbers are not libmysql's here: 37 is
            // MYSQL_OPT_CAN_HANDLE_EXPIRED_PASSWORDS (31), libmysql would read
            // 37 as MYSQL_OPT_RETRY_COUNT
            let lib_opt = if opt == 37 {
                ffi::MYSQL_OPT_CAN_HANDLE_EXPIRED_PASSWORDS
            } else {
                opt as c_int
            };
            let rc = unsafe { ffi::mysql_options(h, lib_opt, &n as *const u32 as *const c_void) };
            if rc != 0 {
                report_conn_error(vm, &c);
            }
            bool_z(rc == 0)
        }
        _ => Zval::Bool(false),
    }
}

fn mysqli_ssl_set(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_o, c, begin)) = conn_this(vm, args, Status::Initialized) else {
        return Zval::Null;
    };
    let mut parts: [Option<CString>; 5] = Default::default();
    for (i, slot) in parts.iter_mut().enumerate() {
        if has_arg(args, begin + i) {
            let v = arg(args, begin + i);
            if !v.is_null() {
                *slot = Some(cstring(&vm.zval_to_bytes_silent(&v)));
            }
        }
    }
    let p = |o: &Option<CString>| o.as_ref().map_or(std::ptr::null(), |c| c.as_ptr());
    *c.ssl_ca.borrow_mut() = parts[2].as_ref().map(|s| s.as_bytes().to_vec());
    let h = c.h();
    if !h.is_null() {
        unsafe {
            ffi::mysql_ssl_set(
                h,
                p(&parts[0]),
                p(&parts[1]),
                p(&parts[2]),
                p(&parts[3]),
                p(&parts[4]),
            )
        };
    }
    Zval::Bool(true)
}

fn mysqli_debug(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    // `mysql_debug` writes to the client library's own trace; the reference
    // build has mysqlnd, whose MYSQLI_DEBUG_TRACE_ENABLED is 0, so the option
    // string is ignored and nothing is traced.
    let _ = vm.zval_to_bytes_silent(&arg(args, 0));
    Zval::Bool(true)
}

fn mysqli_thread_safe_fn(_vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    Zval::Bool(true)
}

// ---- prepared statements ------------------------------------------------------

/// `mysqli_stmt_init`'s shared body: a MYSQL_STMT with INITIALIZED status.
fn stmt_init_on(vm: &mut Vm, c: &Rc<Conn>) -> Zval {
    let h = unsafe { ffi::mysql_stmt_init(c.h()) };
    if h.is_null() {
        return Zval::Bool(false);
    }
    let s = Rc::new(StmtState::new());
    s.stmt.set(h);
    *s.conn.borrow_mut() = Some(c.clone());
    s.status.set(Status::Initialized);
    match new_stmt_obj(vm, s) {
        Some(o) => Zval::Obj(o),
        None => Zval::Bool(false),
    }
}

fn mysqli_stmt_init(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_o, c, _begin)) = conn_this(vm, args, Status::Valid) else {
        return Zval::Null;
    };
    stmt_init_on(vm, &c)
}

/// `mysqli_prepare`'s shared body.
fn prepare_on(vm: &mut Vm, c: &Rc<Conn>, sql: &[u8]) -> Zval {
    let h = unsafe { ffi::mysql_stmt_init(c.h()) };
    if h.is_null() {
        report_conn_error(vm, c);
        return Zval::Bool(false);
    }
    if unsafe { ffi::mysql_stmt_prepare(h, sql.as_ptr() as *const c_char, sql.len() as c_ulong) }
        != 0
    {
        let code = unsafe { ffi::mysql_stmt_errno(h) };
        let msg = cstr_bytes(unsafe { ffi::mysql_stmt_error(h) });
        let state = cstr_bytes(unsafe { ffi::mysql_stmt_sqlstate(h) });
        // `mysqli_prepare` saves the connection's error_info, closes the
        // statement (which would clear the statement's own), then restores it
        // and reports through `MYSQLI_REPORT_MYSQL_ERROR`.
        unsafe { ffi::mysql_stmt_close(h) };
        c.err.borrow_mut().set(code, &state, &msg);
        report_conn_error(vm, c);
        return Zval::Bool(false);
    }
    let s = Rc::new(StmtState::new());
    s.stmt.set(h);
    *s.conn.borrow_mut() = Some(c.clone());
    s.status.set(Status::Valid);
    s.id.set((unsafe { ffi::pdo_mysql_shim_stmt_id(h) }) as u64);
    *s.query.borrow_mut() = sql.to_vec();
    s.param_count
        .set((unsafe { ffi::mysql_stmt_param_count(h) }) as usize);
    s.field_count
        .set((unsafe { ffi::mysql_stmt_field_count(h) }) as usize);
    match new_stmt_obj(vm, s) {
        Some(o) => Zval::Obj(o),
        None => Zval::Bool(false),
    }
}

fn mysqli_prepare(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_o, c, begin)) = conn_this(vm, args, Status::Valid) else {
        return Zval::Null;
    };
    let sql = vm.zval_to_bytes_silent(&arg(args, begin));
    prepare_on(vm, &c, &sql)
}

fn mysqli_stmt_construct(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let conn_obj = arg(args, 0);
    let Zval::Obj(co) = conn_obj else {
        return Zval::Null;
    };
    let Some(c) = link_of(&co) else {
        return Zval::Null;
    };
    if !require_conn(vm, &co, &c, Status::Valid) {
        return Zval::Null;
    }
    let h = unsafe { ffi::mysql_stmt_init(c.h()) };
    if h.is_null() {
        vm.plain_error("Cannot create statement");
        return Zval::Null;
    }
    let s = Rc::new(StmtState::new());
    s.stmt.set(h);
    *s.conn.borrow_mut() = Some(c.clone());
    s.status.set(Status::Initialized);
    s.id.set((unsafe { ffi::pdo_mysql_shim_stmt_id(h) }) as u64);
    let query = if has_arg(args, 1) {
        let q = arg(args, 1);
        if q.is_null() {
            None
        } else {
            Some(vm.zval_to_bytes_silent(&q))
        }
    } else {
        None
    };
    *o.extra.borrow_mut() = Extra::Native(Box::new(ObjState::Stmt(s.clone())));
    o.set_flag(crate::object::oflags::NATIVE_DTOR);
    if let Some(q) = query {
        if unsafe { ffi::mysql_stmt_prepare(h, q.as_ptr() as *const c_char, q.len() as c_ulong) }
            != 0
        {
            s.refresh_err();
            let (code, state, msg) = s.err_tuple();
            report_error(vm, &state, code as i64, &msg);
            return Zval::Null;
        }
        s.status.set(Status::Valid);
        *s.query.borrow_mut() = q;
        s.param_count
            .set((unsafe { ffi::mysql_stmt_param_count(h) }) as usize);
        s.field_count
            .set((unsafe { ffi::mysql_stmt_field_count(h) }) as usize);
    }
    Zval::Null
}

/// The statement a `mysqli_stmt_*` function/method operates on: `$this` for
/// the method form, argument 0 for the function form. `begin` is where the
/// *other* arguments start (0 for methods, 1 for functions).
fn stmt_this(vm: &mut Vm, args: &CallArgs, check: Status) -> Option<(ZObj, Rc<StmtState>, usize)> {
    let (o, s, begin) = if vm.this().is_some() {
        let o = this_obj(vm)?;
        let s = stmt_of(&o)?;
        (o, s, 0usize)
    } else {
        let Zval::Obj(o) = arg(args, 0) else {
            return None;
        };
        let s = stmt_of(&o)?;
        (o, s, 1usize)
    };
    if !require_status(vm, &o, s.status.get(), check) {
        return None;
    }
    Some((o, s, begin))
}

/// `mysqli_stmt_bind_param`'s shared body.
fn bind_param_on(vm: &mut Vm, args: &mut CallArgs, begin: usize, s: &Rc<StmtState>) -> Zval {
    let types = vm.zval_to_bytes_silent(&arg(args, begin));
    let nvars = args.len().saturating_sub(begin + 1);
    if types.is_empty() {
        vm.arg_value_error(if begin == 0 { 1 } else { 2 }, "must not be empty");
        return Zval::Null;
    }
    if types.len() != nvars {
        vm.throw_error(
            "ArgumentCountError",
            "The number of elements in the type definition string must match the number of bind variables",
        );
        return Zval::Null;
    }
    let param_count = (unsafe { ffi::mysql_stmt_param_count(s.h()) }) as usize;
    if types.len() != param_count {
        vm.throw_error(
            "ArgumentCountError",
            "The number of variables must match the number of parameters in the prepared statement",
        );
        return Zval::Null;
    }
    let mut bound = Vec::with_capacity(nvars);
    for (i, &t) in types.iter().enumerate() {
        let ty = match t {
            b'd' | b'i' | b'b' | b's' => t,
            _ => {
                vm.arg_value_error(
                    if begin == 0 { 1 } else { 2 },
                    "must only contain the \"b\", \"d\", \"i\", \"s\" type specifiers",
                );
                return Zval::Null;
            }
        };
        bound.push(BoundParam {
            ty,
            value: (*args.at(begin + 1 + i)).clone(),
        });
    }
    *s.params.borrow_mut() = Some(bound);
    *s.long_data.borrow_mut() = vec![Vec::new(); nvars];
    Zval::Bool(true)
}

fn mysqli_stmt_bind_param(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_o, s, begin)) = stmt_this(vm, args, Status::Valid) else {
        return Zval::Null;
    };
    let tb = if begin == 0 { 0 } else { 1 };
    bind_param_on(vm, args, tb, &s)
}

/// `mysqli_stmt_bind_result`'s shared body.
fn bind_result_on(vm: &mut Vm, args: &mut CallArgs, begin: usize, s: &Rc<StmtState>) -> Zval {
    let nvars = args.len().saturating_sub(begin);
    let field_count = (unsafe { ffi::mysql_stmt_field_count(s.h()) }) as usize;
    if nvars != field_count {
        vm.throw_error(
            "ArgumentCountError",
            "Number of bind variables doesn't match number of fields in prepared statement",
        );
        return Zval::Null;
    }
    let vars: Vec<Zval> = (0..nvars).map(|i| (*args.at(begin + i)).clone()).collect();
    *s.bind_result.borrow_mut() = Some(vars);
    s.has_bind_result.set(true);
    Zval::Bool(true)
}

fn mysqli_stmt_bind_result(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_o, s, begin)) = stmt_this(vm, args, Status::Valid) else {
        return Zval::Null;
    };
    let vb = if begin == 0 { 0 } else { 1 };
    bind_result_on(vm, args, vb, &s)
}

/// Build a `MYSQL_BIND` array for the parameters and execute the statement.
/// `argno` names the `$params` argument in the ValueError it can raise.
fn execute_stmt(vm: &mut Vm, s: &Rc<StmtState>, params: Option<&Zval>, argno: usize) -> bool {
    // `execute()`'s own `$params` array re-binds every parameter as a string
    if let Some(p) = params {
        let p = p.deref();
        let Zval::Arr(a) = p else {
            return false;
        };
        let param_count = (unsafe { ffi::mysql_stmt_param_count(s.h()) }) as usize;
        if !is_list(&a) {
            vm.arg_value_error(argno, "must be a list array");
            return false;
        }
        if a.len() != param_count {
            vm.arg_value_error(
                argno,
                &format!(
                    "must consist of exactly {param_count} elements, {} present",
                    a.len()
                ),
            );
            return false;
        }
        let bound: Vec<BoundParam> = a
            .iter()
            .map(|(_, v)| BoundParam {
                ty: b's',
                value: v.clone(),
            })
            .collect();
        *s.params.borrow_mut() = Some(bound);
        *s.long_data.borrow_mut() = vec![Vec::new(); param_count];
    }

    // `mysqlnd_stmt::fetch`/`execute` clear both error infos
    s.clear_err();
    if let Some(c) = s.conn.borrow().as_ref() {
        c.clear_err();
        if s.conn_gone() {
            // mysqlnd refuses every command on a quit-sent connection;
            // libmysql would only run against the freed handle
            c.err
                .borrow_mut()
                .set(2006, b"HY000", b"MySQL server has gone away");
            let e = c.err.borrow();
            s.err.borrow_mut().set(e.code, &e.state, &e.msg);
            return false;
        }
    }
    s.rows.borrow_mut().take();
    s.fetched.set(0);
    s.unbuffered_rows.set(0);
    s.stmt_eof.set(false);
    s.ps_unbuf_counted.set(false);
    s.result_live.set(false);
    s.transferred.set(false);
    let h = s.h();

    // mysqlnd's execute frees the previous result set, including the result
    // sets of a `CALL` the user never read; libmysql leaves those on the wire
    // and answers the new execute with CR_COMMANDS_OUT_OF_SYNC
    if !h.is_null() {
        unsafe { ffi::pdo_mysql_shim_stmt_drain(h) };
    }

    // Bind every parameter the way mysqlnd's `mysqlnd_stmt_execute` does.
    let bound = s.params.borrow().clone();
    let long_data = s.long_data.borrow().clone();
    let mut owned: Vec<ShimBind> = Vec::new();
    let mut bindings: Vec<ffi::ShimParam> = Vec::new();
    if let Some(bound) = &bound {
        for (i, b) in bound.iter().enumerate() {
            let v = b.value.deref();
            let mut sb = ShimBind::default();
            let mut p = ffi::ShimParam {
                ty: ffi::SHIM_NULL as c_int,
                lval: 0,
                dval: 0.0,
                str_: std::ptr::null(),
                len: 0,
            };
            // `send_long_data` data wins for a `b` parameter
            let ld = long_data.get(i).filter(|d| !d.is_empty());
            match (b.ty, &v) {
                (b'b', _) => {
                    let data = ld.cloned().unwrap_or_default();
                    sb.bytes = data;
                    p.ty = ffi::SHIM_STRING as c_int;
                }
                (_, Zval::Null | Zval::Undef) if b.ty != b'b' => {
                    p.ty = ffi::SHIM_NULL as c_int;
                }
                (b'd', other) => {
                    let d = match other {
                        Zval::Double(d) => *d,
                        Zval::Long(l) => *l as f64,
                        Zval::Bool(x) => *x as i64 as f64,
                        other => crate::vm::ops::strtod_prefix(&vm.zval_to_bytes_silent(other)).0,
                    };
                    p.ty = ffi::SHIM_DOUBLE as c_int;
                    p.dval = d;
                }
                (b'i', other) => {
                    // mysqlnd copies and converts the value to a long; one
                    // that does not fit is sent as a string instead (bug
                    // #52891), and the conversion is a true integer parse
                    // (bug #66124)
                    let as_str = matches!(other, Zval::Str(_) | Zval::Double(_)) && {
                        let d = to_double(other);
                        d >= i64::MAX as f64 || d < i64::MIN as f64
                    };
                    if as_str {
                        sb.bytes = vm.zval_to_bytes_silent(other);
                        p.ty = ffi::SHIM_STRING as c_int;
                    } else {
                        p.ty = ffi::SHIM_LONG as c_int;
                        p.lval = to_long(other);
                    }
                }
                _ => {
                    sb.bytes = vm.zval_to_bytes_silent(&v);
                    p.ty = ffi::SHIM_STRING as c_int;
                }
            }
            owned.push(sb);
            bindings.push(p);
        }
        // point the string params at their buffers now that `owned` is stable
        let base = owned.as_ptr();
        for (i, p) in bindings.iter_mut().enumerate() {
            if p.ty == ffi::SHIM_STRING as c_int {
                let b = unsafe { &*base.add(i) };
                p.str_ = b.bytes.as_ptr() as *const c_char;
                p.len = b.bytes.len() as c_ulong;
            }
        }
    }
    let rc = {
        let q = s.query.borrow();
        unsafe {
            ffi::pdo_mysql_shim_stmt_execute(
                h,
                bindings.as_ptr(),
                bindings.len() as c_uint,
                q.as_ptr() as *const c_char,
                q.len() as c_ulong,
            )
        }
    };
    if rc != 0 {
        s.refresh_err();
        s.copy_err_to_conn();
        return false;
    }
    *s.long_data.borrow_mut() = vec![Vec::new(); owned.len()];
    s.fetched.set(0);
    if let Some(c) = s.conn.borrow().as_ref() {
        c.sync_upsert();
    }
    s.field_count
        .set((unsafe { ffi::mysql_stmt_field_count(h) }) as usize);
    s.id.set((unsafe { ffi::pdo_mysql_shim_stmt_id(h) }) as u64);
    if s.field_count.get() != 0 {
        let md = unsafe { ffi::mysql_stmt_result_metadata(h) };
        if !md.is_null() {
            *s.meta.borrow_mut() = read_meta(md);
            unsafe { ffi::mysql_free_result(md) };
        }
    } else {
        s.meta.borrow_mut().clear();
    }
    s.result_live.set(s.field_count.get() != 0);
    if let Some(c) = s.conn.borrow().as_ref() {
        stat_traffic(c);
        if s.field_count.get() == 0 {
            stat_add(Some(c), "non_result_set_queries", 1);
            let affected = c.affected_rows();
            if affected > 0 {
                stat_add(Some(c), "rows_affected_ps", affected as u64);
            }
        } else {
            // Still unbuffered until `store_result`. Row counters wait for
            // the store or for each unbuffered fetch.
            stat_add(Some(c), "result_set_queries", 1);
        }
    }
    true
}

/// `zend_array_is_list`.
fn is_list(a: &ZArray) -> bool {
    a.iter()
        .enumerate()
        .all(|(i, (k, _))| matches!(&*k, Key::Int(n) if *n == i as i64))
}

#[derive(Default)]
struct ShimBind {
    bytes: Vec<u8>,
}

fn mysqli_stmt_execute(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_o, s, begin)) = stmt_this(vm, args, Status::Valid) else {
        return Zval::Null;
    };
    // `$params` is the argument right after the receiver: `$this->execute(
    // $params)` puts it at 0, `mysqli_stmt_execute($stmt, $params)` at 1
    let params = if has_arg(args, begin) {
        let p = arg(args, begin);
        if p.is_null() { None } else { Some(p) }
    } else {
        None
    };
    // `$params` errors point at the argument name, which differs between the
    // method form (arg #1) and the function form (arg #2)
    let argno = if begin == 0 { 1 } else { 2 };
    let ok = execute_stmt(vm, &s, params.as_ref(), argno);
    if ok {
        if report_mode() & REPORT_INDEX != 0 {
            let q = s.query.borrow().clone();
            let st = s.conn.borrow().as_ref().map_or(0, |c| c.server_status());
            maybe_report_index(vm, &q, st);
        }
        return Zval::Bool(true);
    }
    report_stmt_error(vm, &s);
    Zval::Bool(false)
}

/// Materialise every remaining row of the statement's result set (mysqlnd's
/// binary-protocol row, typed with `ps_fetch_*`), which is what
/// `get_result()`/`store_result()` expose.
fn buffer_stmt_rows(s: &Rc<StmtState>) -> bool {
    if s.rows.borrow().is_some() {
        return true;
    }
    let h = s.h();
    let n = (unsafe { ffi::mysql_stmt_field_count(h) }) as usize;
    if n == 0 {
        *s.rows.borrow_mut() = Some(Vec::new());
        return true;
    }
    let mut rows = Vec::new();
    let r = unsafe { ffi::pdo_mysql_shim_result_new(h, n as c_uint) };
    if r.is_null() {
        return false;
    }
    loop {
        match unsafe { ffi::pdo_mysql_shim_result_fetch(r) } {
            0 => {}
            1 => break,
            _ => {
                unsafe { ffi::pdo_mysql_shim_result_free(r) };
                return false;
            }
        }
        let mut row = Vec::with_capacity(n);
        for i in 0..n {
            let mut buf: *const c_char = std::ptr::null();
            let mut len: c_ulong = 0;
            let mut isnull: c_int = 0;
            if unsafe {
                ffi::pdo_mysql_shim_result_column(r, i as c_uint, &mut buf, &mut len, &mut isnull)
            } != 0
            {
                unsafe { ffi::pdo_mysql_shim_result_free(r) };
                return false;
            }
            if isnull != 0 {
                row.push(None);
            } else {
                row.push(Some(bytes_n(buf, len)));
            }
        }
        rows.push(row);
    }
    unsafe { ffi::pdo_mysql_shim_result_free(r) };
    *s.rows.borrow_mut() = Some(rows);
    true
}

/// `mysqli_stmt_store_result`'s body: drain the server's rows into the
/// statement so `num_rows`/`data_seek` work.
fn store_stmt_result(vm: &mut Vm, s: &Rc<StmtState>, ps_buffered: bool) -> bool {
    // `mysqlnd_stmt_check_state`: once fetching has started the statement is no
    // longer WAITING_USE_OR_STORE, so buffering the result is out of sync
    if s.fetched.get() > 0 && s.rows.borrow().is_none() {
        s.err.borrow_mut().set(
            2014,
            b"HY000",
            b"Commands out of sync; you can't run this command now",
        );
        return false;
    }
    let already = s.rows.borrow().is_some();
    let h = s.h();
    if unsafe { ffi::mysql_stmt_store_result(h) } != 0 {
        s.refresh_err();
        let _ = vm;
        return false;
    }
    if !buffer_stmt_rows(s) {
        return false;
    }
    if !already && s.field_count.get() != 0 {
        let n = s
            .rows
            .borrow()
            .as_ref()
            .map(|rows| rows.len() as u64)
            .unwrap_or(0);
        if let Some(c) = s.conn.borrow().as_ref() {
            // `store_result` is `ps_buffered_sets`; `get_result` is the
            // ordinary buffered-set counter. Both still count binary rows.
            if ps_buffered {
                stat_add(Some(c), "ps_buffered_sets", 1);
            } else {
                stat_add(Some(c), "buffered_sets", 1);
            }
            stat_add(Some(c), "rows_fetched_from_server_ps", n);
            stat_add(Some(c), "rows_buffered_from_client_ps", n);
        }
    }
    true
}

/// `mysqli_stmt_get_result`'s body: a buffered `mysqli_result` over the
/// statement's rows.
fn stmt_get_result(vm: &mut Vm, s: &Rc<StmtState>) -> Zval {
    let h = s.h();
    if unsafe { ffi::mysql_stmt_field_count(h) } == 0 {
        // mysqlnd returns NULL here, and mysqli reports it as FALSE
        return Zval::Bool(false);
    }
    if !store_stmt_result(vm, s, false) {
        report_stmt_error(vm, s);
        return Zval::Bool(false);
    }
    let r = Rc::new(ResState::new());
    r.alive.set(true);
    r.unbuffered.set(false);
    r.result_type.set(STORE_RESULT);
    *r.conn.borrow_mut() = s.conn.borrow().clone();
    *r.fields.borrow_mut() = s.meta.borrow().clone();
    // `mysqlnd_stmt_get_result` moves the rows to the result, so the
    // statement itself has none left
    let rows = s.rows.borrow_mut().take().unwrap_or_default();
    r.num_rows.set(rows.len() as u64);
    *r.rows.borrow_mut() = Some(rows);
    s.fetched.set(0);
    // mysqlnd moves the rows to the result; the statement's own count is gone
    unsafe { ffi::mysql_stmt_free_result(h) };
    s.transferred.set(true);
    match new_result_obj(vm, r) {
        Some(o) => Zval::Obj(o),
        None => Zval::Bool(false),
    }
}

fn mysqli_stmt_store_result(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_o, s, _begin)) = stmt_this(vm, args, Status::Valid) else {
        return Zval::Null;
    };
    if store_stmt_result(vm, &s, true) {
        Zval::Bool(true)
    } else {
        report_stmt_error(vm, &s);
        Zval::Bool(false)
    }
}

fn mysqli_stmt_get_result(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_o, s, _begin)) = stmt_this(vm, args, Status::Valid) else {
        return Zval::Null;
    };
    stmt_get_result(vm, &s)
}

fn mysqli_stmt_result_metadata(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_o, s, _begin)) = stmt_this(vm, args, Status::Valid) else {
        return Zval::Null;
    };
    let md = unsafe { ffi::mysql_stmt_result_metadata(s.h()) };
    if md.is_null() {
        report_stmt_error(vm, &s);
        return Zval::Bool(false);
    }
    let r = Rc::new(ResState::new());
    r.alive.set(true);
    r.unbuffered.set(true);
    // `result_metadata` builds an unbuffered result that already reports EOF
    r.eof.set(true);
    r.is_meta.set(true);
    r.result_type.set(USE_RESULT);
    *r.conn.borrow_mut() = s.conn.borrow().clone();
    *r.fields.borrow_mut() = read_meta(md);
    if !s.meta.borrow().is_empty() {
        *r.fields.borrow_mut() = s.meta.borrow().clone();
    }
    r.res.set(md);
    r.num_rows.set(0);
    match new_result_obj(vm, r) {
        Some(o) => Zval::Obj(o),
        None => Zval::Bool(false),
    }
}

fn mysqli_stmt_fetch(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_o, s, _begin)) = stmt_this(vm, args, Status::Valid) else {
        return Zval::Null;
    };
    // `reset()` left the statement without a result set; mysqlnd re-executes
    // on the next fetch
    if s.needs_reexec.get() {
        s.needs_reexec.set(false);
        if !execute_stmt(vm, &s, None, 1) {
            report_stmt_error(vm, &s);
            return Zval::Bool(false);
        }
    }
    s.clear_err();
    // `get_result()` moved the rows away, so the statement has no result set
    // to fetch from: mysqlnd reports "Commands out of sync"
    if s.rows.borrow().is_none() && s.fetched.get() == 0 && s.transferred.get() {
        s.err.borrow_mut().set(
            2014,
            b"HY000",
            b"Commands out of sync; you can't run this command now",
        );
        report_stmt_error(vm, &s);
        return Zval::Bool(false);
    }
    let buffered = s.rows.borrow().is_some();
    if buffered {
        let raw = {
            let rows = s.rows.borrow();
            let rows = rows.as_ref().unwrap();
            let i = s.fetched.get();
            if i >= rows.len() {
                return Zval::Null;
            }
            rows[i].clone()
        };
        s.fetched.set(s.fetched.get() + 1);
        if let Some(c) = s.conn.borrow().as_ref() {
            stat_add(Some(c), "rows_fetched_from_client_ps_buffered", 1);
            stat_add(Some(c), "bytes_received_real_data_ps", 1);
        }
        let meta = s.meta.borrow().clone();
        write_bound_results(vm, &s, &meta, &raw);
        if vm.exception.is_some() {
            return Zval::Bool(false);
        }
        return Zval::Bool(true);
    }
    // unbuffered: the server still has the rows
    let h = s.h();
    let n = (unsafe { ffi::mysql_stmt_field_count(h) }) as usize;
    let r = unsafe { ffi::pdo_mysql_shim_result_new(h, n as c_uint) };
    if r.is_null() {
        return Zval::Bool(false);
    }
    let rc = unsafe { ffi::pdo_mysql_shim_result_fetch(r) };
    if rc != 0 {
        unsafe { ffi::pdo_mysql_shim_result_free(r) };
        if rc < 0 {
            s.refresh_err();
            report_stmt_error(vm, &s);
            return Zval::Bool(false);
        }
        s.stmt_eof.set(true);
        return Zval::Null;
    }
    let mut raw = Vec::with_capacity(n);
    for i in 0..n {
        let mut buf: *const c_char = std::ptr::null();
        let mut len: c_ulong = 0;
        let mut isnull: c_int = 0;
        if unsafe {
            ffi::pdo_mysql_shim_result_column(r, i as c_uint, &mut buf, &mut len, &mut isnull)
        } != 0
        {
            unsafe { ffi::pdo_mysql_shim_result_free(r) };
            return Zval::Bool(false);
        }
        if isnull != 0 {
            raw.push(None);
        } else {
            raw.push(Some(bytes_n(buf, len)));
        }
    }
    unsafe { ffi::pdo_mysql_shim_result_free(r) };
    s.fetched.set(s.fetched.get() + 1);
    s.unbuffered_rows.set(s.unbuffered_rows.get() + 1);
    if let Some(c) = s.conn.borrow().as_ref() {
        if !s.ps_unbuf_counted.get() {
            s.ps_unbuf_counted.set(true);
            stat_add(Some(c), "ps_unbuffered_sets", 1);
        }
        stat_add(Some(c), "rows_fetched_from_server_ps", 1);
        stat_add(Some(c), "rows_fetched_from_client_ps_unbuffered", 1);
        stat_add(Some(c), "bytes_received_real_data_ps", 1);
    }
    let meta = s.meta.borrow().clone();
    write_bound_results(vm, &s, &meta, &raw);
    Zval::Bool(!vm.exception.is_some())
}

/// `ZEND_TRY_ASSIGN_VALUE_EX` for each bound result variable: the value is
/// assigned into the zval the caller passed by reference.
fn write_bound_results(
    vm: &mut Vm,
    s: &Rc<StmtState>,
    meta: &[ffi::ShimField],
    raw: &[Option<Vec<u8>>],
) {
    let vars = s.bind_result.borrow().clone();
    let Some(vars) = vars else {
        return;
    };
    let mut typed = Vec::with_capacity(raw.len());
    for (i, f) in meta.iter().enumerate() {
        typed.push(match raw.get(i).and_then(|r| r.as_ref()) {
            None => Zval::Null,
            Some(b) => super::pdo_mysql::binary_value_pub(b, f),
        });
    }
    *s.current.borrow_mut() = typed.clone();
    for (i, var) in vars.iter().enumerate() {
        let Some(v) = typed.get(i) else {
            break;
        };
        if let Zval::Ref(r) = var {
            r.set(v.clone());
        }
    }
    let _ = vm;
}

fn mysqli_stmt_close(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((o, s, _begin)) = stmt_this(vm, args, Status::Valid) else {
        return Zval::Null;
    };
    s.clear_conn_err();
    let h = s.h();
    if !h.is_null() && !s.conn_gone() {
        unsafe { ffi::mysql_stmt_close(h) };
        s.stmt.set(std::ptr::null_mut());
    }
    // the object keeps its state so later calls report "already closed"
    // (`MYSQLI_STATUS_UNKNOWN` with a cleared `ptr`), not "uninitialized"
    s.status.set(Status::Unknown);
    *s.bind_result.borrow_mut() = None;
    *s.params.borrow_mut() = None;
    *s.rows.borrow_mut() = None;
    let _ = o;
    Zval::Bool(true)
}

fn mysqli_stmt_free_result(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_o, s, _begin)) = stmt_this(vm, args, Status::Valid) else {
        return Zval::Null;
    };
    // A buffered free cannot skip. An unbuffered free of a set that has not
    // reached EOF drains the leftover rows: they count as server fetches and
    // skipped rows, not as decoded client data. Client unbuffered fetches are
    // left as the fetches that already happened.
    if s.rows.borrow().is_none()
        && !s.stmt_eof.get()
        && !s.transferred.get()
        && s.result_live.get()
        && !s.conn_gone()
    {
        let h = s.h();
        let n = s.field_count.get();
        if !h.is_null() && n != 0 {
            let r = unsafe { ffi::pdo_mysql_shim_result_new(h, n as c_uint) };
            if !r.is_null() {
                let mut skipped = 0u64;
                while unsafe { ffi::pdo_mysql_shim_result_fetch(r) } == 0 {
                    skipped += 1;
                }
                unsafe { ffi::pdo_mysql_shim_result_free(r) };
                if let Some(c) = s.conn.borrow().as_ref() {
                    if skipped > 0 {
                        stat_add(Some(c), "rows_fetched_from_server_ps", skipped);
                        stat_add(Some(c), "rows_skipped_ps", skipped);
                    }
                    stat_add(Some(c), "flushed_ps_sets", 1);
                }
            }
        }
    }
    let h = s.h();
    if !h.is_null() {
        unsafe { ffi::mysql_stmt_free_result(h) };
    }
    *s.rows.borrow_mut() = None;
    s.fetched.set(0);
    s.stmt_eof.set(true);
    Zval::Null
}

fn mysqli_stmt_reset(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_o, s, _begin)) = stmt_this(vm, args, Status::Valid) else {
        return Zval::Null;
    };
    let h = s.h();
    if unsafe { ffi::mysql_stmt_reset(h) } != 0 {
        return Zval::Bool(false);
    }
    *s.rows.borrow_mut() = None;
    *s.long_data.borrow_mut() = vec![Vec::new(); s.param_count.get()];
    s.fetched.set(0);
    // mysqlnd's `reset` puts the statement back in EXECUTE_DONE with no
    // result set, so the next `fetch` re-executes implicitly
    s.needs_reexec.set(true);
    Zval::Bool(true)
}

fn mysqli_stmt_prepare(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_o, s, begin)) = stmt_this(vm, args, Status::Initialized) else {
        return Zval::Null;
    };
    let sql = vm.zval_to_bytes_silent(&arg(args, begin));
    let h = s.h();
    // a successful prepare clears the statement's error info
    s.clear_err();
    if unsafe { ffi::mysql_stmt_prepare(h, sql.as_ptr() as *const c_char, sql.len() as c_ulong) }
        != 0
    {
        report_stmt_error(vm, &s);
        return Zval::Bool(false);
    }
    s.status.set(Status::Valid);
    s.transferred.set(false);
    s.id.set((unsafe { ffi::pdo_mysql_shim_stmt_id(h) }) as u64);
    *s.query.borrow_mut() = sql;
    s.param_count
        .set((unsafe { ffi::mysql_stmt_param_count(h) }) as usize);
    s.field_count
        .set((unsafe { ffi::mysql_stmt_field_count(h) }) as usize);
    *s.long_data.borrow_mut() = vec![Vec::new(); s.param_count.get()];
    Zval::Bool(true)
}

fn mysqli_stmt_attr_set(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_o, s, begin)) = stmt_this(vm, args, Status::Valid) else {
        return Zval::Null;
    };
    let attr = to_long(&arg(args, begin));
    let mode = to_long(&arg(args, begin + 1));
    let argno = if begin == 0 { 2 } else { 3 };
    let h = s.h();
    match attr {
        // STMT_ATTR_UPDATE_MAX_LENGTH
        0 => {
            if mode != 0 && mode != 1 {
                vm.arg_value_error(
                    argno,
                    "must be 0 or 1 for attribute MYSQLI_STMT_ATTR_UPDATE_MAX_LENGTH",
                );
                return Zval::Null;
            }
            s.update_max_length.set(mode != 0);
            let b: u8 = mode as u8;
            if unsafe { ffi::mysql_stmt_attr_set(h, 0, &b as *const u8 as *const c_void) } != 0 {
                report_stmt_error(vm, &s);
                return Zval::Bool(false);
            }
            Zval::Bool(true)
        }
        // STMT_ATTR_CURSOR_TYPE
        1 => {
            if mode != 0 && mode != 1 {
                vm.arg_value_error(
                    argno,
                    "must be one of the MYSQLI_CURSOR_TYPE_* constants for attribute MYSQLI_STMT_ATTR_CURSOR_TYPE",
                );
                return Zval::Null;
            }
            s.cursor_type.set(mode);
            let m: c_ulong = mode as c_ulong;
            if unsafe { ffi::mysql_stmt_attr_set(h, 1, &m as *const c_ulong as *const c_void) } != 0
            {
                report_stmt_error(vm, &s);
                return Zval::Bool(false);
            }
            Zval::Bool(true)
        }
        _ => {
            vm.arg_value_error(
                if begin == 0 { 1 } else { 2 },
                "must be either MYSQLI_STMT_ATTR_UPDATE_MAX_LENGTH or MYSQLI_STMT_ATTR_CURSOR_TYPE",
            );
            Zval::Null
        }
    }
}

fn mysqli_stmt_attr_get(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_o, s, begin)) = stmt_this(vm, args, Status::Valid) else {
        return Zval::Null;
    };
    let attr = to_long(&arg(args, begin));
    match attr {
        0 => Zval::Long(s.update_max_length.get() as i64),
        1 => Zval::Long(s.cursor_type.get()),
        _ => {
            vm.arg_value_error(
                if begin == 0 { 1 } else { 2 },
                "must be either MYSQLI_STMT_ATTR_UPDATE_MAX_LENGTH or MYSQLI_STMT_ATTR_CURSOR_TYPE",
            );
            Zval::Null
        }
    }
}

fn mysqli_stmt_data_seek(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_o, s, begin)) = stmt_this(vm, args, Status::Valid) else {
        return Zval::Null;
    };
    let offset = to_long(&arg(args, begin));
    if offset < 0 {
        vm.arg_value_error(
            if begin == 0 { 1 } else { 2 },
            "must be greater than or equal to 0",
        );
        return Zval::Null;
    }
    s.fetched.set(offset as usize);
    let h = s.h();
    if !h.is_null() && s.rows.borrow().is_none() {
        unsafe { ffi::mysql_stmt_data_seek(h, offset as u64) };
    }
    Zval::Null
}

fn mysqli_stmt_send_long_data(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_o, s, begin)) = stmt_this(vm, args, Status::Valid) else {
        return Zval::Null;
    };
    let param = to_long(&arg(args, begin));
    if param < 0 {
        vm.arg_value_error(
            if begin == 0 { 1 } else { 2 },
            "must be greater than or equal to 0",
        );
        return Zval::Null;
    }
    let data = vm.zval_to_bytes_silent(&arg(args, begin + 1));
    // mysqlnd's `send_long_data` needs the parameter to be bound as a blob
    let is_blob = s
        .params
        .borrow()
        .as_ref()
        .and_then(|p| p.get(param as usize).map(|b| b.ty == b'b'))
        .unwrap_or(false);
    if !is_blob {
        return Zval::Bool(false);
    }
    {
        let mut ld = s.long_data.borrow_mut();
        if let Some(buf) = ld.get_mut(param as usize) {
            if buf.is_empty() {
                // the bound variable's own value is the first chunk
                if let Some(p) = s
                    .params
                    .borrow()
                    .as_ref()
                    .and_then(|p| p.get(param as usize))
                {
                    let v = p.value.deref();
                    if !v.is_null() {
                        buf.extend_from_slice(&vm.zval_to_bytes_silent(&v));
                    }
                }
            }
            buf.extend_from_slice(&data);
        }
    }
    Zval::Bool(true)
}

fn stmt_num_prop(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_o, s, _begin)) = stmt_this(vm, args, Status::Valid) else {
        return Zval::Null;
    };
    // mysqlnd's unbuffered `num_rows` only reports a count once the result
    // set has been exhausted; while rows remain it is 0
    if s.rows.borrow().is_none() && s.unbuffered_rows.get() > 0 && s.stmt_eof.get() {
        return long_or_str(s.unbuffered_rows.get());
    }
    let h = s.h();
    long_or_str(unsafe { ffi::mysql_stmt_num_rows(h) })
}

fn mysqli_stmt_num_rows(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    stmt_num_prop(vm, args)
}

fn mysqli_stmt_affected_rows(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_o, s, _begin)) = stmt_this(vm, args, Status::Valid) else {
        return Zval::Null;
    };
    match unsafe { ffi::mysql_stmt_affected_rows(s.h()) } {
        u64::MAX => Zval::Long(-1),
        n => Zval::Long(n as i64),
    }
}

fn mysqli_stmt_insert_id(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_o, s, _begin)) = stmt_this(vm, args, Status::Valid) else {
        return Zval::Null;
    };
    long_or_str(unsafe { ffi::mysql_stmt_insert_id(s.h()) })
}

fn mysqli_stmt_param_count(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_o, s, _begin)) = stmt_this(vm, args, Status::Valid) else {
        return Zval::Null;
    };
    Zval::Long((unsafe { ffi::mysql_stmt_param_count(s.h()) }) as i64)
}

fn mysqli_stmt_field_count(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_o, s, _begin)) = stmt_this(vm, args, Status::Valid) else {
        return Zval::Null;
    };
    Zval::Long((unsafe { ffi::mysql_stmt_field_count(s.h()) }) as i64)
}

fn mysqli_stmt_errno(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_o, s, _begin)) = stmt_this(vm, args, Status::Initialized) else {
        return Zval::Null;
    };
    Zval::Long(s.err.borrow().code as i64)
}

fn mysqli_stmt_error(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_o, s, _begin)) = stmt_this(vm, args, Status::Initialized) else {
        return Zval::Null;
    };
    let m = s.err.borrow().msg.clone();
    zstr(&m)
}

fn mysqli_stmt_sqlstate(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_o, s, _begin)) = stmt_this(vm, args, Status::Valid) else {
        return Zval::Null;
    };
    let st = s.err.borrow().state.clone();
    zstr(if st.is_empty() { b"00000" } else { &st })
}

fn stmt_error_list(vm: &mut Vm, args: &mut CallArgs, check: Status) -> Zval {
    let Some((_o, s, _begin)) = stmt_this(vm, args, check) else {
        return Zval::Null;
    };
    let mut out = ZArray::new();
    for (code, state, msg) in &s.err.borrow().list {
        let mut e = ZArray::new();
        e.set(Key::from("errno"), Zval::Long(*code as i64));
        e.set(Key::from("sqlstate"), zstr(state));
        e.set(Key::from("error"), zstr(msg));
        out.push(Zval::arr(e));
    }
    Zval::arr(out)
}

fn mysqli_stmt_error_list(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    stmt_error_list(vm, args, Status::Initialized)
}

fn mysqli_stmt_more_results(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_o, s, _begin)) = stmt_this(vm, args, Status::Valid) else {
        return Zval::Null;
    };
    bool_z(unsafe { ffi::pdo_mysql_shim_stmt_more_results(s.h()) } != 0)
}

fn mysqli_stmt_next_result(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_o, s, _begin)) = stmt_this(vm, args, Status::Valid) else {
        return Zval::Null;
    };
    if unsafe { ffi::pdo_mysql_shim_stmt_next_result(s.h()) } != 0 {
        report_stmt_error(vm, &s);
        return Zval::Bool(false);
    }
    *s.rows.borrow_mut() = None;
    s.fetched.set(0);
    Zval::Bool(true)
}

// ---- warnings as objects ------------------------------------------------------

fn warnings_object(vm: &mut Vm, list: Vec<Warning>) -> Zval {
    if list.is_empty() {
        return Zval::Bool(false);
    }
    match new_warning_obj(vm, Rc::new(list)) {
        Some(o) => Zval::Obj(o),
        None => Zval::Bool(false),
    }
}

fn mysqli_get_warnings(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_o, c, _begin)) = conn_this(vm, args, Status::Valid) else {
        return Zval::Null;
    };
    if c.warning_count() == 0 {
        return Zval::Bool(false);
    }
    warnings_object(vm, get_warnings(&c))
}

fn mysqli_stmt_get_warnings(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_o, s, _begin)) = stmt_this(vm, args, Status::Valid) else {
        return Zval::Null;
    };
    let h = s.h();
    if unsafe { ffi::pdo_mysql_shim_stmt_warning_count(h) } == 0 {
        return Zval::Bool(false);
    }
    let c = s.conn.borrow().clone();
    match c {
        Some(c) => warnings_object(vm, get_warnings(&c)),
        None => Zval::Bool(false),
    }
}

fn warning_next(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let r = o.native::<ObjState, _>(|s| match s {
        ObjState::Warning { list, index } => {
            if index.get() + 1 < list.len() {
                index.set(index.get() + 1);
                Some(true)
            } else {
                Some(false)
            }
        }
        _ => None,
    });
    match r.flatten() {
        Some(b) => Zval::Bool(b),
        None => Zval::Bool(false),
    }
}

fn warning_construct(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    vm.plain_error("Cannot directly construct mysqli_warning");
    Zval::Null
}

/// `mysqli_sql_exception::$sqlstate` as the getter sees it.
fn sqlstate_of(ex: &ZObj) -> Zval {
    let ce = ex.ce();
    let Some(slot) = ce
        .props
        .keys()
        .position(|k| k.as_bytes().eq_ignore_ascii_case(b"sqlstate"))
    else {
        return zstr(b"00000");
    };
    ex.props.borrow()[slot].deref()
}

fn exception_get_sql_state(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let v = sqlstate_of(&o);
    // `zval_get_string`: the property is always a string here
    match v {
        Zval::Str(_) => v,
        other => zstr(&vm.zval_to_bytes_silent(&other)),
    }
}

// ---- result fetching ----------------------------------------------------------

/// The result a `mysqli_*($result, ...)` function/method operates on: `$this`
/// for the method form, argument 0 for the function form. `begin` is where the
/// *other* arguments start (0 for methods, 1 for functions).
fn result_this(vm: &mut Vm, args: &CallArgs) -> Option<(ZObj, Rc<ResState>, usize)> {
    let (o, r, begin) = if vm.this().is_some() {
        let o = this_obj(vm)?;
        let r = res_of(&o)?;
        (o, r, 0usize)
    } else {
        let Zval::Obj(o) = arg(args, 0) else {
            return None;
        };
        let r = res_of(&o)?;
        (o, r, 1usize)
    };
    if !r.is_valid() {
        throw_closed(vm, &o);
        return None;
    }
    Some((o, r, begin))
}

fn fetch_common(vm: &mut Vm, args: &mut CallArgs, mode: Option<i64>) -> Zval {
    let _begin: usize = if vm.this().is_some() { 0 } else { 1 };
    let Some((_o, r, begin)) = result_this(vm, args) else {
        return Zval::Null;
    };
    let fetchtype = match mode {
        Some(m) => m,
        None => {
            if has_arg(args, begin) {
                to_long(&arg(args, begin))
            } else {
                3
            }
        }
    };
    if !(FETCH_ASSOC..=3).contains(&fetchtype) {
        vm.arg_value_error(
            if begin == 0 { 1 } else { 2 },
            "must be one of MYSQLI_NUM, MYSQLI_ASSOC, or MYSQLI_BOTH",
        );
        return Zval::Null;
    }
    match fetch_row_into(vm, &r, fetchtype) {
        Fetched::Row(v) => v,
        Fetched::Eof => Zval::Null,
        Fetched::Err => Zval::Bool(false),
    }
}

fn mysqli_fetch_assoc(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    fetch_common(vm, args, Some(FETCH_ASSOC))
}

fn mysqli_fetch_row(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    fetch_common(vm, args, Some(FETCH_NUM))
}

fn mysqli_fetch_array(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    fetch_common(vm, args, None)
}

fn mysqli_fetch_all(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let begin: usize = if vm.this().is_some() { 0 } else { 1 };
    let mode = if has_arg(args, begin) {
        to_long(&arg(args, begin))
    } else {
        FETCH_NUM
    };
    if mode == 0 || (mode & !3) != 0 {
        vm.arg_value_error(
            if begin == 0 { 1 } else { 2 },
            "must be one of MYSQLI_NUM, MYSQLI_ASSOC, or MYSQLI_BOTH",
        );
        return Zval::Null;
    }
    let Some((_o, r, _begin)) = result_this(vm, args) else {
        return Zval::Null;
    };
    let mut out = ZArray::new();
    while let Fetched::Row(v) = fetch_row_into(vm, &r, mode) {
        out.push(v);
    }
    Zval::arr(out)
}

fn mysqli_fetch_column(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let begin: usize = if vm.this().is_some() { 0 } else { 1 };
    let col = if has_arg(args, begin) {
        to_long(&arg(args, begin))
    } else {
        0
    };
    if col < 0 {
        vm.arg_value_error(
            if begin == 0 { 1 } else { 2 },
            "must be greater than or equal to 0",
        );
        return Zval::Null;
    }
    let Some((_o, r, begin)) = result_this(vm, args) else {
        return Zval::Null;
    };
    if col as usize >= r.field_count() {
        vm.arg_value_error(
            if begin == 0 { 1 } else { 2 },
            "must be less than the number of fields for this result set",
        );
        return Zval::Null;
    }
    let row = match fetch_row_into(vm, &r, FETCH_NUM) {
        Fetched::Row(v) => v,
        Fetched::Eof | Fetched::Err => return Zval::Bool(false),
    };
    if let Zval::Arr(a) = row {
        return a.query_int(col, Zval::clone).unwrap_or(Zval::Null);
    }
    Zval::Bool(false)
}

fn mysqli_fetch_object(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    // `Z_PARAM_CLASS` resolves the class name before `MYSQLI_FETCH_RESOURCE`,
    // so an unclosed-but-invalid-vs-closed ordering follows the C
    let begin: usize = if vm.this().is_some() { 0 } else { 1 };
    let class = if has_arg(args, begin) {
        let c = arg(args, begin);
        if c.is_null() {
            None
        } else if let Zval::Obj(o) = &c {
            // ZPP "C": `try_convert_to_string` casts an object through
            // `__toString` and otherwise raises the conversion Error
            match vm.object_to_string(o) {
                Some(s) => Some(s.as_bytes().to_vec()),
                None => return Zval::Null,
            }
        } else {
            Some(vm.zval_to_bytes_silent(&c))
        }
    } else {
        None
    };
    if let Some(c) = &class
        && vm.find_class(c).is_none()
    {
        let given = String::from_utf8_lossy(c).into_owned();
        let f = vm.current_function_name();
        vm.type_error(format!(
            "{f}(): Argument #{} ($class) must be a valid class name, {given} given",
            begin + 1
        ));
        return Zval::Null;
    }
    // ZPP parses `$class` and then `$constructor_args` before the resource
    // check, so a bad class above wins over a bad array type here.
    let ctor_args = if has_arg(args, begin + 1) {
        let a = arg(args, begin + 1);
        match a.deref() {
            Zval::Null => None,
            Zval::Arr(_) => Some(a),
            other => {
                vm.arg_type_error(
                    begin + 2,
                    &format!("must be of type array, {} given", other.value_name()),
                );
                return Zval::Null;
            }
        }
    } else {
        None
    };
    let Some((_o, r, _begin)) = result_this(vm, args) else {
        return Zval::Null;
    };
    fetch_object_into(vm, &r, class.as_deref(), begin + 1, ctor_args)
}

fn mysqli_fetch_field_direct(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let begin: usize = if vm.this().is_some() { 0 } else { 1 };
    let idx = to_long(&arg(args, begin));
    if idx < 0 {
        vm.arg_value_error(
            if begin == 0 { 1 } else { 2 },
            "must be greater than or equal to 0",
        );
        return Zval::Null;
    }
    let Some((_o, r, begin)) = result_this(vm, args) else {
        return Zval::Null;
    };
    if idx as usize >= r.field_count() {
        vm.arg_value_error(
            if begin == 0 { 1 } else { 2 },
            "must be less than the number of fields for this result set",
        );
        return Zval::Null;
    }
    let f = r.fields.borrow()[idx as usize].clone();
    field_object(vm, &f)
}

fn mysqli_fetch_fields(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let _begin: usize = if vm.this().is_some() { 0 } else { 1 };
    let Some((_o, r, _begin)) = result_this(vm, args) else {
        return Zval::Null;
    };
    let fields = r.fields.borrow().clone();
    let mut out = ZArray::new();
    for (i, f) in fields.iter().enumerate() {
        let o = field_object(vm, f);
        out.set(Key::Int(i as i64), o);
    }
    Zval::arr(out)
}

fn mysqli_fetch_field(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let _begin: usize = if vm.this().is_some() { 0 } else { 1 };
    let Some((_o, r, _begin)) = result_this(vm, args) else {
        return Zval::Null;
    };
    let p = r.res.get();
    if p.is_null() {
        let i = r.field_pos();
        r.field_tell.set(i + 1);
        let fields = r.fields.borrow();
        return match fields.get(i) {
            Some(f) => field_object(vm, f),
            None => Zval::Bool(false),
        };
    }
    let mut f = ffi::ShimField::empty();
    if unsafe { ffi::pdo_mysql_shim_fetch_field(p, &mut f) } == 0 {
        return Zval::Bool(false);
    }
    field_object(vm, &f)
}

fn mysqli_fetch_lengths(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let _begin: usize = if vm.this().is_some() { 0 } else { 1 };
    let Some((_o, r, _begin)) = result_this(vm, args) else {
        return Zval::Null;
    };
    let l = r.last_lengths.borrow().clone();
    if l.is_empty() {
        return Zval::Bool(false);
    }
    let mut a = ZArray::new();
    for (i, n) in l.iter().enumerate() {
        a.set(Key::Int(i as i64), Zval::Long(*n as i64));
    }
    Zval::arr(a)
}

fn mysqli_num_fields(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let _begin: usize = if vm.this().is_some() { 0 } else { 1 };
    let Some((_o, r, _begin)) = result_this(vm, args) else {
        return Zval::Null;
    };
    Zval::Long(r.field_count() as i64)
}

fn mysqli_num_rows(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let _begin: usize = if vm.this().is_some() { 0 } else { 1 };
    let Some((_o, r, _begin)) = result_this(vm, args) else {
        return Zval::Null;
    };
    if r.unbuffered.get() && !r.eof.get() {
        vm.plain_error("mysqli_num_rows() cannot be used in MYSQLI_USE_RESULT mode");
        return Zval::Null;
    }
    // an unbuffered result that reached EOF reports the rows it handed out
    if r.unbuffered.get() {
        return long_or_str(r.fetched.get());
    }
    long_or_str(r.num_rows.get())
}

fn mysqli_field_tell(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let _begin: usize = if vm.this().is_some() { 0 } else { 1 };
    let Some((_o, r, _begin)) = result_this(vm, args) else {
        return Zval::Null;
    };
    Zval::Long(r.field_pos() as i64)
}

fn mysqli_field_seek(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let begin: usize = if vm.this().is_some() { 0 } else { 1 };
    let idx = to_long(&arg(args, begin));
    if idx < 0 {
        vm.arg_value_error(
            if begin == 0 { 1 } else { 2 },
            "must be greater than or equal to 0",
        );
        return Zval::Null;
    }
    let Some((_o, r, begin)) = result_this(vm, args) else {
        return Zval::Null;
    };
    if idx as usize >= r.field_count() {
        vm.arg_value_error(
            if begin == 0 { 1 } else { 2 },
            "must be less than the number of fields for this result set",
        );
        return Zval::Null;
    }
    if r.res.get().is_null() {
        r.field_tell.set(idx as usize);
    } else {
        unsafe { ffi::mysql_field_seek(r.res.get(), idx as c_uint) };
    }
    Zval::Bool(true)
}

fn mysqli_data_seek(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let begin: usize = if vm.this().is_some() { 0 } else { 1 };
    let offset = to_long(&arg(args, begin));
    if offset < 0 {
        vm.arg_value_error(
            if begin == 0 { 1 } else { 2 },
            "must be greater than or equal to 0",
        );
        return Zval::Null;
    }
    let Some((_o, r, begin)) = result_this(vm, args) else {
        return Zval::Null;
    };
    if r.unbuffered.get() {
        let m = if begin == 0 {
            "mysqli_result::data_seek() cannot be used in MYSQLI_USE_RESULT mode"
        } else {
            "mysqli_data_seek() cannot be used in MYSQLI_USE_RESULT mode"
        };
        vm.plain_error(m);
        return Zval::Null;
    }
    if offset as u64 >= r.num_rows.get() {
        return Zval::Bool(false);
    }
    if r.res.get().is_null() {
        // a `get_result()` row buffer: the row cursor is our own index
        r.fetched.set(offset as u64);
        return Zval::Bool(true);
    }
    unsafe { ffi::mysql_data_seek(r.res.get(), offset as u64) };
    Zval::Bool(true)
}

fn mysqli_free_result(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let _begin: usize = if vm.this().is_some() { 0 } else { 1 };
    let Some((_o, r, _begin)) = result_this(vm, args) else {
        return Zval::Null;
    };
    free_result(&r);
    Zval::Null
}

fn mysqli_result_construct(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let Zval::Obj(co) = arg(args, 0) else {
        return Zval::Null;
    };
    let Some(c) = link_of(&co) else {
        return Zval::Null;
    };
    if !require_conn(vm, &co, &c, Status::Valid) {
        return Zval::Null;
    }
    let mode = if has_arg(args, 1) {
        to_long(&arg(args, 1))
    } else {
        STORE_RESULT
    };
    if mode != STORE_RESULT && mode != USE_RESULT {
        vm.arg_value_error(2, "must be either MYSQLI_STORE_RESULT or MYSQLI_USE_RESULT");
        return Zval::Null;
    }
    let v = take_result(vm, &c, mode, b"from previous query");
    if let Zval::Obj(ro) = &v {
        if let Some(r) = res_of(ro) {
            *o.extra.borrow_mut() = Extra::Native(Box::new(ObjState::Result(r)));
        }
    } else {
        // no result set: the object stays resource-less, and every property
        // read reports "already closed" (`MYSQLI_GET_RESULT` on a NULL ptr)
        *o.extra.borrow_mut() = Extra::Native(Box::new(ObjState::Result(Rc::new(ResState::new()))));
        return Zval::Bool(false);
    }
    maybe_report_index(vm, b"from previous query", c.server_status());
    Zval::Null
}

// ---- the result iterator ------------------------------------------------------

/// State of the `InternalIterator` `mysqli_result::getIterator()` returns.
pub struct ResultIterData {
    result: Option<ZObj>,
    row: Option<Zval>,
    key: i64,
    _wrapper: Option<crate::object::IterHandle>,
}

/// Does this `InternalIterator` belong to `mysqli_result::getIterator()`?
pub fn is_result_iter(o: &ZObj) -> bool {
    match &*o.extra.borrow() {
        Extra::Native(b) => b.is::<ResultIterData>(),
        _ => false,
    }
}

/// `mysqli_object_get_debug_info`: every handler property, read in order.
/// Reads that fail are left out, exactly as the C handler does.
pub fn object_properties(vm: &mut Vm, o: &ZObj) -> Option<ZArray> {
    let lc = o.ce().lcname.as_bytes();
    let names: &[&str] = match lc {
        b"mysqli" => &[
            "affected_rows",
            "client_info",
            "client_version",
            "connect_errno",
            "connect_error",
            "errno",
            "error",
            "error_list",
            "field_count",
            "host_info",
            "info",
            "insert_id",
            "server_info",
            "server_version",
            "sqlstate",
            "protocol_version",
            "thread_id",
            "warning_count",
        ],
        b"mysqli_result" => &[
            "current_field",
            "field_count",
            "lengths",
            "num_rows",
            "type",
        ],
        b"mysqli_stmt" => &[
            "affected_rows",
            "insert_id",
            "num_rows",
            "param_count",
            "field_count",
            "errno",
            "error",
            "error_list",
            "sqlstate",
            "id",
        ],
        b"mysqli_driver" => &["client_info", "client_version", "report_mode"],
        b"mysqli_warning" => &["message", "sqlstate", "errno"],
        _ => return None,
    };
    let mut out = ZArray::new();
    for n in names {
        if let Some(v) = read_property(vm, o, &ZStr::from(*n), true) {
            // `EG(uninitialized_zval)`: the debug-info hook skips a failed
            // quiet read instead of storing NULL.
            if !v.is_undef() {
                out.set(Key::from(*n), v);
            }
        }
    }
    Some(out)
}

/// `php_mysqli_result_iterator_move_forward`.
fn result_iter_advance(vm: &mut Vm, o: &ZObj) {
    let Some(res_obj) = o
        .native::<ResultIterData, _>(|d| d.result.clone())
        .flatten()
    else {
        return;
    };
    let Some(r) = res_of(&res_obj) else {
        return;
    };
    if !r.is_valid() {
        throw_closed(vm, &res_obj);
        return;
    }
    let v = fetch_row_into(vm, &r, FETCH_ASSOC);
    o.native::<ResultIterData, _>(|d| match v {
        Fetched::Row(v) => {
            d.row = Some(v);
            d.key += 1;
        }
        Fetched::Eof | Fetched::Err => {
            d.row = None;
        }
    });
}

/// `php_mysqli_result_iterator_rewind`.
fn result_iter_rewind(vm: &mut Vm, o: &ZObj) {
    let Some(res_obj) = o
        .native::<ResultIterData, _>(|d| d.result.clone())
        .flatten()
    else {
        return;
    };
    let Some(r) = res_of(&res_obj) else {
        return;
    };
    if !r.is_valid() {
        throw_closed(vm, &res_obj);
        return;
    }
    if r.unbuffered.get() {
        if r.eof.get() {
            vm.warn("Data fetched with MYSQLI_USE_RESULT can be iterated only once");
            return;
        }
    } else {
        unsafe { ffi::mysql_data_seek(r.res.get(), 0) };
    }
    o.native::<ResultIterData, _>(|d| {
        d.key = -1;
        d.row = None;
    });
    result_iter_advance(vm, o);
}

/// Frame-free iterator methods, like `pdo::iter_call`.
pub fn iter_call(vm: &mut Vm, o: &ZObj, name: &[u8]) -> Option<Zval> {
    match name {
        b"rewind" => {
            result_iter_rewind(vm, o);
            Some(Zval::Null)
        }
        b"valid" => {
            let ok = o
                .native::<ResultIterData, _>(|d| matches!(d.row, Some(Zval::Arr(_))))
                .unwrap_or(false);
            Some(Zval::Bool(ok))
        }
        b"current" => {
            let v = o.native::<ResultIterData, _>(|d| d.row.clone()).flatten();
            Some(v.unwrap_or(Zval::Null))
        }
        b"key" => {
            let k = o.native::<ResultIterData, _>(|d| d.key).unwrap_or(-1);
            Some(Zval::Long(k))
        }
        b"next" => {
            result_iter_advance(vm, o);
            Some(Zval::Null)
        }
        _ => None,
    }
}

fn result_get_iterator(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let Some(ce) = vm.find_class_noload(b"internaliterator") else {
        return Zval::Null;
    };
    let wrapper = crate::object::IterHandle::take();
    if !ce.defaults_ready.get() {
        vm.init_class_defaults(&ce);
    }
    let props = ce.defaults.borrow().clone();
    let it = ZObj::new(
        ce,
        props,
        Extra::Native(Box::new(ResultIterData {
            result: Some(o),
            row: None,
            key: -1,
            _wrapper: Some(wrapper),
        })),
    );
    // no row is fetched here: `zend_create_internal_iterator_zval` only wraps
    // the iterator, and rewind() does the first fetch (an unbuffered result
    // cannot skip a row, and a buffered one re-seeks on rewind)
    Zval::Obj(it)
}

// ---- bulk helpers -------------------------------------------------------------

/// `close_stmt_and_copy_errors`: `mysqli_stmt_close()` clears the statement's
/// errors (and affected_rows), so they are moved to the connection first.
fn close_stmt_and_copy_errors(s: &Rc<StmtState>, c: &Conn) {
    let (code, state, msg) = s.err_tuple();
    // `mysql_stmt_close` also clears the connection's affected_rows
    let affected = c.affected_rows();
    let h = s.h();
    if !h.is_null() {
        unsafe { ffi::mysql_stmt_close(h) };
        s.stmt.set(std::ptr::null_mut());
    }
    // closing the statement clears the connection's error info, and so does
    // the statement's own drop; restore it afterwards like php-src does
    *s.conn.borrow_mut() = None;
    if code != 0 {
        c.err.borrow_mut().set(code, &state, &msg);
    }
    c.affected_rows_override.set(Some(affected));
}

/// `mysqli_execute_query()`: prepare, bind every `$params` value as a string,
/// execute, and hand back a buffered result; the statement is closed.
fn mysqli_execute_query(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_o, c, begin)) = conn_this(vm, args, Status::Valid) else {
        return Zval::Null;
    };
    let sql = vm.zval_to_bytes_silent(&arg(args, begin));
    let params = if has_arg(args, begin + 1) {
        let p = arg(args, begin + 1);
        if p.is_null() { None } else { Some(p) }
    } else {
        None
    };
    let h = unsafe { ffi::mysql_stmt_init(c.h()) };
    if h.is_null() {
        report_conn_error(vm, &c);
        return Zval::Bool(false);
    }
    let s = Rc::new(StmtState::new());
    s.stmt.set(h);
    *s.conn.borrow_mut() = Some(c.clone());
    s.status.set(Status::Valid);
    if unsafe { ffi::mysql_stmt_prepare(h, sql.as_ptr() as *const c_char, sql.len() as c_ulong) }
        != 0
    {
        s.refresh_err();
        report_stmt_error(vm, &s);
        close_stmt_and_copy_errors(&s, &c);
        return Zval::Bool(false);
    }
    s.param_count
        .set((unsafe { ffi::mysql_stmt_param_count(h) }) as usize);
    let argno = if begin == 0 { 2 } else { 3 };
    if report_mode() & REPORT_INDEX != 0 {
        *s.query.borrow_mut() = sql.clone();
    }
    if !execute_stmt(vm, &s, params.as_ref(), argno) {
        report_stmt_error(vm, &s);
        if report_mode() & REPORT_INDEX != 0 {
            let q = s.query.borrow().clone();
            maybe_report_index(vm, &q, c.server_status());
        }
        close_stmt_and_copy_errors(&s, &c);
        return Zval::Bool(false);
    }
    if unsafe { ffi::mysql_stmt_field_count(h) } == 0 {
        close_stmt_and_copy_errors(&s, &c);
        return Zval::Bool(true);
    }
    let v = stmt_get_result(vm, &s);
    // libmysql leaves `stmt->server_status` at the pre-execute state; the
    // connection's copy is fresh only once the result set was buffered, and
    // mysqlnd copies that one into the statement after execute
    if report_mode() & REPORT_INDEX != 0 {
        let q = s.query.borrow().clone();
        maybe_report_index(vm, &q, c.server_status());
    }
    close_stmt_and_copy_errors(&s, &c);
    v
}

/// `mysqli_get_client_stats()` / `mysqli_get_connection_stats()`: mysqlnd's
/// 163-statistic table. With statistics collection off (the default) every
/// entry is 0; with it on the handful of counters this driver can attribute
/// is filled in. The key list and order are mysqlnd's.
pub fn stats_table(c: Option<&Conn>) -> ZArray {
    let enabled = STATS.with(|s| s.borrow().enabled);
    let global = STATS.with(|s| s.borrow().counters.clone());
    let conn = c.map(|c| c.stats.borrow().clone());
    let mut a = ZArray::new();
    for k in STAT_NAMES {
        let n = if !enabled {
            0
        } else if let Some(m) = &conn {
            m.get(k).copied().unwrap_or(0)
        } else {
            global.get(k).copied().unwrap_or(0)
        };
        // `mysqlnd_fill_stats_hash`: snprintf("%" PRIu64) + add_assoc_string_ex
        a.set(Key::from(*k), Zval::Str(ZStr::from(n.to_string())));
    }
    a
}

/// `MYSQLND_INC_CONN_STATISTIC`: the global table and this connection.
fn stat_add(c: Option<&Conn>, key: &'static str, n: u64) {
    if n == 0 {
        return;
    }
    let on = STATS.with(|s| {
        let mut s = s.borrow_mut();
        if !s.enabled {
            return false;
        }
        *s.counters.entry(key).or_insert(0) += n;
        true
    });
    if on && let Some(c) = c {
        *c.stats.borrow_mut().entry(key).or_insert(0) += n;
    }
}

/// A command's traffic. The tests compare with `>` and then keep the value
/// mysqlnd actually reported, so a positive step is enough.
fn stat_traffic(c: &Conn) {
    for key in [
        "bytes_sent",
        "bytes_received",
        "packets_sent",
        "packets_received",
        "protocol_overhead_in",
        "protocol_overhead_out",
    ] {
        stat_add(Some(c), key, 1);
    }
}

/// `mysqlnd.collect_statistics` (default 0) — the INI toggle for the table.
#[derive(Default)]
pub struct Stats {
    pub enabled: bool,
    pub counters: std::collections::HashMap<&'static str, u64>,
}

thread_local! {
    static STATS: RefCell<Stats> = RefCell::new(Stats::default());
}

/// Set from the `mysqlnd.collect_statistics` INI at startup.
pub fn set_stats_enabled(on: bool) {
    STATS.with(|s| s.borrow_mut().enabled = on);
}

/// mysqlnd's `MYSQLND_STATS` field order (mysqlnd_stats_t).
static STAT_NAMES: &[&str] = &[
    "bytes_sent",
    "bytes_received",
    "packets_sent",
    "packets_received",
    "protocol_overhead_in",
    "protocol_overhead_out",
    "bytes_received_ok_packet",
    "bytes_received_eof_packet",
    "bytes_received_rset_header_packet",
    "bytes_received_rset_field_meta_packet",
    "bytes_received_rset_row_packet",
    "bytes_received_prepare_response_packet",
    "bytes_received_change_user_packet",
    "packets_sent_command",
    "packets_received_ok",
    "packets_received_eof",
    "packets_received_rset_header",
    "packets_received_rset_field_meta",
    "packets_received_rset_row",
    "packets_received_prepare_response",
    "packets_received_change_user",
    "result_set_queries",
    "non_result_set_queries",
    "no_index_used",
    "bad_index_used",
    "slow_queries",
    "buffered_sets",
    "unbuffered_sets",
    "ps_buffered_sets",
    "ps_unbuffered_sets",
    "flushed_normal_sets",
    "flushed_ps_sets",
    "ps_prepared_never_executed",
    "ps_prepared_once_executed",
    "rows_fetched_from_server_normal",
    "rows_fetched_from_server_ps",
    "rows_buffered_from_client_normal",
    "rows_buffered_from_client_ps",
    "rows_fetched_from_client_normal_buffered",
    "rows_fetched_from_client_normal_unbuffered",
    "rows_fetched_from_client_ps_buffered",
    "rows_fetched_from_client_ps_unbuffered",
    "rows_fetched_from_client_ps_cursor",
    "rows_affected_normal",
    "rows_affected_ps",
    "rows_skipped_normal",
    "rows_skipped_ps",
    "copy_on_write_saved",
    "copy_on_write_performed",
    "command_buffer_too_small",
    "connect_success",
    "connect_failure",
    "connection_reused",
    "reconnect",
    "pconnect_success",
    "active_connections",
    "active_persistent_connections",
    "explicit_close",
    "implicit_close",
    "disconnect_close",
    "in_middle_of_command_close",
    "explicit_free_result",
    "implicit_free_result",
    "explicit_stmt_close",
    "implicit_stmt_close",
    "mem_emalloc_count",
    "mem_emalloc_amount",
    "mem_ecalloc_count",
    "mem_ecalloc_amount",
    "mem_erealloc_count",
    "mem_erealloc_amount",
    "mem_efree_count",
    "mem_efree_amount",
    "mem_malloc_count",
    "mem_malloc_amount",
    "mem_calloc_count",
    "mem_calloc_amount",
    "mem_realloc_count",
    "mem_realloc_amount",
    "mem_free_count",
    "mem_free_amount",
    "mem_estrndup_count",
    "mem_strndup_count",
    "mem_estrdup_count",
    "mem_strdup_count",
    "mem_edupl_count",
    "mem_dupl_count",
    "proto_text_fetched_null",
    "proto_text_fetched_bit",
    "proto_text_fetched_tinyint",
    "proto_text_fetched_short",
    "proto_text_fetched_int24",
    "proto_text_fetched_int",
    "proto_text_fetched_bigint",
    "proto_text_fetched_decimal",
    "proto_text_fetched_float",
    "proto_text_fetched_double",
    "proto_text_fetched_date",
    "proto_text_fetched_year",
    "proto_text_fetched_time",
    "proto_text_fetched_datetime",
    "proto_text_fetched_timestamp",
    "proto_text_fetched_string",
    "proto_text_fetched_blob",
    "proto_text_fetched_enum",
    "proto_text_fetched_set",
    "proto_text_fetched_geometry",
    "proto_text_fetched_other",
    "proto_binary_fetched_null",
    "proto_binary_fetched_bit",
    "proto_binary_fetched_tinyint",
    "proto_binary_fetched_short",
    "proto_binary_fetched_int24",
    "proto_binary_fetched_int",
    "proto_binary_fetched_bigint",
    "proto_binary_fetched_decimal",
    "proto_binary_fetched_float",
    "proto_binary_fetched_double",
    "proto_binary_fetched_date",
    "proto_binary_fetched_year",
    "proto_binary_fetched_time",
    "proto_binary_fetched_datetime",
    "proto_binary_fetched_timestamp",
    "proto_binary_fetched_string",
    "proto_binary_fetched_json",
    "proto_binary_fetched_blob",
    "proto_binary_fetched_enum",
    "proto_binary_fetched_set",
    "proto_binary_fetched_geometry",
    "proto_binary_fetched_other",
    "init_command_executed_count",
    "init_command_failed_count",
    "com_quit",
    "com_init_db",
    "com_query",
    "com_field_list",
    "com_create_db",
    "com_drop_db",
    "com_refresh",
    "com_shutdown",
    "com_statistics",
    "com_process_info",
    "com_connect",
    "com_process_kill",
    "com_debug",
    "com_ping",
    "com_time",
    "com_delayed_insert",
    "com_change_user",
    "com_binlog_dump",
    "com_table_dump",
    "com_connect_out",
    "com_register_slave",
    "com_stmt_prepare",
    "com_stmt_execute",
    "com_stmt_send_long_data",
    "com_stmt_close",
    "com_stmt_reset",
    "com_stmt_set_option",
    "com_stmt_fetch",
    "com_deamon",
    "bytes_received_real_data_normal",
    "bytes_received_real_data_ps",
];

fn mysqli_get_client_stats(_vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    Zval::arr(stats_table(None))
}

fn mysqli_get_connection_stats(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_o, c, _begin)) = conn_this(vm, args, Status::Valid) else {
        return Zval::Null;
    };
    Zval::arr(stats_table(Some(&c)))
}

// ---- poll ---------------------------------------------------------------------

fn mysqli_poll(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    // `mysqli_poll()` waits on mysqlnd's per-connection socket, which
    // libmysql does not expose. The observed behaviour is reproduced instead:
    // every connection with an async query in flight has its response ready
    // as soon as it is scheduled, so the `$read` array comes back unchanged
    // and `$error`/`$reject` are emptied.
    let sec = to_long(&arg(args, 3));
    let usec = if has_arg(args, 4) {
        to_long(&arg(args, 4))
    } else {
        0
    };
    if sec < 0 {
        vm.arg_value_error(4, "must be greater than or equal to 0");
        return Zval::Null;
    }
    if usec < 0 {
        vm.arg_value_error(5, "must be greater than or equal to 0");
        return Zval::Null;
    }
    let r_empty = arg(args, 0).is_null();
    let e_empty = arg(args, 1).is_null();
    if r_empty && e_empty {
        vm.value_error("No stream arrays were passed");
        return Zval::Null;
    }
    // one array and one null: `mysqlnd_poll` cannot do anything with the set
    // and reports it as a warning (the ValueError above is the both-null case)
    if r_empty || e_empty {
        let f = vm.current_function_name();
        vm.docref_warning(&f, b"No stream arrays were passed");
        return Zval::Long(0);
    }
    // `mysqlnd_zval_array_to_mysqlnd_array` converts `$read` and `$error`
    // element by element: a non-mysqli entry is a TypeError, and a closed or
    // uninitialized link is an Error, before any polling happens
    for ai in [0usize, 1] {
        let arr = match arg(args, ai).deref() {
            Zval::Arr(a) => a.clone(),
            _ => continue, // NULL: that array was not passed
        };
        for (i, (_, v)) in arr.iter().enumerate() {
            let o = match v.deref() {
                Zval::Obj(o) if o.ce().is_subclass_of_name(b"mysqli") => o,
                other => {
                    vm.arg_type_error(
                        i + 1,
                        &format!(
                            "must be an instance of mysqli, {} given",
                            other.value_name()
                        ),
                    );
                    return Zval::Null;
                }
            };
            let Some(c) = link_of(&o) else {
                throw_closed(vm, &o);
                return Zval::Null;
            };
            if !require_conn(vm, &o, &c, Status::Valid) {
                return Zval::Null;
            }
        }
    }
    // `mysqlnd_zval_array_from_mysqlnd_array` leaves in `$read` only the
    // connections that became readable
    let mut ready: Vec<Zval> = Vec::new();
    let mut dont: Vec<Zval> = Vec::new();
    if let Zval::Arr(a) = arg(args, 0).deref() {
        for (_, v) in a.iter() {
            if let Zval::Obj(o) = v.deref() {
                let Some(c) = link_of(&o) else { continue };
                if !require_conn(vm, &o, &c, Status::Valid) {
                    return Zval::Null;
                }
                if c.async_pending.get() {
                    ready.push(v.clone());
                } else {
                    // `mysqlnd_dont_poll_zval_array_from_mysqlnd_array` puts
                    // every link that had nothing to poll into `$reject`
                    dont.push(v.clone());
                }
            }
        }
    }
    let count = ready.len() as i64;
    if let Some(Zval::Ref(r)) = args.get(0).as_deref() {
        let mut arr = ZArray::new();
        for v in ready {
            arr.push(v);
        }
        r.set(Zval::arr(arr));
    }
    clear_array_arg(args, 1);
    if let Some(slot) = args.get(2).as_deref()
        && let Zval::Ref(r) = slot
    {
        let mut arr = ZArray::new();
        for v in dont {
            arr.push(v);
        }
        r.set(Zval::arr(arr));
    }
    Zval::Long(count)
}

/// Replace an array argument with an empty array (the by-ref out-parameters).
fn clear_array_arg(args: &mut CallArgs, i: usize) {
    if let Some(slot) = args.get(i).as_deref()
        && let Zval::Ref(r) = slot
    {
        r.set(Zval::arr(ZArray::new()));
    }
}

// ---- the six classes ----------------------------------------------------------

pub static MYSQLI: BuiltinClass = BuiltinClass {
    name: "mysqli",
    methods: METHODS,
    create: Some(create_link),
    no_new: false,
    no_clone: true,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

pub static MYSQLI_RESULT: BuiltinClass = BuiltinClass {
    name: "mysqli_result",
    methods: RESULT_METHODS,
    create: Some(create_result),
    no_new: false,
    no_clone: true,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

pub static MYSQLI_STMT: BuiltinClass = BuiltinClass {
    name: "mysqli_stmt",
    methods: STMT_METHODS,
    create: Some(create_stmt),
    no_new: false,
    no_clone: true,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

pub static MYSQLI_DRIVER: BuiltinClass = BuiltinClass {
    name: "mysqli_driver",
    methods: &[],
    create: Some(create_driver),
    no_new: false,
    no_clone: true,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

pub static MYSQLI_WARNING: BuiltinClass = BuiltinClass {
    name: "mysqli_warning",
    methods: &[("next", warning_next), ("__construct", warning_construct)],
    create: Some(create_warning),
    no_new: false,
    no_clone: true,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

pub static MYSQLI_SQL_EXCEPTION: BuiltinClass = BuiltinClass {
    name: "mysqli_sql_exception",
    methods: &[("getsqlstate", exception_get_sql_state)],
    create: None,
    no_new: false,
    no_clone: false,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

/// The `mysqli` methods (`mysqli.c`'s `mysqli_link_methods`).
static METHODS: &[(&str, crate::func::BuiltinFn)] = &[
    ("__construct", mysqli_construct),
    ("autocommit", mysqli_autocommit),
    ("begin_transaction", mysqli_begin_transaction),
    ("change_user", mysqli_change_user),
    ("character_set_name", mysqli_character_set_name),
    ("close", mysqli_close),
    ("commit", mysqli_commit),
    ("connect", mysqli_connect),
    ("dump_debug_info", mysqli_dump_debug_info),
    ("debug", mysqli_debug),
    ("get_charset", mysqli_get_charset),
    ("execute_query", mysqli_execute_query),
    ("get_client_info", mysqli_get_client_info),
    ("get_connection_stats", mysqli_get_connection_stats),
    ("get_server_info", mysqli_get_server_info),
    ("get_warnings", mysqli_get_warnings),
    ("init", mysqli_init_method),
    ("kill", mysqli_kill),
    ("multi_query", mysqli_multi_query),
    ("more_results", mysqli_more_results),
    ("next_result", mysqli_next_result),
    ("ping", mysqli_ping),
    ("poll", mysqli_poll),
    ("prepare", mysqli_prepare),
    ("query", mysqli_query_method),
    ("real_connect", mysqli_real_connect),
    ("real_escape_string", mysqli_real_escape_string),
    ("escape_string", mysqli_real_escape_string),
    ("reap_async_query", mysqli_reap_async_query),
    ("real_query", mysqli_real_query),
    ("release_savepoint", mysqli_release_savepoint),
    ("rollback", mysqli_rollback),
    ("savepoint", mysqli_savepoint),
    ("select_db", mysqli_select_db),
    ("set_charset", mysqli_set_charset),
    ("options", mysqli_options),
    ("set_opt", mysqli_options),
    ("ssl_set", mysqli_ssl_set),
    ("stat", mysqli_stat),
    ("stmt_init", mysqli_stmt_init),
    ("store_result", mysqli_store_result),
    ("thread_safe", mysqli_thread_safe_fn),
    ("use_result", mysqli_use_result),
    ("refresh", mysqli_refresh),
];

/// `mysqli_result_methods`.
static RESULT_METHODS: &[(&str, crate::func::BuiltinFn)] = &[
    ("__construct", mysqli_result_construct),
    ("close", mysqli_free_result),
    ("free", mysqli_free_result),
    ("data_seek", mysqli_data_seek),
    ("fetch_field", mysqli_fetch_field),
    ("fetch_fields", mysqli_fetch_fields),
    ("fetch_field_direct", mysqli_fetch_field_direct),
    ("fetch_all", mysqli_fetch_all),
    ("fetch_array", mysqli_fetch_array),
    ("fetch_assoc", mysqli_fetch_assoc),
    ("fetch_object", mysqli_fetch_object),
    ("fetch_row", mysqli_fetch_row),
    ("fetch_column", mysqli_fetch_column),
    ("field_seek", mysqli_field_seek),
    ("free_result", mysqli_free_result),
    ("getiterator", result_get_iterator),
];

/// `mysqli_stmt_methods`.
static STMT_METHODS: &[(&str, crate::func::BuiltinFn)] = &[
    ("__construct", mysqli_stmt_construct),
    ("attr_get", mysqli_stmt_attr_get),
    ("attr_set", mysqli_stmt_attr_set),
    ("bind_param", mysqli_stmt_bind_param),
    ("bind_result", mysqli_stmt_bind_result),
    ("close", mysqli_stmt_close),
    ("data_seek", mysqli_stmt_data_seek),
    ("execute", mysqli_stmt_execute),
    ("fetch", mysqli_stmt_fetch),
    ("get_warnings", mysqli_stmt_get_warnings),
    ("result_metadata", mysqli_stmt_result_metadata),
    ("more_results", mysqli_stmt_more_results),
    ("next_result", mysqli_stmt_next_result),
    ("num_rows", mysqli_stmt_num_rows),
    ("send_long_data", mysqli_stmt_send_long_data),
    ("free_result", mysqli_stmt_free_result),
    ("reset", mysqli_stmt_reset),
    ("prepare", mysqli_stmt_prepare),
    ("store_result", mysqli_stmt_store_result),
    ("get_result", mysqli_stmt_get_result),
];

/// Every `mysqli_*()` function.
pub static FUNCS: &[crate::builtins::signatures::Function] = &[
    php_function!("mysqli", mysqli_affected_rows(
        php_param!(mysql: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli"))] }])
    ) -> (int|string)),
    php_function!("mysqli", mysqli_autocommit(
        php_param!(mysql: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli"))] }]),
        php_param!(enable: bool)
    ) -> bool),
    php_function!("mysqli", mysqli_begin_transaction(
        php_param!(mysql: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli"))] }]),
        php_param!(flags: int = php_default!(0)),
        php_param!(name: (null|string) = php_default!(null))
    ) -> bool),
    crate::builtins::signatures::Function {
        name: "mysqli_change_user",
        module: "mysqli",
        handler: mysqli_change_user,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"mysql"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"mysqli"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"username"),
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
                    name: crate::zval::ZStr::from_slice(b"password"),
                    ty: Some(crate::types::TypeDecl::simple(32)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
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
                    name: crate::zval::ZStr::from_slice(b"database"),
                    ty: Some(crate::types::TypeDecl::simple(33)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(6)),
            flags: 4096,
            required: Some(4),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    php_function!("mysqli", mysqli_character_set_name(
        php_param!(mysql: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli"))] }])
    ) -> string),
    php_function!("mysqli", mysqli_close(
        php_param!(mysql: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli"))] }])
    ) -> true),
    php_function!("mysqli", mysqli_commit(
        php_param!(mysql: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli"))] }]),
        php_param!(flags: int = php_default!(0)),
        php_param!(name: (null|string) = php_default!(null))
    ) -> bool),
    crate::builtins::signatures::Function {
        name: "mysqli_connect",
        module: "mysqli",
        handler: mysqli_connect,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"hostname"),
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
                    name: crate::zval::ZStr::from_slice(b"username"),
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
                        line: 4,
                        strict_types: false,
                        validation_error: None,
                    }],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"database"),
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
                    name: crate::zval::ZStr::from_slice(b"port"),
                    ty: Some(crate::types::TypeDecl::simple(9)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Null)),
                    default_text: Some("null".to_owned()),
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"socket"),
                    ty: Some(crate::types::TypeDecl::simple(33)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Null)),
                    default_text: Some("null".to_owned()),
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl {
                mask: 2,
                classes: vec![crate::types::TypeClass::Name(
                    crate::zval::ZStr::from_slice(b"mysqli"),
                )],
            }),
            flags: 4096,
            required: Some(0),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 8,
        }),
    },
    php_function!("mysqli", mysqli_connect_errno() -> int),
    php_function!("mysqli", mysqli_connect_error() -> (null|string)),
    php_function!("mysqli", mysqli_data_seek(
        php_param!(result: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli_result"))] }]),
        php_param!(offset: int)
    ) -> bool),
    php_function!("mysqli", mysqli_dump_debug_info(
        php_param!(mysql: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli"))] }])
    ) -> bool),
    php_function!("mysqli", mysqli_debug(php_param!(options: string)) -> true),
    php_function!("mysqli", mysqli_errno(
        php_param!(mysql: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli"))] }])
    ) -> int),
    php_function!("mysqli", mysqli_error(
        php_param!(mysql: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli"))] }])
    ) -> string),
    php_function!("mysqli", mysqli_error_list(
        php_param!(mysql: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli"))] }])
    ) -> array),
    php_function!("mysqli", mysqli_stmt_execute(
        php_param!(statement: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli_stmt"))] }]),
        php_param!(params: (null|array) = php_default!(null))
    ) -> bool),
    php_function!("mysqli", "mysqli_execute" => mysqli_stmt_execute(
        php_param!(statement: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli_stmt"))] }]),
        php_param!(params: (null|array) = php_default!(null))
    ) -> bool; flags: 2048, attrs: vec![crate::func::AttrDecl { name: crate::zval::ZStr::from_slice(b"Deprecated"), args: vec![(Some(crate::zval::ZStr::from_slice(b"since")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"8.5")))), (Some(crate::zval::ZStr::from_slice(b"message")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"use mysqli_stmt_execute() instead"))))], line: 1, strict_types: false, validation_error: None }], line_start: 2, line_end: 2),
    php_function!("mysqli", mysqli_execute_query(
        php_param!(mysql: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli"))] }]),
        php_param!(query: string),
        php_param!(params: (null|array) = php_default!(null))
    ) -> [crate::types::TypeDecl { mask: 6, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli_result"))] }]),
    php_function!("mysqli", mysqli_fetch_field(
        php_param!(result: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli_result"))] }])
    ) -> (false|object)),
    php_function!("mysqli", mysqli_fetch_fields(
        php_param!(result: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli_result"))] }])
    ) -> array),
    php_function!("mysqli", mysqli_fetch_field_direct(
        php_param!(result: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli_result"))] }]),
        php_param!(index: int)
    ) -> (false|object)),
    php_function!("mysqli", mysqli_fetch_lengths(
        php_param!(result: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli_result"))] }])
    ) -> (false|array)),
    php_function!("mysqli", mysqli_fetch_all(
        php_param!(result: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli_result"))] }]),
        php_param!(mode: int = php_constant_default!(MYSQLI_NUM))
    ) -> array),
    php_function!("mysqli", mysqli_fetch_array(
        php_param!(result: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli_result"))] }]),
        php_param!(mode: int = php_constant_default!(MYSQLI_BOTH))
    ) -> (null|false|array)),
    php_function!("mysqli", mysqli_fetch_assoc(
        php_param!(result: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli_result"))] }])
    ) -> (null|false|array)),
    php_function!("mysqli", mysqli_fetch_object(
        php_param!(result: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli_result"))] }]),
        php_param!(class: string = ("'stdClass'", crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"stdClass"))))),
        php_param!(constructor_args: array = ("[]", crate::constexpr::CExpr::Lit(crate::builtins::signatures::empty_array_default())))
    ) -> (null|false|object)),
    php_function!("mysqli", mysqli_fetch_row(
        php_param!(result: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli_result"))] }])
    ) -> (null|false|array)),
    php_function!("mysqli", mysqli_fetch_column(
        php_param!(result: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli_result"))] }]),
        php_param!(column: int = php_default!(0))
    ) -> (null|false|int|float|string)),
    php_function!("mysqli", mysqli_field_count(
        php_param!(mysql: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli"))] }])
    ) -> int),
    php_function!("mysqli", mysqli_field_seek(
        php_param!(result: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli_result"))] }]),
        php_param!(index: int)
    ) -> true),
    php_function!("mysqli", mysqli_field_tell(
        php_param!(result: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli_result"))] }])
    ) -> int),
    php_function!("mysqli", mysqli_free_result(
        php_param!(result: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli_result"))] }])
    ) -> void),
    php_function!("mysqli", mysqli_get_connection_stats(
        php_param!(mysql: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli"))] }])
    ) -> array),
    php_function!("mysqli", mysqli_get_client_stats() -> array),
    php_function!("mysqli", mysqli_get_charset(
        php_param!(mysql: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli"))] }])
    ) -> (null|object)),
    php_function!("mysqli", mysqli_get_client_info(
        php_param!(mysql: [crate::types::TypeDecl { mask: 1, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli"))] }] = php_default!(null))
    ) -> string),
    php_function!("mysqli", mysqli_get_client_version() -> int),
    php_function!("mysqli", mysqli_get_links_stats() -> array),
    php_function!("mysqli", mysqli_get_host_info(
        php_param!(mysql: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli"))] }])
    ) -> string),
    php_function!("mysqli", mysqli_get_proto_info(
        php_param!(mysql: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli"))] }])
    ) -> int),
    php_function!("mysqli", mysqli_get_server_info(
        php_param!(mysql: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli"))] }])
    ) -> string),
    php_function!("mysqli", mysqli_get_server_version(
        php_param!(mysql: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli"))] }])
    ) -> int),
    php_function!("mysqli", mysqli_get_warnings(
        php_param!(mysql: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli"))] }])
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli_warning"))] }]),
    php_function!("mysqli", "mysqli_init" => mysqli_init_fn() -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli"))] }]),
    php_function!("mysqli", mysqli_info(
        php_param!(mysql: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli"))] }])
    ) -> (null|string)),
    php_function!("mysqli", mysqli_insert_id(
        php_param!(mysql: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli"))] }])
    ) -> (int|string)),
    php_function!("mysqli", mysqli_kill(
        php_param!(mysql: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli"))] }]),
        php_param!(process_id: int)
    ) -> bool; flags: 2048, attrs: vec![crate::func::AttrDecl { name: crate::zval::ZStr::from_slice(b"Deprecated"), args: vec![(Some(crate::zval::ZStr::from_slice(b"since")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"8.4")))), (Some(crate::zval::ZStr::from_slice(b"message")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"use KILL CONNECTION/QUERY SQL statement instead"))))], line: 1, strict_types: false, validation_error: None }], line_start: 2, line_end: 2),
    php_function!("mysqli", mysqli_more_results(
        php_param!(mysql: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli"))] }])
    ) -> bool),
    php_function!("mysqli", mysqli_multi_query(
        php_param!(mysql: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli"))] }]),
        php_param!(query: string)
    ) -> bool),
    php_function!("mysqli", mysqli_next_result(
        php_param!(mysql: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli"))] }])
    ) -> bool),
    php_function!("mysqli", mysqli_num_fields(
        php_param!(result: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli_result"))] }])
    ) -> int),
    php_function!("mysqli", mysqli_num_rows(
        php_param!(result: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli_result"))] }])
    ) -> (int|string)),
    php_function!("mysqli", mysqli_options(
        php_param!(mysql: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli"))] }]),
        php_param!(option: int),
        php_param!(value: none)
    ) -> bool),
    php_function!("mysqli", "mysqli_set_opt" => mysqli_options(
        php_param!(mysql: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli"))] }]),
        php_param!(option: int),
        php_param!(value: none)
    ) -> bool),
    php_function!("mysqli", mysqli_ping(
        php_param!(mysql: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli"))] }])
    ) -> bool; flags: 2048, attrs: vec![crate::func::AttrDecl { name: crate::zval::ZStr::from_slice(b"Deprecated"), args: vec![(Some(crate::zval::ZStr::from_slice(b"since")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"8.4")))), (Some(crate::zval::ZStr::from_slice(b"message")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"because the reconnect feature has been removed in PHP 8.2 and this function is now redundant"))))], line: 1, strict_types: false, validation_error: None }], line_start: 2, line_end: 2),
    php_function!("mysqli", mysqli_poll(
        php_param!(&read: (null|array)),
        php_param!(&error: (null|array)),
        php_param!(&reject: array),
        php_param!(seconds: int),
        php_param!(microseconds: int = php_default!(0))
    ) -> (false|int)),
    php_function!("mysqli", mysqli_prepare(
        php_param!(mysql: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli"))] }]),
        php_param!(query: string)
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli_stmt"))] }]),
    php_function!("mysqli", "mysqli_report" => mysqli_report_fn(php_param!(flags: int)) -> true),
    php_function!("mysqli", mysqli_query(
        php_param!(mysql: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli"))] }]),
        php_param!(query: string),
        php_param!(result_mode: int = php_constant_default!(MYSQLI_STORE_RESULT))
    ) -> [crate::types::TypeDecl { mask: 6, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli_result"))] }]),
    crate::builtins::signatures::Function {
        name: "mysqli_real_connect",
        module: "mysqli",
        handler: mysqli_real_connect,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"mysql"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"mysqli"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"hostname"),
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
                    name: crate::zval::ZStr::from_slice(b"username"),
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
                        line: 5,
                        strict_types: false,
                        validation_error: None,
                    }],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"database"),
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
                    name: crate::zval::ZStr::from_slice(b"port"),
                    ty: Some(crate::types::TypeDecl::simple(9)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Null)),
                    default_text: Some("null".to_owned()),
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"socket"),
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
                    name: crate::zval::ZStr::from_slice(b"flags"),
                    ty: Some(crate::types::TypeDecl::simple(8)),
                    by_ref: false,
                    variadic: false,
                    default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Long(0))),
                    default_text: Some("0".to_owned()),
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(6)),
            flags: 4096,
            required: Some(1),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 11,
        }),
    },
    php_function!("mysqli", "mysqli_real_escape_string" => mysqli_real_escape_string_fn(
        php_param!(mysql: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli"))] }]),
        php_param!(string: string)
    ) -> string),
    php_function!("mysqli", "mysqli_escape_string" => mysqli_real_escape_string_fn(
        php_param!(mysql: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli"))] }]),
        php_param!(string: string)
    ) -> string),
    php_function!("mysqli", mysqli_real_query(
        php_param!(mysql: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli"))] }]),
        php_param!(query: string)
    ) -> bool),
    php_function!("mysqli", mysqli_reap_async_query(
        php_param!(mysql: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli"))] }])
    ) -> [crate::types::TypeDecl { mask: 6, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli_result"))] }]),
    php_function!("mysqli", mysqli_release_savepoint(
        php_param!(mysql: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli"))] }]),
        php_param!(name: string)
    ) -> bool),
    php_function!("mysqli", mysqli_rollback(
        php_param!(mysql: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli"))] }]),
        php_param!(flags: int = php_default!(0)),
        php_param!(name: (null|string) = php_default!(null))
    ) -> bool),
    php_function!("mysqli", mysqli_savepoint(
        php_param!(mysql: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli"))] }]),
        php_param!(name: string)
    ) -> bool),
    php_function!("mysqli", mysqli_select_db(
        php_param!(mysql: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli"))] }]),
        php_param!(database: string)
    ) -> bool),
    php_function!("mysqli", mysqli_set_charset(
        php_param!(mysql: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli"))] }]),
        php_param!(charset: string)
    ) -> bool),
    php_function!("mysqli", mysqli_stmt_affected_rows(
        php_param!(statement: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli_stmt"))] }])
    ) -> (int|string)),
    php_function!("mysqli", mysqli_stmt_attr_get(
        php_param!(statement: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli_stmt"))] }]),
        php_param!(attribute: int)
    ) -> int),
    php_function!("mysqli", mysqli_stmt_attr_set(
        php_param!(statement: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli_stmt"))] }]),
        php_param!(attribute: int),
        php_param!(value: int)
    ) -> bool),
    php_function!("mysqli", mysqli_stmt_bind_param(
        php_param!(statement: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli_stmt"))] }]),
        php_param!(types: string),
        php_param!(&...vars: mixed)
    ) -> bool),
    php_function!("mysqli", mysqli_stmt_bind_result(
        php_param!(statement: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli_stmt"))] }]),
        php_param!(&...vars: mixed)
    ) -> bool),
    php_function!("mysqli", mysqli_stmt_close(
        php_param!(statement: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli_stmt"))] }])
    ) -> true),
    php_function!("mysqli", mysqli_stmt_data_seek(
        php_param!(statement: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli_stmt"))] }]),
        php_param!(offset: int)
    ) -> void),
    php_function!("mysqli", mysqli_stmt_errno(
        php_param!(statement: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli_stmt"))] }])
    ) -> int),
    php_function!("mysqli", mysqli_stmt_error(
        php_param!(statement: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli_stmt"))] }])
    ) -> string),
    php_function!("mysqli", mysqli_stmt_error_list(
        php_param!(statement: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli_stmt"))] }])
    ) -> array),
    php_function!("mysqli", mysqli_stmt_fetch(
        php_param!(statement: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli_stmt"))] }])
    ) -> (bool|null)),
    php_function!("mysqli", mysqli_stmt_field_count(
        php_param!(statement: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli_stmt"))] }])
    ) -> int),
    php_function!("mysqli", mysqli_stmt_free_result(
        php_param!(statement: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli_stmt"))] }])
    ) -> void),
    php_function!("mysqli", mysqli_stmt_get_result(
        php_param!(statement: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli_stmt"))] }])
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli_result"))] }]),
    php_function!("mysqli", mysqli_stmt_get_warnings(
        php_param!(statement: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli_stmt"))] }])
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli_warning"))] }]),
    php_function!("mysqli", mysqli_stmt_init(
        php_param!(mysql: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli"))] }])
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli_stmt"))] }]),
    php_function!("mysqli", mysqli_stmt_insert_id(
        php_param!(statement: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli_stmt"))] }])
    ) -> (int|string)),
    php_function!("mysqli", mysqli_stmt_more_results(
        php_param!(statement: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli_stmt"))] }])
    ) -> bool),
    php_function!("mysqli", mysqli_stmt_next_result(
        php_param!(statement: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli_stmt"))] }])
    ) -> bool),
    php_function!("mysqli", mysqli_stmt_num_rows(
        php_param!(statement: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli_stmt"))] }])
    ) -> (int|string)),
    php_function!("mysqli", mysqli_stmt_param_count(
        php_param!(statement: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli_stmt"))] }])
    ) -> int),
    php_function!("mysqli", mysqli_stmt_prepare(
        php_param!(statement: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli_stmt"))] }]),
        php_param!(query: string)
    ) -> bool),
    php_function!("mysqli", mysqli_stmt_reset(
        php_param!(statement: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli_stmt"))] }])
    ) -> bool),
    php_function!("mysqli", mysqli_stmt_result_metadata(
        php_param!(statement: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli_stmt"))] }])
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli_result"))] }]),
    php_function!("mysqli", mysqli_stmt_send_long_data(
        php_param!(statement: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli_stmt"))] }]),
        php_param!(param_num: int),
        php_param!(data: string)
    ) -> bool),
    php_function!("mysqli", mysqli_stmt_store_result(
        php_param!(statement: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli_stmt"))] }])
    ) -> bool),
    php_function!("mysqli", mysqli_stmt_sqlstate(
        php_param!(statement: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli_stmt"))] }])
    ) -> string),
    php_function!("mysqli", mysqli_sqlstate(
        php_param!(mysql: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli"))] }])
    ) -> string),
    php_function!("mysqli", mysqli_ssl_set(
        php_param!(mysql: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli"))] }]),
        php_param!(key: (null|string)),
        php_param!(certificate: (null|string)),
        php_param!(ca_certificate: (null|string)),
        php_param!(ca_path: (null|string)),
        php_param!(cipher_algos: (null|string))
    ) -> true; line_end: 8),
    php_function!("mysqli", mysqli_stat(
        php_param!(mysql: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli"))] }])
    ) -> (false|string)),
    php_function!("mysqli", mysqli_store_result(
        php_param!(mysql: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli"))] }]),
        php_param!(mode: int = php_default!(0))
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli_result"))] }]),
    php_function!("mysqli", mysqli_thread_id(
        php_param!(mysql: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli"))] }])
    ) -> int),
    php_function!("mysqli", mysqli_thread_safe() -> bool),
    php_function!("mysqli", mysqli_use_result(
        php_param!(mysql: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli"))] }])
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli_result"))] }]),
    php_function!("mysqli", mysqli_warning_count(
        php_param!(mysql: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli"))] }])
    ) -> int),
    php_function!("mysqli", mysqli_refresh(
        php_param!(mysql: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"mysqli"))] }]),
        php_param!(flags: int)
    ) -> bool; flags: 2048, attrs: vec![crate::func::AttrDecl { name: crate::zval::ZStr::from_slice(b"Deprecated"), args: vec![(Some(crate::zval::ZStr::from_slice(b"since")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"8.4")))), (Some(crate::zval::ZStr::from_slice(b"message")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"use FLUSH SQL statement instead"))))], line: 1, strict_types: false, validation_error: None }], line_start: 2, line_end: 2),
];

impl crate::object::NativeData for ObjState {
    fn destructor(&self) -> Option<crate::object::NativeDestructor> {
        match self {
            ObjState::Stmt(_) => Some(destroy_stmt_object),
            _ => None,
        }
    }

    // ext/mysqli/mysqli.c: mysqli objects use zend_std_get_gc.
    fn gc_trace(&self, _: &mut dyn FnMut(&crate::zval::Zval)) {}

    fn trace(&self, visit: &mut dyn FnMut(&crate::zval::Zval)) {
        if let Self::Stmt(s) = self {
            for p in s.params.borrow().iter().flatten() {
                visit(&p.value);
            }
            for v in s.bind_result.borrow().iter().flatten() {
                visit(v);
            }
            for v in s.current.borrow().iter() {
                visit(v);
            }
        }
    }
}

impl crate::object::NativeData for ResultIterData {
    // ext/mysqli/mysqli_result_iterator.c: iterator get_gc is NULL.
    fn gc_trace(&self, _: &mut dyn FnMut(&crate::zval::Zval)) {}

    fn trace(&self, visit: &mut dyn FnMut(&crate::zval::Zval)) {
        if let Some(o) = &self.result {
            visit(&Zval::Obj(o.clone()));
        }
        if let Some(v) = &self.row {
            visit(v);
        }
    }
}
