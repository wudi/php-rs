//! `ext/pdo_sqlsrv`: PDO driver boundary over the pure-Rust TDS backend.

#![forbid(unsafe_code)]

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

use crate::array::{Key, ZArray};
use crate::builtins::pdo::{self, Db, PdoDriver, PdoStmt, Stmt};
use crate::compile::ConstDecl;
use crate::constexpr::CExpr;
use crate::extension::{IniAccess, IniDefinition};
use crate::func::acc;
use crate::object::NativeData;
use crate::vm::Vm;
use crate::vm::ops::{to_long, truthy};
use crate::zval::{ZStr, Zval};

use super::client::{
    CursorState, PlaceholderSlot, ScrollDirection, TdsConnection, first_result_sql,
    rewrite_pdo_placeholders,
};
use super::config::{ConnectionConfig, CursorKind};
use super::errors::SqlsrvError;
use super::types::{
    ENC_BINARY, ENC_CHAR, ENC_DEFAULT, ENC_UTF8, FormatOptions, SqlParamValue, SqlValue,
};

/// `PDO::SQLSRV_*` driver-specific attribute IDs (`php_pdo_sqlsrv_int.h`).
pub mod attr {
    pub const ENCODING: i64 = 1000;
    pub const QUERY_TIMEOUT: i64 = 1001;
    pub const DIRECT_QUERY: i64 = 1002;
    pub const CURSOR_SCROLL_TYPE: i64 = 1003;
    pub const CLIENT_BUFFER_MAX_KB_SIZE: i64 = 1004;
    pub const FETCHES_NUMERIC_TYPE: i64 = 1005;
    pub const FETCHES_DATETIME_TYPE: i64 = 1006;
    pub const FORMAT_DECIMALS: i64 = 1007;
    pub const DECIMAL_PLACES: i64 = 1008;
    pub const DATA_CLASSIFICATION: i64 = 1009;
}

pub const PARAM_OUT_DEFAULT_SIZE: i64 = -1;

const fn ini(name: &'static str, default: &'static [u8]) -> IniDefinition {
    IniDefinition {
        name,
        default: Some(default),
        access: IniAccess::ALL,
        on_modify: None,
    }
}

pub const INI: &[IniDefinition] = &[
    ini("pdo_sqlsrv.client_buffer_max_kb_size", b"10240"),
    ini("pdo_sqlsrv.log_severity", b"0"),
    ini("pdo_sqlsrv.report_additional_errors", b"1"),
    ini("pdo_sqlsrv.set_locale_info", b"2"),
];

/// Append `PDO::SQLSRV_*` constants to the `PDO` class when `pdo_sqlsrv` is loaded.
pub fn append_pdo_constants(consts: &mut Vec<ConstDecl>) {
    let push_int = |list: &mut Vec<ConstDecl>, name: &[u8], val: i64| {
        list.push(ConstDecl {
            name: ZStr::from_slice(name),
            expr: CExpr::Lit(Zval::Long(val)),
            flags: acc::PUBLIC,
            ty: None,
            attrs: Vec::new(),
            doc: None,
            line: 0,
        });
    };
    let push_str = |list: &mut Vec<ConstDecl>, name: &[u8], val: &[u8]| {
        list.push(ConstDecl {
            name: ZStr::from_slice(name),
            expr: CExpr::Lit(Zval::Str(ZStr::from_slice(val))),
            flags: acc::PUBLIC,
            ty: None,
            attrs: Vec::new(),
            doc: None,
            line: 0,
        });
    };

    push_int(consts, b"SQLSRV_ENCODING_DEFAULT", ENC_DEFAULT);
    push_int(consts, b"SQLSRV_ENCODING_BINARY", ENC_BINARY);
    push_int(consts, b"SQLSRV_ENCODING_SYSTEM", ENC_CHAR);
    push_int(consts, b"SQLSRV_ENCODING_UTF8", ENC_UTF8);

    push_int(consts, b"SQLSRV_ATTR_ENCODING", attr::ENCODING);
    push_int(consts, b"SQLSRV_ATTR_QUERY_TIMEOUT", attr::QUERY_TIMEOUT);
    push_int(consts, b"SQLSRV_ATTR_DIRECT_QUERY", attr::DIRECT_QUERY);
    push_int(
        consts,
        b"SQLSRV_ATTR_CURSOR_SCROLL_TYPE",
        attr::CURSOR_SCROLL_TYPE,
    );
    push_int(
        consts,
        b"SQLSRV_ATTR_CLIENT_BUFFER_MAX_KB_SIZE",
        attr::CLIENT_BUFFER_MAX_KB_SIZE,
    );
    push_int(
        consts,
        b"SQLSRV_ATTR_FETCHES_NUMERIC_TYPE",
        attr::FETCHES_NUMERIC_TYPE,
    );
    push_int(
        consts,
        b"SQLSRV_ATTR_FETCHES_DATETIME_TYPE",
        attr::FETCHES_DATETIME_TYPE,
    );
    push_int(
        consts,
        b"SQLSRV_ATTR_FORMAT_DECIMALS",
        attr::FORMAT_DECIMALS,
    );
    push_int(consts, b"SQLSRV_ATTR_DECIMAL_PLACES", attr::DECIMAL_PLACES);
    push_int(
        consts,
        b"SQLSRV_ATTR_DATA_CLASSIFICATION",
        attr::DATA_CLASSIFICATION,
    );
    push_int(
        consts,
        b"SQLSRV_PARAM_OUT_DEFAULT_SIZE",
        PARAM_OUT_DEFAULT_SIZE,
    );

    push_str(consts, b"SQLSRV_CURSOR_FORWARD", b"forward");
    push_str(consts, b"SQLSRV_CURSOR_STATIC", b"static");
    push_str(consts, b"SQLSRV_CURSOR_DYNAMIC", b"dynamic");
    push_str(consts, b"SQLSRV_CURSOR_KEYSET", b"keyset");
    push_int(consts, b"SQLSRV_CURSOR_BUFFERED", 42);

    push_str(consts, b"SQLSRV_TXN_READ_UNCOMMITTED", b"READ_UNCOMMITTED");
    push_str(consts, b"SQLSRV_TXN_READ_COMMITTED", b"READ_COMMITTED");
    push_str(consts, b"SQLSRV_TXN_REPEATABLE_READ", b"REPEATABLE_READ");
    push_str(consts, b"SQLSRV_TXN_SNAPSHOT", b"SNAPSHOT");
    push_str(consts, b"SQLSRV_TXN_SERIALIZABLE", b"SERIALIZABLE");
}

// ---- PDO Driver & Statement ---------------------------------------------------

struct SqlsrvPdoDriver {
    conn: Rc<RefCell<TdsConnection>>,
    last_err: RefCell<Option<SqlsrvError>>,
    encoding: Cell<i64>,
    query_timeout: Cell<i64>,
    direct_query: Cell<bool>,
    client_buffer_max_kb: Cell<i64>,
    fetches_numeric_type: Cell<bool>,
    fetches_datetime_type: Cell<bool>,
    format_decimals: Cell<bool>,
    decimal_places: Cell<i64>,
}

impl NativeData for SqlsrvPdoDriver {
    fn trace(&self, _: &mut dyn FnMut(&Zval)) {}
}

impl SqlsrvPdoDriver {
    fn clear_error(&self, db: &Db) {
        *db.error_code.borrow_mut() = pdo::ERR_NONE.to_vec();
        *self.last_err.borrow_mut() = None;
    }
}

// Tiberius exposes only the name and base type on query columns. Defer the
// server's first-result description until getColumnMeta needs identity flags.
enum IdentityColumns {
    Pending(Vec<&'static str>),
    Resolved(Vec<usize>),
}

impl IdentityColumns {
    fn for_result(cols: i64, params: &[SqlParamValue]) -> Self {
        if cols == 0 {
            return Self::Resolved(Vec::new());
        }
        // Match the parameter declarations used by Tiberius for bound values.
        Self::Pending(
            params
                .iter()
                .map(|value| match value {
                    SqlParamValue::Null => "nvarchar(4000)",
                    SqlParamValue::String(s) if s.len() <= 4000 => "nvarchar(4000)",
                    SqlParamValue::String(_) => "nvarchar(max)",
                    SqlParamValue::Bool(_) => "bit",
                    SqlParamValue::I64(_) => "bigint",
                    SqlParamValue::F64(_) => "float(53)",
                    SqlParamValue::Bytes(b) if b.len() <= 8000 => "varbinary(8000)",
                    SqlParamValue::Bytes(_) => "varbinary(max)",
                })
                .collect(),
        )
    }
}

struct SqlsrvPdoStmt {
    conn: Rc<RefCell<TdsConnection>>,
    rewritten_sql: String,
    slots: Vec<PlaceholderSlot>,
    cursor_kind: Cell<CursorKind>,
    query_timeout: Cell<i64>,
    direct_query: Cell<bool>,
    client_buffer_max_kb: Cell<i64>,
    fetches_numeric_type: Cell<bool>,
    fetches_datetime_type: Cell<bool>,
    format_decimals: Cell<bool>,
    decimal_places: Cell<i64>,
    encoding: Cell<i64>,
    cursor: RefCell<Option<CursorState>>,
    identity_columns: RefCell<IdentityColumns>,
    last_err: RefCell<Option<SqlsrvError>>,
}

impl NativeData for SqlsrvPdoStmt {
    fn trace(&self, _: &mut dyn FnMut(&Zval)) {}
}

impl SqlsrvPdoStmt {
    fn is_identity(&self, col: usize) -> bool {
        let mut state = self.identity_columns.borrow_mut();
        if let IdentityColumns::Pending(types) = &*state {
            let declarations = types
                .iter()
                .enumerate()
                .map(|(i, ty)| format!("@P{} {ty}", i + 1))
                .collect::<Vec<_>>()
                .join(", ");
            let timeout = self.query_timeout.get();
            // Bind the SQL as data. Describing it must never replay the statement.
            // If a batch cannot be described, retain the original TDS base type.
            let result = self.conn.borrow_mut().execute_query(
                "SELECT column_ordinal FROM sys.dm_exec_describe_first_result_set(@P1, @P2, 0) \
                 WHERE is_identity_column = 1",
                &[
                    SqlParamValue::String(first_result_sql(&self.rewritten_sql).to_owned()),
                    SqlParamValue::String(declarations),
                ],
                (timeout > 0).then_some(timeout as u64),
                self.client_buffer_max_kb.get(),
            );
            let columns = result
                .into_iter()
                .flat_map(|r| r.sets)
                .flat_map(|s| s.rows)
                .filter_map(|row| match row.first() {
                    Some(SqlValue::I64(n)) => usize::try_from(*n).ok()?.checked_sub(1),
                    _ => None,
                })
                .collect();
            *state = IdentityColumns::Resolved(columns);
        }
        matches!(&*state, IdentityColumns::Resolved(columns) if columns.contains(&col))
    }

    fn record_error(&self, st: &Stmt, err: SqlsrvError) {
        *st.error_code.borrow_mut() = err.sqlstate.as_bytes().to_vec();
        *self.last_err.borrow_mut() = Some(err);
    }

    fn clear_error(&self, st: &Stmt) {
        *st.error_code.borrow_mut() = pdo::ERR_NONE.to_vec();
        *self.last_err.borrow_mut() = None;
    }

    fn format_options(&self, st: &Stmt) -> FormatOptions {
        FormatOptions::for_pdo(
            self.fetches_datetime_type.get(),
            self.fetches_numeric_type.get(),
            st.db.stringify.get() || !self.fetches_numeric_type.get(),
            self.format_decimals.get(),
            self.decimal_places.get(),
        )
    }
}

/// Entry point called by `PDO::__construct("sqlsrv:...")`.
pub fn open(
    vm: &mut Vm,
    db: &Rc<Db>,
    dsn: &[u8],
    user: &Option<Vec<u8>>,
    pass: &Option<Vec<u8>>,
    options: Option<&ZArray>,
) -> bool {
    let dsn_str = String::from_utf8_lossy(dsn);
    let user_str = user
        .as_ref()
        .map(|u| String::from_utf8_lossy(u).into_owned());
    let pass_str = pass
        .as_ref()
        .map(|p| String::from_utf8_lossy(p).into_owned());

    let mut cfg =
        match ConnectionConfig::from_pdo_dsn(&dsn_str, user_str.as_deref(), pass_str.as_deref()) {
            Ok(c) => c,
            Err(msg) => {
                pdo::raise_impl_error(
                    vm,
                    db,
                    None,
                    b"IMSSP",
                    Some(&format!("[php-rs][SQL Server]{msg}")),
                );
                return false;
            }
        };

    if let Some(ini_buf) = vm
        .ini
        .get(b"pdo_sqlsrv.client_buffer_max_kb_size".as_slice())
        && let Ok(n) = String::from_utf8_lossy(ini_buf.as_bytes())
            .trim()
            .parse::<i64>()
    {
        cfg.client_buffer_max_kb_size = n;
    }

    let timeout_opt = options
        .and_then(|o| o.get_int(pdo::attr::TIMEOUT))
        .map(|v| to_long(&v.deref()));
    if let Some(t) = timeout_opt
        && t > 0
    {
        cfg.login_timeout_secs = Some(t as u64);
    }

    let conn = match TdsConnection::connect(cfg.clone()) {
        Ok(c) => c,
        Err(err) => {
            pdo::raise_impl_error(vm, db, None, err.sqlstate.as_bytes(), Some(&err.message));
            return false;
        }
    };

    let driver = Rc::new(SqlsrvPdoDriver {
        conn: Rc::new(RefCell::new(conn)),
        last_err: RefCell::new(None),
        encoding: Cell::new(ENC_UTF8),
        query_timeout: Cell::new(0),
        direct_query: Cell::new(false),
        client_buffer_max_kb: Cell::new(cfg.client_buffer_max_kb_size),
        fetches_numeric_type: Cell::new(false),
        fetches_datetime_type: Cell::new(!cfg.return_dates_as_strings),
        format_decimals: Cell::new(cfg.format_decimals),
        decimal_places: Cell::new(cfg.decimal_places),
    });

    if let Some(opts) = options {
        for (k, v) in opts.iter() {
            if let crate::array::Key::Int(attr_id) = &*k
                && *attr_id >= pdo::attr::DRIVER_SPECIFIC
            {
                let _ = driver.set_attribute(vm, *attr_id, &v.deref());
            }
        }
    }

    db.driver.replace(Some(driver));
    true
}

impl PdoDriver for SqlsrvPdoDriver {
    fn driver_name(&self) -> &'static str {
        "sqlsrv"
    }

    fn placeholder_mode(&self) -> i64 {
        pdo::placeholder::BOTH
    }

    fn prepare(&self, vm: &mut Vm, sql: &[u8], st: &Stmt) -> bool {
        self.clear_error(&st.db);
        let sql_str = String::from_utf8_lossy(sql);
        let (rewritten_sql, slots) = rewrite_pdo_placeholders(&sql_str);

        let stmt = Rc::new(SqlsrvPdoStmt {
            conn: self.conn.clone(),
            rewritten_sql,
            slots,
            cursor_kind: Cell::new(CursorKind::Forward),
            query_timeout: Cell::new(self.query_timeout.get()),
            direct_query: Cell::new(self.direct_query.get()),
            client_buffer_max_kb: Cell::new(self.client_buffer_max_kb.get()),
            fetches_numeric_type: Cell::new(self.fetches_numeric_type.get()),
            fetches_datetime_type: Cell::new(self.fetches_datetime_type.get()),
            format_decimals: Cell::new(self.format_decimals.get()),
            decimal_places: Cell::new(self.decimal_places.get()),
            encoding: Cell::new(self.encoding.get()),
            cursor: RefCell::new(None),
            identity_columns: RefCell::new(IdentityColumns::Resolved(Vec::new())),
            last_err: RefCell::new(None),
        });

        let _ = vm;
        st.driver.replace(Some(stmt));
        true
    }

    fn do_query(&self, _vm: &mut Vm, sql: &[u8]) -> Option<i64> {
        let sql_str = String::from_utf8_lossy(sql);
        let timeout = (self.query_timeout.get() > 0).then_some(self.query_timeout.get() as u64);
        match self.conn.borrow_mut().execute_direct(&sql_str, timeout) {
            Ok(affected) => Some(affected),
            Err(err) => {
                *self.last_err.borrow_mut() = Some(err);
                None
            }
        }
    }

    fn last_insert_id(&self, name: Option<&[u8]>) -> Option<Vec<u8>> {
        let name_str = name.map(|n| String::from_utf8_lossy(n).into_owned());
        match self.conn.borrow_mut().last_insert_id(name_str.as_deref()) {
            Ok(Some(id)) => Some(id.into_bytes()),
            Ok(None) => Some(Vec::new()),
            Err(err) => {
                *self.last_err.borrow_mut() = Some(err);
                None
            }
        }
    }

    fn quote(&self, _vm: &mut Vm, s: &[u8], _typ: i64) -> Option<Vec<u8>> {
        let mut out = Vec::with_capacity(s.len() + 4);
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
        match self.conn.borrow_mut().begin_transaction() {
            Ok(()) => true,
            Err(err) => {
                *self.last_err.borrow_mut() = Some(err);
                false
            }
        }
    }

    fn commit(&self, _vm: &mut Vm) -> bool {
        match self.conn.borrow_mut().commit() {
            Ok(()) => true,
            Err(err) => {
                *self.last_err.borrow_mut() = Some(err);
                false
            }
        }
    }

    fn rollback(&self, _vm: &mut Vm) -> bool {
        match self.conn.borrow_mut().rollback() {
            Ok(()) => true,
            Err(err) => {
                *self.last_err.borrow_mut() = Some(err);
                false
            }
        }
    }

    fn in_transaction(&self) -> bool {
        self.conn.borrow().in_transaction()
    }

    fn rollback_on_close(&self) {
        self.conn.borrow_mut().rollback_if_in_tx();
    }

    fn close_connection(&self) {
        self.conn.borrow_mut().close();
    }

    fn request_shutdown(&self) {}

    fn get_attribute(&self, _vm: &mut Vm, attr_id: i64) -> Option<Zval> {
        match attr_id {
            pdo::attr::SERVER_VERSION => {
                let info = self.conn.borrow_mut().server_info().ok()?;
                Some(Zval::from(info.sql_server_version))
            }
            pdo::attr::SERVER_INFO => {
                let info = self.conn.borrow_mut().server_info().ok()?;
                let mut arr = ZArray::new();
                arr.set(
                    Key::Str(ZStr::from_slice(b"CurrentDatabase")),
                    Zval::from(info.current_database),
                );
                arr.set(
                    Key::Str(ZStr::from_slice(b"SQLServerVersion")),
                    Zval::from(info.sql_server_version),
                );
                arr.set(
                    Key::Str(ZStr::from_slice(b"SQLServerName")),
                    Zval::from(info.sql_server_name),
                );
                Some(Zval::arr(arr))
            }
            pdo::attr::CLIENT_VERSION => {
                let mut arr = ZArray::new();
                arr.set(
                    Key::Str(ZStr::from_slice(b"DriverDllName")),
                    Zval::from("tiberius-pure-rust"),
                );
                arr.set(
                    Key::Str(ZStr::from_slice(b"DriverODBCVer")),
                    Zval::from("03.80"),
                );
                arr.set(
                    Key::Str(ZStr::from_slice(b"DriverVer")),
                    Zval::from("0.12.3"),
                );
                arr.set(
                    Key::Str(ZStr::from_slice(b"ExtensionVer")),
                    Zval::from(super::EXTENSION_VERSION),
                );
                Some(Zval::arr(arr))
            }
            attr::ENCODING => Some(Zval::Long(self.encoding.get())),
            attr::QUERY_TIMEOUT => Some(Zval::Long(self.query_timeout.get())),
            attr::DIRECT_QUERY => Some(Zval::Bool(self.direct_query.get())),
            attr::CLIENT_BUFFER_MAX_KB_SIZE => Some(Zval::Long(self.client_buffer_max_kb.get())),
            attr::FETCHES_NUMERIC_TYPE => Some(Zval::Bool(self.fetches_numeric_type.get())),
            attr::FETCHES_DATETIME_TYPE => Some(Zval::Bool(self.fetches_datetime_type.get())),
            attr::FORMAT_DECIMALS => Some(Zval::Bool(self.format_decimals.get())),
            attr::DECIMAL_PLACES => Some(Zval::Long(self.decimal_places.get())),
            _ => None,
        }
    }

    fn set_attribute(&self, _vm: &mut Vm, attr_id: i64, v: &Zval) -> bool {
        match attr_id {
            attr::ENCODING => {
                let enc = to_long(v);
                if matches!(enc, ENC_DEFAULT | ENC_BINARY | ENC_CHAR | ENC_UTF8) {
                    self.encoding.set(enc);
                    true
                } else {
                    false
                }
            }
            attr::QUERY_TIMEOUT => {
                let t = to_long(v);
                if t >= 0 {
                    self.query_timeout.set(t);
                    true
                } else {
                    false
                }
            }
            attr::DIRECT_QUERY => {
                self.direct_query.set(truthy(v));
                true
            }
            attr::CLIENT_BUFFER_MAX_KB_SIZE => {
                let kb = to_long(v);
                if kb >= 0 {
                    self.client_buffer_max_kb.set(kb);
                    true
                } else {
                    false
                }
            }
            attr::FETCHES_NUMERIC_TYPE => {
                self.fetches_numeric_type.set(truthy(v));
                true
            }
            attr::FETCHES_DATETIME_TYPE => {
                self.fetches_datetime_type.set(truthy(v));
                true
            }
            attr::FORMAT_DECIMALS => {
                self.format_decimals.set(truthy(v));
                true
            }
            attr::DECIMAL_PLACES => {
                self.decimal_places.set(to_long(v));
                true
            }
            _ => false,
        }
    }

    fn fetch_err(&self) -> Option<(i64, Vec<u8>)> {
        self.last_err
            .borrow()
            .as_ref()
            .map(|e| (e.code, e.message.as_bytes().to_vec()))
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

impl PdoStmt for SqlsrvPdoStmt {
    fn execute(&self, vm: &mut Vm, st: &Stmt) -> bool {
        self.clear_error(st);

        let bound_params = st.params.borrow();
        let mut ordered: Vec<SqlParamValue> = Vec::with_capacity(self.slots.len());

        for slot in &self.slots {
            let found = match slot {
                PlaceholderSlot::Positional(one_based) => {
                    let zero_based = (*one_based as i64) - 1;
                    bound_params.iter().find(|p| p.paramno == zero_based)
                }
                PlaceholderSlot::Named(name) => {
                    let bare = name.strip_prefix(':').unwrap_or(name);
                    bound_params.iter().find(|p| {
                        p.name.as_deref().is_some_and(|pn| {
                            let pn_s = String::from_utf8_lossy(pn);
                            let pn_bare = pn_s.strip_prefix(':').unwrap_or(&pn_s);
                            pn_bare == bare
                        })
                    })
                }
            };

            if let Some(bp) = found {
                let as_binary =
                    (bp.param_type & 0xFF) == pdo::param::LOB || self.encoding.get() == ENC_BINARY;
                let pv = match bp.param_type & 0xFF {
                    pdo::param::NULL => SqlParamValue::Null,
                    pdo::param::BOOL => SqlParamValue::Bool(truthy(&bp.value.deref())),
                    pdo::param::INT => {
                        let d = bp.value.deref();
                        if matches!(d, Zval::Null | Zval::Undef) {
                            SqlParamValue::Null
                        } else {
                            SqlParamValue::I64(to_long(&d))
                        }
                    }
                    _ => SqlParamValue::from_zval(vm, &bp.value, as_binary),
                };
                ordered.push(pv);
            } else {
                ordered.push(SqlParamValue::Null);
            }
        }
        drop(bound_params);

        let timeout = (self.query_timeout.get() > 0).then_some(self.query_timeout.get() as u64);
        let max_kb = self.client_buffer_max_kb.get();
        let res = self.conn.borrow_mut().execute_query_with_counts(
            &self.rewritten_sql,
            &ordered,
            timeout,
            max_kb,
        );

        match res {
            Ok(qr) => {
                let cols = qr.sets.first().map_or(0, |s| s.columns.len() as i64);
                self.identity_columns
                    .replace(IdentityColumns::for_result(cols, &ordered));
                *self.cursor.borrow_mut() = Some(CursorState::new(self.cursor_kind.get(), qr));
                pdo::set_column_count(st, cols);
                st.row_count.set(self.row_count());
                true
            }
            Err(err) => {
                self.record_error(st, err);
                false
            }
        }
    }

    fn fetch(&self, vm: &mut Vm, st: &Stmt) -> Option<Vec<Zval>> {
        let row_vals = {
            let mut cur_guard = self.cursor.borrow_mut();
            let cur = cur_guard.as_mut()?;
            match cur.fetch(ScrollDirection::Next) {
                Ok(Some(row)) => row.to_vec(),
                Ok(None) => return None,
                Err(err) => {
                    self.record_error(st, err);
                    return None;
                }
            }
        };
        let opts = self.format_options(st);
        Some(row_vals.iter().map(|v| v.to_zval(vm, &opts)).collect())
    }

    fn describe(&self, col: usize) -> Option<ZStr> {
        let guard = self.cursor.borrow();
        let set = guard.as_ref()?.current_set()?;
        set.columns
            .get(col)
            .map(|c| ZStr::from_slice(c.name.as_bytes()))
    }

    fn describe_maxlen(&self, col: usize) -> i64 {
        let guard = self.cursor.borrow();
        guard
            .as_ref()
            .and_then(|c| c.current_set())
            .and_then(|s| s.columns.get(col))
            .and_then(|c| c.size)
            .unwrap_or(-1)
    }

    fn describe_precision(&self, col: usize) -> i64 {
        let guard = self.cursor.borrow();
        guard
            .as_ref()
            .and_then(|c| c.current_set())
            .and_then(|s| s.columns.get(col))
            .and_then(|c| c.precision)
            .unwrap_or(0)
    }

    fn column_count(&self) -> i64 {
        let guard = self.cursor.borrow();
        guard
            .as_ref()
            .and_then(|c| c.current_set())
            .map_or(0, |s| s.columns.len() as i64)
    }

    fn row_count(&self) -> i64 {
        let guard = self.cursor.borrow();
        let Some(set) = guard.as_ref().and_then(|c| c.current_set()) else {
            return 0;
        };
        if set.rows_affected >= 0 {
            set.rows_affected
        } else if self.cursor_kind.get().is_buffered() {
            set.rows.len() as i64
        } else {
            -1
        }
    }

    fn close_cursor(&self) {
        *self.cursor.borrow_mut() = None;
    }

    fn owns_err(&self) -> bool {
        true
    }

    fn fetch_err(&self) -> Option<(i64, Vec<u8>)> {
        self.last_err
            .borrow()
            .as_ref()
            .map(|e| (e.code, e.message.as_bytes().to_vec()))
    }

    fn column_meta(&self, _vm: &mut Vm, _st: &Stmt, col: usize) -> Option<ZArray> {
        let guard = self.cursor.borrow();
        let cursor = guard.as_ref()?;
        let meta = cursor.current_set()?.columns.get(col)?;
        let decl_type = if cursor.set_index == 0
            && matches!(
                meta.decl_type,
                "tinyint" | "smallint" | "int" | "bigint" | "decimal" | "numeric"
            )
            && self.is_identity(col)
        {
            Zval::from(format!("{} identity", meta.decl_type))
        } else {
            Zval::from(meta.decl_type)
        };
        let mut arr = ZArray::new();
        arr.set(Key::Str(ZStr::from_slice(b"flags")), Zval::Long(0));
        arr.set(Key::Str(ZStr::from_slice(b"sqlsrv:decl_type")), decl_type);
        arr.set(
            Key::Str(ZStr::from_slice(b"native_type")),
            Zval::from(meta.native_type),
        );
        arr.set(
            Key::Str(ZStr::from_slice(b"name")),
            Zval::from(meta.name.as_str()),
        );
        arr.set(
            Key::Str(ZStr::from_slice(b"len")),
            Zval::Long(meta.size.unwrap_or(-1)),
        );
        arr.set(
            Key::Str(ZStr::from_slice(b"precision")),
            Zval::Long(meta.precision.unwrap_or(0)),
        );
        if let Some(scale) = meta.scale {
            arr.set(Key::Str(ZStr::from_slice(b"scale")), Zval::Long(scale));
        }
        Some(arr)
    }

    fn has_next_rowset(&self) -> bool {
        true
    }

    fn next_rowset(&self, _vm: &mut Vm, st: &Stmt) -> bool {
        let mut guard = self.cursor.borrow_mut();
        if let Some(cur) = guard.as_mut()
            && cur.next_result()
        {
            let cols = cur.current_set().map_or(0, |s| s.columns.len() as i64);
            drop(guard);
            pdo::set_column_count(st, cols);
            st.row_count.set(self.row_count());
            true
        } else {
            false
        }
    }

    fn get_attribute(&self, _vm: &mut Vm, attr_id: i64) -> Option<Zval> {
        match attr_id {
            attr::ENCODING => Some(Zval::Long(self.encoding.get())),
            attr::QUERY_TIMEOUT => Some(Zval::Long(self.query_timeout.get())),
            attr::DIRECT_QUERY => Some(Zval::Bool(self.direct_query.get())),
            attr::CLIENT_BUFFER_MAX_KB_SIZE => Some(Zval::Long(self.client_buffer_max_kb.get())),
            attr::FETCHES_NUMERIC_TYPE => Some(Zval::Bool(self.fetches_numeric_type.get())),
            attr::FETCHES_DATETIME_TYPE => Some(Zval::Bool(self.fetches_datetime_type.get())),
            attr::FORMAT_DECIMALS => Some(Zval::Bool(self.format_decimals.get())),
            attr::DECIMAL_PLACES => Some(Zval::Long(self.decimal_places.get())),
            _ => None,
        }
    }

    fn set_attribute(&self, vm: &mut Vm, attr_id: i64, v: &Zval) -> bool {
        match attr_id {
            pdo::attr::CURSOR => {
                // PDO::CURSOR_FWDONLY = 0, PDO::CURSOR_SCROLL = 1
                if to_long(v) == 1 {
                    self.cursor_kind.set(CursorKind::Static);
                } else {
                    self.cursor_kind.set(CursorKind::Forward);
                }
                true
            }
            attr::CURSOR_SCROLL_TYPE => {
                let s = String::from_utf8_lossy(&vm.zval_to_bytes_silent(v)).into_owned();
                if let Some(kind) = CursorKind::parse_str(&s) {
                    self.cursor_kind.set(kind);
                    true
                } else {
                    false
                }
            }
            attr::ENCODING => {
                let enc = to_long(v);
                if matches!(enc, ENC_DEFAULT | ENC_BINARY | ENC_CHAR | ENC_UTF8) {
                    self.encoding.set(enc);
                    true
                } else {
                    false
                }
            }
            attr::QUERY_TIMEOUT => {
                let t = to_long(v);
                if t >= 0 {
                    self.query_timeout.set(t);
                    true
                } else {
                    false
                }
            }
            attr::DIRECT_QUERY => {
                self.direct_query.set(truthy(v));
                true
            }
            attr::CLIENT_BUFFER_MAX_KB_SIZE => {
                let kb = to_long(v);
                if kb >= 0 {
                    self.client_buffer_max_kb.set(kb);
                    true
                } else {
                    false
                }
            }
            attr::FETCHES_NUMERIC_TYPE => {
                self.fetches_numeric_type.set(truthy(v));
                true
            }
            attr::FETCHES_DATETIME_TYPE => {
                self.fetches_datetime_type.set(truthy(v));
                true
            }
            attr::FORMAT_DECIMALS => {
                self.format_decimals.set(truthy(v));
                true
            }
            attr::DECIMAL_PLACES => {
                self.decimal_places.set(to_long(v));
                true
            }
            _ => false,
        }
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}
