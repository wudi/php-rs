//! ext/pgsql (`pgsql.c`): the procedural PostgreSQL extension over the same
//! `libpq.5.dylib` the reference PHP links.
//!
//! The `PQ*`/`lo_*` declarations and the shared error-text helpers live in
//! `builtins/libpq.rs`; this module is the PHP surface: `PgSql\Connection`,
//! `PgSql\Result` and `PgSql\Lob`, the 123 registered functions, the `pgsql.*` INI
//! directives and the phpinfo section.
//!
//! Ownership mirrors `pgsql.c` exactly: a connection owns its `PGconn` and
//! frees it (draining pending results first) when the last PHP reference dies;
//! a result owns its `PGresult` and clears it on `pg_free_result` or when the
//! object dies; a large-object handle owns nothing and only closes its
//! descriptor on the explicit `pg_lo_close()`.

use crate::args::Arguments as CallArgs;
use crate::array::BoxArray;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::{CStr, c_char, c_int, c_uint, c_void};
use std::rc::Rc;

use super::libpq::{self, PGconn, PGresult};
use super::{BuiltinClass, arg, has_arg};
use crate::array::{Key, ZArray};
use crate::object::{Extra, ZObj};
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

// ---- PHP-visible option bits (php_pgsql.h) ------------------------------------

/// `PGSQL_CONNECT_FORCE_NEW` / `PGSQL_CONNECT_ASYNC`.
const CONNECT_FORCE_NEW: i64 = 1 << 1;
const CONNECT_ASYNC: i64 = 1 << 2;

/// `php_pgsql_convert` options.
const CONV_IGNORE_DEFAULT: i64 = 1 << 1;
const CONV_FORCE_NULL: i64 = 1 << 2;
const CONV_IGNORE_NOT_NULL: i64 = 1 << 3;
const CONV_OPTS: i64 = CONV_IGNORE_DEFAULT | CONV_FORCE_NULL | CONV_IGNORE_NOT_NULL;

/// `php_pgsql_insert`/`update`/`select`/`delete` options.
const DML_NO_CONV: i64 = 1 << 8;
const DML_EXEC: i64 = 1 << 9;
const DML_ASYNC: i64 = 1 << 10;
const DML_STRING: i64 = 1 << 11;
const DML_ESCAPE: i64 = 1 << 12;

/// `PGSQL_ASSOC` / `PGSQL_NUM` / `PGSQL_BOTH`.
const FETCH_ASSOC: i64 = 1 << 0;
const FETCH_NUM: i64 = 1 << 1;
const FETCH_BOTH: i64 = FETCH_ASSOC | FETCH_NUM;

const NOTICE_LAST: i64 = 1;
const NOTICE_ALL: i64 = 2;
const NOTICE_CLEAR: i64 = 3;

const STATUS_LONG: i64 = 1;
const STATUS_STRING: i64 = 2;

const SEEK_SET_C: c_int = 0;
const SEEK_CUR_C: c_int = 1;
const SEEK_END_C: c_int = 2;

const LO_READ_BUF_SIZE: usize = 8192;
/// `InvalidOid`.
const INVALID_OID: c_uint = 0;

// ---- module state --------------------------------------------------------------

/// `pgsql.*` directives registered with `PHP_INI_SYSTEM`: `ini_set` refuses
/// them, only `-d`/the ini file reaches them (pgsql.c:489).
pub fn is_system_ini(name: &[u8]) -> bool {
    super::errfuncs::pgsql_system_ini(name)
}

/// The `(name, default)` pairs of ext/pgsql's `PHP_INI_BEGIN` block, in
/// registration order.
pub static INI_ENTRIES: &[(&str, &str)] = &[
    ("pgsql.allow_persistent", "1"),
    ("pgsql.max_persistent", "-1"),
    ("pgsql.max_links", "-1"),
    ("pgsql.auto_reset_persistent", "0"),
    ("pgsql.ignore_notice", "0"),
    ("pgsql.log_notice", "0"),
];

/// `PGG(...)`: the request-scoped state of `ext/pgsql`.
#[derive(Default)]
pub struct State {
    /// `PGG(default_link)`: the connection the optional-argument functions use
    pub default_link: Option<ZObj>,
    /// `PGG(connections)`: hash -> connection, so an identical connection
    /// string hands back the same object while it lives
    pub connections: Vec<(Vec<u8>, ZObj)>,
    /// `PGG(field_oids)` / `PGG(table_oids)`: the type-name and table-name
    /// caches `pg_field_type()` / `pg_field_table()` fill
    pub field_oids: HashMap<u32, Vec<u8>>,
    pub table_oids: HashMap<u32, Vec<u8>>,
    /// `EG(persistent_list)`: hash -> the shared `PGconn`, outliving the
    /// request the way Zend's persistent resources do
    pub persistent: Vec<(Vec<u8>, Rc<Persistent>)>,
    /// `PGG(num_links)` / `PGG(num_persistent)`, for `phpinfo()`
    pub num_links: i64,
    pub num_persistent: i64,
}

impl State {
    /// `PGG(connections)` lookup.
    fn find(&self, hash: &[u8]) -> Option<ZObj> {
        self.connections
            .iter()
            .find(|(h, _)| h.as_slice() == hash)
            .map(|(_, o)| o.clone())
    }

    fn remove(&mut self, hash: &[u8]) {
        self.connections.retain(|(h, _)| h.as_slice() != hash);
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
}

// ---- native object state -------------------------------------------------------

/// The `PGconn` behind a persistent link: `EG(persistent_list)` owns it, and
/// every `pg_pconnect` for the same hash hands out a link handle over it.
pub struct Persistent {
    conn: Cell<*mut PGconn>,
}

impl Drop for Persistent {
    fn drop(&mut self) {
        let c = self.conn.get();
        if c.is_null() {
            return;
        }
        drain_pending(c);
        unsafe {
            libpq::PQuntrace(c);
            libpq::PQfinish(c);
        }
        self.conn.set(std::ptr::null_mut());
    }
}

/// `pgsql_link_handle`: one PHP object's view of a connection. A non-persistent
/// link owns its `PGconn`; a persistent one shares the `Persistent` the
/// persistent list registered, and closing this handle only detaches it
/// (`pgsql_link_free` skips `PQfinish` for `persistent` links).
pub struct LinkShared {
    conn: Cell<*mut PGconn>,
    /// `link->hash`: the key in `PGG(connections)` / `EG(persistent_list)`
    hash: RefCell<Vec<u8>>,
    /// `link->notices`: None until the first notice arrives
    notices: RefCell<Option<Vec<Vec<u8>>>>,
    persistent: Cell<bool>,
}

impl LinkShared {
    fn new() -> LinkShared {
        LinkShared {
            conn: Cell::new(std::ptr::null_mut()),
            hash: RefCell::new(Vec::new()),
            notices: RefCell::new(None),
            persistent: Cell::new(false),
        }
    }

    fn conn(&self) -> *mut PGconn {
        self.conn.get()
    }
}

impl Drop for LinkShared {
    fn drop(&mut self) {
        // a persistent link outlives this handle: the persistent list closes
        // the PGconn, as `pgsql_link_free`'s `if (!link->persistent)` does
        if self.persistent.get() {
            return;
        }
        let c = self.conn.get();
        if !c.is_null() {
            drain_pending(c);
            unsafe {
                libpq::PQuntrace(c);
                libpq::PQfinish(c);
            }
            self.conn.set(std::ptr::null_mut());
        }
    }
}

/// `while ((res = PQgetResult(conn))) PQclear(res);` — libpq keeps handing out
/// results until it returns NULL.
fn drain_pending(c: *mut PGconn) {
    loop {
        let r = unsafe { libpq::PQgetResult(c) };
        if r.is_null() {
            break;
        }
        unsafe { libpq::PQclear(r) };
    }
}

/// A `PgSql\Connection` object.
pub struct LinkObj {
    shared: Rc<LinkShared>,
}
/// `pgsql_result_handle`.
pub struct ResultShared {
    /// the connection the result came from, for `pg_field_type()`'s catalog
    /// lookup; not owned
    conn: Cell<*mut PGconn>,
    result: Cell<*mut PGresult>,
    /// `pg_result->row`
    row: Cell<i32>,
}

impl ResultShared {
    fn new(conn: *mut PGconn, result: *mut PGresult) -> Rc<ResultShared> {
        Rc::new(ResultShared {
            conn: Cell::new(conn),
            result: Cell::new(result),
            row: Cell::new(0),
        })
    }

    fn result(&self) -> *mut PGresult {
        self.result.get()
    }
}

impl Drop for ResultShared {
    fn drop(&mut self) {
        let r = self.result.get();
        if !r.is_null() {
            unsafe { libpq::PQclear(r) };
            self.result.set(std::ptr::null_mut());
        }
    }
}

pub struct ResultObj {
    shared: Rc<ResultShared>,
}

/// `pgLofp`: a large-object descriptor. Zend frees nothing here, so neither do
/// we; `pg_lo_close()` is the only thing that closes the descriptor.
pub struct LobObj {
    conn: Cell<*mut PGconn>,
    lofd: c_int,
}

fn create_link(_vm: &mut Vm, _ce: &Rc<crate::class::ClassEntry>) -> Extra {
    Extra::Native(Box::new(LinkObj {
        shared: Rc::new(LinkShared::new()),
    }))
}

fn create_result(_vm: &mut Vm, _ce: &Rc<crate::class::ClassEntry>) -> Extra {
    // a Result only ever comes from a query function, which installs the state
    Extra::Native(Box::new(ResultObj {
        shared: ResultShared::new(std::ptr::null_mut(), std::ptr::null_mut()),
    }))
}

fn create_lob(_vm: &mut Vm, _ce: &Rc<crate::class::ClassEntry>) -> Extra {
    Extra::Native(Box::new(LobObj {
        conn: Cell::new(std::ptr::null_mut()),
        lofd: -1,
    }))
}

fn link_of(o: &ZObj) -> Option<Rc<LinkShared>> {
    o.native::<LinkObj, _>(|l| l.shared.clone())
}

fn result_of(o: &ZObj) -> Option<Rc<ResultShared>> {
    o.native::<ResultObj, _>(|r| r.shared.clone())
}

fn lob_of(o: &ZObj) -> Option<(Cell<*mut PGconn>, c_int)> {
    o.native::<LobObj, _>(|l| (l.conn.clone(), l.lofd))
}

// ---- error reporting -----------------------------------------------------------

/// Concatenate byte parts into a diagnostic message. `format!` would have to
/// round-trip through UTF-8, and these messages echo caller-supplied table and
/// field names, which need not be valid UTF-8.
macro_rules! bmsg {
    ($($e:expr),* $(,)?) => {{
        let mut v: Vec<u8> = Vec::new();
        $( v.extend_from_slice(::std::convert::AsRef::<[u8]>::as_ref(&$e)); )*
        v
    }};
}

/// `PHP_PQ_ERROR(text, pgsql)`: warn with the connection's (trimmed) message.
fn pq_error(vm: &mut Vm, conn: *mut PGconn, text: &str) {
    let msg = libpq::conn_error(conn);
    let f = vm.current_function_name();
    let m = bmsg!(f, "(): ", text, ": ", msg);
    vm.error_bytes(crate::vm::E::WARNING, &m);
}

/// `php_error_docref(NULL, level, format, ...)` for the running function.
fn docref(vm: &mut Vm, level: i64, msg: &[u8]) {
    let f = vm.current_function_name();
    let mut m = format!("{f}(): ").into_bytes();
    m.extend_from_slice(msg);
    // the message can carry arbitrary bytes (a table name from the caller), so
    // this must not go through a lossy UTF-8 round-trip
    vm.error_bytes(level, &m);
}

fn docref_warn(vm: &mut Vm, msg: &[u8]) {
    docref(vm, crate::vm::E::WARNING, msg);
}

fn docref_notice(vm: &mut Vm, msg: &[u8]) {
    docref(vm, crate::vm::E::NOTICE, msg);
}

/// `zend_throw_error(NULL, "No PostgreSQL connection opened yet")`.
const NO_LINK: &str = "No PostgreSQL connection opened yet";
/// `CHECK_PGSQL_LINK`.
const CLOSED_LINK: &str = "PostgreSQL connection has already been closed";
/// `CHECK_PGSQL_RESULT`.
const CLOSED_RESULT: &str = "PostgreSQL result has already been closed";
/// `CHECK_PGSQL_LOB`.
const CLOSED_LOB: &str = "PostgreSQL large object has already been closed";

fn nargs(vm: &Vm) -> usize {
    vm.frames.last().map(|f| f.num_args as usize).unwrap_or(0)
}

/// `Z_PARAM_OBJECT_OF_CLASS(zv, pgsql_link_ce)`: the positional TypeError the
/// overloaded functions raise for a first argument that is not a connection.
fn arg_conn(vm: &mut Vm, v: &Zval, argno: usize) -> Option<ZObj> {
    let v = v.deref();
    if let Zval::Obj(o) = &v
        && o.ce()
            .name
            .as_bytes()
            .eq_ignore_ascii_case(b"pgsql\\connection")
    {
        return Some(o.clone());
    }
    vm.arg_type_error(
        argno,
        "must be of type PgSql\\Connection when the connection is provided",
    );
    None
}

/// `FETCH_DEFAULT_LINK()` + `CHECK_DEFAULT_LINK()`: the implicit connection
/// (with its deprecation notice) or the "no connection" error.
fn default_link_checked(vm: &mut Vm) -> Option<Rc<LinkShared>> {
    let o = fetch_default_link(vm);
    let o = check_default_link(vm, o)?;
    checked_conn(vm, &o).ok().map(|(_, sh)| sh)
}

/// The C `"z"` spec used by the large-object OID arguments: a string is parsed
/// as an unsigned decimal (`is_valid_oid_string`), a long is range-checked, and
/// the message-named argument number differs per call site.
fn oid_from_zval(vm: &mut Vm, v: &Zval) -> Result<c_uint, ()> {
    match v.deref() {
        Zval::Str(s) => {
            if let Some(o) = parse_oid_string(s.as_bytes()) {
                Ok(o)
            } else {
                vm.value_error("Invalid OID value passed");
                Err(())
            }
        }
        Zval::Long(l) => {
            if l < 0 || l > u32::MAX as i64 {
                vm.value_error("Invalid OID value passed");
                return Err(());
            }
            if l < INVALID_OID as i64 {
                vm.value_error("Invalid OID value passed");
                return Err(());
            }
            Ok(l as c_uint)
        }
        other => {
            vm.type_error(format!(
                "OID value must be of type string|int, {} given",
                other.value_name()
            ));
            Err(())
        }
    }
}

/// `is_valid_oid_string`: `strtoul` over the whole string. C's `strtoul("")`
/// leaves `end_ptr` at the start, which *equals* `ZSTR_VAL(oid) + 0`, so the
/// empty string is a valid OID of 0.
fn parse_oid_string(s: &[u8]) -> Option<c_uint> {
    let mut i = 0;
    while i < s.len() && matches!(s[i], b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c) {
        i += 1;
    }
    // `strtoul` accepts a sign and negates the unsigned magnitude, so "-1"
    // becomes 4294967295; the C code's `<= InvalidOid` check cannot catch it
    let neg = s.get(i) == Some(&b'-');
    if neg || s.get(i) == Some(&b'+') {
        i += 1;
    }
    let mut v: u64 = 0;
    while i < s.len() && s[i].is_ascii_digit() {
        v = v.saturating_mul(10).saturating_add((s[i] - b'0') as u64);
        i += 1;
    }
    if i != s.len() {
        return None;
    }
    let v = if neg { v.wrapping_neg() } else { v };
    // strtoul saturates at ULONG_MAX; Oid is 32 bits, so the cast truncates
    Some(v as c_uint)
}

/// `FETCH_DEFAULT_LINK()`: the implicit connection plus its deprecation.
fn fetch_default_link(vm: &mut Vm) -> Option<ZObj> {
    let f = vm.current_function_name();
    vm.deprecated(format!(
        "{f}(): Automatic fetching of PostgreSQL connection is deprecated"
    ));
    vm.ext.pgsql_mut().default_link.clone()
}

/// `FETCH_DEFAULT_LINK_NO_WARNING()`.
fn default_link_nw(vm: &mut Vm) -> Option<ZObj> {
    vm.ext.pgsql_mut().default_link.clone()
}

/// `CHECK_DEFAULT_LINK(x)`.
fn check_default_link(vm: &mut Vm, l: Option<ZObj>) -> Option<ZObj> {
    if l.is_none() {
        vm.plain_error(NO_LINK);
    }
    l
}

/// `php_pgsql_set_default_link`.
fn set_default_link(vm: &mut Vm, o: Option<ZObj>) {
    vm.ext.pgsql_mut().default_link = o;
}

/// The live `PGconn` of a `PgSql\Connection`, or `Err(())` with the
/// CHECK_PGSQL_LINK error already thrown.
fn checked_conn(vm: &mut Vm, o: &ZObj) -> Result<(*mut PGconn, Rc<LinkShared>), ()> {
    let Some(sh) = link_of(o) else {
        vm.plain_error(CLOSED_LINK);
        return Err(());
    };
    if sh.conn().is_null() {
        vm.plain_error(CLOSED_LINK);
        return Err(());
    }
    Ok((sh.conn(), sh))
}

/// The live `PGresult` of a `PgSql\Result`, or `Err(())` with the
/// CHECK_PGSQL_RESULT error already thrown.
fn checked_result(vm: &mut Vm, o: &ZObj) -> Result<Rc<ResultShared>, ()> {
    let Some(sh) = result_of(o) else {
        vm.plain_error(CLOSED_RESULT);
        return Err(());
    };
    if sh.result().is_null() {
        vm.plain_error(CLOSED_RESULT);
        return Err(());
    }
    Ok(sh)
}

fn opt_conn_arg(_vm: &mut Vm, args: &CallArgs, i: usize) -> Result<Option<ZObj>, ()> {
    match arg(args, i) {
        Zval::Obj(o) => Ok(Some(o)),
        _ => Ok(None),
    }
}

/// The `?PgSql\Connection $connection = null` prologue: an explicit connection
/// or the deprecated default one.
fn conn_or_default(vm: &mut Vm, args: &CallArgs, i: usize) -> Result<Rc<LinkShared>, ()> {
    let (conn, sh) = match opt_conn_arg(vm, args, i)? {
        Some(o) => {
            let (c, sh) = checked_conn(vm, &o)?;
            (c, sh)
        }
        None => match default_link_checked(vm) {
            Some(sh) => (sh.conn(), sh),
            None => return Err(()),
        },
    };
    let _ = conn;
    Ok(sh)
}

/// The mandatory `PgSql\Connection $connection` prologue.
fn conn_arg(vm: &mut Vm, args: &CallArgs, i: usize) -> Result<(*mut PGconn, Rc<LinkShared>), ()> {
    let Some(o) = opt_conn_arg(vm, args, i)? else {
        // argument preparation already checked the object type
        vm.plain_error(CLOSED_LINK);
        return Err(());
    };
    checked_conn(vm, &o)
}

fn result_arg(vm: &mut Vm, args: &CallArgs, i: usize) -> Result<Rc<ResultShared>, ()> {
    let Some(o) = opt_conn_arg(vm, args, i)? else {
        vm.plain_error(CLOSED_RESULT);
        return Err(());
    };
    checked_result(vm, &o)
}

fn lob_arg(vm: &mut Vm, args: &CallArgs, i: usize) -> Result<(*mut PGconn, c_int), ()> {
    let Some(o) = opt_conn_arg(vm, args, i)? else {
        vm.plain_error(CLOSED_LOB);
        return Err(());
    };
    let Some((conn, lofd)) = lob_of(&o) else {
        vm.plain_error(CLOSED_LOB);
        return Err(());
    };
    if conn.get().is_null() {
        vm.plain_error(CLOSED_LOB);
        return Err(());
    }
    Ok((conn.get(), lofd))
}

// ---- notices -------------------------------------------------------------------

thread_local! {
    pub(super) static CB_VM: Cell<*mut c_void> = const { Cell::new(std::ptr::null_mut()) };
}

/// The notice processor runs inside a libpq call, so every entry point that
/// can produce one publishes its VM here for the duration.
struct VmGuard {
    prev: *mut c_void,
}

impl Drop for VmGuard {
    fn drop(&mut self) {
        CB_VM.with(|c| c.set(self.prev));
    }
}

fn cb_vm(vm: &mut Vm) -> VmGuard {
    let prev = CB_VM.with(|c| c.replace(std::ptr::from_mut(vm).cast()));
    VmGuard { prev }
}

/// `_php_pgsql_notice_handler`: record the trimmed notice on the connection
/// and, when `pgsql.log_notice` is on, report it as an E_NOTICE.
unsafe extern "C" fn notice_handler(arg: *mut c_void, message: *const c_char) {
    if arg.is_null() || message.is_null() {
        return;
    }
    let sh = unsafe { &*(arg as *const LinkShared) };
    let vm_ptr = CB_VM.with(|c| c.get());
    if vm_ptr.is_null() {
        return;
    }
    let vm = unsafe { &mut *vm_ptr.cast::<Vm<'_>>() };
    if vm.ini_on(b"pgsql.ignore_notice") {
        return;
    }
    let text = libpq::trim_message(unsafe { CStr::from_ptr(message) }.to_bytes());
    if vm.ini_on(b"pgsql.log_notice") {
        let f = vm.current_function_name();
        let mut m = format!("{f}(): ").into_bytes();
        m.extend_from_slice(&text);
        vm.notice(String::from_utf8_lossy(&m));
    }
    sh.notices
        .borrow_mut()
        .get_or_insert_with(Vec::new)
        .push(text);
}

// ---- connection management -----------------------------------------------------

/// The hash `php_pgsql_do_connect` builds: `"pgsql" + conninfo + "_" + flags`
/// with the FORCE_NEW bit removed (bug #39979).
fn conn_hash(conninfo: &[u8], flags: i64) -> Vec<u8> {
    let mut h = b"pgsql".to_vec();
    h.extend_from_slice(conninfo);
    h.push(b'_');
    h.extend_from_slice((flags & !CONNECT_FORCE_NEW).to_string().as_bytes());
    h
}

/// `pgsql_link_free`: drain results, close the connection unless persistent,
/// and forget it in `PGG(connections)`.
fn link_free(vm: &mut Vm, sh: &LinkShared) {
    let conn = sh.conn();
    if conn.is_null() {
        return;
    }
    loop {
        let r = unsafe { libpq::PQgetResult(conn) };
        if r.is_null() {
            break;
        }
        unsafe { libpq::PQclear(r) };
    }
    if !sh.persistent.get() {
        unsafe {
            libpq::PQuntrace(conn);
            libpq::PQfinish(conn);
        }
    }
    sh.conn.set(std::ptr::null_mut());
    vm.ext.pgsql_mut().num_links -= 1;
    let hash = sh.hash.borrow().clone();
    vm.ext.pgsql_mut().remove(&hash);
    *sh.notices.borrow_mut() = None;
}

/// `php_pgsql_do_connect`.
fn do_connect(vm: &mut Vm, args: &CallArgs, persistent: bool) -> Zval {
    let conninfo = vm.zval_to_bytes_silent(&arg(args, 0));
    let flags = if has_arg(args, 1) {
        crate::vm::ops::to_long(&arg(args, 1))
    } else {
        0
    };
    let hash = conn_hash(&conninfo, flags);
    let max_links = ini_long(vm, b"pgsql.max_links", -1);
    let max_persistent = ini_long(vm, b"pgsql.max_persistent", -1);
    let allow_persistent = vm.ini_on(b"pgsql.allow_persistent");

    let conn: *mut PGconn;
    let mut persistent_link = false;

    if persistent && allow_persistent {
        let existing = vm
            .ext
            .pgsql_mut()
            .persistent
            .iter()
            .find(|(h, _)| h.as_slice() == hash.as_slice())
            .map(|(_, sh)| sh.clone());
        match existing {
            None => {
                let num_links = vm.ext.pgsql_mut().num_links;
                if max_links != -1 && num_links >= max_links {
                    vm.warn(format!(
                        "pg_pconnect(): Cannot create new link. Too many open links ({num_links})"
                    ));
                    return Zval::Bool(false);
                }
                let num_persistent = vm.ext.pgsql_mut().num_persistent;
                if max_persistent != -1 && num_persistent >= max_persistent {
                    vm.warn(format!(
                        "pg_pconnect(): Cannot create new link. Too many open persistent links ({num_persistent})"
                    ));
                    return Zval::Bool(false);
                }
                conn = connect_db(vm, &conninfo);
                if conn.is_null() {
                    return Zval::Bool(false);
                }
                vm.ext.pgsql_mut().num_links += 1;
                vm.ext.pgsql_mut().num_persistent += 1;
                let sh = Rc::new(Persistent {
                    conn: Cell::new(conn),
                });
                vm.ext.pgsql_mut().persistent.push((hash.clone(), sh));
            }
            Some(sh) => {
                let c = sh.conn.get();
                if flags & CONNECT_FORCE_NEW != 0 {
                    drain_pending(c);
                    unsafe { libpq::PQreset(c) };
                }
                if ini_long(vm, b"pgsql.auto_reset_persistent", 0) & 1 != 0 {
                    let r = unsafe { libpq::PQexec(c, c"select 1".as_ptr()) };
                    if !r.is_null() {
                        unsafe { libpq::PQclear(r) };
                    }
                }
                if unsafe { libpq::PQstatus(c) } == libpq::CONNECTION_BAD {
                    // the link died: reset it, as the C code does
                    unsafe { libpq::PQreset(c) };
                    if unsafe { libpq::PQstatus(c) } == libpq::CONNECTION_BAD {
                        vm.warn("pg_pconnect(): PostgreSQL connection lost, unable to reconnect");
                        vm.ext
                            .pgsql_mut()
                            .persistent
                            .retain(|(h, _)| h.as_slice() != hash.as_slice());
                        return Zval::Bool(false);
                    }
                }
                let version = unsafe { libpq::PQparameterStatus(c, c"server_version".as_ptr()) };
                let v = String::from_utf8_lossy(&libpq::cstr(version)).into_owned();
                let ver: f64 = v
                    .split_whitespace()
                    .next()
                    .and_then(|t| t.parse().ok())
                    .unwrap_or(0.0);
                if ver >= 7.2 {
                    let r = unsafe { libpq::PQexec(c, c"RESET ALL;".as_ptr()) };
                    if !r.is_null() {
                        unsafe { libpq::PQclear(r) };
                    }
                }
                conn = c;
            }
        }
        persistent_link = true;
    } else {
        if flags & CONNECT_FORCE_NEW == 0
            && let Some(existing) = vm.ext.pgsql_mut().find(&hash)
        {
            set_default_link(vm, Some(existing.clone()));
            return Zval::Obj(existing);
        }
        let num_links = vm.ext.pgsql_mut().num_links;
        if max_links != -1 && num_links >= max_links {
            vm.warn(format!(
                "pg_connect(): Cannot create new link. Too many open links ({num_links})"
            ));
            return Zval::Bool(false);
        }
        conn = if flags & CONNECT_ASYNC != 0 {
            connect_start(vm, &conninfo)
        } else {
            connect_db(vm, &conninfo)
        };
        if conn.is_null() {
            return Zval::Bool(false);
        }
        vm.ext.pgsql_mut().num_links += 1;
    }

    let ce = match vm.find_class(b"PgSql\\Connection") {
        Some(ce) => ce,
        None => return Zval::Bool(false),
    };
    let o = vm.instantiate_raw(&ce);
    let Some(sh) = link_of(&o) else {
        return Zval::Bool(false);
    };
    sh.conn.set(conn);
    *sh.hash.borrow_mut() = hash.clone();
    sh.persistent.set(persistent_link);
    let o = Zval::Obj(o);
    if !persistent_link {
        vm.ext.pgsql_mut().store(
            &hash,
            match &o {
                Zval::Obj(x) => x.clone(),
                _ => unreachable!(),
            },
        );
    }
    // set the notice processor (unless pgsql.ignore_notice)
    if !vm.ini_on(b"pgsql.ignore_notice") {
        let sh = link_of(match &o {
            Zval::Obj(x) => x,
            _ => unreachable!(),
        })
        .unwrap();
        unsafe {
            libpq::PQsetNoticeProcessor(
                conn,
                Some(notice_handler),
                Rc::as_ptr(&sh) as *mut LinkShared as *mut c_void,
            )
        };
    }
    if let Zval::Obj(x) = &o {
        set_default_link(vm, Some(x.clone()));
    }
    o
}

/// `PQconnectdb` or `PQconnectStart`, reporting a failure the way the C code
/// does.
fn connect_db(vm: &mut Vm, conninfo: &[u8]) -> *mut PGconn {
    let cs = libpq::cstring(conninfo);
    let conn = unsafe { libpq::PQconnectdb(cs.as_ptr()) };
    if conn.is_null() || unsafe { libpq::PQstatus(conn) } == libpq::CONNECTION_BAD {
        let msg = libpq::conn_error(conn);
        if !conn.is_null() {
            unsafe { libpq::PQfinish(conn) };
        }
        let f = vm.current_function_name();
        let mut m = format!("{f}(): Unable to connect to PostgreSQL server: ").into_bytes();
        m.extend_from_slice(&msg);
        vm.warn(String::from_utf8_lossy(&m));
        return std::ptr::null_mut();
    }
    conn
}

/// `PQconnectStart` for `PGSQL_CONNECT_ASYNC`.
fn connect_start(vm: &mut Vm, conninfo: &[u8]) -> *mut PGconn {
    let cs = libpq::cstring(conninfo);
    let conn = unsafe { libpq::PQconnectStart(cs.as_ptr()) };
    if conn.is_null() || unsafe { libpq::PQstatus(conn) } == libpq::CONNECTION_BAD {
        let msg = libpq::conn_error(conn);
        if !conn.is_null() {
            unsafe { libpq::PQfinish(conn) };
        }
        let f = vm.current_function_name();
        let mut m = format!("{f}(): Unable to connect to PostgreSQL server: ").into_bytes();
        m.extend_from_slice(&msg);
        vm.warn(String::from_utf8_lossy(&m));
        return std::ptr::null_mut();
    }
    conn
}

/// An `i64` INI directive.
fn ini_long(vm: &Vm, name: &[u8], default: i64) -> i64 {
    match vm.ini.get(name) {
        Some(v) => crate::vm::ops::to_long(&Zval::Str(v.clone())),
        None => default,
    }
}

// ---- results -------------------------------------------------------------------

/// A `PgSql\Result` object from a raw `PGresult`.
fn make_result(vm: &mut Vm, conn: *mut PGconn, res: *mut PGresult) -> Option<Zval> {
    let ce = vm.find_class(b"PgSql\\Result")?;
    let o = vm.instantiate_raw(&ce);
    o.native::<ResultObj, _>(|r| {
        r.shared = ResultShared::new(conn, res);
    })?;
    Some(Zval::Obj(o))
}

/// The common tail of `pg_query`/`pg_query_params`/`pg_prepare`/`pg_execute`:
/// classify the status and either report or build the result object.
fn finish_query(vm: &mut Vm, conn: *mut PGconn, res: *mut PGresult) -> Zval {
    let status = if res.is_null() {
        unsafe { libpq::PQstatus(conn) }
    } else {
        unsafe { libpq::PQresultStatus(res) }
    };
    match status {
        libpq::PGRES_EMPTY_QUERY
        | libpq::PGRES_BAD_RESPONSE
        | libpq::PGRES_NONFATAL_ERROR
        | libpq::PGRES_FATAL_ERROR => {
            pq_error(vm, conn, "Query failed");
            if !res.is_null() {
                unsafe { libpq::PQclear(res) };
            }
            Zval::Bool(false)
        }
        _ => {
            if res.is_null() {
                Zval::Bool(false)
            } else {
                make_result(vm, conn, res).unwrap_or(Zval::Bool(false))
            }
        }
    }
}

/// `PQsetnonblocking(conn, 0)` plus the C notice when it fails.
fn set_blocking(vm: &mut Vm, conn: *mut PGconn) -> bool {
    if unsafe { libpq::PQsetnonblocking(conn, 0) } != 0 {
        docref_notice(vm, b"Cannot set connection to blocking mode");
        return false;
    }
    true
}

/// `PQgetResult` drained, reporting whether anything was left over.
fn drain_results(conn: *mut PGconn) -> bool {
    let mut leftover = false;
    loop {
        let r = unsafe { libpq::PQgetResult(conn) };
        if r.is_null() {
            break;
        }
        unsafe { libpq::PQclear(r) };
        leftover = true;
    }
    leftover
}

/// `_php_pgsql_free_params`-shaped argument marshalling: each element becomes
/// a NUL-terminated string, or NULL for a PHP null.
struct Params {
    owned: Vec<Option<std::ffi::CString>>,
    ptrs: Vec<*const c_char>,
}

impl Params {
    fn new() -> Params {
        Params {
            owned: Vec::new(),
            ptrs: Vec::new(),
        }
    }

    /// Append one value; `Err(())` means a conversion threw.
    fn push(&mut self, vm: &mut Vm, v: &Zval, strict: bool) -> Result<(), ()> {
        let v = v.deref();
        if v.is_null() {
            self.owned.push(None);
            self.ptrs.push(std::ptr::null());
            return Ok(());
        }
        let s = if strict {
            // `zval_try_get_string` still converts, but reports a failure
            match vm.to_zstr(&v) {
                Some(s) => s,
                None => {
                    if vm.exception.is_none() {
                        vm.type_error("Parameter must be a string");
                    }
                    return Err(());
                }
            }
        } else {
            vm.to_zstr(&v).unwrap_or_else(ZStr::empty)
        };
        self.owned.push(Some(libpq::cstring(s.as_bytes())));
        self.ptrs
            .push(self.owned.last().unwrap().as_ref().unwrap().as_ptr());
        Ok(())
    }

    fn ptr(&self) -> *const *const c_char {
        if self.ptrs.is_empty() {
            std::ptr::null()
        } else {
            self.ptrs.as_ptr()
        }
    }

    fn len(&self) -> c_int {
        self.ptrs.len() as c_int
    }
}

// ---- connection functions ------------------------------------------------------

pub fn pg_connect(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    do_connect(vm, args, false)
}

pub fn pg_pconnect(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    do_connect(vm, args, true)
}

pub fn pg_connect_poll(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Ok((conn, _)) = conn_arg(vm, args, 0) else {
        return Zval::Null;
    };
    Zval::Long(unsafe { libpq::PQconnectPoll(conn) } as i64)
}

pub fn pg_close(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let _g = cb_vm(vm);
    let explicit = matches!(arg(args, 0), Zval::Obj(_));
    if !explicit {
        let Some(o) = fetch_default_link(vm) else {
            vm.plain_error(NO_LINK);
            return Zval::Null;
        };
        let _ = o;
        set_default_link(vm, None);
        return Zval::Bool(true);
    }
    let Zval::Obj(o) = arg(args, 0) else {
        return Zval::Null;
    };
    let Some(sh) = link_of(&o) else {
        vm.plain_error(CLOSED_LINK);
        return Zval::Null;
    };
    if sh.conn().is_null() {
        vm.plain_error(CLOSED_LINK);
        return Zval::Null;
    }
    if let Some(d) = default_link_nw(vm)
        && ZObj::ptr_eq(&d, &o)
    {
        set_default_link(vm, None);
    }
    link_free(vm, &sh);
    Zval::Bool(true)
}

// `php_pgsql_get_link_info` entry types.
const LINK_DBNAME: u8 = 1;
const LINK_ERROR_MESSAGE: u8 = 2;
const LINK_OPTIONS: u8 = 3;
const LINK_PORT: u8 = 4;
const LINK_TTY: u8 = 5;
const LINK_HOST: u8 = 6;
const LINK_VERSION: u8 = 7;
const LINK_JIT: u8 = 8;

fn get_link_info(vm: &mut Vm, args: &CallArgs, entry: u8) -> Zval {
    let Ok(sh) = conn_or_default(vm, args, 0) else {
        return Zval::Null;
    };
    let conn = sh.conn();
    let text = |p: *mut c_char| -> Zval {
        if p.is_null() {
            Zval::Str(ZStr::empty())
        } else {
            Zval::Str(ZStr::new(libpq::cstr(p)))
        }
    };
    match entry {
        LINK_DBNAME => text(unsafe { libpq::PQdb(conn) }),
        LINK_ERROR_MESSAGE => Zval::Str(ZStr::new(libpq::conn_error(conn))),
        LINK_OPTIONS => text(unsafe { libpq::PQoptions(conn) }),
        LINK_PORT => text(unsafe { libpq::PQport(conn) }),
        LINK_TTY => text(unsafe { libpq::PQtty(conn) }),
        LINK_HOST => text(unsafe { libpq::PQhost(conn) }),
        LINK_VERSION => {
            let mut a = ZArray::new();
            a.set(
                Key::from("client"),
                Zval::Str(ZStr::from(libpq::libpq_version_string())),
            );
            a.set(
                Key::from("protocol"),
                Zval::Long(unsafe { libpq::PQprotocolVersion(conn) } as i64),
            );
            a.set(
                Key::from("server"),
                Zval::Str(ZStr::new(param_status(conn, b"server_version"))),
            );
            for name in [
                "server_encoding",
                "client_encoding",
                "is_superuser",
                "session_authorization",
                "DateStyle",
                "IntervalStyle",
                "TimeZone",
                "integer_datetimes",
                "standard_conforming_strings",
                "application_name",
            ] {
                let p = unsafe {
                    libpq::PQparameterStatus(conn, libpq::cstring(name.as_bytes()).as_ptr())
                };
                let v = if p.is_null() {
                    Zval::Null
                } else {
                    Zval::Str(ZStr::new(libpq::cstr(p)))
                };
                a.set(Key::from(name), v);
            }
            Zval::arr(a)
        }
        LINK_JIT => {
            let mut a = ZArray::new();
            for (key, sql) in [("jit_provider", "SHOW jit_provider"), ("jit", "SHOW jit")] {
                let cs = libpq::cstring(sql.as_bytes());
                let res = unsafe { libpq::PQexec(conn, cs.as_ptr()) };
                let v = if res.is_null()
                    || unsafe { libpq::PQresultStatus(res) } != libpq::PGRES_TUPLES_OK
                {
                    Zval::Null
                } else {
                    Zval::Str(ZStr::new(libpq::cstr(unsafe {
                        libpq::PQgetvalue(res, 0, 0)
                    })))
                };
                if !res.is_null() {
                    unsafe { libpq::PQclear(res) };
                }
                a.set(Key::from(key), v);
            }
            Zval::arr(a)
        }
        _ => Zval::Null,
    }
}

/// `PQparameterStatus` as bytes ("" when the server does not report it).
fn param_status(conn: *mut PGconn, name: &[u8]) -> Vec<u8> {
    let p = unsafe { libpq::PQparameterStatus(conn, libpq::cstring(name).as_ptr()) };
    libpq::cstr(p)
}

pub fn pg_dbname(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    get_link_info(vm, args, LINK_DBNAME)
}
pub fn pg_last_error(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    get_link_info(vm, args, LINK_ERROR_MESSAGE)
}
pub fn pg_options(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    get_link_info(vm, args, LINK_OPTIONS)
}
pub fn pg_port(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    get_link_info(vm, args, LINK_PORT)
}
pub fn pg_tty(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    get_link_info(vm, args, LINK_TTY)
}
pub fn pg_host(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    get_link_info(vm, args, LINK_HOST)
}
pub fn pg_version(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    get_link_info(vm, args, LINK_VERSION)
}
pub fn pg_jit(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    get_link_info(vm, args, LINK_JIT)
}

pub fn pg_parameter_status(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    // the C code first tries `"Os"`; when that fails it parses one string and
    // uses the default link, which is also where an out-of-range count lands
    let nargs = vm.frames.last().map(|f| f.num_args as usize).unwrap_or(0);
    if nargs > 2 {
        wrong_param_count(vm, "pg_parameter_status", 1, 1, nargs);
        return Zval::Null;
    }
    let (conn, name) = if nargs == 2 && matches!(arg(args, 0), Zval::Obj(_)) {
        let Ok((conn, _)) = conn_arg(vm, args, 0) else {
            return Zval::Null;
        };
        (conn, vm.zval_to_bytes_silent(&arg(args, 1)))
    } else {
        // the quiet `"Os"` parse failed, so the fallback is the 1-argument
        // `Z_PARAM_STRING`, which reads argument #1 -- a connection object
        // there is a TypeError, raised before the default link (and its
        // deprecation) is ever fetched
        if nargs > 1 {
            vm.throw_error(
                "ArgumentCountError",
                format!("pg_parameter_status() expects exactly 1 argument, {nargs} given"),
            );
            return Zval::Null;
        }
        let v = arg(args, 0).deref();
        if !matches!(
            v,
            Zval::Str(_) | Zval::Long(_) | Zval::Double(_) | Zval::Bool(_) | Zval::Null
        ) {
            vm.arg_type_error(
                1,
                &format!("must be of type string, {} given", v.value_name()),
            );
            return Zval::Null;
        }
        let name = vm.zval_to_bytes_silent(&v);
        let Ok(sh) = conn_or_default(vm, args, 1) else {
            return Zval::Null;
        };
        (sh.conn(), name)
    };
    let p = unsafe { libpq::PQparameterStatus(conn, libpq::cstring(&name).as_ptr()) };
    if p.is_null() {
        Zval::Bool(false)
    } else {
        Zval::Str(ZStr::new(libpq::cstr(p)))
    }
}

pub fn pg_ping(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let _g = cb_vm(vm);
    let Ok(sh) = conn_or_default(vm, args, 0) else {
        return Zval::Null;
    };
    let conn = sh.conn();
    let r = unsafe { libpq::PQexec(conn, c"SELECT 1;".as_ptr()) };
    if !r.is_null() {
        unsafe { libpq::PQclear(r) };
    }
    if unsafe { libpq::PQstatus(conn) } == libpq::CONNECTION_OK {
        return Zval::Bool(true);
    }
    unsafe { libpq::PQreset(conn) };
    Zval::Bool(unsafe { libpq::PQstatus(conn) } == libpq::CONNECTION_OK)
}

pub fn pg_connection_status(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Ok((conn, _)) = conn_arg(vm, args, 0) else {
        return Zval::Null;
    };
    Zval::Long(unsafe { libpq::PQstatus(conn) } as i64)
}

pub fn pg_transaction_status(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Ok((conn, _)) = conn_arg(vm, args, 0) else {
        return Zval::Null;
    };
    Zval::Long(unsafe { libpq::PQtransactionStatus(conn) } as i64)
}

pub fn pg_connection_reset(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let _g = cb_vm(vm);
    let Ok((conn, _)) = conn_arg(vm, args, 0) else {
        return Zval::Null;
    };
    unsafe { libpq::PQreset(conn) };
    Zval::Bool(unsafe { libpq::PQstatus(conn) } != libpq::CONNECTION_BAD)
}

pub fn pg_get_pid(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Ok((conn, _)) = conn_arg(vm, args, 0) else {
        return Zval::Null;
    };
    Zval::Long(unsafe { libpq::PQbackendPID(conn) } as i64)
}

pub fn pg_socket(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Ok((conn, _)) = conn_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let opened = super::streams::Opened::new(
        crate::resource::StreamData::PgsqlLink(Box::new(PgsqlLinkStream { conn })),
        None,
        "PostgreSQL link",
        b"r",
    );
    let s = opened.into_stream(vm, b"", true, false, "pg_socket");
    crate::resource::make_resource(vm, crate::resource::ResourceKind::Stream(s))
}

pub fn pg_consume_input(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let _g = cb_vm(vm);
    let Ok((conn, _)) = conn_arg(vm, args, 0) else {
        return Zval::Null;
    };
    Zval::Bool(unsafe { libpq::PQconsumeInput(conn) } != 0)
}

pub fn pg_flush(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let _g = cb_vm(vm);
    let Ok((conn, _)) = conn_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let was_blocking = unsafe { libpq::PQisnonblocking(conn) } == 0;
    if was_blocking && unsafe { libpq::PQsetnonblocking(conn, 1) } == -1 {
        docref_notice(vm, b"Cannot set connection to nonblocking mode");
        return Zval::Bool(false);
    }
    let ret = unsafe { libpq::PQflush(conn) };
    if was_blocking && unsafe { libpq::PQsetnonblocking(conn, 0) } == -1 {
        docref_notice(vm, b"Failed resetting connection to blocking mode");
    }
    match ret {
        0 => Zval::Bool(true),
        1 => Zval::Long(0),
        _ => Zval::Bool(false),
    }
}

/// `php_stream_pgsql_fd_ops`: a read-only handle on the connection's socket.
/// Every read/write op fails; only the descriptor (for `stream_select`) and the
/// blocking flag are meaningful.
pub struct PgsqlLinkStream {
    pub conn: *mut PGconn,
}

impl PgsqlLinkStream {
    pub fn fd(&self) -> std::os::fd::RawFd {
        unsafe { libpq::PQsocket(self.conn) }
    }

    /// `php_pgsql_fd_set_option(PHP_STREAM_OPTION_BLOCKING)`: libpq's
    /// non-blocking flag is the inverse of the stream's blocking flag.
    pub fn set_blocking(&self, block: bool) -> bool {
        let flag: c_int = if block { 0 } else { 1 };
        unsafe { libpq::PQsetnonblocking(self.conn, flag) == 0 }
    }
}

// `PgsqlLinkStream` holds a borrowed pointer; the `PgSql\Connection` object
// keeps the connection alive for as long as any stream refers to it only
// because the C code does the same. Nothing to free here.

pub fn pg_get_notify(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let _g = cb_vm(vm);
    let Ok((conn, _)) = conn_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let result_type = if has_arg(args, 1) {
        crate::vm::ops::to_long(&arg(args, 1))
    } else {
        FETCH_ASSOC
    };
    if result_type & FETCH_BOTH == 0 {
        vm.arg_value_error(2, "must be one of PGSQL_ASSOC, PGSQL_NUM, or PGSQL_BOTH");
        return Zval::Null;
    }
    unsafe { libpq::PQconsumeInput(conn) };
    let notify = unsafe { libpq::PQnotifies(conn) };
    if notify.is_null() {
        return Zval::Bool(false);
    }
    let n = unsafe { &*(notify as *const libpq::PgNotify) };
    let relname = libpq::cstr(n.relname);
    let pid = n.be_pid as i64;
    let extra = libpq::cstr(n.extra);
    let server_version: f64 = String::from_utf8_lossy(&param_status(conn, b"server_version"))
        .split_whitespace()
        .next()
        .and_then(|t| t.parse().ok())
        .unwrap_or(0.0);
    let mut a = ZArray::new();
    if result_type & FETCH_NUM != 0 {
        a.push(Zval::Str(ZStr::new(relname.clone())));
        a.push(Zval::Long(pid));
        if server_version >= 9.0 {
            a.push(Zval::Str(ZStr::new(extra.clone())));
        }
    }
    if result_type & FETCH_ASSOC != 0 {
        a.set(Key::from("message"), Zval::Str(ZStr::new(relname)));
        a.set(Key::from("pid"), Zval::Long(pid));
        if server_version >= 9.0 {
            a.set(Key::from("payload"), Zval::Str(ZStr::new(extra)));
        }
    }
    unsafe { libpq::PQfreemem(notify as *mut c_void) };
    Zval::arr(a)
}

pub fn pg_client_encoding(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Ok(sh) = conn_or_default(vm, args, 0) else {
        return Zval::Null;
    };
    let p = unsafe { libpq::pg_encoding_to_char(libpq::PQclientEncoding(sh.conn())) };
    Zval::Str(ZStr::new(libpq::cstr(p)))
}

pub fn pg_set_client_encoding(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let nargs = vm.frames.last().map(|f| f.num_args as usize).unwrap_or(0);
    let (conn, value_at) = if nargs >= 2 {
        let Ok((conn, _)) = conn_arg(vm, args, 0) else {
            return Zval::Null;
        };
        (conn, 1)
    } else {
        let Ok(sh) = conn_or_default(vm, args, 1) else {
            return Zval::Null;
        };
        (sh.conn(), 0)
    };
    let enc = vm.zval_to_bytes_silent(&arg(args, value_at));
    let cs = libpq::cstring(&enc);
    Zval::Long(unsafe { libpq::PQsetClientEncoding(conn, cs.as_ptr()) } as i64)
}

pub fn pg_set_error_verbosity(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let nargs = vm.frames.last().map(|f| f.num_args as usize).unwrap_or(0);
    let (conn, value_at) = if nargs >= 2 {
        let Ok((conn, _)) = conn_arg(vm, args, 0) else {
            return Zval::Null;
        };
        (conn, 1)
    } else {
        let Ok(sh) = conn_or_default(vm, args, 1) else {
            return Zval::Null;
        };
        (sh.conn(), 0)
    };
    let verbosity = crate::vm::ops::to_long(&arg(args, value_at)) as c_int;
    // pgsql.c: `verbosity & (PQERRORS_TERSE|PQERRORS_DEFAULT|PQERRORS_VERBOSE|PQERRORS_SQLSTATE)`
    // is a bitwise OR of 0|1|2|3, so any non-zero value with a low bit passes
    let mask = 0b11;
    if verbosity & mask != 0 {
        Zval::Long(unsafe { libpq::PQsetErrorVerbosity(conn, verbosity) } as i64)
    } else {
        Zval::Bool(false)
    }
}

pub fn pg_set_error_context_visibility(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Ok((conn, _)) = conn_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let visibility = crate::vm::ops::to_long(&arg(args, 1)) as c_int;
    // pgsql.c: `visibility == PQSHOW_CONTEXT_NEVER || visibility &
    // (PQSHOW_CONTEXT_ERRORS|PQSHOW_CONTEXT_ALWAYS)` -- an OR of 1|2, so any
    // value with bit 0 or bit 1 set passes
    let mask = 1 | 2;
    if visibility == 0 || visibility & mask != 0 {
        Zval::Long(unsafe { libpq::PQsetErrorContextVisibility(conn, visibility) } as i64)
    } else {
        vm.arg_value_error(
            2,
            "must be one of PGSQL_SHOW_CONTEXT_NEVER, PGSQL_SHOW_CONTEXT_ERRORS or PGSQL_SHOW_CONTEXT_ALWAYS",
        );
        Zval::Null
    }
}

/// `zend_wrong_parameters_count_error(min, max)`: "expects at least/exactly/at
/// most N argument(s), M given".
fn wrong_param_count(vm: &mut Vm, func: &str, min: usize, max: usize, given: usize) {
    let word = if min == max {
        "exactly"
    } else if given < min {
        "at least"
    } else {
        "at most"
    };
    let n = if min == max || given < min { min } else { max };
    vm.throw_error(
        "ArgumentCountError",
        format!(
            "{func}() expects {word} {n} argument{}, {given} given",
            if n == 1 { "" } else { "s" }
        ),
    );
}

/// The `$connection, $value` overloads (`pg_escape_*`, `pg_query`,
/// `pg_put_line`, ...): a connection and its value, or the value alone against
/// the default link. Returns the connection and the index of the value.
fn conn_and_value(vm: &mut Vm, args: &CallArgs) -> Option<(*mut PGconn, usize)> {
    let nargs = vm.frames.last().map(|f| f.num_args as usize).unwrap_or(0);
    if nargs >= 2 {
        let (conn, _) = conn_arg(vm, args, 0).ok()?;
        Some((conn, 1))
    } else {
        let sh = conn_or_default(vm, args, 1).ok()?;
        Some((sh.conn(), 0))
    }
}

// ---- query functions -----------------------------------------------------------

pub fn pg_query(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let _g = cb_vm(vm);
    let nargs = vm.frames.last().map(|f| f.num_args as usize).unwrap_or(0);
    let (conn, query) = if nargs <= 1 {
        let Ok(sh) = conn_or_default(vm, args, 1) else {
            return Zval::Null;
        };
        (sh.conn(), vm.zval_to_bytes_silent(&arg(args, 0)))
    } else {
        let Ok((conn, _)) = conn_arg(vm, args, 0) else {
            return Zval::Null;
        };
        (conn, vm.zval_to_bytes_silent(&arg(args, 1)))
    };
    if !set_blocking(vm, conn) {
        return Zval::Bool(false);
    }
    if drain_results(conn) {
        docref_notice(
            vm,
            b"Found results on this connection. Use pg_get_result() to get these results first",
        );
    }
    let cs = libpq::cstring(&query);
    let res = unsafe { libpq::PQexec(conn, cs.as_ptr()) };
    finish_query(vm, conn, res)
}

pub fn pg_query_params(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let _g = cb_vm(vm);
    let nargs = vm.frames.last().map(|f| f.num_args as usize).unwrap_or(0);
    let (conn, query, params_at) = if nargs <= 2 {
        let Ok(sh) = conn_or_default(vm, args, 2) else {
            return Zval::Null;
        };
        (sh.conn(), vm.zval_to_bytes_silent(&arg(args, 0)), 1)
    } else {
        let Ok((conn, _)) = conn_arg(vm, args, 0) else {
            return Zval::Null;
        };
        (conn, vm.zval_to_bytes_silent(&arg(args, 1)), 2)
    };
    if !set_blocking(vm, conn) {
        return Zval::Bool(false);
    }
    if drain_results(conn) {
        docref_notice(
            vm,
            b"Found results on this connection. Use pg_get_result() to get these results first",
        );
    }
    let mut ps = Params::new();
    if let Zval::Arr(a) = arg(args, params_at).deref() {
        for (_, v) in a.iter() {
            if ps.push(vm, &v, true).is_err() {
                return Zval::Null;
            }
        }
    }
    let cs = libpq::cstring(&query);
    let res = unsafe {
        libpq::PQexecParams(
            conn,
            cs.as_ptr(),
            ps.len(),
            std::ptr::null(),
            ps.ptr(),
            std::ptr::null(),
            std::ptr::null(),
            0,
        )
    };
    finish_query(vm, conn, res)
}

pub fn pg_prepare(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let _g = cb_vm(vm);
    let nargs = vm.frames.last().map(|f| f.num_args as usize).unwrap_or(0);
    let (conn, name, query) = if nargs <= 2 {
        let Ok(sh) = conn_or_default(vm, args, 2) else {
            return Zval::Null;
        };
        (
            sh.conn(),
            vm.zval_to_bytes_silent(&arg(args, 0)),
            vm.zval_to_bytes_silent(&arg(args, 1)),
        )
    } else {
        let Ok((conn, _)) = conn_arg(vm, args, 0) else {
            return Zval::Null;
        };
        (
            conn,
            vm.zval_to_bytes_silent(&arg(args, 1)),
            vm.zval_to_bytes_silent(&arg(args, 2)),
        )
    };
    if !set_blocking(vm, conn) {
        return Zval::Bool(false);
    }
    if drain_results(conn) {
        docref_notice(
            vm,
            b"Found results on this connection. Use pg_get_result() to get these results first",
        );
    }
    let cn = libpq::cstring(&name);
    let cq = libpq::cstring(&query);
    let res = unsafe { libpq::PQprepare(conn, cn.as_ptr(), cq.as_ptr(), 0, std::ptr::null()) };
    finish_query(vm, conn, res)
}

pub fn pg_execute(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let _g = cb_vm(vm);
    let nargs = vm.frames.last().map(|f| f.num_args as usize).unwrap_or(0);
    let (conn, name, params_at) = if nargs <= 2 {
        let Ok(sh) = conn_or_default(vm, args, 2) else {
            return Zval::Null;
        };
        (sh.conn(), vm.zval_to_bytes_silent(&arg(args, 0)), 1)
    } else {
        let Ok((conn, _)) = conn_arg(vm, args, 0) else {
            return Zval::Null;
        };
        (conn, vm.zval_to_bytes_silent(&arg(args, 1)), 2)
    };
    if !set_blocking(vm, conn) {
        return Zval::Bool(false);
    }
    if drain_results(conn) {
        docref_notice(
            vm,
            b"Found results on this connection. Use pg_get_result() to get these results first",
        );
    }
    let mut ps = Params::new();
    if let Zval::Arr(a) = arg(args, params_at).deref() {
        for (_, v) in a.iter() {
            if ps.push(vm, &v, false).is_err() {
                return Zval::Null;
            }
        }
    }
    let cn = libpq::cstring(&name);
    let res = unsafe {
        libpq::PQexecPrepared(
            conn,
            cn.as_ptr(),
            ps.len(),
            ps.ptr(),
            std::ptr::null(),
            std::ptr::null(),
            0,
        )
    };
    finish_query(vm, conn, res)
}

// ---- result-info functions -----------------------------------------------------

const RES_NUM_ROWS: u8 = 1;
const RES_NUM_FIELDS: u8 = 2;
const RES_CMD_TUPLES: u8 = 3;

fn get_result_info(vm: &mut Vm, args: &CallArgs, entry: u8) -> Zval {
    let Ok(sh) = result_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let res = sh.result();
    match entry {
        RES_NUM_ROWS => Zval::Long(unsafe { libpq::PQntuples(res) } as i64),
        RES_NUM_FIELDS => Zval::Long(unsafe { libpq::PQnfields(res) } as i64),
        RES_CMD_TUPLES => {
            let p = unsafe { libpq::PQcmdTuples(res) };
            Zval::Long(c_atoi(&libpq::cstr(p)))
        }
        _ => Zval::Null,
    }
}

/// C `atoi`: leading whitespace, optional sign, digits.
fn c_atoi(s: &[u8]) -> i64 {
    let mut i = 0;
    while i < s.len() && matches!(s[i], b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c) {
        i += 1;
    }
    let neg = match s.get(i) {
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
    while i < s.len() && s[i].is_ascii_digit() {
        v = v.saturating_mul(10).saturating_add((s[i] - b'0') as i64);
        i += 1;
    }
    if neg { -v } else { v }
}

pub fn pg_num_rows(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    get_result_info(vm, args, RES_NUM_ROWS)
}
pub fn pg_num_fields(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    get_result_info(vm, args, RES_NUM_FIELDS)
}
pub fn pg_affected_rows(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    get_result_info(vm, args, RES_CMD_TUPLES)
}

pub fn pg_last_notice(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Ok((_, sh)) = conn_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let option = if has_arg(args, 1) {
        crate::vm::ops::to_long(&arg(args, 1))
    } else {
        NOTICE_LAST
    };
    let notices = sh.notices.borrow().clone();
    match option {
        NOTICE_LAST => match notices {
            Some(list) => match list.last() {
                Some(m) => Zval::Str(ZStr::new(m.clone())),
                None => Zval::Str(ZStr::empty()),
            },
            None => Zval::Str(ZStr::empty()),
        },
        NOTICE_ALL => {
            let mut a = ZArray::new();
            for m in notices.unwrap_or_default() {
                a.push(Zval::Str(ZStr::new(m)));
            }
            Zval::arr(a)
        }
        NOTICE_CLEAR => {
            if let Some(list) = sh.notices.borrow_mut().as_mut() {
                list.clear();
            }
            Zval::Bool(true)
        }
        _ => {
            vm.arg_value_error(
                2,
                "must be one of PGSQL_NOTICE_LAST, PGSQL_NOTICE_ALL, or PGSQL_NOTICE_CLEAR",
            );
            Zval::Null
        }
    }
}

// ---- field-info functions ------------------------------------------------------

/// `get_field_name`: the type name for an OID, cached in `PGG(field_oids)`.
fn field_name_for(vm: &mut Vm, conn: *mut PGconn, oid: c_uint) -> Vec<u8> {
    if let Some(n) = vm.ext.pgsql_mut().field_oids.get(&oid) {
        return n.clone();
    }
    let res = unsafe { libpq::PQexec(conn, c"select oid,typname from pg_type".as_ptr()) };
    if res.is_null() || unsafe { libpq::PQresultStatus(res) } != libpq::PGRES_TUPLES_OK {
        if !res.is_null() {
            unsafe { libpq::PQclear(res) };
        }
        return Vec::new();
    }
    let rows = unsafe { libpq::PQntuples(res) };
    let oid_col = unsafe { libpq::PQfnumber(res, c"oid".as_ptr()) };
    let name_col = unsafe { libpq::PQfnumber(res, c"typname".as_ptr()) };
    let mut found = Vec::new();
    for i in 0..rows {
        let oid_str = unsafe { libpq::PQgetvalue(res, i, oid_col) };
        if oid_str.is_null() {
            continue;
        }
        let name = unsafe { libpq::PQgetvalue(res, i, name_col) };
        if name.is_null() {
            continue;
        }
        let tmp_oid = c_atoi(&libpq::cstr(oid_str)) as c_uint;
        let n = libpq::cstr(name);
        vm.ext.pgsql_mut().field_oids.insert(tmp_oid, n.clone());
        if tmp_oid == oid && found.is_empty() {
            found = n;
        }
    }
    unsafe { libpq::PQclear(res) };
    found
}

/// `PGSQL_RETURN_OID`: a `zend_long` if it fits, else a decimal string.
fn oid_value(oid: c_uint) -> Zval {
    Zval::Long(oid as i64)
}

pub fn pg_field_table(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Ok(sh) = result_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let fnum = crate::vm::ops::to_long(&arg(args, 1));
    let oid_only = has_arg(args, 2) && crate::vm::ops::truthy(&arg(args, 2));
    if fnum < 0 {
        vm.arg_value_error(2, "must be greater than or equal to 0");
        return Zval::Null;
    }
    let res = sh.result();
    if fnum >= unsafe { libpq::PQnfields(res) } as i64 {
        vm.arg_value_error(
            2,
            "must be less than the number of fields for this result set",
        );
        return Zval::Null;
    }
    let oid = unsafe { libpq::PQftable(res, fnum as c_int) };
    if oid == INVALID_OID {
        return Zval::Bool(false);
    }
    if oid_only {
        return oid_value(oid);
    }
    if let Some(n) = vm.ext.pgsql_mut().table_oids.get(&oid) {
        return Zval::Str(ZStr::new(n.clone()));
    }
    let q = format!("select relname from pg_class where oid={oid}");
    let cs = libpq::cstring(q.as_bytes());
    let tmp = unsafe { libpq::PQexec(sh.conn.get(), cs.as_ptr()) };
    if tmp.is_null() || unsafe { libpq::PQresultStatus(tmp) } != libpq::PGRES_TUPLES_OK {
        if !tmp.is_null() {
            unsafe { libpq::PQclear(tmp) };
        }
        return Zval::Bool(false);
    }
    let name = unsafe { libpq::PQgetvalue(tmp, 0, 0) };
    if name.is_null() {
        unsafe { libpq::PQclear(tmp) };
        return Zval::Bool(false);
    }
    let n = libpq::cstr(name);
    vm.ext.pgsql_mut().table_oids.insert(oid, n.clone());
    unsafe { libpq::PQclear(tmp) };
    Zval::Str(ZStr::new(n))
}

const FIELD_NAME: u8 = 1;
const FIELD_SIZE: u8 = 2;
const FIELD_TYPE: u8 = 3;
const FIELD_TYPE_OID: u8 = 4;

fn get_field_info(vm: &mut Vm, args: &CallArgs, entry: u8) -> Zval {
    let Ok(sh) = result_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let field = crate::vm::ops::to_long(&arg(args, 1));
    if field < 0 {
        vm.arg_value_error(2, "must be greater than or equal to 0");
        return Zval::Null;
    }
    let res = sh.result();
    if field >= unsafe { libpq::PQnfields(res) } as i64 {
        vm.arg_value_error(
            2,
            "must be less than the number of fields for this result set",
        );
        return Zval::Null;
    }
    let f = field as c_int;
    match entry {
        FIELD_NAME => Zval::Str(ZStr::new(libpq::cstr(unsafe { libpq::PQfname(res, f) }))),
        FIELD_SIZE => Zval::Long(unsafe { libpq::PQfsize(res, f) } as i64),
        FIELD_TYPE => {
            let oid = unsafe { libpq::PQftype(res, f) };
            Zval::Str(ZStr::new(field_name_for(vm, sh.conn.get(), oid)))
        }
        FIELD_TYPE_OID => oid_value(unsafe { libpq::PQftype(res, f) }),
        _ => Zval::Null,
    }
}

pub fn pg_field_name(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    get_field_info(vm, args, FIELD_NAME)
}
pub fn pg_field_size(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    get_field_info(vm, args, FIELD_SIZE)
}
pub fn pg_field_type(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    get_field_info(vm, args, FIELD_TYPE)
}
pub fn pg_field_type_oid(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    get_field_info(vm, args, FIELD_TYPE_OID)
}

pub fn pg_field_num(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Ok(sh) = result_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let field = vm.zval_to_bytes_silent(&arg(args, 1));
    let cs = libpq::cstring(&field);
    Zval::Long(unsafe { libpq::PQfnumber(sh.result(), cs.as_ptr()) } as i64)
}

/// `field_arg_to_offset`: a name or an index, with the ValueError texts that
/// omit the argument name because the signature is overloaded.
fn field_arg_to_offset(
    vm: &mut Vm,
    res: *mut PGresult,
    field_name: Option<&[u8]>,
    mut field_offset: i64,
    arg_num: usize,
) -> i64 {
    match field_name {
        Some(name) => {
            let cs = libpq::cstring(name);
            field_offset = unsafe { libpq::PQfnumber(res, cs.as_ptr()) } as i64;
            if field_offset < 0 {
                vm.value_error(format!(
                    "Argument #{arg_num} must be a field name from this result set"
                ));
                return -1;
            }
        }
        None => {
            if field_offset < 0 {
                vm.value_error(format!(
                    "Argument #{arg_num} must be greater than or equal to 0"
                ));
                return -1;
            }
            if field_offset >= unsafe { libpq::PQnfields(res) } as i64 {
                vm.value_error(format!(
                    "Argument #{arg_num} must be less than the number of fields for this result set"
                ));
                return -1;
            }
        }
    }
    field_offset
}

/// `Z_PARAM_STR_OR_LONG(field_name, field_offset)` for the overloaded
/// `$field` parameters: a string is a name, a long an index.
fn field_arg(v: &Zval) -> (Option<Vec<u8>>, i64) {
    match v.deref() {
        Zval::Str(s) => (Some(s.as_bytes().to_vec()), 0),
        other => (None, crate::vm::ops::to_long(&other)),
    }
}

pub fn pg_fetch_result(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let nargs = vm.frames.last().map(|f| f.num_args as usize).unwrap_or(0);
    let lc = vm.current_function_name().to_ascii_lowercase();
    if nargs == 2 {
        // `pg_fetch_result` itself deprecates the 2-argument form; the
        // `pg_result` alias has no such notice (its row is typed `int`)
        if lc == "pg_fetch_result" {
            vm.deprecated(
                "Calling pg_fetch_result() with 2 arguments is deprecated, use the 3-parameter signature with a null $row parameter instead",
            );
        } else {
            null_to_int_row(vm);
        }
        if vm.exception.is_some() {
            return Zval::Null;
        }
    }
    let Ok(sh) = result_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let res = sh.result();
    let (row, row_is_null, field_v) = if nargs == 2 {
        (0i64, true, arg(args, 1))
    } else {
        let r = arg(args, 1);
        // `pg_fetch_result`'s `$row` is `?int`; the deprecated `pg_result`
        // alias parses a plain `int`, so null raises ZPP's deprecation
        let is_null = r.deref().is_null() && lc == "pg_fetch_result";
        if !is_null && matches!(r.deref(), Zval::Null) {
            null_to_int_row(vm);
            if vm.exception.is_some() {
                return Zval::Null;
            }
        }
        (crate::vm::ops::to_long(&r), is_null, arg(args, 2))
    };

    let row_index = if nargs == 2 || row_is_null {
        if sh.row.get() < 0 {
            sh.row.set(0);
        }
        let r = sh.row.get();
        if r >= unsafe { libpq::PQntuples(res) } {
            return Zval::Bool(false);
        }
        sh.row.set(r + 1);
        r
    } else {
        if row < 0 {
            vm.arg_value_error(2, "must be greater than or equal to 0");
            return Zval::Null;
        }
        if row >= unsafe { libpq::PQntuples(res) } as i64 {
            row_out_of_range(vm, row, args);
            return Zval::Bool(false);
        }
        row as i32
    };
    let (name, offset) = field_arg(&field_v);
    let offset = field_arg_to_offset(vm, res, name.as_deref(), offset, nargs);
    if offset < 0 {
        return Zval::Null;
    }
    if unsafe { libpq::PQgetisnull(res, row_index, offset as c_int) } != 0 {
        Zval::Null
    } else {
        let p = unsafe { libpq::PQgetvalue(res, row_index, offset as c_int) };
        let n = unsafe { libpq::PQgetlength(res, row_index, offset as c_int) } as usize;
        Zval::Str(ZStr::new(
            unsafe { std::slice::from_raw_parts(p as *const u8, n) }.to_vec(),
        ))
    }
}

/// `"Unable to jump to row N on PostgreSQL result index M"` — the index is the
/// result *resource id* in C, which for an object is its handle, so the test
/// only ever matches the message prefix.
/// `"Unable to jump to row N on PostgreSQL result index M"`. The C code prints
/// `Z_LVAL_P(result)` on the object zval, which is the object handle.
fn row_out_of_range(vm: &mut Vm, row: i64, args: &CallArgs) {
    let index = match arg(args, 0) {
        Zval::Obj(o) => o.handle(),
        _ => 0,
    };
    let msg = format!("Unable to jump to row {row} on PostgreSQL result index {index}");
    docref_warn(vm, msg.as_bytes());
}

// ---- fetch-array family ---------------------------------------------------------

/// `php_pgsql_fetch_hash`. `into_object` selects `pg_fetch_object`'s grammar.
fn fetch_hash(vm: &mut Vm, args: &mut CallArgs, result_type: i64, into_object: bool) -> Zval {
    let nargs = vm.frames.last().map(|f| f.num_args as usize).unwrap_or(0);
    let mut result_type = result_type;
    let mut row = 0i64;
    let mut row_is_null = true;
    let mut ce: Option<Rc<crate::class::ClassEntry>> = None;
    let mut ctor_params: Option<Zval> = None;
    if into_object {
        let r = arg(args, 1);
        row_is_null = r.deref().is_null();
        row = crate::vm::ops::to_long(&r);
        if nargs > 2 && !arg(args, 2).deref().is_null() {
            let name = vm.zval_to_bytes_silent(&arg(args, 2));
            match vm.find_class(&name) {
                Some(c) => ce = Some(c),
                None => {
                    let given = String::from_utf8_lossy(&name).into_owned();
                    vm.arg_type_error(3, &format!("must be a valid class name, {given} given"));
                    return Zval::Null;
                }
            }
        }
        if nargs > 3 {
            ctor_params = Some(arg(args, 3));
        }
        result_type = FETCH_ASSOC;
    } else {
        if nargs > 1 {
            let r = arg(args, 1);
            row_is_null = r.deref().is_null();
            row = crate::vm::ops::to_long(&r);
        }
        if nargs > 2 {
            result_type = crate::vm::ops::to_long(&arg(args, 2));
        }
    }
    if !row_is_null && row < 0 {
        vm.arg_value_error(2, "must be greater than or equal to 0");
        return Zval::Null;
    }
    if result_type & FETCH_BOTH == 0 {
        vm.arg_value_error(3, "must be one of PGSQL_ASSOC, PGSQL_NUM, or PGSQL_BOTH");
        return Zval::Null;
    }
    let Ok(sh) = result_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let res = sh.result();
    let pg_row;
    if !row_is_null {
        if row >= unsafe { libpq::PQntuples(res) } as i64 {
            row_out_of_range(vm, row, args);
            return Zval::Bool(false);
        }
        pg_row = row as i32;
        sh.row.set(pg_row);
    } else {
        let r = sh.row.get();
        if r < 0 || r >= unsafe { libpq::PQntuples(res) } {
            return Zval::Bool(false);
        }
        pg_row = r;
        sh.row.set(r + 1);
    }
    let mut row_arr = ZArray::new();
    let nfields = unsafe { libpq::PQnfields(res) };
    for i in 0..nfields {
        let is_null = unsafe { libpq::PQgetisnull(res, pg_row, i) } != 0;
        if is_null {
            if result_type & FETCH_NUM != 0 {
                row_arr.push(Zval::Null);
            }
            if result_type & FETCH_ASSOC != 0 {
                let name = libpq::cstr(unsafe { libpq::PQfname(res, i) });
                row_arr.set(Key::from_bytes(&name), Zval::Null);
            }
        } else {
            let p = unsafe { libpq::PQgetvalue(res, pg_row, i) };
            let bytes = libpq::cstr(p);
            if result_type & FETCH_NUM != 0 {
                row_arr.push(Zval::Str(ZStr::new(bytes.clone())));
            }
            if result_type & FETCH_ASSOC != 0 {
                let name = libpq::cstr(unsafe { libpq::PQfname(res, i) });
                row_arr.set(Key::from_bytes(&name), Zval::Str(ZStr::new(bytes)));
            }
        }
    }
    if !into_object {
        return Zval::arr(row_arr);
    }
    // `object_init_ex` + `zend_merge_properties` + the constructor
    let ce = ce.unwrap_or_else(|| vm.find_class_noload(b"stdclass").unwrap());
    let Some(o) = vm.instantiate(&ce) else {
        return Zval::Null;
    };
    let has_set = ce.magic.set.is_some();
    if ce.defaults.borrow().is_empty() && !has_set {
        // a plain stdClass: the dataset *is* the property table
        *o.dyn_props.borrow_mut() = Some(BoxArray::new(row_arr));
    } else {
        for (k, v) in row_arr.iter() {
            let name = match &*k {
                Key::Str(s) => s.clone(),
                Key::Int(i) => ZStr::from(i.to_string()),
            };
            vm.write_property_scoped(&o, &name, v.clone(), Some(&ce), false);
        }
    }
    if let Some(ctor) = ce.magic.ctor.clone() {
        let params: Vec<Zval> = match ctor_params.as_ref().map(|v| v.deref()) {
            Some(Zval::Arr(a)) => a.map_entries(|_, v| v.clone()),
            _ => Vec::new(),
        };
        vm.call_method_func(o.clone(), ctor, params);
        if vm.exception.is_some() {
            return Zval::Null;
        }
    } else if let Some(p) = &ctor_params
        && matches!(p.deref(), Zval::Arr(a) if !a.is_empty())
    {
        vm.arg_value_error(
            3,
            &format!(
                "must be empty when the specified class ({}) does not have a constructor",
                ce.name.to_string_lossy()
            ),
        );
        return Zval::Null;
    }
    Zval::Obj(o)
}

pub fn pg_fetch_row(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    fetch_hash(vm, args, FETCH_NUM, false)
}

pub fn pg_fetch_assoc(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let nargs = vm.frames.last().map(|f| f.num_args as usize).unwrap_or(0);
    if nargs > 2 {
        vm.throw_error(
            "ArgumentCountError",
            "Wrong parameter count for pg_fetch_assoc()",
        );
        return Zval::Null;
    }
    fetch_hash(vm, args, FETCH_ASSOC, false)
}

pub fn pg_fetch_array(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    fetch_hash(vm, args, FETCH_BOTH, false)
}

pub fn pg_fetch_object(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    fetch_hash(vm, args, FETCH_ASSOC, true)
}

pub fn pg_fetch_all(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Ok(sh) = result_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let result_type = if has_arg(args, 1) {
        crate::vm::ops::to_long(&arg(args, 1))
    } else {
        FETCH_ASSOC
    };
    if result_type & FETCH_BOTH == 0 {
        vm.arg_value_error(2, "must be one of PGSQL_ASSOC, PGSQL_NUM, or PGSQL_BOTH");
        return Zval::Null;
    }
    Zval::arr(result_to_array(sh.result(), result_type))
}

/// `php_pgsql_result2array`.
fn result_to_array(res: *mut PGresult, result_type: i64) -> ZArray {
    let mut out = ZArray::new();
    let rows = unsafe { libpq::PQntuples(res) };
    let nfields = unsafe { libpq::PQnfields(res) };
    for r in 0..rows {
        let mut row = ZArray::new();
        for i in 0..nfields {
            if unsafe { libpq::PQgetisnull(res, r, i) } != 0 {
                if result_type & FETCH_ASSOC != 0 {
                    let name = libpq::cstr(unsafe { libpq::PQfname(res, i) });
                    row.set(Key::from_bytes(&name), Zval::Null);
                }
                if result_type & FETCH_NUM != 0 {
                    row.push(Zval::Null);
                }
            } else {
                let bytes = libpq::cstr(unsafe { libpq::PQgetvalue(res, r, i) });
                if result_type & FETCH_ASSOC != 0 {
                    let name = libpq::cstr(unsafe { libpq::PQfname(res, i) });
                    row.set(Key::from_bytes(&name), Zval::Str(ZStr::new(bytes.clone())));
                }
                if result_type & FETCH_NUM != 0 {
                    row.push(Zval::Str(ZStr::new(bytes)));
                }
            }
        }
        out.push(Zval::arr(row));
    }
    out
}

pub fn pg_fetch_all_columns(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Ok(sh) = result_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let colno = if has_arg(args, 1) {
        crate::vm::ops::to_long(&arg(args, 1))
    } else {
        0
    };
    if colno < 0 {
        vm.arg_value_error(2, "must be greater than or equal to 0");
        return Zval::Null;
    }
    let res = sh.result();
    if colno >= unsafe { libpq::PQnfields(res) } as i64 {
        vm.arg_value_error(
            2,
            "must be less than the number of fields for this result set",
        );
        return Zval::Null;
    }
    let mut a = ZArray::new();
    let rows = unsafe { libpq::PQntuples(res) };
    for r in 0..rows {
        if unsafe { libpq::PQgetisnull(res, r, colno as c_int) } != 0 {
            a.push(Zval::Null);
        } else {
            a.push(Zval::Str(ZStr::new(libpq::cstr(unsafe {
                libpq::PQgetvalue(res, r, colno as c_int)
            }))));
        }
    }
    Zval::arr(a)
}

pub fn pg_result_seek(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Ok(sh) = result_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let row = crate::vm::ops::to_long(&arg(args, 1));
    if row < 0 || row >= unsafe { libpq::PQntuples(sh.result()) } as i64 {
        return Zval::Bool(false);
    }
    sh.row.set(row as i32);
    Zval::Bool(true)
}

// `php_pgsql_data_info` entry types.
const DATA_LENGTH: u8 = 1;
const DATA_ISNULL: u8 = 2;

/// ZPP's "Passing null to parameter #N ($name) of type T is deprecated", using
/// the running function's arginfo for the parameter name.
fn null_to_typed(vm: &mut Vm, argno: usize, ty: &str) {
    let f = vm.current_function_name();
    let pname = vm
        .frames
        .last()
        .and_then(|fr| fr.func.arg_name(argno))
        .map(|p| format!(" (${})", p.to_string_lossy()))
        .unwrap_or_default();
    vm.deprecated(format!(
        "{f}(): Passing null to parameter #{argno}{pname} of type {ty} is deprecated"
    ));
}

/// ZPP's "Passing null to parameter #2 ($row) of type int is deprecated", for
/// the deprecated aliases whose `$row` is a plain `int`.
fn null_to_int_row(vm: &mut Vm) {
    null_to_typed(vm, 2, "int");
}

fn data_info(vm: &mut Vm, args: &mut CallArgs, entry: u8, nullable_row: bool) -> Zval {
    let nargs = vm.frames.last().map(|f| f.num_args as usize).unwrap_or(0);
    if nargs == 2 && nullable_row {
        let f = vm.current_function_name();
        vm.deprecated(format!(
            "Calling {f}() with 2 arguments is deprecated, use the 3-parameter signature with a null $row parameter instead"
        ));
        if vm.exception.is_some() {
            return Zval::Null;
        }
    }
    let Ok(sh) = result_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let res = sh.result();
    let (row, row_is_null, field_v) = if nargs == 2 {
        (0i64, true, arg(args, 1))
    } else {
        let r = arg(args, 1);
        // `nullable_row` selects the original function (whose `$row` is
        // `?int`); the deprecated aliases parse a plain `int`, so null is a
        // ZPP deprecation there instead of "the current row"
        let is_null = nullable_row && r.deref().is_null();
        if !nullable_row {
            match r.deref() {
                Zval::Null => {
                    null_to_int_row(vm);
                    if vm.exception.is_some() {
                        return Zval::Null;
                    }
                }
                Zval::Str(_) => {
                    vm.arg_type_error(2, "must be of type int, string given");
                    return Zval::Null;
                }
                _ => {}
            }
        }
        (crate::vm::ops::to_long(&r), is_null, arg(args, 2))
    };

    let row_index = if nargs == 2 || row_is_null {
        if sh.row.get() < 0 {
            sh.row.set(0);
        }
        let r = sh.row.get();
        if r < 0 || r >= unsafe { libpq::PQntuples(res) } {
            return Zval::Bool(false);
        }
        r
    } else {
        if row < 0 {
            vm.arg_value_error(2, "must be greater than or equal to 0");
            return Zval::Null;
        }
        if row >= unsafe { libpq::PQntuples(res) } as i64 {
            row_out_of_range(vm, row, args);
            return Zval::Bool(false);
        }
        row as i32
    };
    let (name, offset) = field_arg(&field_v);
    let offset = field_arg_to_offset(vm, res, name.as_deref(), offset, nargs);
    if offset < 0 {
        return Zval::Null;
    }
    match entry {
        DATA_LENGTH => {
            Zval::Long(unsafe { libpq::PQgetlength(res, row_index, offset as c_int) } as i64)
        }
        DATA_ISNULL => {
            Zval::Long(unsafe { libpq::PQgetisnull(res, row_index, offset as c_int) } as i64)
        }
        _ => Zval::Null,
    }
}

pub fn pg_field_prtlen(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    data_info(vm, args, DATA_LENGTH, true)
}
pub fn pg_fieldprtlen(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    data_info(vm, args, DATA_LENGTH, false)
}
pub fn pg_field_is_null(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    data_info(vm, args, DATA_ISNULL, true)
}
pub fn pg_fieldisnull(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    data_info(vm, args, DATA_ISNULL, false)
}

pub fn pg_free_result(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Ok(sh) = result_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let r = sh.result();
    if !r.is_null() {
        unsafe { libpq::PQclear(r) };
        sh.result.set(std::ptr::null_mut());
    }
    Zval::Bool(true)
}

pub fn pg_last_oid(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Ok(sh) = result_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let oid = unsafe { libpq::PQoidValue(sh.result()) };
    if oid == INVALID_OID {
        return Zval::Bool(false);
    }
    oid_value(oid)
}

pub fn pg_result_status(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Ok(sh) = result_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let mode = if has_arg(args, 1) {
        crate::vm::ops::to_long(&arg(args, 1))
    } else {
        STATUS_LONG
    };
    let res = sh.result();
    if mode == STATUS_LONG {
        Zval::Long(unsafe { libpq::PQresultStatus(res) } as i64)
    } else if mode == STATUS_STRING {
        Zval::Str(ZStr::new(libpq::cstr(unsafe { libpq::PQcmdStatus(res) })))
    } else {
        vm.arg_value_error(2, "must be either PGSQL_STATUS_LONG or PGSQL_STATUS_STRING");
        Zval::Null
    }
}

pub fn pg_result_error(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = opt_conn_arg(vm, args, 0).ok().flatten() else {
        return Zval::Null;
    };
    let Some(sh) = result_of(&o) else {
        return Zval::Null;
    };
    let res = sh.result();
    if res.is_null() {
        return Zval::Bool(false);
    }
    Zval::Str(ZStr::new(libpq::cstr(unsafe {
        libpq::PQresultErrorMessage(res)
    })))
}

pub fn pg_result_error_field(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = opt_conn_arg(vm, args, 0).ok().flatten() else {
        return Zval::Null;
    };
    let Some(sh) = result_of(&o) else {
        return Zval::Null;
    };
    let res = sh.result();
    if res.is_null() {
        return Zval::Bool(false);
    }
    let code = crate::vm::ops::to_long(&arg(args, 1)) as c_int;
    // pgsql.c tests `fieldcode & (PG_DIAG_SEVERITY|...|PG_DIAG_SOURCE_FUNCTION)`,
    // a bitwise OR of the single-byte codes -- not list membership, so codes
    // like 's'/'t'/'c' (schema/table/column name) also pass, and return NULL
    // when libpq has no value for them
    let known_mask = libpq::PG_DIAG_SEVERITY
        | libpq::PG_DIAG_SQLSTATE
        | libpq::PG_DIAG_MESSAGE_PRIMARY
        | libpq::PG_DIAG_MESSAGE_DETAIL
        | libpq::PG_DIAG_MESSAGE_HINT
        | libpq::PG_DIAG_STATEMENT_POSITION
        | libpq::PG_DIAG_INTERNAL_POSITION
        | libpq::PG_DIAG_INTERNAL_QUERY
        | libpq::PG_DIAG_CONTEXT
        | libpq::PG_DIAG_SOURCE_FILE
        | libpq::PG_DIAG_SOURCE_LINE
        | libpq::PG_DIAG_SOURCE_FUNCTION;
    if code & known_mask != 0 {
        let p = unsafe { libpq::PQresultErrorField(res, code) };
        if p.is_null() {
            Zval::Null
        } else {
            Zval::Str(ZStr::new(libpq::cstr(p)))
        }
    } else {
        Zval::Bool(false)
    }
}

pub fn pg_result_memory_size(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Ok(sh) = result_arg(vm, args, 0) else {
        return Zval::Null;
    };
    Zval::Long(unsafe { libpq::PQresultMemorySize(sh.result()) } as i64)
}

// ---- escaping ------------------------------------------------------------------

/// `$connection, $value` (or the value alone) for the escaping functions,
/// where a missing default link is *not* an error: the C code then falls back
/// to libpq's connection-free escaper.
fn conn_and_value_optional(vm: &mut Vm, args: &CallArgs) -> Option<(Option<*mut PGconn>, usize)> {
    let nargs = vm.frames.last().map(|f| f.num_args as usize).unwrap_or(0);
    if nargs >= 2 {
        // `Z_PARAM_OBJECT_OF_CLASS(pgsql_link, pgsql_link_ce)`: a non-object
        // first argument is a TypeError, even with no connection open
        let v = arg(args, 0).deref();
        if !matches!(&v, Zval::Obj(_)) {
            vm.arg_type_error(
                1,
                &format!(
                    "must be of type PgSql\\Connection, {} given",
                    v.value_name()
                ),
            );
            return None;
        }
        let (conn, _) = conn_arg(vm, args, 0).ok()?;
        Some((Some(conn), 1))
    } else {
        // the one-argument form falls back to the default link, and with none
        // open libpq's connection-free escaper runs (after the deprecation)
        let l = fetch_default_link(vm);
        let conn = match l {
            Some(o) => Some(link_of(&o)?.conn()),
            None => None,
        };
        Some((conn, 0))
    }
}

pub fn pg_escape_string(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let nargs = vm.frames.last().map(|f| f.num_args as usize).unwrap_or(0);
    let Some((conn, at)) = conn_and_value_optional(vm, args) else {
        return Zval::Null;
    };
    let from = vm.zval_to_bytes_silent(&arg(args, at));
    let mut out = vec![0u8; from.len() * 2 + 1];
    let mut err: c_int = 0;
    let n = match conn {
        Some(c) => unsafe {
            libpq::PQescapeStringConn(
                c,
                out.as_mut_ptr() as *mut c_char,
                from.as_ptr() as *const c_char,
                from.len(),
                &mut err,
            )
        },
        None => unsafe {
            libpq::PQescapeString(
                out.as_mut_ptr() as *mut c_char,
                from.as_ptr() as *const c_char,
                from.len(),
            )
        },
    };
    if err != 0 {
        vm.arg_value_error(nargs, "Escaping string failed");
        return Zval::Null;
    }
    out.truncate(n);
    Zval::Str(ZStr::new(out))
}

pub fn pg_escape_bytea(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let nargs = vm.frames.last().map(|f| f.num_args as usize).unwrap_or(0);
    let Some((conn, at)) = conn_and_value_optional(vm, args) else {
        return Zval::Null;
    };
    let from = vm.zval_to_bytes_silent(&arg(args, at));
    let mut to_len: usize = 0;
    let p = match conn {
        Some(c) => unsafe { libpq::PQescapeByteaConn(c, from.as_ptr(), from.len(), &mut to_len) },
        None => unsafe { libpq::PQescapeBytea(from.as_ptr(), from.len(), &mut to_len) },
    };
    if p.is_null() {
        vm.arg_value_error(nargs, "Escape failure");
        return Zval::Null;
    }
    // `to_len` includes libpq's trailing NUL
    let bytes = unsafe { std::slice::from_raw_parts(p, to_len.saturating_sub(1)) }.to_vec();
    unsafe { libpq::PQfreemem(p as *mut c_void) };
    Zval::Str(ZStr::new(bytes))
}

pub fn pg_unescape_bytea(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let from = vm.zval_to_bytes_silent(&arg(args, 0));
    // `PQunescapeBytea` takes a C string; a PHP string is not NUL-terminated
    // (the C code passes `ZSTR_VAL`, which is). Without this the scan runs off
    // the end of the value.
    let cs = libpq::cstring(&from);
    let mut to_len: usize = 0;
    let p = unsafe { libpq::PQunescapeBytea(cs.as_ptr().cast::<u8>(), &mut to_len) };
    if p.is_null() {
        vm.plain_error("Out of memory");
        return Zval::Null;
    }
    let bytes = unsafe { std::slice::from_raw_parts(p, to_len) }.to_vec();
    unsafe { libpq::PQfreemem(p as *mut c_void) };
    Zval::Str(ZStr::new(bytes))
}

fn escape_internal(vm: &mut Vm, args: &mut CallArgs, literal: bool) -> Zval {
    let nargs = vm.frames.last().map(|f| f.num_args as usize).unwrap_or(0);
    let (conn, from) = if nargs <= 1 {
        let Ok(sh) = conn_or_default(vm, args, 1) else {
            return Zval::Null;
        };
        (sh.conn(), vm.zval_to_bytes_silent(&arg(args, 0)))
    } else {
        let Ok((conn, _)) = conn_arg(vm, args, 0) else {
            return Zval::Null;
        };
        (conn, vm.zval_to_bytes_silent(&arg(args, 1)))
    };
    let p = unsafe {
        if literal {
            libpq::PQescapeLiteral(conn, from.as_ptr() as *const c_char, from.len())
        } else {
            libpq::PQescapeIdentifier(conn, from.as_ptr() as *const c_char, from.len())
        }
    };
    if p.is_null() {
        docref_warn(vm, b"Failed to escape");
        return Zval::Bool(false);
    }
    let bytes = libpq::cstr(p);
    unsafe { libpq::PQfreemem(p as *mut c_void) };
    Zval::Str(ZStr::new(bytes))
}

pub fn pg_escape_literal(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    escape_internal(vm, args, true)
}

pub fn pg_escape_identifier(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    escape_internal(vm, args, false)
}

// ---- class tables --------------------------------------------------------------

pub static PG_SQL_CONNECTION: BuiltinClass = BuiltinClass {
    name: "pgsql\\connection",
    methods: &[],
    create: Some(create_link),
    no_new: false,
    no_clone: true,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: Some(
        "Cannot directly construct PgSql\\Connection, use pg_connect() or pg_pconnect() instead",
    ),
};

pub static PG_SQL_RESULT: BuiltinClass = BuiltinClass {
    name: "pgsql\\result",
    methods: &[],
    create: Some(create_result),
    no_new: false,
    no_clone: true,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: Some("Cannot directly construct PgSql\\Result, use a dedicated function instead"),
};

pub static PG_SQL_LOB: BuiltinClass = BuiltinClass {
    name: "pgsql\\lob",
    methods: &[],
    create: Some(create_lob),
    no_new: false,
    no_clone: true,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: Some("Cannot directly construct PgSql\\Lob, use pg_lo_open() instead"),
};

// ---- asynchronous queries ------------------------------------------------------

/// `_php_pgsql_link_has_results`: consumes any pending result, reporting
/// whether one was there.
fn link_has_results(conn: *mut PGconn) -> bool {
    let r = unsafe { libpq::PQgetResult(conn) };
    if r.is_null() {
        return false;
    }
    unsafe { libpq::PQclear(r) };
    true
}

/// `php_pgsql_do_async` with `PHP_PG_ASYNC_IS_BUSY`.
pub fn pg_connection_busy(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let _g = cb_vm(vm);
    let Ok((conn, _)) = conn_arg(vm, args, 0) else {
        return Zval::Null;
    };
    if unsafe { libpq::PQsetnonblocking(conn, 1) } != 0 {
        docref_notice(vm, b"Cannot set connection to nonblocking mode");
        return Zval::Bool(false);
    }
    unsafe { libpq::PQconsumeInput(conn) };
    let busy = unsafe { libpq::PQisBusy(conn) };
    if unsafe { libpq::PQsetnonblocking(conn, 0) } != 0 {
        docref_notice(vm, b"Cannot set connection to blocking mode");
    }
    Zval::Bool(busy != 0)
}

/// `php_pgsql_do_async` with `PHP_PG_ASYNC_REQUEST_CANCEL`.
pub fn pg_cancel_query(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let _g = cb_vm(vm);
    let Ok((conn, _)) = conn_arg(vm, args, 0) else {
        return Zval::Null;
    };
    if unsafe { libpq::PQsetnonblocking(conn, 1) } != 0 {
        docref_notice(vm, b"Cannot set connection to nonblocking mode");
        return Zval::Bool(false);
    }
    let cancel = unsafe { libpq::PQgetCancel(conn) };
    let mut err = [0 as c_char; 256];
    let rc = unsafe { libpq::PQcancel(cancel, err.as_mut_ptr(), err.len() as c_int) };
    drain_results(conn);
    unsafe { libpq::PQfreeCancel(cancel) };
    if rc == 0 {
        vm.warn(format!(
            "cannot cancel the query: {}",
            String::from_utf8_lossy(&libpq::cstr(err.as_ptr()))
        ));
    }
    if unsafe { libpq::PQsetnonblocking(conn, 0) } != 0 {
        docref_notice(vm, b"Cannot set connection to blocking mode");
    }
    Zval::Bool(rc != 0)
}

/// `pg_send_query($conn, $query)`.
/// Which `PQsend*` entry point a `send_common` call drives.
#[derive(Clone, Copy, PartialEq)]
enum SendKind {
    /// `PQsendQuery($conn, $query)`
    Query,
    /// `PQsendQueryParams($conn, $query, $params)`
    QueryParams,
    /// `PQsendPrepare($conn, $stmtname, $query)`
    Prepare,
    /// `PQsendQueryPrepared($conn, $stmtname, $params)`
    Execute,
}

pub fn pg_send_query(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Ok((conn, _)) = conn_arg(vm, args, 0) else {
        return Zval::Null;
    };
    send_common(vm, args, conn, SendKind::Query)
}

pub fn pg_send_query_params(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Ok((conn, _)) = conn_arg(vm, args, 0) else {
        return Zval::Null;
    };
    send_common(vm, args, conn, SendKind::QueryParams)
}

pub fn pg_send_prepare(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Ok((conn, _)) = conn_arg(vm, args, 0) else {
        return Zval::Null;
    };
    send_common(vm, args, conn, SendKind::Prepare)
}

pub fn pg_send_execute(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Ok((conn, _)) = conn_arg(vm, args, 0) else {
        return Zval::Null;
    };
    send_common(vm, args, conn, SendKind::Execute)
}

/// The shared body of the `pg_send_*` family.
fn send_common(vm: &mut Vm, args: &mut CallArgs, conn: *mut PGconn, kind: SendKind) -> Zval {
    let name = match kind {
        SendKind::Prepare | SendKind::Execute => Some(vm.zval_to_bytes_silent(&arg(args, 1))),
        _ => None,
    };
    let query = match kind {
        SendKind::Prepare => vm.zval_to_bytes_silent(&arg(args, 2)),
        _ => vm.zval_to_bytes_silent(&arg(args, 1)),
    };
    let params_at = match kind {
        SendKind::QueryParams | SendKind::Execute => Some(2),
        _ => None,
    };
    let mut ps = Params::new();
    if let Some(at) = params_at
        && let Zval::Arr(a) = arg(args, at).deref()
    {
        for (_, v) in a.iter() {
            if ps.push(vm, &v, false).is_err() {
                return Zval::Null;
            }
        }
    }
    let is_non_blocking = unsafe { libpq::PQisnonblocking(conn) };
    if is_non_blocking == 0 && unsafe { libpq::PQsetnonblocking(conn, 1) } == -1 {
        docref_notice(vm, b"Cannot set connection to nonblocking mode");
        return Zval::Bool(false);
    }
    if link_has_results(conn) {
        docref_notice(
            vm,
            b"There are results on this connection. Call pg_get_result() until it returns FALSE",
        );
    }
    let send = |conn: *mut PGconn| -> c_int {
        let cq = libpq::cstring(&query);
        match kind {
            SendKind::Prepare => {
                let cn = libpq::cstring(name.as_deref().unwrap_or(b""));
                unsafe { libpq::PQsendPrepare(conn, cn.as_ptr(), cq.as_ptr(), 0, std::ptr::null()) }
            }
            SendKind::Execute => {
                let cn = libpq::cstring(name.as_deref().unwrap_or(b""));
                unsafe {
                    libpq::PQsendQueryPrepared(
                        conn,
                        cn.as_ptr(),
                        ps.len(),
                        ps.ptr(),
                        std::ptr::null(),
                        std::ptr::null(),
                        0,
                    )
                }
            }
            SendKind::QueryParams => unsafe {
                libpq::PQsendQueryParams(
                    conn,
                    cq.as_ptr(),
                    ps.len(),
                    std::ptr::null(),
                    ps.ptr(),
                    std::ptr::null(),
                    std::ptr::null(),
                    0,
                )
            },
            SendKind::Query => unsafe { libpq::PQsendQuery(conn, cq.as_ptr()) },
        }
    };
    let mut sent = send(conn);
    if sent == 0 {
        // `pg_send_prepare`/`pg_send_execute` give up; the plain forms retry
        // once on a blocking connection
        if is_non_blocking != 0 || matches!(kind, SendKind::Prepare | SendKind::Execute) {
            return Zval::Bool(false);
        }
        retry_after_reset(vm, conn);
        sent = send(conn);
        if sent == 0 {
            return Zval::Bool(false);
        }
    }
    match finish_flush(vm, conn, is_non_blocking) {
        0 => Zval::Bool(true),
        -1 => Zval::Bool(false),
        _ => Zval::Long(0),
    }
}

/// The `(PGG(auto_reset_persistent) & 2)` reconnect: reset a bad connection and
/// report whether a retry is worth it.
fn retry_after_reset(vm: &mut Vm, conn: *mut PGconn) -> bool {
    if ini_long(vm, b"pgsql.auto_reset_persistent", 0) & 2 != 0
        && unsafe { libpq::PQstatus(conn) } != libpq::CONNECTION_OK
    {
        unsafe { libpq::PQreset(conn) };
    }
    true
}

/// The `PQflush` loop: for a blocking connection it spins until the buffer
/// drains; for a non-blocking one it just reports.
fn finish_flush(vm: &mut Vm, conn: *mut PGconn, was_non_blocking: c_int) -> c_int {
    if was_non_blocking != 0 {
        return unsafe { libpq::PQflush(conn) };
    }
    let mut ret;
    loop {
        ret = unsafe { libpq::PQflush(conn) };
        if ret == 0 {
            break;
        }
        if ret == -1 {
            docref_notice(vm, b"Could not empty PostgreSQL send buffer");
            break;
        }
        std::thread::sleep(std::time::Duration::from_micros(10_000));
    }
    if unsafe { libpq::PQsetnonblocking(conn, 0) } != 0 {
        docref_notice(vm, b"Cannot set connection to blocking mode");
    }
    ret
}

pub fn pg_get_result(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let _g = cb_vm(vm);
    let Ok((conn, _)) = conn_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let res = unsafe { libpq::PQgetResult(conn) };
    if res.is_null() {
        return Zval::Bool(false);
    }
    make_result(vm, conn, res).unwrap_or(Zval::Bool(false))
}

// ---- copy ----------------------------------------------------------------------

/// The `COPY ... DELIMITER E'%c' NULL AS E'%s'` statement both directions
/// build, with the separator length check the C code applies.
fn copy_query(
    vm: &mut Vm,
    args: &CallArgs,
    dir: &str,
    sep_at: usize,
    null_at: usize,
    sep_argno: usize,
) -> Option<Vec<u8>> {
    let table = vm.zval_to_bytes_silent(&arg(args, 1));
    let sep = if has_arg(args, sep_at) {
        let s = vm.zval_to_bytes_silent(&arg(args, sep_at));
        if s.len() != 1 {
            vm.arg_value_error(sep_argno, "must be one character");
            return None;
        }
        s
    } else {
        b"\t".to_vec()
    };
    let null_as = if has_arg(args, null_at) {
        vm.zval_to_bytes_silent(&arg(args, null_at))
    } else {
        b"\\\\N".to_vec()
    };
    let mut q = "COPY ".to_string().into_bytes();
    q.extend_from_slice(&table);
    q.extend_from_slice(format!(" {dir} STDIN DELIMITER E'").as_bytes());
    if dir == "TO" {
        let n = q.len() - " TO STDIN DELIMITER E'".len();
        q.truncate(n);
        q.extend_from_slice(b" TO STDOUT DELIMITER E'");
    }
    q.push(sep[0]);
    q.extend_from_slice(b"' NULL AS E'");
    q.extend_from_slice(&null_as);
    q.extend_from_slice(b"'");
    Some(q)
}

pub fn pg_copy_to(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let _g = cb_vm(vm);
    let Ok((conn, _)) = conn_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let Some(q) = copy_query(vm, args, "TO", 2, 3, 3) else {
        return Zval::Null;
    };
    drain_results(conn);
    let cs = libpq::cstring(&q);
    let res = unsafe { libpq::PQexec(conn, cs.as_ptr()) };
    let status = if res.is_null() {
        unsafe { libpq::PQstatus(conn) }
    } else {
        unsafe { libpq::PQresultStatus(res) }
    };
    if status != libpq::PGRES_COPY_OUT {
        if !res.is_null() {
            unsafe { libpq::PQclear(res) };
        }
        pq_error(vm, conn, "Copy command failed");
        return Zval::Bool(false);
    }
    unsafe { libpq::PQclear(res) };
    let mut out = ZArray::new();
    loop {
        let mut buf: *mut c_char = std::ptr::null_mut();
        let ret = unsafe { libpq::PQgetCopyData(conn, &mut buf, 0) };
        match ret {
            -1 => break,
            0 | -2 => {
                pq_error(vm, conn, "getline failed");
                return Zval::Bool(false);
            }
            _ => {
                out.push(Zval::Str(ZStr::new(libpq::cstr(buf))));
                unsafe { libpq::PQfreemem(buf as *mut c_void) };
            }
        }
    }
    drain_results(conn);
    Zval::arr(out)
}

pub fn pg_copy_from(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let _g = cb_vm(vm);
    let Ok((conn, _)) = conn_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let Some(q) = copy_query(vm, args, "FROM", 3, 4, 4) else {
        return Zval::Null;
    };
    drain_results(conn);
    let cs = libpq::cstring(&q);
    let res = unsafe { libpq::PQexec(conn, cs.as_ptr()) };
    let status = if res.is_null() {
        unsafe { libpq::PQstatus(conn) }
    } else {
        unsafe { libpq::PQresultStatus(res) }
    };
    if status != libpq::PGRES_COPY_IN {
        if !res.is_null() {
            unsafe { libpq::PQclear(res) };
        }
        pq_error(vm, conn, "Copy command failed");
        return Zval::Bool(false);
    }
    unsafe { libpq::PQclear(res) };
    let rows = arg(args, 2);
    let mut failed = false;
    fn send_copy_line(conn: *mut PGconn, vm: &mut Vm, value: &Zval) -> bool {
        let s = match vm.to_zstr(&value.deref()) {
            Some(s) => s,
            None => return false,
        };
        let mut line = s.as_bytes().to_vec();
        if !line.is_empty() && *line.last().unwrap() != b'\n' {
            line.push(b'\n');
        }
        let rc = unsafe {
            libpq::PQputCopyData(conn, line.as_ptr() as *const c_char, line.len() as c_int)
        };
        rc == 1
    }
    match rows.deref() {
        Zval::Arr(a) => {
            for (_, v) in a.iter() {
                if !send_copy_line(conn, vm, &v) {
                    failed = true;
                    break;
                }
            }
        }
        Zval::Obj(o) => {
            let mut bad = false;
            vm.iterate_object(&o, &mut |vm, _k, v| {
                if !send_copy_line(conn, vm, &v) {
                    bad = true;
                    return false;
                }
                true
            });
            failed = bad;
        }
        _ => {}
    }
    if failed {
        pq_error(vm, conn, "copy failed");
        return Zval::Bool(false);
    }
    if unsafe { libpq::PQputCopyEnd(conn, std::ptr::null()) } != 1 {
        pq_error(vm, conn, "putcopyend failed");
        return Zval::Bool(false);
    }
    let mut command_failed = false;
    loop {
        let r = unsafe { libpq::PQgetResult(conn) };
        if r.is_null() {
            break;
        }
        if unsafe { libpq::PQresultStatus(r) } != libpq::PGRES_COMMAND_OK {
            pq_error(vm, conn, "Copy command failed");
            command_failed = true;
        }
        unsafe { libpq::PQclear(r) };
    }
    Zval::Bool(!command_failed)
}

pub fn pg_put_line(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let _g = cb_vm(vm);
    let Some((conn, at)) = conn_and_value(vm, args) else {
        return Zval::Null;
    };
    let q = vm.zval_to_bytes_silent(&arg(args, at));
    let cs = libpq::cstring(&q);
    if unsafe { libpq::PQputline(conn, cs.as_ptr()) } == -1 {
        pq_error(vm, conn, "Query failed");
        return Zval::Bool(false);
    }
    Zval::Bool(true)
}

pub fn pg_end_copy(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let _g = cb_vm(vm);
    let Ok(sh) = conn_or_default(vm, args, 0) else {
        return Zval::Null;
    };
    let conn = sh.conn();
    if unsafe { libpq::PQendcopy(conn) } != 0 {
        pq_error(vm, conn, "Query failed");
        return Zval::Bool(false);
    }
    Zval::Bool(true)
}

pub fn pg_put_copy_data(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let _g = cb_vm(vm);
    let Ok((conn, _)) = conn_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let data = vm.zval_to_bytes_silent(&arg(args, 1));
    Zval::Long(unsafe {
        libpq::PQputCopyData(conn, data.as_ptr() as *const c_char, data.len() as c_int)
    } as i64)
}

pub fn pg_put_copy_end(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let _g = cb_vm(vm);
    let Ok((conn, _)) = conn_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let err = arg(args, 1);
    let cs = match err.deref() {
        Zval::Str(s) if !s.is_empty() => Some(libpq::cstring(s.as_bytes())),
        _ => None,
    };
    let p = match &cs {
        Some(c) => c.as_ptr(),
        None => std::ptr::null(),
    };
    Zval::Long(unsafe { libpq::PQputCopyEnd(conn, p) } as i64)
}

// ---- tracing -------------------------------------------------------------------

pub fn pg_trace(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let filename = vm.zval_to_bytes_silent(&arg(args, 0));
    let mode = if has_arg(args, 1) {
        vm.zval_to_bytes_silent(&arg(args, 1))
    } else {
        b"w".to_vec()
    };
    let trace_mode = if has_arg(args, 3) {
        crate::vm::ops::to_long(&arg(args, 3))
    } else {
        0
    };
    // `pg_trace($filename, $mode = "w", ?PgSql\Connection $connection = null, ...)`
    let conn = match arg(args, 2).deref() {
        Zval::Obj(o) => match checked_conn(vm, &o) {
            Ok((c, _)) => c,
            Err(()) => return Zval::Null,
        },
        _ => match default_link_checked(vm) {
            Some(sh) => sh.conn(),
            None => return Zval::Null,
        },
    };
    let Some(fp) = open_trace_file(vm, &filename, &mode) else {
        return Zval::Bool(false);
    };
    unsafe { libpq::PQtrace(conn, fp) };
    if trace_mode > 0 {
        if trace_mode & !0b11 == 0 {
            unsafe { libpq::PQsetTraceFlags(conn, trace_mode as c_int) };
        } else {
            vm.arg_value_error(
                4,
                "must be PGSQL_TRACE_SUPPRESS_TIMESTAMPS and/or PGSQL_TRACE_REGRESS_MODE",
            );
            return Zval::Null;
        }
    }
    Zval::Bool(true)
}

/// `php_stream_open_wrapper(..., REPORT_ERRORS)` + `PHP_STREAM_AS_STDIO`, with
/// the FILE* leaked deliberately: libpq keeps writing to it until PQuntrace,
/// exactly as the C code leaks it.
fn open_trace_file(vm: &mut Vm, filename: &[u8], mode: &[u8]) -> Option<*mut libc::FILE> {
    let path = String::from_utf8_lossy(filename).into_owned();
    let m = String::from_utf8_lossy(mode).into_owned();
    let cpath = libpq::cstring(path.as_bytes());
    let cmode = libpq::cstring(m.as_bytes());
    let fp = unsafe { libc::fopen(cpath.as_ptr(), cmode.as_ptr()) };
    if fp.is_null() {
        vm.warn(format!(
            "pg_trace({path}): Failed to open stream: {}",
            std::io::Error::last_os_error()
        ));
        return None;
    }
    Some(fp)
}

pub fn pg_untrace(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Ok(sh) = conn_or_default(vm, args, 0) else {
        return Zval::Null;
    };
    unsafe { libpq::PQuntrace(sh.conn()) };
    Zval::Bool(true)
}

// ---- large objects -------------------------------------------------------------

/// A `PgSql\Lob` object.
fn make_lob(vm: &mut Vm, conn: *mut PGconn, lofd: c_int) -> Option<Zval> {
    let ce = vm.find_class(b"PgSql\\Lob")?;
    let o = vm.instantiate_raw(&ce);
    o.native::<LobObj, _>(|l| {
        l.conn.set(conn);
        l.lofd = lofd;
    })?;
    Some(Zval::Obj(o))
}

pub fn pg_lo_create(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    // the C code resolves the link first (emitting the default-link
    // deprecation), then validates an explicit OID
    let n = nargs(vm);
    let mut oid_arg = None;
    let mut explicit_conn = false;
    if n == 1 && !matches!(arg(args, 0).deref(), Zval::Obj(_)) {
        oid_arg = args.get(0);
    } else if n >= 1 {
        explicit_conn = true;
        if n >= 2 {
            oid_arg = args.get(1);
        }
    }
    let conn = if explicit_conn {
        match arg_conn(vm, &arg(args, 0), 1) {
            Some(o) => match checked_conn(vm, &o) {
                Ok((c, _)) => c,
                Err(()) => return Zval::Null,
            },
            None => return Zval::Null,
        }
    } else {
        match default_link_checked(vm) {
            Some(sh) => sh.conn(),
            None => return Zval::Null,
        }
    };
    let created = match oid_arg.map(|v| oid_from_zval(vm, &v)).transpose() {
        Ok(Some(o)) => unsafe { libpq::lo_create(conn, o) },
        Ok(None) => unsafe { libpq::lo_creat(conn, libpq::INV_READ | libpq::INV_WRITE) },
        Err(()) => return Zval::Null,
    };
    if created == INVALID_OID {
        docref_warn(vm, b"Unable to create PostgreSQL large object");
        return Zval::Bool(false);
    }
    oid_value(created)
}

/// One accepted `zend_parse_parameters_ex(..., QUIET, spec, ...)` attempt for
/// the large-object overloads: the connection (if the spec names one) and the
/// coerced OID or string payload.
enum LoSpec {
    /// `"l"` / `"Ol"` bound an integer; a non-positive one is rejected later
    Long(i64),
    /// `"S"` / `"OS"` bound a string, to be parsed by `is_valid_oid_string`
    Str(Vec<u8>),
}

/// `zend_parse_parameters_ex(ZEND_PARSE_PARAMS_QUIET, ...)` for an `"O?"`
/// spec: does argument 0 bind as a `PgSql\Connection`? Returns the handle and
/// the index the payload starts at.
fn lo_try_conn(vm: &mut Vm, args: &CallArgs, n: usize) -> Option<(ZObj, usize)> {
    if n != 2 {
        return None;
    }
    let v = arg(args, 0).deref();
    match &v {
        Zval::Obj(o)
            if o.ce()
                .name
                .as_bytes()
                .eq_ignore_ascii_case(b"pgsql\\connection") =>
        {
            Some((o.clone(), 1))
        }
        _ => {
            let _ = vm;
            None
        }
    }
}

/// `zend_parse_parameters_ex(QUIET, "l")`: bind argument `at` as a long,
/// applying ZPP's coercions (and their deprecations) without throwing.
fn lo_try_long(vm: &mut Vm, args: &CallArgs, at: usize) -> Option<i64> {
    let v = arg(args, at).deref();
    match &v {
        Zval::Long(l) => Some(*l),
        // null binds this spec too, but the *string* spec is tried first for
        // a one-argument call, so the caller decides which deprecation wins
        Zval::Null => None,
        Zval::Double(d) => {
            if d.fract() != 0.0 {
                let shown = vm
                    .to_zstr(&Zval::Double(*d))
                    .map(|s| String::from_utf8_lossy(s.as_bytes()).into_owned())
                    .unwrap_or_default();
                vm.deprecated(format!(
                    "Implicit conversion from float {shown} to int loses precision"
                ));
            }
            Some(*d as i64)
        }
        _ => None,
    }
}

/// `zend_parse_parameters_ex(QUIET, "S")`: bind argument `at` as a string,
/// applying the null-to-string deprecation. `S` (unlike `s`) converts numbers,
/// so `pg_lo_unlink($conn, -1)` reaches `is_valid_oid_string("-1")`.
fn lo_try_string(vm: &mut Vm, args: &CallArgs, at: usize) -> Option<Vec<u8>> {
    let v = arg(args, at).deref();
    match &v {
        Zval::Str(s) => Some(s.as_bytes().to_vec()),
        Zval::Long(_) | Zval::Double(_) | Zval::Bool(_) | Zval::Null => {
            if matches!(v, Zval::Null) {
                let pname = vm
                    .frames
                    .last()
                    .and_then(|fr| fr.func.arg_name(at + 1))
                    .map(|p| format!(" (${})", p.to_string_lossy()))
                    .unwrap_or_default();
                let f = vm.current_function_name();
                vm.deprecated(format!(
                    "{f}(): Passing null to parameter #{}{pname} of type string is deprecated",
                    at + 1
                ));
            }
            Some(vm.zval_to_bytes_silent(&v))
        }
        _ => None,
    }
}

pub fn pg_lo_unlink(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let n = nargs(vm);
    // the C parser tries "OS", "Ol", "S", "l" quietly, in that order
    let mut conn_obj: Option<ZObj> = None;
    let mut spec: Option<LoSpec> = None;
    if let Some((o, at)) = lo_try_conn(vm, args, n) {
        if let Some(s) = lo_try_string(vm, args, at) {
            conn_obj = Some(o);
            spec = Some(LoSpec::Str(s));
        } else if let Some(l) = lo_try_long(vm, args, at) {
            conn_obj = Some(o);
            spec = Some(LoSpec::Long(l));
        }
    }
    if spec.is_none() {
        if let Some(s) = lo_try_string(vm, args, 0) {
            spec = Some(LoSpec::Str(s));
        } else if let Some(l) = lo_try_long(vm, args, 0) {
            spec = Some(LoSpec::Long(l));
        }
    }
    let Some(spec) = spec else {
        count_error(vm, 1, 2, n);
        return Zval::Null;
    };
    if vm.exception.is_some() {
        return Zval::Null;
    }
    let oid = match spec {
        LoSpec::Str(s) => match parse_oid_string(&s) {
            Some(o) => o,
            None => {
                vm.value_error("Invalid OID value passed");
                return Zval::Null;
            }
        },
        LoSpec::Long(l) => {
            if l <= 0 {
                vm.value_error("Invalid OID value passed");
                return Zval::Null;
            }
            l as c_uint
        }
    };
    let conn = match conn_obj {
        Some(o) => match checked_conn(vm, &o) {
            Ok((c, _)) => c,
            Err(()) => return Zval::Null,
        },
        None => match default_link_checked(vm) {
            Some(sh) => sh.conn(),
            None => return Zval::Null,
        },
    };
    if unsafe { libpq::lo_unlink(conn, oid) } == -1 {
        docref_warn(
            vm,
            format!("Unable to delete PostgreSQL large object {oid}").as_bytes(),
        );
        return Zval::Bool(false);
    }
    Zval::Bool(true)
}

/// `zend_argument_count_error("Requires %d or %d arguments, %d given", ...)`.
fn count_error(vm: &mut Vm, min: usize, max: usize, given: usize) {
    vm.throw_error(
        "ArgumentCountError",
        format!("Requires {min} or {max} arguments, {given} given"),
    );
}

pub fn pg_lo_open(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let n = nargs(vm);
    if n == 0 || n > 3 {
        count_error(vm, 1, 2, n);
        return Zval::Null;
    }
    // the C parser tries "OSS", "OlS", "SS", "lS" quietly; the trailing "S"
    // is the mode, so a non-string mode makes every spec fail
    let mut conn_obj: Option<ZObj> = None;
    let mut spec: Option<LoSpec> = None;
    let mut mode_at = 1;
    if let Some((o, at)) = lo_try_conn(vm, args, 2.min(n)) {
        mode_at = at + 1;
        if lo_try_string(vm, args, mode_at).is_some() {
            if let Some(s) = lo_try_string(vm, args, at) {
                conn_obj = Some(o);
                spec = Some(LoSpec::Str(s));
            } else if let Some(l) = lo_try_long(vm, args, at) {
                conn_obj = Some(o);
                spec = Some(LoSpec::Long(l));
            }
        }
    }
    if spec.is_none() {
        let mode_at0 = if n == 3 { 2 } else { 1 };
        if n >= 2 && lo_try_string(vm, args, mode_at0).is_some() {
            if let Some(s) = lo_try_string(vm, args, 0) {
                spec = Some(LoSpec::Str(s));
                mode_at = mode_at0;
            } else if let Some(l) = lo_try_long(vm, args, 0) {
                spec = Some(LoSpec::Long(l));
                mode_at = mode_at0;
            }
        }
    }
    let Some(spec) = spec else {
        count_error(vm, 1, 2, n);
        return Zval::Null;
    };
    if vm.exception.is_some() {
        return Zval::Null;
    }
    let oid = match spec {
        LoSpec::Str(s) => match parse_oid_string(&s) {
            Some(o) => o,
            None => {
                vm.value_error("Invalid OID value passed");
                return Zval::Null;
            }
        },
        LoSpec::Long(l) => {
            if l <= 0 {
                vm.value_error("Invalid OID value passed");
                return Zval::Null;
            }
            l as c_uint
        }
    };
    let conn = match &conn_obj {
        Some(o) => match checked_conn(vm, o) {
            Ok((c, _)) => c,
            Err(()) => return Zval::Null,
        },
        None => match default_link_checked(vm) {
            Some(sh) => sh.conn(),
            None => return Zval::Null,
        },
    };
    let mode = vm.zval_to_bytes_silent(&arg(args, mode_at));
    let (pgsql_mode, create) = match mode.as_slice() {
        b"r" => (libpq::INV_READ, false),
        b"w" => (libpq::INV_WRITE, true),
        b"r+" => (libpq::INV_READ | libpq::INV_WRITE, false),
        b"w+" => (libpq::INV_READ | libpq::INV_WRITE, true),
        _ => {
            vm.value_error("Mode must be one of 'r', 'r+', 'w', or 'w+'");
            return Zval::Null;
        }
    };
    let mut fd = unsafe { libpq::lo_open(conn, oid, pgsql_mode) };
    if fd == -1 {
        if !create {
            docref_warn(vm, b"Unable to open PostgreSQL large object");
            return Zval::Bool(false);
        }
        let created = unsafe { libpq::lo_creat(conn, libpq::INV_READ | libpq::INV_WRITE) };
        if created == 0 {
            docref_warn(vm, b"Unable to create PostgreSQL large object");
            return Zval::Bool(false);
        }
        fd = unsafe { libpq::lo_open(conn, created, pgsql_mode) };
        if fd == -1 {
            if unsafe { libpq::lo_unlink(conn, created) } == -1 {
                docref_warn(
                    vm,
                    b"Something is really messed up! Your database is badly corrupted in a way NOT related to PHP",
                );
            } else {
                docref_warn(vm, b"Unable to open PostgreSQL large object");
            }
            return Zval::Bool(false);
        }
    }
    make_lob(vm, conn, fd).unwrap_or(Zval::Bool(false))
}

pub fn pg_lo_close(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Ok((conn, lofd)) = lob_arg(vm, args, 0) else {
        return Zval::Null;
    };
    if unsafe { libpq::lo_close(conn, lofd) } < 0 {
        docref_warn(
            vm,
            format!("Unable to close PostgreSQL large object descriptor {lofd}").as_bytes(),
        );
        return Zval::Bool(false);
    }
    Zval::Bool(true)
}

pub fn pg_lo_read(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Ok((conn, lofd)) = lob_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let len = if has_arg(args, 1) {
        crate::vm::ops::to_long(&arg(args, 1))
    } else {
        LO_READ_BUF_SIZE as i64
    };
    if len < 0 {
        vm.arg_value_error(2, "must be greater or equal than 0");
        return Zval::Null;
    }
    let mut buf = vec![0u8; len as usize];
    let n = unsafe { libpq::lo_read(conn, lofd, buf.as_mut_ptr() as *mut c_char, buf.len()) };
    if n < 0 {
        return Zval::Bool(false);
    }
    buf.truncate(n as usize);
    Zval::Str(ZStr::new(buf))
}

pub fn pg_lo_write(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let data = vm.zval_to_bytes_silent(&arg(args, 1));
    let len = if has_arg(args, 2) && !arg(args, 2).deref().is_null() {
        let l = crate::vm::ops::to_long(&arg(args, 2));
        if l < 0 {
            vm.arg_value_error(3, "must be greater than or equal to 0");
            return Zval::Null;
        }
        if l > data.len() as i64 {
            vm.arg_value_error(
                3,
                "must be less than or equal to the length of argument #2 ($buf)",
            );
            return Zval::Null;
        }
        l as usize
    } else {
        data.len()
    };
    let Ok((conn, lofd)) = lob_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let n = unsafe { libpq::lo_write(conn, lofd, data.as_ptr() as *const c_char, len) };
    if n < 0 {
        return Zval::Bool(false);
    }
    Zval::Long(n as i64)
}

pub fn pg_lo_read_all(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Ok((conn, lofd)) = lob_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let mut total = 0i64;
    let mut buf = vec![0u8; LO_READ_BUF_SIZE];
    loop {
        let n = unsafe {
            libpq::lo_read(
                conn,
                lofd,
                buf.as_mut_ptr() as *mut c_char,
                LO_READ_BUF_SIZE,
            )
        };
        if n <= 0 {
            break;
        }
        vm.echo_bytes(&buf[..n as usize]);
        total += n as i64;
    }
    Zval::Long(total)
}

pub fn pg_lo_seek(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Ok((conn, lofd)) = lob_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let offset = crate::vm::ops::to_long(&arg(args, 1));
    let whence = if has_arg(args, 2) {
        crate::vm::ops::to_long(&arg(args, 2))
    } else {
        SEEK_CUR_C as i64
    };
    if whence != SEEK_SET_C as i64 && whence != SEEK_CUR_C as i64 && whence != SEEK_END_C as i64 {
        vm.arg_value_error(
            3,
            "must be one of PGSQL_SEEK_SET, PGSQL_SEEK_CUR, or PGSQL_SEEK_END",
        );
        return Zval::Null;
    }
    let ok = if unsafe { libpq::PQserverVersion(conn) } >= 90300 {
        unsafe { libpq::lo_lseek64(conn, lofd, offset, whence as c_int) > -1 }
    } else {
        unsafe { libpq::lo_lseek(conn, lofd, offset as c_int, whence as c_int) > -1 }
    };
    Zval::Bool(ok)
}

pub fn pg_lo_tell(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Ok((conn, lofd)) = lob_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let pos: i64 = if unsafe { libpq::PQserverVersion(conn) } >= 90300 {
        unsafe { libpq::lo_tell64(conn, lofd) }
    } else {
        unsafe { libpq::lo_tell(conn, lofd) as i64 }
    };
    Zval::Long(pos)
}

pub fn pg_lo_truncate(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Ok((conn, lofd)) = lob_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let size = crate::vm::ops::to_long(&arg(args, 1));
    let rc = if unsafe { libpq::PQserverVersion(conn) } >= 90300 {
        unsafe { libpq::lo_truncate64(conn, lofd, size) }
    } else {
        unsafe { libpq::lo_truncate(conn, lofd, size as usize) }
    };
    Zval::Bool(rc == 0)
}

pub fn pg_lo_import(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let n = nargs(vm);
    // the C parser accepts "OP|z" or "P|z" quietly; `P` is a path, so a null
    // gets the string deprecation and scalars coerce
    let mut conn_obj: Option<ZObj> = None;
    let mut file_at = 0;
    let mut matched = false;
    if n >= 2
        && let Some((o, at)) = lo_try_conn(vm, args, 2)
        && lo_try_string(vm, args, at).is_some()
    {
        conn_obj = Some(o);
        file_at = at;
        matched = true;
    }
    if !matched && n >= 1 && lo_try_string(vm, args, 0).is_some() {
        matched = true;
    }
    if !matched {
        vm.throw_error(
            "ArgumentCountError",
            "Wrong parameter count for pg_lo_import()",
        );
        return Zval::Null;
    }
    if vm.exception.is_some() {
        return Zval::Null;
    }
    let oid_at = if n > file_at + 1 {
        Some(file_at + 1)
    } else {
        None
    };
    let filename = vm.zval_to_bytes_silent(&arg(args, file_at));
    if filename.contains(&0) {
        vm.arg_value_error(file_at + 1, "must not contain any null bytes");
        return Zval::Null;
    }
    let conn = match &conn_obj {
        Some(o) => match checked_conn(vm, o) {
            Ok((c, _)) => c,
            Err(()) => return Zval::Null,
        },
        None => match default_link_checked(vm) {
            Some(sh) => sh.conn(),
            None => return Zval::Null,
        },
    };
    let cf = libpq::cstring(&filename);
    let oid = match oid_at {
        Some(at) => {
            let wanted = match oid_from_zval(vm, &arg(args, at)) {
                Ok(o) => o,
                Err(()) => return Zval::Null,
            };
            unsafe { libpq::lo_import_with_oid(conn, cf.as_ptr(), wanted) }
        }
        None => unsafe { libpq::lo_import(conn, cf.as_ptr()) },
    };
    if oid == INVALID_OID {
        return Zval::Bool(false);
    }
    oid_value(oid)
}

pub fn pg_lo_export(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let n = nargs(vm);
    // the C parser tries "OlP", "OSP", "lP", "SP" and only reports a count
    // error when every one of them fails to *parse*. `$oid` accepts an int or
    // a string; the file name is always a path string, so a non-string there
    // makes all four specs fail.
    // `Z_PARAM_PATH` takes a string but coerce-converts scalars, so only the
    // array/object/resource kinds make the spec fail
    let coercible =
        |v: &Zval| !matches!(v.deref(), Zval::Arr(_) | Zval::Obj(_) | Zval::Resource(_));
    let with_conn = n == 3 && matches!(arg(args, 0).deref(), Zval::Obj(_));
    // `$oid` accepts `l` (a long, with null/float coerced by ZPP) or `S` (a
    // string, with null coerced and its own deprecation); anything else falls
    // through to the count error
    let oid_ok = |v: &Zval| {
        matches!(
            v.deref(),
            Zval::Long(_) | Zval::Str(_) | Zval::Double(_) | Zval::Bool(_) | Zval::Null
        )
    };
    let ok = match n {
        3 if with_conn => oid_ok(&arg(args, 1)) && coercible(&arg(args, 2)),
        2 => oid_ok(&arg(args, 0)) && coercible(&arg(args, 1)),
        _ => false,
    };
    if !ok {
        count_error(vm, 2, 3, n);
        return Zval::Null;
    }
    let (oid_at, file_at) = if with_conn { (1, 2) } else { (0, 1) };
    let oid_v = arg(args, oid_at).deref();
    // a null or float `$oid` goes through `l` first: ZPP's null-to-int and
    // float-precision deprecations, then the string spec never runs
    let oid: c_uint = match &oid_v {
        Zval::Long(l) => {
            if *l <= 0 {
                vm.arg_value_error(oid_at + 1, "Invalid OID value passed");
                return Zval::Null;
            }
            *l as c_uint
        }
        Zval::Str(s) => match parse_oid_string(s.as_bytes()) {
            Some(o) => o,
            None => {
                vm.arg_value_error(oid_at + 1, "Invalid OID value passed");
                return Zval::Null;
            }
        },
        Zval::Double(d) => {
            // `l` converts, warning when the value loses precision
            if d.fract() != 0.0 {
                // PHP's double-to-string (precision 14), not C's `%F`
                let shown = vm
                    .to_zstr(&Zval::Double(*d))
                    .map(|s| String::from_utf8_lossy(s.as_bytes()).into_owned())
                    .unwrap_or_default();
                vm.deprecated(format!(
                    "Implicit conversion from float {shown} to int loses precision"
                ));
            }
            let l = *d as i64;
            if l <= 0 {
                vm.arg_value_error(oid_at + 1, "Invalid OID value passed");
                return Zval::Null;
            }
            l as c_uint
        }
        Zval::Bool(b) => {
            let l = i64::from(*b);
            if l <= 0 {
                vm.arg_value_error(oid_at + 1, "Invalid OID value passed");
                return Zval::Null;
            }
            l as c_uint
        }
        Zval::Null => {
            // the first spec that binds both arguments wins: `lP` for a
            // two-argument call (null in `l`, so the int deprecation fires
            // under the arginfo's `$connection` name) and `OlP` for a
            // three-argument one (null in `l` at `$oid`)
            null_to_typed(vm, oid_at + 1, "int");
            if vm.exception.is_some() {
                return Zval::Null;
            }
            vm.arg_value_error(oid_at + 1, "Invalid OID value passed");
            return Zval::Null;
        }
        _ => {
            count_error(vm, 2, 3, n);
            return Zval::Null;
        }
    };
    // `$filename` is a `Z_PARAM_PATH`, so null earns its deprecation during
    // the parse -- before FETCH_DEFAULT_LINK, and under the arginfo's `$oid`
    // name for the two-argument form
    if matches!(arg(args, file_at).deref(), Zval::Null) {
        null_to_typed(vm, file_at + 1, "string");
        if vm.exception.is_some() {
            return Zval::Null;
        }
    }
    let filename = vm.zval_to_bytes_silent(&arg(args, file_at));
    if filename.contains(&0) {
        vm.arg_value_error(file_at + 1, "must not contain any null bytes");
        return Zval::Null;
    }
    let conn = if with_conn {
        let Some(o) = arg_conn(vm, &arg(args, 0), 1) else {
            return Zval::Null;
        };
        let Ok((conn, _)) = checked_conn(vm, &o) else {
            return Zval::Null;
        };
        conn
    } else {
        match default_link_checked(vm) {
            Some(sh) => sh.conn(),
            None => return Zval::Null,
        }
    };
    let cf = libpq::cstring(&filename);
    Zval::Bool(unsafe { libpq::lo_export(conn, oid, cf.as_ptr()) } != -1)
}

pub fn pg_change_password(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let _g = cb_vm(vm);
    let Ok((conn, _)) = conn_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let user = vm.zval_to_bytes_silent(&arg(args, 1));
    let passwd = vm.zval_to_bytes_silent(&arg(args, 2));
    if user.is_empty() {
        vm.arg_value_error(2, "must not be empty");
        return Zval::Null;
    }
    if passwd.is_empty() {
        vm.arg_value_error(3, "must not be empty");
        return Zval::Null;
    }
    let cu = libpq::cstring(&user);
    let cp = libpq::cstring(&passwd);
    let res = unsafe { libpq::PQchangePassword(conn, cu.as_ptr(), cp.as_ptr()) };
    let ok = !res.is_null() && unsafe { libpq::PQresultStatus(res) } == libpq::PGRES_COMMAND_OK;
    if !res.is_null() {
        unsafe { libpq::PQclear(res) };
    }
    Zval::Bool(ok)
}

pub fn pg_close_stmt(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let _g = cb_vm(vm);
    let Ok((conn, _)) = conn_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let stmt = vm.zval_to_bytes_silent(&arg(args, 1));
    if stmt.is_empty() {
        vm.arg_value_error(2, "must not be empty");
        return Zval::Null;
    }
    let cs = libpq::cstring(&stmt);
    let res = unsafe { libpq::PQclosePrepared(conn, cs.as_ptr()) };
    if res.is_null() || unsafe { libpq::PQresultStatus(res) } != libpq::PGRES_COMMAND_OK {
        if !res.is_null() {
            unsafe { libpq::PQclear(res) };
        }
        return Zval::Bool(false);
    }
    make_result(vm, conn, res).unwrap_or(Zval::Bool(false))
}

pub fn pg_set_chunked_rows_size(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Ok((conn, _)) = conn_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let size = crate::vm::ops::to_long(&arg(args, 1));
    if size < 1 || size > c_int::MAX as i64 {
        vm.arg_value_error(2, &format!("must be between 1 and {}", c_int::MAX));
        return Zval::Null;
    }
    Zval::Bool(unsafe { libpq::PQsetChunkedRowsMode(conn, size as c_int) } == 1)
}

pub fn pg_socket_poll(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    // `php_stream_cast(PHP_STREAM_AS_SOCKETD)`: only the socket ops (and
    // pg_socket's own) answer that cast, so a plain file is "invalid resource
    // socket" rather than a descriptor
    let fd = match arg(args, 0).deref() {
        Zval::Resource(r) => {
            let mut k = r.kind.borrow_mut();
            match &mut *k {
                crate::resource::ResourceKind::Stream(s) => match &mut s.data {
                    crate::resource::StreamData::Net(n) => {
                        let fd = n.raw_fd();
                        if fd >= 0 { Some(fd) } else { None }
                    }
                    crate::resource::StreamData::PgsqlLink(l) => {
                        let fd = l.fd();
                        if fd >= 0 { Some(fd) } else { None }
                    }
                    _ => None,
                },
                _ => None,
            }
        }
        other => {
            vm.arg_type_error(
                1,
                &format!("must be of type resource, {} given", other.value_name()),
            );
            return Zval::Null;
        }
    };
    let Some(fd) = fd else {
        vm.arg_type_error(1, "invalid resource socket");
        return Zval::Null;
    };
    let read = crate::vm::ops::to_long(&arg(args, 1)) as c_int;
    let write = crate::vm::ops::to_long(&arg(args, 2)) as c_int;
    let timeout = if has_arg(args, 3) {
        crate::vm::ops::to_long(&arg(args, 3))
    } else {
        -1
    };
    Zval::Long(unsafe { libpq::PQsocketPoll(fd, read, write, timeout) } as i64)
}

// ---- pg_meta_data / pg_convert / DML --------------------------------------------

/// `php_pgsql_meta_data`. `Err(())` means the failure was already reported.
fn meta_data(
    vm: &mut Vm,
    conn: *mut PGconn,
    table_name: &[u8],
    extended: bool,
) -> Result<ZArray, ()> {
    // `php_pgsql_meta_data` splits "schema.table" with `php_strtok_r`, which
    // folds a leading/trailing/doubled "." away; a name with nothing but dots
    // yields no token at all and is rejected.
    let mut parts = table_name.split(|&b| b == b'.');
    let first = parts.next().unwrap_or(b"");
    let second = parts.next().unwrap_or(b"");
    if first.is_empty() && second.is_empty() {
        vm.arg_value_error(
            2,
            &String::from_utf8_lossy(&bmsg!(b"must be specified (", table_name, b")")),
        );
        return Err(());
    }
    let (schema, table): (&[u8], &[u8]) = if second.is_empty() {
        (b"public", first)
    } else {
        (first, second)
    };
    let mut q: Vec<u8> = if extended {
        b"SELECT a.attname, a.attnum, t.typname, a.attlen, a.attnotNULL, a.atthasdef, a.attndims, t.typtype, d.description FROM pg_class as c  JOIN pg_attribute a ON (a.attrelid = c.oid)  JOIN pg_type t ON (a.atttypid = t.oid)  JOIN pg_namespace n ON (c.relnamespace = n.oid)  LEFT JOIN pg_description d ON (d.objoid=a.attrelid AND d.objsubid=a.attnum AND c.oid=d.objoid) WHERE a.attnum > 0  AND c.relname = '".to_vec()
    } else {
        b"SELECT a.attname, a.attnum, t.typname, a.attlen, a.attnotnull, a.atthasdef, a.attndims, t.typtype FROM pg_class as c  JOIN pg_attribute a ON (a.attrelid = c.oid)  JOIN pg_type t ON (a.atttypid = t.oid)  JOIN pg_namespace n ON (c.relnamespace = n.oid)  WHERE a.attnum > 0 AND c.relname = '".to_vec()
    };
    // PQescapeStringConn on the table name, then the namespace
    let mut esc = |s: &[u8], what: &str| -> Result<Vec<u8>, ()> {
        let mut buf = vec![0u8; s.len() * 2 + 1];
        let mut err: c_int = 0;
        let n = unsafe {
            libpq::PQescapeStringConn(
                conn,
                buf.as_mut_ptr() as *mut c_char,
                s.as_ptr() as *const c_char,
                s.len(),
                &mut err,
            )
        };
        if err != 0 {
            docref_warn(
                vm,
                &bmsg!(b"Escaping ", what, b" '", table_name, b"' failed"),
            );
            return Err(());
        }
        buf.truncate(n);
        Ok(buf)
    };
    q.extend_from_slice(&esc(table, "table name")?);
    q.extend_from_slice(b"' AND n.nspname = '");
    q.extend_from_slice(&esc(schema, "table namespace")?);
    q.extend_from_slice(b"' ORDER BY a.attnum;");
    let cs = libpq::cstring(&q);
    let res = unsafe { libpq::PQexec(conn, cs.as_ptr()) };
    let rows = if res.is_null() || unsafe { libpq::PQresultStatus(res) } != libpq::PGRES_TUPLES_OK {
        0
    } else {
        unsafe { libpq::PQntuples(res) }
    };
    if rows == 0 {
        if !res.is_null() {
            unsafe { libpq::PQclear(res) };
        }
        docref_warn(vm, &bmsg!(b"Table '", table_name, b"' doesn't exists"));
        return Err(());
    }
    let get = |r: c_int, c: c_int| libpq::cstr(unsafe { libpq::PQgetvalue(res, r, c) });
    let mut meta = ZArray::new();
    for i in 0..rows {
        let mut elem = ZArray::new();
        elem.set(Key::from("num"), Zval::Long(c_atoi(&get(i, 1))));
        elem.set(Key::from("type"), Zval::Str(ZStr::new(get(i, 2))));
        elem.set(Key::from("len"), Zval::Long(c_atoi(&get(i, 3))));
        elem.set(Key::from("not null"), Zval::Bool(get(i, 4) == b"t"));
        elem.set(Key::from("has default"), Zval::Bool(get(i, 5) == b"t"));
        elem.set(Key::from("array dims"), Zval::Long(c_atoi(&get(i, 6))));
        elem.set(Key::from("is enum"), Zval::Bool(get(i, 7) == b"e"));
        if extended {
            elem.set(Key::from("is base"), Zval::Bool(get(i, 7) == b"b"));
            elem.set(Key::from("is composite"), Zval::Bool(get(i, 7) == b"c"));
            elem.set(Key::from("is pseudo"), Zval::Bool(get(i, 7) == b"p"));
            elem.set(Key::from("description"), Zval::Str(ZStr::new(get(i, 8))));
        }
        let name = get(i, 0);
        meta.set(Key::from_bytes(&name), Zval::arr(elem));
    }
    unsafe { libpq::PQclear(res) };
    Ok(meta)
}

pub fn pg_meta_data(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let _g = cb_vm(vm);
    let Ok((conn, _)) = conn_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let table = vm.zval_to_bytes_silent(&arg(args, 1));
    let extended = has_arg(args, 2) && crate::vm::ops::truthy(&arg(args, 2));
    if table.contains(&0) {
        vm.arg_value_error(2, "must not contain any null bytes");
        return Zval::Null;
    }
    if table.is_empty() {
        vm.arg_value_error(2, "must not be empty");
        return Zval::Null;
    }
    match meta_data(vm, conn, &table, extended) {
        Ok(m) => Zval::arr(m),
        Err(()) => Zval::Bool(false),
    }
}

/// `php_pgsql_get_data_type`: the `php_pgsql_data_type` enum, by type name.
#[derive(Clone, Copy, PartialEq)]
enum DataType {
    Bool,
    Oid,
    Int,
    Float,
    Money,
    Text,
    UnixTime,
    Date,
    Time,
    TimeWithTz,
    Timestamp,
    TimestampWithTz,
    Interval,
    Bytea,
    Cidr,
    Inet,
    Macaddr,
    Bit,
    Line,
    Unknown,
}

fn data_type_of(name: &[u8]) -> DataType {
    match name {
        b"bool" | b"boolean" => DataType::Bool,
        b"oid" => DataType::Oid,
        b"int2" | b"smallint" | b"int4" | b"integer" | b"int8" | b"bigint" => DataType::Int,
        b"float4" | b"real" | b"float8" | b"double precision" => DataType::Float,
        b"numeric" => DataType::Float,
        b"money" => DataType::Money,
        b"text" | b"bpchar" | b"character" | b"varchar" | b"character varying" => DataType::Text,
        b"abstime" | b"reltime" | b"tinterval" => DataType::UnixTime,
        b"date" => DataType::Date,
        b"time" => DataType::Time,
        b"time with time zone" | b"timetz" => DataType::TimeWithTz,
        b"timestamp without time zone" | b"timestamp" => DataType::Timestamp,
        b"timestamp with time zone" | b"timestamptz" => DataType::TimestampWithTz,
        b"interval" => DataType::Interval,
        b"bytea" => DataType::Bytea,
        b"cidr" => DataType::Cidr,
        b"inet" => DataType::Inet,
        b"macaddr" => DataType::Macaddr,
        b"bit" | b"bit varying" => DataType::Bit,
        b"line" | b"lseg" | b"box" | b"path" | b"point" | b"polygon" | b"circle" => DataType::Line,
        _ => DataType::Unknown,
    }
}

/// `_php_pgsql_identifier_is_escaped`.
fn identifier_is_escaped(id: &[u8]) -> bool {
    let len = id.len();
    if len <= 2 {
        return false;
    }
    if id[0] != b'"' || id[len - 1] != b'"' {
        return false;
    }
    let mut i = 1;
    while i < len - 1 {
        if id[i] == b'"' {
            i += 1;
            if i >= len - 1 || id[i] != b'"' {
                return false;
            }
        }
        i += 1;
    }
    true
}

/// `php_pgsql_add_quotes`.
fn add_quotes(src: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(src.len() + 2);
    out.push(b'\'');
    out.extend_from_slice(src);
    out.push(b'\'');
    out
}

/// The eight `PGG(regexes[...])` patterns `php_pgsql_convert_match` uses.
fn convert_regex(index: usize) -> &'static [u8] {
    match index {
        0 => b"#^([+-]{0,1}[0-9]+)$#n",
        1 => b"#^[-+]?[0-9]*\\.?[0-9]+([eE][-+]?[0-9]+)?$#n",
        2 => b"#^[+-]{0,1}(inf)(inity){0,1}$#ni",
        3 => b"#^[0-9]+$#n",
        4 => b"#^((25[0-5]|(2[0-4]|1{0,1}[0-9]){0,1}[0-9])\\.){3,3}(25[0-5]|(2[0-4]|1{0,1}[0-9]){0,1}[0-9])(\\/[0-9]{1,3})?$#n",
        5 => b"#^(([0-9a-fA-F]{1,4}:){7,7}[0-9a-fA-F]{1,4}|([0-9a-fA-F]{1,4}:){1,7}:|([0-9a-fA-F]{1,4}:){1,6}:[0-9a-fA-F]{1,4}|([0-9a-fA-F]{1,4}:){1,5}(:[0-9a-fA-F]{1,4}){1,2}|([0-9a-fA-F]{1,4}:){1,4}(:[0-9a-fA-F]{1,4}){1,3}|([0-9a-fA-F]{1,4}:){1,3}(:[0-9a-fA-F]{1,4}){1,4}|([0-9a-fA-F]{1,4}:){1,2}(:[0-9a-fA-F]{1,4}){1,5}|[0-9a-fA-F]{1,4}:((:[0-9a-fA-F]{1,4}){1,6})|:((:[0-9a-fA-F]{1,4}){1,7}|:)|fe80:(:[0-9a-fA-F]{0,4}){0,4}%[0-9a-zA-Z]{1,}|::(ffff(:0{1,4}){0,1}:){0,1}((25[0-5]|(2[0-4]|1{0,1}[0-9]){0,1}[0-9])\\.){3,3}(25[0-5]|(2[0-4]|1{0,1}[0-9]){0,1}[0-9])|([0-9a-fA-F]{1,4}:){1,4}:((25[0-5]|(2[0-4]|1{0,1}[0-9]){0,1}[0-9])\\.){3,3}(25[0-5]|(2[0-4]|1{0,1}[0-9]){0,1}[0-9]))(\\/[0-9]{1,3})?$#n",
        6 => b"#^([0-9]{4}[/-][0-9]{1,2}[/-][0-9]{1,2})(([ \\t]+|T)(([0-9]{1,2}:[0-9]{1,2}){1}(:[0-9]{1,2}){0,1}(\\.[0-9]+){0,1}([ \\t]*([+-][0-9]{1,4}(:[0-9]{1,2}){0,1}|[-a-zA-Z_/+]{1,50})){0,1})){0,1}$#ni",
        7 => b"#^([0-9]{4}[/-][0-9]{1,2}[/-][0-9]{1,2})$#ni",
        8 => b"#^(([0-9]{1,2}:[0-9]{1,2}){1}(:[0-9]{1,2}){0,1}){0,1}$#ni",
        // the interval grammar: "[@] quantity unit ... [ago]"
        9 => b"#^(@?[ \t]+)?((([-+]?[ \t]+)?[0-9]+(\\.[0-9]*)?[ \t]*(millenniums|millennia|millennium|mil|mils|centuries|century|cent|c|decades|decade|dec|decs|years|year|y|months|month|mon|weeks|week|w|days|day|d|hours|hour|hr|hrs|h|minutes|minute|mins|min|m|seconds|second|secs|sec|s))+|((([-+]?[ \t]+)?[0-9]+(\\.[0-9]*)?[ \t]*(millenniums|millennia|millennium|mil|mils|centuries|century|cent|c|decades|decade|dec|decs|years|year|y|months|month|mon|weeks|week|w|days|day|d))+([-+]?[ \t]+([0-9]+[ \t]+)+(([0-9]{1,2}:){0,2}[0-9]{0,2}))?))([ \t]+ago)?$#ni",
        10 => b"#^([0-9a-f]{2,2}:){5,5}[0-9a-f]{2,2}$#ni",
        _ => b"#^([0-9a-f]{2,2}:){5,5}[0-9a-f]{2,2}$#ni",
    }
}

/// `php_pgsql_convert_match`: no NUL/CR/LF, then a full preg match.
fn convert_match(vm: &mut Vm, s: &[u8], index: usize) -> bool {
    if s.iter().any(|&b| b == b'\n' || b == b'\r' || b == 0) {
        return false;
    }
    match super::pcre::get_compiled(vm, convert_regex(index)) {
        Some(pce) => super::pcre::regex_is_match(vm, &pce, &ZStr::new(s.to_vec())),
        None => false,
    }
}

/// One `PGSQL_CONV_CHECK_IGNORE` outcome. A SQL NULL is the four-byte string
/// `"NULL"`, which `build_assignment_string` turns into `IS NULL`.
enum Conv {
    Value(Zval),
    Skip,
    Fail,
}

/// `php_pgsql_convert`. `Ok` is the converted array; `Err(())` means the error
/// (or exception) was reported.
fn convert_values(
    vm: &mut Vm,
    conn: *mut PGconn,
    table: &[u8],
    values: &ZArray,
    opt: i64,
) -> Result<ZArray, ()> {
    let meta = match meta_data(vm, conn, table, false) {
        Ok(m) => m,
        Err(()) => return Err(()),
    };
    let mut out = ZArray::new();
    for (field_key, val) in values.iter() {
        let key = match &*field_key {
            Key::Str(s) => s.clone(),
            Key::Int(_) => {
                vm.value_error("Array of values must be an associative array with string keys");
                return Err(());
            }
        };
        let field = key.as_bytes().to_vec();
        let Some(Zval::Arr(def)) = meta.query_str(&field, Zval::deref) else {
            docref_notice(vm, &bmsg!(b"Invalid field name (", field, b") in values"));
            return Err(());
        };
        let Some(Zval::Str(type_name)) = def.query_str(b"type", Zval::deref) else {
            docref_notice(vm, b"Detected broken meta data. Missing 'type'");
            return Err(());
        };
        let type_name = type_name.as_bytes().to_vec();
        let not_null = def
            .get_str(b"not null")
            .is_some_and(|v| crate::vm::ops::truthy(&v.deref()));
        let has_default = def
            .get_str(b"has default")
            .is_some_and(|v| crate::vm::ops::truthy(&v.deref()));
        let is_enum = def
            .get_str(b"is enum")
            .is_some_and(|v| crate::vm::ops::truthy(&v.deref()));
        let val = val.deref();
        if matches!(val, Zval::Arr(_) | Zval::Obj(_) | Zval::Resource(_)) {
            vm.type_error(format!(
                "Values must be of type string|int|float|bool|null, {} given",
                val.value_name()
            ));
            return Err(());
        }
        let dt = if is_enum {
            DataType::Text
        } else {
            data_type_of(&type_name)
        };
        // the four copy-paste `PGSQL_CONV_CHECK_IGNORE` outcomes
        let check_ignore = |vm: &mut Vm, new_val: Option<Zval>| -> Conv {
            let Some(v) = new_val else { return Conv::Fail };
            if !matches!(&v, Zval::Str(s) if s.as_bytes() == b"NULL") {
                return Conv::Value(v);
            }
            if opt & CONV_IGNORE_DEFAULT == 0 && has_default {
                Conv::Skip
            } else if opt & CONV_IGNORE_NOT_NULL == 0 && not_null {
                docref_notice(
                    vm,
                    &bmsg!(b"Detected NULL for 'NOT NULL' field '", field, b"'"),
                );
                Conv::Fail
            } else {
                Conv::Value(Zval::Str(ZStr::from("NULL")))
            }
        };
        let func = vm.current_function_name();
        // the per-type `zend_type_error(...)` at the end of each case; the
        // "must be of type" text differs per family, exactly as pgsql.c writes
        // each one (8.5.11)
        let type_err = |vm: &mut Vm, need: &str| {
            vm.type_error_bytes(&bmsg!(
                func,
                b"(): Field \"",
                field,
                b"\" must be of type ",
                need,
                b", ",
                type_name,
                b" given"
            ));
        };
        // the float family's message puts the field name where the type goes
        // ("Field \"float\" must be of type n|int|null, numeric given")
        let float_type_err = |vm: &mut Vm| {
            vm.type_error_bytes(&bmsg!(
                func,
                b"(): Field \"",
                if dt == DataType::Money {
                    "money"
                } else {
                    "float"
                },
                b"\" must be of type ",
                field.as_slice(),
                b"|int|null, ",
                type_name,
                b" given"
            ));
        };
        let mut escape_failed = false;
        let conv = match dt {
            DataType::Bool => {
                let mut nv: Option<Zval> = None;
                let mut bad = false;
                match &val {
                    Zval::Str(s) => {
                        let s = s.as_bytes();
                        if s.is_empty() {
                            nv = Some(Zval::Str(ZStr::from("NULL")));
                        } else if matches!(
                            s,
                            b"t" | b"T" | b"y" | b"Y" | b"true" | b"True" | b"yes" | b"Yes" | b"1"
                        ) {
                            nv = Some(Zval::Str(ZStr::from("'t'")));
                        } else if matches!(
                            s,
                            b"f" | b"F" | b"n" | b"N" | b"false" | b"False" | b"no" | b"No" | b"0"
                        ) {
                            nv = Some(Zval::Str(ZStr::from("'f'")));
                        } else {
                            vm.value_error_bytes(&bmsg!(
                                func,
                                b"(): Field \"",
                                field,
                                b"\" must be of type bool, invalid PostgreSQL string boolean value \"",
                                s,
                                b"\" given"
                            ));
                            bad = true;
                        }
                    }
                    Zval::Long(l) => {
                        nv = Some(Zval::Str(ZStr::from(if *l != 0 { "'t'" } else { "'f'" })));
                    }
                    Zval::Bool(b) => {
                        nv = Some(Zval::Str(ZStr::from(if *b { "'t'" } else { "'f'" })))
                    }
                    Zval::Null => nv = Some(Zval::Str(ZStr::from("NULL"))),
                    _ => bad = true,
                }
                if bad {
                    Conv::Fail
                } else {
                    check_ignore(vm, nv)
                }
            }
            DataType::Oid | DataType::Int => {
                let mut nv: Option<Zval> = None;
                let mut bad = false;
                match &val {
                    Zval::Str(s) => {
                        let s = s.as_bytes();
                        if s.is_empty() {
                            nv = Some(Zval::Str(ZStr::from("NULL")));
                        } else if convert_match(vm, s, 0) {
                            nv = Some(Zval::Str(ZStr::new(s.to_vec())));
                        } else {
                            bad = true;
                        }
                    }
                    Zval::Double(d) => nv = Some(Zval::Long(*d as i64)),
                    Zval::Long(l) => nv = Some(Zval::Long(*l)),
                    Zval::Null => nv = Some(Zval::Str(ZStr::from("NULL"))),
                    _ => bad = true,
                }
                if bad {
                    Conv::Fail
                } else {
                    check_ignore(vm, nv)
                }
            }
            DataType::Float | DataType::Money => {
                let mut nv: Option<Zval> = None;
                let mut bad = false;
                match &val {
                    Zval::Str(s) => {
                        let s = s.as_bytes();
                        if s.is_empty() {
                            nv = Some(Zval::Str(ZStr::from("NULL")));
                        } else if convert_match(vm, s, 1) {
                            nv = Some(Zval::Str(ZStr::new(s.to_vec())));
                        } else if convert_match(vm, s, 2) {
                            nv = Some(Zval::Str(ZStr::new(add_quotes(s))));
                        } else {
                            bad = true;
                        }
                    }
                    Zval::Long(l) => nv = Some(Zval::Long(*l)),
                    Zval::Double(d) => nv = Some(Zval::Double(*d)),
                    Zval::Null => nv = Some(Zval::Str(ZStr::from("NULL"))),
                    _ => bad = true,
                }
                if bad {
                    Conv::Fail
                } else {
                    check_ignore(vm, nv)
                }
            }
            DataType::Text | DataType::Bit | DataType::Line | DataType::Unknown => {
                let mut nv: Option<Zval> = None;
                let mut bad = false;
                match &val {
                    Zval::Str(s) => {
                        let s = s.as_bytes();
                        if s.is_empty() {
                            if opt & CONV_FORCE_NULL != 0 {
                                nv = Some(Zval::Str(ZStr::from("NULL")));
                            } else {
                                nv = Some(Zval::Str(ZStr::from("''")));
                            }
                        } else {
                            let mut buf = vec![0u8; s.len() * 2 + 1];
                            let mut err: c_int = 0;
                            let n = unsafe {
                                libpq::PQescapeStringConn(
                                    conn,
                                    buf.as_mut_ptr() as *mut c_char,
                                    s.as_ptr() as *const c_char,
                                    s.len(),
                                    &mut err,
                                )
                            };
                            if err != 0 {
                                docref_notice(
                                    vm,
                                    &bmsg!(
                                        b"String value escaping failed for PostgreSQL '",
                                        type_name,
                                        b"' (",
                                        field,
                                        b")"
                                    ),
                                );
                                escape_failed = true;
                                bad = true;
                            } else {
                                buf.truncate(n);
                                nv = Some(Zval::Str(ZStr::new(add_quotes(&buf))));
                            }
                        }
                    }
                    Zval::Long(l) => nv = Some(Zval::Long(*l)),
                    Zval::Double(d) => {
                        // `convert_to_string`: PHP's precision-14 formatting
                        nv = Some(Zval::Str(vm.to_zstr(&Zval::Double(*d)).unwrap_or_default()))
                    }
                    Zval::Null => nv = Some(Zval::Str(ZStr::from("NULL"))),
                    _ => bad = true,
                }
                if bad {
                    Conv::Fail
                } else {
                    check_ignore(vm, nv)
                }
            }
            DataType::UnixTime => {
                let mut nv: Option<Zval> = None;
                let mut bad = false;
                match &val {
                    Zval::Str(s) => {
                        if s.is_empty() {
                            nv = Some(Zval::Str(ZStr::from("NULL")));
                        } else if convert_match(vm, s.as_bytes(), 3) {
                            nv = Some(Zval::Str(s.clone()));
                        } else {
                            bad = true;
                        }
                    }
                    Zval::Double(d) => nv = Some(Zval::Long(*d as i64)),
                    Zval::Long(l) => nv = Some(Zval::Long(*l)),
                    Zval::Null => nv = Some(Zval::Str(ZStr::from("NULL"))),
                    _ => bad = true,
                }
                if bad {
                    Conv::Fail
                } else {
                    check_ignore(vm, nv)
                }
            }
            DataType::Cidr | DataType::Inet => {
                let mut nv: Option<Zval> = None;
                let mut bad = false;
                match &val {
                    Zval::Str(s) => {
                        let s = s.as_bytes();
                        if s.is_empty() {
                            nv = Some(Zval::Str(ZStr::from("NULL")));
                        } else if convert_match(vm, s, 4) || convert_match(vm, s, 5) {
                            nv = Some(Zval::Str(ZStr::new(add_quotes(s))));
                        } else {
                            vm.value_error_bytes(&bmsg!(
                                func,
                                b"(): Field \"",
                                field,
                                b"\" must be a valid IPv4 or IPv6 address string, \"",
                                s,
                                b"\" given"
                            ));
                            bad = true;
                        }
                    }
                    Zval::Null => nv = Some(Zval::Str(ZStr::from("NULL"))),
                    _ => bad = true,
                }
                if bad {
                    Conv::Fail
                } else {
                    check_ignore(vm, nv)
                }
            }
            DataType::Timestamp | DataType::TimeWithTz | DataType::TimestampWithTz => {
                let mut nv: Option<Zval> = None;
                let mut bad = false;
                match &val {
                    Zval::Str(s) => {
                        let s = s.as_bytes();
                        if s.is_empty() {
                            nv = Some(Zval::Str(ZStr::from("NULL")));
                        } else if s.eq_ignore_ascii_case(b"now()") {
                            nv = Some(Zval::Str(ZStr::from("NOW()")));
                        } else if convert_match(vm, s, 6) {
                            nv = Some(Zval::Str(ZStr::new(add_quotes(s))));
                        } else {
                            bad = true;
                        }
                    }
                    Zval::Null => nv = Some(Zval::Str(ZStr::from("NULL"))),
                    _ => bad = true,
                }
                if bad {
                    Conv::Fail
                } else {
                    check_ignore(vm, nv)
                }
            }
            DataType::Date | DataType::Time | DataType::Interval | DataType::Macaddr => {
                let idx = match dt {
                    DataType::Date => 7,
                    DataType::Time => 8,
                    DataType::Interval => 9,
                    _ => 10, // macaddr
                };
                let mut nv: Option<Zval> = None;
                let mut bad = false;
                match &val {
                    Zval::Str(s) => {
                        let s = s.as_bytes();
                        if s.is_empty() {
                            nv = Some(Zval::Str(ZStr::from("NULL")));
                        } else if convert_match(vm, s, idx) {
                            nv = Some(Zval::Str(ZStr::new(add_quotes(s))));
                        } else {
                            bad = true;
                        }
                    }
                    Zval::Null => nv = Some(Zval::Str(ZStr::from("NULL"))),
                    _ => bad = true,
                }
                if bad {
                    Conv::Fail
                } else {
                    check_ignore(vm, nv)
                }
            }
            DataType::Bytea => {
                let mut nv: Option<Zval> = None;
                let mut bad = false;
                match &val {
                    Zval::Str(s) => {
                        let s = s.as_bytes();
                        if s.is_empty() {
                            nv = Some(Zval::Str(ZStr::from("NULL")));
                        } else {
                            let mut to_len: usize = 0;
                            let p = unsafe {
                                libpq::PQescapeByteaConn(conn, s.as_ptr(), s.len(), &mut to_len)
                            };
                            if p.is_null() {
                                docref_notice(
                                    vm,
                                    &bmsg!(
                                        b"Escaping value failed for ",
                                        type_name,
                                        b" field (",
                                        field,
                                        b")"
                                    ),
                                );
                                escape_failed = true;
                                bad = true;
                            } else {
                                let esc = unsafe {
                                    std::slice::from_raw_parts(p, to_len.saturating_sub(1))
                                }
                                .to_vec();
                                unsafe { libpq::PQfreemem(p as *mut c_void) };
                                nv = Some(Zval::Str(ZStr::new(add_quotes(&esc))));
                            }
                        }
                    }
                    Zval::Long(l) => nv = Some(Zval::Long(*l)),
                    Zval::Double(d) => {
                        // `convert_to_string`: PHP's precision-14 formatting
                        nv = Some(Zval::Str(vm.to_zstr(&Zval::Double(*d)).unwrap_or_default()))
                    }
                    Zval::Null => nv = Some(Zval::Str(ZStr::from("NULL"))),
                    _ => bad = true,
                }
                if bad {
                    Conv::Fail
                } else {
                    check_ignore(vm, nv)
                }
            }
        };
        match conv {
            Conv::Fail => {
                // an escaping failure already reported its notice; only a
                // genuine type mismatch adds the TypeError (pgsql.c's
                // `if (escape_err) notice; else zend_type_error(...)`)
                if !escape_failed {
                    // a case may have thrown its own ValueError first (the
                    // bool string check); Zend then raises the TypeError over
                    // it, keeping the first as `previous`
                    match dt {
                        DataType::Bool => type_err(vm, "string|null|int|bool"),
                        DataType::Oid | DataType::Int | DataType::UnixTime => {
                            type_err(vm, "int|null")
                        }
                        DataType::Float | DataType::Money => float_type_err(vm),
                        DataType::Cidr | DataType::Inet => {
                            // the unparsable-address case already threw a
                            // ValueError naming the address
                            if vm.exception.is_none() {
                                vm.type_error_bytes(&bmsg!(
                                    func,
                                    b"(): Field \"",
                                    field,
                                    b"\" must be of type string|null, given ",
                                    val.value_name()
                                ));
                            }
                        }
                        _ => type_err(vm, "string|null"),
                    }
                }
                return Err(());
            }
            Conv::Skip => continue,
            Conv::Value(_) => {
                // the C code stores the *escaped* identifier as the result key
                // unless the caller already quoted it
                let key = if identifier_is_escaped(&field) {
                    field.clone()
                } else {
                    let p = unsafe {
                        libpq::PQescapeIdentifier(
                            conn,
                            field.as_ptr() as *const c_char,
                            field.len(),
                        )
                    };
                    if p.is_null() {
                        docref_notice(vm, &bmsg!(b"Escaping field '", field, b"' failed"));
                        return Err(());
                    }
                    let k = libpq::cstr(p);
                    unsafe { libpq::PQfreemem(p as *mut c_void) };
                    k
                };
                let v = match conv {
                    Conv::Value(v) => v,
                    _ => unreachable!(),
                };
                out.set(Key::from_bytes(&key), v);
            }
        }
    }
    Ok(out)
}

/// C `%F` (what `snprintf("%F", ...)` writes: no exponent, 6 decimals).
fn format_double(d: f64) -> String {
    if d.is_finite() {
        format!("{d:.6}")
    } else {
        // `%F` spells infinities INF/NAN
        if d.is_nan() {
            "NAN".into()
        } else if d > 0.0 {
            "INF".into()
        } else {
            "-INF".into()
        }
    }
}

pub fn pg_convert(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let _g = cb_vm(vm);
    let Ok((conn, _)) = conn_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let table = vm.zval_to_bytes_silent(&arg(args, 1));
    let opt = if has_arg(args, 3) {
        crate::vm::ops::to_long(&arg(args, 3))
    } else {
        0
    };
    if table.is_empty() {
        vm.arg_value_error(2, "must not be empty");
        return Zval::Null;
    }
    if opt & !CONV_OPTS != 0 {
        vm.arg_value_error(
            4,
            "must be a valid bit mask of PGSQL_CONV_IGNORE_DEFAULT, PGSQL_CONV_FORCE_NULL, and PGSQL_CONV_IGNORE_NOT_NULL",
        );
        return Zval::Null;
    }
    if flush_query(vm, conn) {
        docref_notice(vm, b"Detected unhandled result(s) in connection");
    }
    let Zval::Arr(values) = arg(args, 2).deref() else {
        return Zval::Bool(false);
    };
    match convert_values(vm, conn, &table, &values, opt) {
        Ok(a) => Zval::arr(a),
        Err(()) => Zval::Bool(false),
    }
}

/// `php_pgsql_flush_query`.
fn flush_query(vm: &mut Vm, conn: *mut PGconn) -> bool {
    if unsafe { libpq::PQsetnonblocking(conn, 1) } != 0 {
        docref_notice(vm, b"Cannot set connection to nonblocking mode");
        return false;
    }
    let leftover = drain_results(conn);
    unsafe { libpq::PQsetnonblocking(conn, 0) };
    leftover
}

/// `build_tablename`: `"schema"."table"`.
fn build_tablename(vm: &mut Vm, conn: *mut PGconn, table: &[u8], q: &mut Vec<u8>) -> bool {
    let mut esc_part = |q: &mut Vec<u8>, part: &[u8]| -> bool {
        if identifier_is_escaped(part) {
            q.extend_from_slice(part);
            return true;
        }
        let p =
            unsafe { libpq::PQescapeIdentifier(conn, part.as_ptr() as *const c_char, part.len()) };
        if p.is_null() {
            docref_notice(vm, &bmsg!(b"Failed to escape table name '", table, b"'"));
            return false;
        }
        q.extend_from_slice(&libpq::cstr(p));
        unsafe { libpq::PQfreemem(p as *mut c_void) };
        true
    };
    match table.iter().position(|&b| b == b'.') {
        Some(i) => {
            if !esc_part(q, &table[..i]) {
                return false;
            }
            q.push(b'.');
            esc_part(q, &table[i + 1..])
        }
        None => esc_part(q, table),
    }
}

/// `build_assignment_string`.
fn build_assignment(
    vm: &mut Vm,
    conn: *mut PGconn,
    q: &mut Vec<u8>,
    ht: &ZArray,
    where_cond: bool,
    pad: &[u8],
    opt: i64,
) -> bool {
    let mut any = false;
    for (k, v) in ht.iter() {
        let Key::Str(fld) = &*k else {
            vm.value_error("Array of values must be an associative array with string keys");
            return false;
        };
        let fld = fld.as_bytes();
        if opt & DML_ESCAPE != 0 {
            let p = unsafe {
                libpq::PQescapeIdentifier(conn, fld.as_ptr() as *const c_char, fld.len())
            };
            if p.is_null() {
                docref_notice(vm, &bmsg!(b"Failed to escape field '", fld, b"'"));
                return false;
            }
            q.extend_from_slice(&libpq::cstr(p));
            unsafe { libpq::PQfreemem(p as *mut c_void) };
        } else {
            q.extend_from_slice(fld);
        }
        let v = v.deref();
        if where_cond
            && (matches!(v, Zval::Bool(_)) || matches!(&v, Zval::Str(s) if s.as_bytes() == b"NULL"))
        {
            q.extend_from_slice(b" IS ");
        } else {
            q.push(b'=');
        }
        match &v {
            Zval::Str(s) => {
                if opt & DML_ESCAPE != 0 {
                    let mut buf = vec![0u8; s.as_bytes().len() * 2 + 1];
                    let mut err: c_int = 0;
                    let n = unsafe {
                        libpq::PQescapeStringConn(
                            conn,
                            buf.as_mut_ptr() as *mut c_char,
                            s.as_bytes().as_ptr() as *const c_char,
                            s.as_bytes().len(),
                            &mut err,
                        )
                    };
                    if err != 0 {
                        docref_notice(vm, &bmsg!(b"Failed to escape field '", fld, b"' value"));
                        return false;
                    }
                    q.push(b'\'');
                    q.extend_from_slice(&buf[..n]);
                    q.push(b'\'');
                } else {
                    q.extend_from_slice(s.as_bytes());
                }
            }
            Zval::Long(l) => q.extend_from_slice(l.to_string().as_bytes()),
            Zval::Double(d) => q.extend_from_slice(format_double(*d).as_bytes()),
            Zval::Null => q.extend_from_slice(b"NULL"),
            other => {
                vm.type_error(format!(
                    "Value must be of type string|int|float|null, {} given",
                    other.value_name()
                ));
                return false;
            }
        }
        q.extend_from_slice(pad);
        any = true;
    }
    if any {
        q.truncate(q.len() - pad.len());
    }
    true
}

/// `do_exec`.
fn do_exec(vm: &mut Vm, q: &[u8], expect: c_int, conn: *mut PGconn, opt: i64) -> bool {
    let cs = libpq::cstring(q);
    if opt & DML_ASYNC != 0 {
        return unsafe { libpq::PQsendQuery(conn, cs.as_ptr()) } != 0;
    }
    let res = unsafe { libpq::PQexec(conn, cs.as_ptr()) };
    let ok = !res.is_null() && unsafe { libpq::PQresultStatus(res) } == expect;
    if !ok {
        let msg = if res.is_null() {
            libpq::conn_error(conn)
        } else {
            libpq::cstr(unsafe { libpq::PQresultErrorMessage(res) })
        };
        docref_warn(vm, &msg);
    }
    if !res.is_null() {
        unsafe { libpq::PQclear(res) };
    }
    ok
}

/// `php_pgsql_insert`'s query builder. Returns the SQL and whether the C code
/// would have called `do_exec` successfully.
fn build_insert(
    vm: &mut Vm,
    conn: *mut PGconn,
    table: &[u8],
    var_array: &ZArray,
    opt: i64,
) -> Option<Vec<u8>> {
    let mut q = Vec::new();
    if var_array.is_empty() {
        q.extend_from_slice(b"INSERT INTO ");
        if !build_tablename(vm, conn, table, &mut q) {
            return None;
        }
        q.extend_from_slice(b" DEFAULT VALUES");
        return Some(q);
    }
    let converted;
    let values = if opt & (DML_NO_CONV | DML_ESCAPE) == 0 {
        match convert_values(vm, conn, table, var_array, opt & CONV_OPTS) {
            Ok(a) => {
                converted = a;
                &converted
            }
            Err(()) => return None,
        }
    } else {
        var_array
    };
    q.extend_from_slice(b"INSERT INTO ");
    if !build_tablename(vm, conn, table, &mut q) {
        return None;
    }
    q.extend_from_slice(b" (");
    for (k, _) in values.iter() {
        let Key::Str(fld) = &*k else {
            vm.value_error("Array of values must be an associative array with string keys");
            return None;
        };
        let fld = fld.as_bytes();
        if opt & DML_ESCAPE != 0 {
            let p = unsafe {
                libpq::PQescapeIdentifier(conn, fld.as_ptr() as *const c_char, fld.len())
            };
            if p.is_null() {
                docref_notice(vm, &bmsg!(b"Failed to escape field '", fld, b"'"));
                return None;
            }
            q.extend_from_slice(&libpq::cstr(p));
            unsafe { libpq::PQfreemem(p as *mut c_void) };
        } else {
            q.extend_from_slice(fld);
        }
        q.push(b',');
    }
    q.pop();
    q.extend_from_slice(b") VALUES (");
    for (k, v) in values.iter() {
        let Key::Str(fld) = &*k else { continue };
        let fld = fld.as_bytes();
        let v = v.deref();
        match &v {
            Zval::Str(s) => {
                if opt & DML_ESCAPE != 0 {
                    let mut buf = vec![0u8; s.as_bytes().len() * 2 + 1];
                    let mut err: c_int = 0;
                    let n = unsafe {
                        libpq::PQescapeStringConn(
                            conn,
                            buf.as_mut_ptr() as *mut c_char,
                            s.as_bytes().as_ptr() as *const c_char,
                            s.as_bytes().len(),
                            &mut err,
                        )
                    };
                    if err != 0 {
                        docref_notice(vm, &bmsg!(b"Failed to escape field '", fld, b"' value"));
                        return None;
                    }
                    q.push(b'\'');
                    q.extend_from_slice(&buf[..n]);
                    q.push(b'\'');
                } else {
                    q.extend_from_slice(s.as_bytes());
                }
            }
            Zval::Long(l) => q.extend_from_slice(l.to_string().as_bytes()),
            Zval::Double(d) => q.extend_from_slice(format_double(*d).as_bytes()),
            Zval::Null => q.extend_from_slice(b"NULL"),
            other => {
                vm.type_error(format!(
                    "Value must be of type string|int|float|null, {} given",
                    other.value_name()
                ));
                return None;
            }
        }
        q.push(b',');
    }
    q.pop();
    q.extend_from_slice(b");");
    Some(q)
}

pub fn pg_insert(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let _g = cb_vm(vm);
    let Ok((conn, _)) = conn_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let table = vm.zval_to_bytes_silent(&arg(args, 1));
    let mut option = if has_arg(args, 3) {
        crate::vm::ops::to_long(&arg(args, 3))
    } else {
        DML_EXEC
    };
    if table.is_empty() {
        vm.arg_value_error(2, "must not be empty");
        return Zval::Null;
    }
    let allowed = CONV_OPTS | DML_NO_CONV | DML_EXEC | DML_ASYNC | DML_STRING | DML_ESCAPE;
    if option & !allowed != 0 {
        vm.arg_value_error(
            4,
            "must be a valid bit mask of PGSQL_CONV_FORCE_NULL, PGSQL_DML_NO_CONV, PGSQL_DML_ESCAPE, PGSQL_DML_EXEC, PGSQL_DML_ASYNC, and PGSQL_DML_STRING",
        );
        return Zval::Null;
    }
    if flush_query(vm, conn) {
        docref_notice(vm, b"Detected unhandled result(s) in connection");
    }
    let Zval::Arr(values) = arg(args, 2).deref() else {
        return Zval::Bool(false);
    };
    let return_sql = option & DML_STRING != 0;
    if option & DML_EXEC != 0 {
        option &= !DML_EXEC;
        // the C code re-runs the build with PGSQL_DML_STRING and executes it
        let Some(sql) = build_insert(vm, conn, &table, &values, option | DML_STRING) else {
            return Zval::Bool(false);
        };
        return match finish_query(vm, conn, {
            let cs = libpq::cstring(&sql);
            unsafe { libpq::PQexec(conn, cs.as_ptr()) }
        }) {
            Zval::Bool(false) => Zval::Bool(false),
            r => r,
        };
    }
    let Some(sql) = build_insert(vm, conn, &table, &values, option) else {
        return Zval::Bool(false);
    };
    if return_sql {
        return Zval::Str(ZStr::new(sql));
    }
    // Neither EXEC nor STRING: the C `php_pgsql_insert` helper set SUCCESS only
    // if its own `(opt & (EXEC|ASYNC)) && do_exec(...)` branch ran, so ASYNC
    // alone *does* send the statement (and returns true), while neither flag
    // returns false without touching the connection.
    if option & DML_ASYNC != 0 {
        let cs = libpq::cstring(&sql);
        // `do_exec` sends and returns; it never flushes, so the bytes may still
        // sit in libpq's buffer when the caller asks for a result
        return Zval::Bool(unsafe { libpq::PQsendQuery(conn, cs.as_ptr()) } != 0);
    }
    Zval::Bool(false)
}

pub fn pg_update(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let _g = cb_vm(vm);
    let Ok((conn, _)) = conn_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let table = vm.zval_to_bytes_silent(&arg(args, 1));
    let option = if has_arg(args, 4) {
        crate::vm::ops::to_long(&arg(args, 4))
    } else {
        DML_EXEC
    };
    if table.is_empty() {
        vm.arg_value_error(2, "must not be empty");
        return Zval::Null;
    }
    let allowed = CONV_OPTS | DML_NO_CONV | DML_EXEC | DML_STRING | DML_ESCAPE;
    if option & !allowed != 0 {
        vm.arg_value_error(
            5,
            "must be a valid bit mask of PGSQL_CONV_FORCE_NULL, PGSQL_DML_NO_CONV, PGSQL_DML_ESCAPE, PGSQL_DML_EXEC, PGSQL_DML_ASYNC, and PGSQL_DML_STRING",
        );
        return Zval::Null;
    }
    if flush_query(vm, conn) {
        docref_notice(vm, b"Detected unhandled result(s) in connection");
    }
    let (Zval::Arr(values), Zval::Arr(ids)) = (arg(args, 2).deref(), arg(args, 3).deref()) else {
        return Zval::Bool(false);
    };
    match build_update(vm, conn, &table, &values, &ids, option) {
        // neither EXEC nor STRING leaves `ret` at FAILURE, so the C code
        // returns false even though the query was built
        Some(sql) if option & DML_STRING != 0 => Zval::Str(ZStr::new(sql)),
        Some(_) if option & DML_EXEC != 0 => Zval::Bool(true),
        _ => Zval::Bool(false),
    }
}

fn build_update(
    vm: &mut Vm,
    conn: *mut PGconn,
    table: &[u8],
    values: &ZArray,
    ids: &ZArray,
    opt: i64,
) -> Option<Vec<u8>> {
    if values.is_empty() || ids.is_empty() {
        return None;
    }
    let (v_conv, i_conv);
    let (values, ids) = if opt & (DML_NO_CONV | DML_ESCAPE) == 0 {
        v_conv = convert_values(vm, conn, table, values, opt & CONV_OPTS).ok()?;
        i_conv = convert_values(vm, conn, table, ids, opt & CONV_OPTS).ok()?;
        (&v_conv, &i_conv)
    } else {
        (values, ids)
    };
    let mut q = Vec::new();
    q.extend_from_slice(b"UPDATE ");
    if !build_tablename(vm, conn, table, &mut q) {
        return None;
    }
    q.extend_from_slice(b" SET ");
    if !build_assignment(vm, conn, &mut q, values, false, b",", opt) {
        return None;
    }
    q.extend_from_slice(b" WHERE ");
    if !build_assignment(vm, conn, &mut q, ids, true, b" AND ", opt) {
        return None;
    }
    q.push(b';');
    if opt & DML_EXEC != 0 && !do_exec(vm, &q, libpq::PGRES_COMMAND_OK, conn, opt) {
        return None;
    }
    Some(q)
}

pub fn pg_delete(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let _g = cb_vm(vm);
    let Ok((conn, _)) = conn_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let table = vm.zval_to_bytes_silent(&arg(args, 1));
    let option = if has_arg(args, 3) {
        crate::vm::ops::to_long(&arg(args, 3))
    } else {
        DML_EXEC
    };
    if table.is_empty() {
        vm.arg_value_error(2, "must not be empty");
        return Zval::Null;
    }
    let allowed = CONV_FORCE_NULL | DML_NO_CONV | DML_EXEC | DML_STRING | DML_ESCAPE;
    if option & !allowed != 0 {
        vm.arg_value_error(
            4,
            "must be a valid bit mask of PGSQL_CONV_FORCE_NULL, PGSQL_DML_NO_CONV, PGSQL_DML_ESCAPE, PGSQL_DML_EXEC, PGSQL_DML_ASYNC, and PGSQL_DML_STRING",
        );
        return Zval::Null;
    }
    if flush_query(vm, conn) {
        docref_notice(vm, b"Detected unhandled result(s) in connection");
    }
    let Zval::Arr(ids) = arg(args, 2).deref() else {
        return Zval::Bool(false);
    };
    match build_delete(vm, conn, &table, &ids, option) {
        Some(sql) if option & DML_STRING != 0 => Zval::Str(ZStr::new(sql)),
        Some(_) if option & DML_EXEC != 0 => Zval::Bool(true),
        _ => Zval::Bool(false),
    }
}

fn build_delete(
    vm: &mut Vm,
    conn: *mut PGconn,
    table: &[u8],
    ids: &ZArray,
    opt: i64,
) -> Option<Vec<u8>> {
    if ids.is_empty() {
        return None;
    }
    let conv;
    let ids = if opt & (DML_NO_CONV | DML_ESCAPE) == 0 {
        conv = convert_values(vm, conn, table, ids, opt & CONV_OPTS).ok()?;
        &conv
    } else {
        ids
    };
    let mut q = Vec::new();
    q.extend_from_slice(b"DELETE FROM ");
    if !build_tablename(vm, conn, table, &mut q) {
        return None;
    }
    q.extend_from_slice(b" WHERE ");
    if !build_assignment(vm, conn, &mut q, ids, true, b" AND ", opt) {
        return None;
    }
    q.push(b';');
    if opt & DML_EXEC != 0 && !do_exec(vm, &q, libpq::PGRES_COMMAND_OK, conn, opt) {
        return None;
    }
    Some(q)
}

pub fn pg_select(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let _g = cb_vm(vm);
    let Ok((conn, _)) = conn_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let table = vm.zval_to_bytes_silent(&arg(args, 1));
    let option = if has_arg(args, 3) {
        crate::vm::ops::to_long(&arg(args, 3))
    } else {
        DML_EXEC
    };
    let result_type = if has_arg(args, 4) {
        crate::vm::ops::to_long(&arg(args, 4))
    } else {
        FETCH_ASSOC
    };
    if table.is_empty() {
        vm.arg_value_error(2, "must not be empty");
        return Zval::Null;
    }
    let allowed = CONV_FORCE_NULL | DML_NO_CONV | DML_EXEC | DML_ASYNC | DML_STRING | DML_ESCAPE;
    if option & !allowed != 0 {
        vm.arg_value_error(
            4,
            "must be a valid bit mask of PGSQL_CONV_FORCE_NULL, PGSQL_DML_NO_CONV, PGSQL_DML_ESCAPE, PGSQL_DML_EXEC, PGSQL_DML_ASYNC, and PGSQL_DML_STRING",
        );
        return Zval::Null;
    }
    if result_type & FETCH_BOTH == 0 {
        vm.arg_value_error(5, "must be one of PGSQL_ASSOC, PGSQL_NUM, or PGSQL_BOTH");
        return Zval::Null;
    }
    if flush_query(vm, conn) {
        docref_notice(vm, b"Detected unhandled result(s) in connection");
    }
    let ids = match arg(args, 2).deref() {
        Zval::Arr(a) => Some(a),
        _ => None,
    };
    let mut q = Vec::new();
    q.extend_from_slice(b"SELECT * FROM ");
    if !build_tablename(vm, conn, &table, &mut q) {
        return Zval::Bool(false);
    }
    let valid_ids = ids.as_ref().is_some_and(|a| !a.is_empty());
    if valid_ids {
        let ids: &ZArray = ids.as_ref().unwrap();
        let converted;
        let ids: &ZArray = if option & (DML_NO_CONV | DML_ESCAPE) == 0 {
            match convert_values(vm, conn, &table, ids, option & CONV_OPTS) {
                Ok(a) => {
                    converted = a;
                    &converted
                }
                Err(()) => return Zval::Bool(false),
            }
        } else {
            ids
        };
        q.extend_from_slice(b" WHERE ");
        if !build_assignment(vm, conn, &mut q, ids, true, b" AND ", option) {
            return Zval::Bool(false);
        }
    }
    q.push(b';');
    let cs = libpq::cstring(&q);
    let res = unsafe { libpq::PQexec(conn, cs.as_ptr()) };
    let status = if res.is_null() {
        unsafe { libpq::PQstatus(conn) }
    } else {
        unsafe { libpq::PQresultStatus(res) }
    };
    let mut out = ZArray::new();
    if status == libpq::PGRES_TUPLES_OK {
        out = result_to_array(res, result_type);
    } else {
        docref_notice(vm, &bmsg!(b"Failed to execute '", q.as_slice(), b"'"));
    }
    if !res.is_null() {
        unsafe { libpq::PQclear(res) };
    }
    if status != libpq::PGRES_TUPLES_OK {
        return Zval::Bool(false);
    }
    if option & DML_STRING != 0 {
        return Zval::Str(ZStr::new(q));
    }
    Zval::arr(out)
}

// ---- function table ------------------------------------------------------------

pub static FUNCS: &[crate::builtins::signatures::Function] = &[
    php_function!("pgsql", pg_connect(
        php_param!(connection_string: string),
        php_param!(flags: int = php_default!(0))
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cConnection"))] }]),
    php_function!("pgsql", pg_pconnect(
        php_param!(connection_string: string),
        php_param!(flags: int = php_default!(0))
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cConnection"))] }]),
    php_function!("pgsql", pg_connect_poll(
        php_param!(connection: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cConnection"))] }])
    ) -> int),
    php_function!("pgsql", pg_close(
        php_param!(connection: [crate::types::TypeDecl { mask: 1, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cConnection"))] }] = php_default!(null))
    ) -> true),
    php_function!("pgsql", pg_dbname(
        php_param!(connection: [crate::types::TypeDecl { mask: 1, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cConnection"))] }] = php_default!(null))
    ) -> string),
    php_function!("pgsql", pg_last_error(
        php_param!(connection: [crate::types::TypeDecl { mask: 1, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cConnection"))] }] = php_default!(null))
    ) -> string),
    php_function!("pgsql", "pg_errormessage" => pg_last_error(
        php_param!(connection: [crate::types::TypeDecl { mask: 1, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cConnection"))] }] = php_default!(null))
    ) -> string; flags: 2048, attrs: vec![crate::func::AttrDecl { name: crate::zval::ZStr::from_slice(b"Deprecated"), args: vec![(Some(crate::zval::ZStr::from_slice(b"since")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"8.0")))), (Some(crate::zval::ZStr::from_slice(b"message")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"use pg_last_error() instead"))))], line: 1, strict_types: false, validation_error: None }], line_start: 2, line_end: 2),
    php_function!("pgsql", pg_options(
        php_param!(connection: [crate::types::TypeDecl { mask: 1, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cConnection"))] }] = php_default!(null))
    ) -> string),
    php_function!("pgsql", pg_port(
        php_param!(connection: [crate::types::TypeDecl { mask: 1, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cConnection"))] }] = php_default!(null))
    ) -> string),
    php_function!("pgsql", pg_tty(
        php_param!(connection: [crate::types::TypeDecl { mask: 1, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cConnection"))] }] = php_default!(null))
    ) -> string),
    php_function!("pgsql", pg_host(
        php_param!(connection: [crate::types::TypeDecl { mask: 1, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cConnection"))] }] = php_default!(null))
    ) -> string),
    php_function!("pgsql", pg_version(
        php_param!(connection: [crate::types::TypeDecl { mask: 1, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cConnection"))] }] = php_default!(null))
    ) -> array),
    php_function!("pgsql", pg_jit(
        php_param!(connection: [crate::types::TypeDecl { mask: 1, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cConnection"))] }] = php_default!(null))
    ) -> array),
    php_function!("pgsql", pg_parameter_status(
        php_param!(connection: none),
        php_param!(name: string = php_constant_default!(UNKNOWN))
    ) -> (false|string)),
    php_function!("pgsql", pg_ping(
        php_param!(connection: [crate::types::TypeDecl { mask: 1, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cConnection"))] }] = php_default!(null))
    ) -> bool),
    php_function!("pgsql", pg_query(
        php_param!(connection: none),
        php_param!(query: string = php_constant_default!(UNKNOWN))
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cResult"))] }]),
    php_function!("pgsql", "pg_exec" => pg_query(
        php_param!(connection: none),
        php_param!(query: string = php_constant_default!(UNKNOWN))
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cResult"))] }]),
    php_function!("pgsql", pg_query_params(
        php_param!(connection: none),
        php_param!(query: none),
        php_param!(params: array = php_constant_default!(UNKNOWN))
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cResult"))] }]),
    php_function!("pgsql", pg_prepare(
        php_param!(connection: none),
        php_param!(statement_name: string),
        php_param!(query: string = php_constant_default!(UNKNOWN))
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cResult"))] }]),
    php_function!("pgsql", pg_execute(
        php_param!(connection: none),
        php_param!(statement_name: none),
        php_param!(params: array = php_constant_default!(UNKNOWN))
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cResult"))] }]),
    php_function!("pgsql", pg_num_rows(
        php_param!(result: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cResult"))] }])
    ) -> int),
    php_function!("pgsql", "pg_numrows" => pg_num_rows(
        php_param!(result: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cResult"))] }])
    ) -> int; flags: 2048, attrs: vec![crate::func::AttrDecl { name: crate::zval::ZStr::from_slice(b"Deprecated"), args: vec![(Some(crate::zval::ZStr::from_slice(b"since")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"8.0")))), (Some(crate::zval::ZStr::from_slice(b"message")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"use pg_num_rows() instead"))))], line: 1, strict_types: false, validation_error: None }], line_start: 2, line_end: 2),
    php_function!("pgsql", pg_num_fields(
        php_param!(result: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cResult"))] }])
    ) -> int),
    php_function!("pgsql", "pg_numfields" => pg_num_fields(
        php_param!(result: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cResult"))] }])
    ) -> int; flags: 2048, attrs: vec![crate::func::AttrDecl { name: crate::zval::ZStr::from_slice(b"Deprecated"), args: vec![(Some(crate::zval::ZStr::from_slice(b"since")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"8.0")))), (Some(crate::zval::ZStr::from_slice(b"message")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"use pg_num_fields() instead"))))], line: 1, strict_types: false, validation_error: None }], line_start: 2, line_end: 2),
    php_function!("pgsql", pg_affected_rows(
        php_param!(result: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cResult"))] }])
    ) -> int),
    php_function!("pgsql", "pg_cmdtuples" => pg_affected_rows(
        php_param!(result: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cResult"))] }])
    ) -> int; flags: 2048, attrs: vec![crate::func::AttrDecl { name: crate::zval::ZStr::from_slice(b"Deprecated"), args: vec![(Some(crate::zval::ZStr::from_slice(b"since")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"8.0")))), (Some(crate::zval::ZStr::from_slice(b"message")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"use pg_affected_rows() instead"))))], line: 1, strict_types: false, validation_error: None }], line_start: 2, line_end: 2),
    php_function!("pgsql", pg_last_notice(
        php_param!(connection: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cConnection"))] }]),
        php_param!(mode: int = php_constant_default!(PGSQL_NOTICE_LAST))
    ) -> (bool|string|array)),
    php_function!("pgsql", pg_field_table(
        php_param!(result: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cResult"))] }]),
        php_param!(field: int),
        php_param!(oid_only: bool = php_default!(false))
    ) -> (false|int|string)),
    php_function!("pgsql", pg_field_name(
        php_param!(result: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cResult"))] }]),
        php_param!(field: int)
    ) -> string),
    php_function!("pgsql", "pg_fieldname" => pg_field_name(
        php_param!(result: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cResult"))] }]),
        php_param!(field: int)
    ) -> string; flags: 2048, attrs: vec![crate::func::AttrDecl { name: crate::zval::ZStr::from_slice(b"Deprecated"), args: vec![(Some(crate::zval::ZStr::from_slice(b"since")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"8.0")))), (Some(crate::zval::ZStr::from_slice(b"message")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"use pg_field_name() instead"))))], line: 1, strict_types: false, validation_error: None }], line_start: 2, line_end: 2),
    php_function!("pgsql", pg_field_size(
        php_param!(result: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cResult"))] }]),
        php_param!(field: int)
    ) -> int),
    php_function!("pgsql", "pg_fieldsize" => pg_field_size(
        php_param!(result: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cResult"))] }]),
        php_param!(field: int)
    ) -> int; flags: 2048, attrs: vec![crate::func::AttrDecl { name: crate::zval::ZStr::from_slice(b"Deprecated"), args: vec![(Some(crate::zval::ZStr::from_slice(b"since")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"8.0")))), (Some(crate::zval::ZStr::from_slice(b"message")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"use pg_field_size() instead"))))], line: 1, strict_types: false, validation_error: None }], line_start: 2, line_end: 2),
    php_function!("pgsql", pg_field_type(
        php_param!(result: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cResult"))] }]),
        php_param!(field: int)
    ) -> string),
    php_function!("pgsql", "pg_fieldtype" => pg_field_type(
        php_param!(result: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cResult"))] }]),
        php_param!(field: int)
    ) -> string; flags: 2048, attrs: vec![crate::func::AttrDecl { name: crate::zval::ZStr::from_slice(b"Deprecated"), args: vec![(Some(crate::zval::ZStr::from_slice(b"since")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"8.0")))), (Some(crate::zval::ZStr::from_slice(b"message")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"use pg_field_type() instead"))))], line: 1, strict_types: false, validation_error: None }], line_start: 2, line_end: 2),
    php_function!("pgsql", pg_field_type_oid(
        php_param!(result: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cResult"))] }]),
        php_param!(field: int)
    ) -> (int|string)),
    php_function!("pgsql", pg_field_num(
        php_param!(result: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cResult"))] }]),
        php_param!(field: string)
    ) -> int),
    php_function!("pgsql", "pg_fieldnum" => pg_field_num(
        php_param!(result: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cResult"))] }]),
        php_param!(field: string)
    ) -> int; flags: 2048, attrs: vec![crate::func::AttrDecl { name: crate::zval::ZStr::from_slice(b"Deprecated"), args: vec![(Some(crate::zval::ZStr::from_slice(b"since")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"8.0")))), (Some(crate::zval::ZStr::from_slice(b"message")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"use pg_field_num() instead"))))], line: 1, strict_types: false, validation_error: None }], line_start: 2, line_end: 2),
    php_function!("pgsql", pg_fetch_result(
        php_param!(result: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cResult"))] }]),
        php_param!(row: none),
        php_param!(field: (int|string) = php_constant_default!(UNKNOWN))
    ) -> (null|false|string)),
    php_function!("pgsql", "pg_result" => pg_fetch_result(
        php_param!(result: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cResult"))] }]),
        php_param!(row: none),
        php_param!(field: (int|string) = ("UNKNOWN", crate::constexpr::CExpr::Const { name: crate::zval::ZStr::from_slice(b"UNKNOWN"), fallback: None, line: 2 }))
    ) -> (null|false|string); flags: 2048, attrs: vec![crate::func::AttrDecl { name: crate::zval::ZStr::from_slice(b"Deprecated"), args: vec![(Some(crate::zval::ZStr::from_slice(b"since")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"8.0")))), (Some(crate::zval::ZStr::from_slice(b"message")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"use pg_fetch_result() instead"))))], line: 1, strict_types: false, validation_error: None }], line_start: 2, line_end: 2),
    php_function!("pgsql", pg_fetch_row(
        php_param!(result: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cResult"))] }]),
        php_param!(row: (null|int) = php_default!(null)),
        php_param!(mode: int = php_constant_default!(PGSQL_NUM))
    ) -> (false|array)),
    php_function!("pgsql", pg_fetch_assoc(
        php_param!(result: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cResult"))] }]),
        php_param!(row: (null|int) = php_default!(null))
    ) -> (false|array)),
    php_function!("pgsql", pg_fetch_array(
        php_param!(result: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cResult"))] }]),
        php_param!(row: (null|int) = php_default!(null)),
        php_param!(mode: int = php_constant_default!(PGSQL_BOTH))
    ) -> (false|array)),
    php_function!("pgsql", pg_fetch_object(
        php_param!(result: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cResult"))] }]),
        php_param!(row: (null|int) = php_default!(null)),
        php_param!(class: string = ("'stdClass'", crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"stdClass"))))),
        php_param!(constructor_args: array = ("[]", crate::constexpr::CExpr::Lit(crate::builtins::signatures::empty_array_default())))
    ) -> (false|object)),
    php_function!("pgsql", pg_fetch_all(
        php_param!(result: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cResult"))] }]),
        php_param!(mode: int = php_constant_default!(PGSQL_ASSOC))
    ) -> array),
    php_function!("pgsql", pg_fetch_all_columns(
        php_param!(result: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cResult"))] }]),
        php_param!(field: int = php_default!(0))
    ) -> array),
    php_function!("pgsql", pg_result_seek(
        php_param!(result: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cResult"))] }]),
        php_param!(row: int)
    ) -> bool),
    php_function!("pgsql", pg_field_prtlen(
        php_param!(result: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cResult"))] }]),
        php_param!(row: none),
        php_param!(field: (int|string) = php_constant_default!(UNKNOWN))
    ) -> (false|int)),
    php_function!("pgsql", pg_fieldprtlen(
        php_param!(result: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cResult"))] }]),
        php_param!(row: none),
        php_param!(field: (int|string) = ("UNKNOWN", crate::constexpr::CExpr::Const { name: crate::zval::ZStr::from_slice(b"UNKNOWN"), fallback: None, line: 2 }))
    ) -> (false|int); flags: 2048, attrs: vec![crate::func::AttrDecl { name: crate::zval::ZStr::from_slice(b"Deprecated"), args: vec![(Some(crate::zval::ZStr::from_slice(b"since")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"8.0")))), (Some(crate::zval::ZStr::from_slice(b"message")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"use pg_field_prtlen() instead"))))], line: 1, strict_types: false, validation_error: None }], line_start: 2, line_end: 2),
    php_function!("pgsql", pg_field_is_null(
        php_param!(result: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cResult"))] }]),
        php_param!(row: none),
        php_param!(field: (int|string) = php_constant_default!(UNKNOWN))
    ) -> (false|int)),
    php_function!("pgsql", pg_fieldisnull(
        php_param!(result: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cResult"))] }]),
        php_param!(row: none),
        php_param!(field: (int|string) = ("UNKNOWN", crate::constexpr::CExpr::Const { name: crate::zval::ZStr::from_slice(b"UNKNOWN"), fallback: None, line: 2 }))
    ) -> (false|int); flags: 2048, attrs: vec![crate::func::AttrDecl { name: crate::zval::ZStr::from_slice(b"Deprecated"), args: vec![(Some(crate::zval::ZStr::from_slice(b"since")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"8.0")))), (Some(crate::zval::ZStr::from_slice(b"message")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"use pg_field_is_null() instead"))))], line: 1, strict_types: false, validation_error: None }], line_start: 2, line_end: 2),
    php_function!("pgsql", pg_free_result(
        php_param!(result: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cResult"))] }])
    ) -> bool),
    php_function!("pgsql", "pg_freeresult" => pg_free_result(
        php_param!(result: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cResult"))] }])
    ) -> bool; flags: 2048, attrs: vec![crate::func::AttrDecl { name: crate::zval::ZStr::from_slice(b"Deprecated"), args: vec![(Some(crate::zval::ZStr::from_slice(b"since")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"8.0")))), (Some(crate::zval::ZStr::from_slice(b"message")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"use pg_free_result() instead"))))], line: 1, strict_types: false, validation_error: None }], line_start: 2, line_end: 2),
    php_function!("pgsql", pg_last_oid(
        php_param!(result: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cResult"))] }])
    ) -> (false|int|string)),
    php_function!("pgsql", "pg_getlastoid" => pg_last_oid(
        php_param!(result: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cResult"))] }])
    ) -> (false|int|string); flags: 2048, attrs: vec![crate::func::AttrDecl { name: crate::zval::ZStr::from_slice(b"Deprecated"), args: vec![(Some(crate::zval::ZStr::from_slice(b"since")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"8.0")))), (Some(crate::zval::ZStr::from_slice(b"message")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"use pg_last_oid() instead"))))], line: 1, strict_types: false, validation_error: None }], line_start: 2, line_end: 2),
    php_function!("pgsql", pg_result_status(
        php_param!(result: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cResult"))] }]),
        php_param!(mode: int = php_constant_default!(PGSQL_STATUS_LONG))
    ) -> (int|string)),
    php_function!("pgsql", pg_result_error(
        php_param!(result: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cResult"))] }])
    ) -> (false|string)),
    php_function!("pgsql", pg_result_error_field(
        php_param!(result: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cResult"))] }]),
        php_param!(field_code: int)
    ) -> (null|false|string)),
    php_function!("pgsql", pg_result_memory_size(
        php_param!(result: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cResult"))] }])
    ) -> int),
    php_function!("pgsql", pg_connection_status(
        php_param!(connection: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cConnection"))] }])
    ) -> int),
    php_function!("pgsql", pg_transaction_status(
        php_param!(connection: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cConnection"))] }])
    ) -> int),
    php_function!("pgsql", pg_connection_reset(
        php_param!(connection: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cConnection"))] }])
    ) -> bool),
    php_function!("pgsql", pg_get_pid(
        php_param!(connection: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cConnection"))] }])
    ) -> int),
    php_function!("pgsql", pg_socket(
        php_param!(connection: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cConnection"))] }])
    ) -> none),
    php_function!("pgsql", pg_consume_input(
        php_param!(connection: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cConnection"))] }])
    ) -> bool),
    php_function!("pgsql", pg_flush(
        php_param!(connection: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cConnection"))] }])
    ) -> (bool|int)),
    php_function!("pgsql", pg_get_notify(
        php_param!(connection: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cConnection"))] }]),
        php_param!(mode: int = php_constant_default!(PGSQL_ASSOC))
    ) -> (false|array)),
    php_function!("pgsql", pg_client_encoding(
        php_param!(connection: [crate::types::TypeDecl { mask: 1, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cConnection"))] }] = php_default!(null))
    ) -> string),
    php_function!("pgsql", "pg_clientencoding" => pg_client_encoding(
        php_param!(connection: [crate::types::TypeDecl { mask: 1, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cConnection"))] }] = php_default!(null))
    ) -> string; flags: 2048, attrs: vec![crate::func::AttrDecl { name: crate::zval::ZStr::from_slice(b"Deprecated"), args: vec![(Some(crate::zval::ZStr::from_slice(b"since")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"8.0")))), (Some(crate::zval::ZStr::from_slice(b"message")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"use pg_client_encoding() instead"))))], line: 1, strict_types: false, validation_error: None }], line_start: 2, line_end: 2),
    php_function!("pgsql", pg_set_client_encoding(
        php_param!(connection: none),
        php_param!(encoding: string = php_constant_default!(UNKNOWN))
    ) -> int),
    php_function!("pgsql", "pg_setclientencoding" => pg_set_client_encoding(
        php_param!(connection: none),
        php_param!(encoding: string = ("UNKNOWN", crate::constexpr::CExpr::Const { name: crate::zval::ZStr::from_slice(b"UNKNOWN"), fallback: None, line: 2 }))
    ) -> int; flags: 2048, attrs: vec![crate::func::AttrDecl { name: crate::zval::ZStr::from_slice(b"Deprecated"), args: vec![(Some(crate::zval::ZStr::from_slice(b"since")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"8.0")))), (Some(crate::zval::ZStr::from_slice(b"message")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"use pg_set_client_encoding() instead"))))], line: 1, strict_types: false, validation_error: None }], line_start: 2, line_end: 2),
    php_function!("pgsql", pg_set_error_verbosity(
        php_param!(connection: none),
        php_param!(verbosity: int = php_constant_default!(UNKNOWN))
    ) -> (false|int)),
    php_function!("pgsql", pg_set_error_context_visibility(
        php_param!(connection: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cConnection"))] }]),
        php_param!(visibility: int)
    ) -> int),
    php_function!("pgsql", pg_escape_string(
        php_param!(connection: none),
        php_param!(string: string = php_constant_default!(UNKNOWN))
    ) -> string),
    php_function!("pgsql", pg_escape_bytea(
        php_param!(connection: none),
        php_param!(string: string = php_constant_default!(UNKNOWN))
    ) -> string),
    php_function!("pgsql", pg_unescape_bytea(php_param!(string: string)) -> string),
    php_function!("pgsql", pg_escape_literal(
        php_param!(connection: none),
        php_param!(string: string = php_constant_default!(UNKNOWN))
    ) -> (false|string)),
    php_function!("pgsql", pg_escape_identifier(
        php_param!(connection: none),
        php_param!(string: string = php_constant_default!(UNKNOWN))
    ) -> (false|string)),
    php_function!("pgsql", pg_connection_busy(
        php_param!(connection: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cConnection"))] }])
    ) -> bool),
    php_function!("pgsql", pg_cancel_query(
        php_param!(connection: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cConnection"))] }])
    ) -> bool),
    php_function!("pgsql", pg_send_query(
        php_param!(connection: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cConnection"))] }]),
        php_param!(query: string)
    ) -> (bool|int)),
    php_function!("pgsql", pg_send_query_params(
        php_param!(connection: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cConnection"))] }]),
        php_param!(query: string),
        php_param!(params: array)
    ) -> (bool|int)),
    php_function!("pgsql", pg_send_prepare(
        php_param!(connection: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cConnection"))] }]),
        php_param!(statement_name: string),
        php_param!(query: string)
    ) -> (bool|int)),
    php_function!("pgsql", pg_send_execute(
        php_param!(connection: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cConnection"))] }]),
        php_param!(statement_name: string),
        php_param!(params: array)
    ) -> (bool|int)),
    php_function!("pgsql", pg_get_result(
        php_param!(connection: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cConnection"))] }])
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cResult"))] }]),
    php_function!("pgsql", pg_copy_to(
        php_param!(connection: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cConnection"))] }]),
        php_param!(table_name: string),
        php_param!(separator: string = ("\"\\t\"", crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"\x09"))))),
        php_param!(null_as: string = ("'\\\\\\\\N'", crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"\x5c\x5cN")))))
    ) -> (false|array)),
    php_function!("pgsql", pg_copy_from(
        php_param!(connection: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cConnection"))] }]),
        php_param!(table_name: string),
        php_param!(rows: [crate::types::TypeDecl { mask: 64, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Traversable"))] }]),
        php_param!(separator: string = ("\"\\t\"", crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"\x09"))))),
        php_param!(null_as: string = ("'\\\\\\\\N'", crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"\x5c\x5cN")))))
    ) -> bool),
    php_function!("pgsql", pg_put_line(
        php_param!(connection: none),
        php_param!(query: string = php_constant_default!(UNKNOWN))
    ) -> bool),
    php_function!("pgsql", pg_end_copy(
        php_param!(connection: [crate::types::TypeDecl { mask: 1, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cConnection"))] }] = php_default!(null))
    ) -> bool),
    php_function!("pgsql", pg_put_copy_data(
        php_param!(connection: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cConnection"))] }]),
        php_param!(cmd: string)
    ) -> int),
    php_function!("pgsql", pg_put_copy_end(
        php_param!(connection: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cConnection"))] }]),
        php_param!(error: (null|string) = php_default!(null))
    ) -> int),
    php_function!("pgsql", pg_trace(
        php_param!(filename: string),
        php_param!(mode: string = ("'w'", crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"w"))))),
        php_param!(connection: [crate::types::TypeDecl { mask: 1, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cConnection"))] }] = php_default!(null)),
        php_param!(trace_mode: int = php_default!(0))
    ) -> bool),
    php_function!("pgsql", pg_untrace(
        php_param!(connection: [crate::types::TypeDecl { mask: 1, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cConnection"))] }] = php_default!(null))
    ) -> true),
    php_function!("pgsql", pg_lo_create(
        php_param!(connection: none = php_constant_default!(UNKNOWN)),
        php_param!(oid: none = php_constant_default!(UNKNOWN))
    ) -> (false|int|string)),
    php_function!("pgsql", "pg_locreate" => pg_lo_create(
        php_param!(connection: none = ("UNKNOWN", crate::constexpr::CExpr::Const { name: crate::zval::ZStr::from_slice(b"UNKNOWN"), fallback: None, line: 2 })),
        php_param!(oid: none = ("UNKNOWN", crate::constexpr::CExpr::Const { name: crate::zval::ZStr::from_slice(b"UNKNOWN"), fallback: None, line: 2 }))
    ) -> (false|int|string); flags: 2048, attrs: vec![crate::func::AttrDecl { name: crate::zval::ZStr::from_slice(b"Deprecated"), args: vec![(Some(crate::zval::ZStr::from_slice(b"since")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"8.0")))), (Some(crate::zval::ZStr::from_slice(b"message")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"use pg_lo_create() instead"))))], line: 1, strict_types: false, validation_error: None }], line_start: 2, line_end: 2),
    php_function!("pgsql", pg_lo_unlink(
        php_param!(connection: none),
        php_param!(oid: none = php_constant_default!(UNKNOWN))
    ) -> bool),
    php_function!("pgsql", "pg_lounlink" => pg_lo_unlink(
        php_param!(connection: none),
        php_param!(oid: none = ("UNKNOWN", crate::constexpr::CExpr::Const { name: crate::zval::ZStr::from_slice(b"UNKNOWN"), fallback: None, line: 2 }))
    ) -> bool; flags: 2048, attrs: vec![crate::func::AttrDecl { name: crate::zval::ZStr::from_slice(b"Deprecated"), args: vec![(Some(crate::zval::ZStr::from_slice(b"since")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"8.0")))), (Some(crate::zval::ZStr::from_slice(b"message")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"use pg_lo_unlink() instead"))))], line: 1, strict_types: false, validation_error: None }], line_start: 2, line_end: 2),
    php_function!("pgsql", pg_lo_open(
        php_param!(connection: none),
        php_param!(oid: none = php_constant_default!(UNKNOWN)),
        php_param!(mode: string = php_constant_default!(UNKNOWN))
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cLob"))] }]),
    php_function!("pgsql", "pg_loopen" => pg_lo_open(
        php_param!(connection: none),
        php_param!(oid: none = ("UNKNOWN", crate::constexpr::CExpr::Const { name: crate::zval::ZStr::from_slice(b"UNKNOWN"), fallback: None, line: 2 })),
        php_param!(mode: string = ("UNKNOWN", crate::constexpr::CExpr::Const { name: crate::zval::ZStr::from_slice(b"UNKNOWN"), fallback: None, line: 2 }))
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cLob"))] }]; flags: 2048, attrs: vec![crate::func::AttrDecl { name: crate::zval::ZStr::from_slice(b"Deprecated"), args: vec![(Some(crate::zval::ZStr::from_slice(b"since")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"8.0")))), (Some(crate::zval::ZStr::from_slice(b"message")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"use pg_lo_open() instead"))))], line: 1, strict_types: false, validation_error: None }], line_start: 2, line_end: 2),
    php_function!("pgsql", pg_lo_close(
        php_param!(lob: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cLob"))] }])
    ) -> bool),
    php_function!("pgsql", "pg_loclose" => pg_lo_close(
        php_param!(lob: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cLob"))] }])
    ) -> bool; flags: 2048, attrs: vec![crate::func::AttrDecl { name: crate::zval::ZStr::from_slice(b"Deprecated"), args: vec![(Some(crate::zval::ZStr::from_slice(b"since")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"8.0")))), (Some(crate::zval::ZStr::from_slice(b"message")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"use pg_lo_close() instead"))))], line: 1, strict_types: false, validation_error: None }], line_start: 2, line_end: 2),
    php_function!("pgsql", pg_lo_read(
        php_param!(lob: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cLob"))] }]),
        php_param!(length: int = php_default!(8192))
    ) -> (false|string)),
    php_function!("pgsql", "pg_loread" => pg_lo_read(
        php_param!(lob: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cLob"))] }]),
        php_param!(length: int = php_default!(8192))
    ) -> (false|string); flags: 2048, attrs: vec![crate::func::AttrDecl { name: crate::zval::ZStr::from_slice(b"Deprecated"), args: vec![(Some(crate::zval::ZStr::from_slice(b"since")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"8.0")))), (Some(crate::zval::ZStr::from_slice(b"message")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"use pg_lo_read() instead"))))], line: 1, strict_types: false, validation_error: None }], line_start: 2, line_end: 2),
    php_function!("pgsql", pg_lo_write(
        php_param!(lob: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cLob"))] }]),
        php_param!(data: string),
        php_param!(length: (null|int) = php_default!(null))
    ) -> (false|int)),
    php_function!("pgsql", "pg_lowrite" => pg_lo_write(
        php_param!(lob: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cLob"))] }]),
        php_param!(data: string),
        php_param!(length: (null|int) = php_default!(null))
    ) -> (false|int); flags: 2048, attrs: vec![crate::func::AttrDecl { name: crate::zval::ZStr::from_slice(b"Deprecated"), args: vec![(Some(crate::zval::ZStr::from_slice(b"since")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"8.0")))), (Some(crate::zval::ZStr::from_slice(b"message")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"use pg_lo_write() instead"))))], line: 1, strict_types: false, validation_error: None }], line_start: 2, line_end: 2),
    php_function!("pgsql", pg_lo_read_all(
        php_param!(lob: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cLob"))] }])
    ) -> int),
    php_function!("pgsql", "pg_loreadall" => pg_lo_read_all(
        php_param!(lob: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cLob"))] }])
    ) -> int; flags: 2048, attrs: vec![crate::func::AttrDecl { name: crate::zval::ZStr::from_slice(b"Deprecated"), args: vec![(Some(crate::zval::ZStr::from_slice(b"since")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"8.0")))), (Some(crate::zval::ZStr::from_slice(b"message")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"use pg_lo_read_all() instead"))))], line: 1, strict_types: false, validation_error: None }], line_start: 2, line_end: 2),
    php_function!("pgsql", pg_lo_seek(
        php_param!(lob: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cLob"))] }]),
        php_param!(offset: int),
        php_param!(whence: int = php_constant_default!(SEEK_CUR))
    ) -> bool),
    php_function!("pgsql", pg_lo_tell(
        php_param!(lob: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cLob"))] }])
    ) -> int),
    php_function!("pgsql", pg_lo_truncate(
        php_param!(lob: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cLob"))] }]),
        php_param!(size: int)
    ) -> bool),
    php_function!("pgsql", pg_lo_import(
        php_param!(connection: none),
        php_param!(filename: none = php_constant_default!(UNKNOWN)),
        php_param!(oid: none = php_constant_default!(UNKNOWN))
    ) -> (false|int|string)),
    php_function!("pgsql", "pg_loimport" => pg_lo_import(
        php_param!(connection: none),
        php_param!(filename: none = ("UNKNOWN", crate::constexpr::CExpr::Const { name: crate::zval::ZStr::from_slice(b"UNKNOWN"), fallback: None, line: 2 })),
        php_param!(oid: none = ("UNKNOWN", crate::constexpr::CExpr::Const { name: crate::zval::ZStr::from_slice(b"UNKNOWN"), fallback: None, line: 2 }))
    ) -> (false|int|string); flags: 2048, attrs: vec![crate::func::AttrDecl { name: crate::zval::ZStr::from_slice(b"Deprecated"), args: vec![(Some(crate::zval::ZStr::from_slice(b"since")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"8.0")))), (Some(crate::zval::ZStr::from_slice(b"message")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"use pg_lo_import() instead"))))], line: 1, strict_types: false, validation_error: None }], line_start: 2, line_end: 2),
    php_function!("pgsql", pg_lo_export(
        php_param!(connection: none),
        php_param!(oid: none = php_constant_default!(UNKNOWN)),
        php_param!(filename: none = php_constant_default!(UNKNOWN))
    ) -> bool),
    php_function!("pgsql", "pg_loexport" => pg_lo_export(
        php_param!(connection: none),
        php_param!(oid: none = ("UNKNOWN", crate::constexpr::CExpr::Const { name: crate::zval::ZStr::from_slice(b"UNKNOWN"), fallback: None, line: 2 })),
        php_param!(filename: none = ("UNKNOWN", crate::constexpr::CExpr::Const { name: crate::zval::ZStr::from_slice(b"UNKNOWN"), fallback: None, line: 2 }))
    ) -> bool; flags: 2048, attrs: vec![crate::func::AttrDecl { name: crate::zval::ZStr::from_slice(b"Deprecated"), args: vec![(Some(crate::zval::ZStr::from_slice(b"since")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"8.0")))), (Some(crate::zval::ZStr::from_slice(b"message")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"use pg_lo_export() instead"))))], line: 1, strict_types: false, validation_error: None }], line_start: 2, line_end: 2),
    crate::builtins::signatures::Function {
        name: "pg_change_password",
        module: "pgsql",
        handler: pg_change_password,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"connection"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"PgSql\x5cConnection"),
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
                    name: crate::zval::ZStr::from_slice(b"user"),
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
            ],
            return_type: Some(crate::types::TypeDecl::simple(6)),
            flags: 4096,
            required: Some(3),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    php_function!("pgsql", pg_close_stmt(
        php_param!(connection: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Pgsql\x5cConnection"))] }]),
        php_param!(statement_name: string)
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cResult"))] }]),
    php_function!("pgsql", pg_set_chunked_rows_size(
        php_param!(connection: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cConnection"))] }]),
        php_param!(size: int)
    ) -> bool),
    php_function!("pgsql", pg_socket_poll(
        php_param!(socket: none),
        php_param!(read: int),
        php_param!(write: int),
        php_param!(timeout: int = ("-1", crate::constexpr::CExpr::Lit(crate::zval::Zval::Long(-1))))
    ) -> int),
    php_function!("pgsql", pg_meta_data(
        php_param!(connection: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cConnection"))] }]),
        php_param!(table_name: string),
        php_param!(extended: bool = php_default!(false))
    ) -> (false|array)),
    php_function!("pgsql", pg_convert(
        php_param!(connection: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cConnection"))] }]),
        php_param!(table_name: string),
        php_param!(values: array),
        php_param!(flags: int = php_default!(0))
    ) -> (false|array)),
    php_function!("pgsql", pg_insert(
        php_param!(connection: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cConnection"))] }]),
        php_param!(table_name: string),
        php_param!(values: array),
        php_param!(flags: int = php_constant_default!(PGSQL_DML_EXEC))
    ) -> [crate::types::TypeDecl { mask: 38, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cResult"))] }]),
    php_function!("pgsql", pg_update(
        php_param!(connection: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cConnection"))] }]),
        php_param!(table_name: string),
        php_param!(values: array),
        php_param!(conditions: array),
        php_param!(flags: int = php_constant_default!(PGSQL_DML_EXEC))
    ) -> (bool|string)),
    php_function!("pgsql", pg_delete(
        php_param!(connection: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cConnection"))] }]),
        php_param!(table_name: string),
        php_param!(conditions: array),
        php_param!(flags: int = php_constant_default!(PGSQL_DML_EXEC))
    ) -> (bool|string)),
    php_function!("pgsql", pg_select(
        php_param!(connection: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"PgSql\x5cConnection"))] }]),
        php_param!(table_name: string),
        php_param!(conditions: array = ("[]", crate::constexpr::CExpr::Lit(crate::builtins::signatures::empty_array_default()))),
        php_param!(flags: int = php_constant_default!(PGSQL_DML_EXEC)),
        php_param!(mode: int = php_constant_default!(PGSQL_ASSOC))
    ) -> (false|string|array)),
];

// Owns native handles/scalars only; no collectable PHP references.
crate::native_leaf!(LinkObj, LinkObj { shared: _ });

// Owns native handles/scalars only; no collectable PHP references.
crate::native_leaf!(ResultObj, ResultObj { shared: _ });

// Owns native handles/scalars only; no collectable PHP references.
crate::native_leaf!(LobObj, LobObj { conn: _, lofd: _ });
