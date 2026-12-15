//! Procedural `ext/sqlsrv` implementation (`sqlsrv_*` functions, constants, resources).

#![forbid(unsafe_code)]

use std::cell::RefCell;
use std::rc::Rc;

use crate::args::Arguments as CallArgs;
use crate::array::{Key, ZArray};
use crate::extension::{
    ConstantDefinition, ConstantValue, FunctionDefinition, IniAccess, IniDefinition,
};
use crate::resource::{ResourceKind, make_resource};
use crate::vm::Vm;
use crate::vm::ops::{to_long, truthy};
use crate::zval::{ZStr, Zval};

use super::client::{CursorState, ScrollDirection, TdsConnection, rewrite_positional_placeholders};
use super::config::{
    ConnectionConfig, CursorKind, TXN_READ_COMMITTED, TXN_READ_UNCOMMITTED, TXN_REPEATABLE_READ,
    TXN_SERIALIZABLE, TXN_SNAPSHOT,
};
use super::errors::SqlsrvError;
use super::types::{
    ENC_BINARY, ENC_CHAR, ENC_UTF8, FormatOptions, NULLABLE_NO, NULLABLE_UNKNOWN, NULLABLE_YES,
    PHPTYPE_DATETIME, PHPTYPE_FLOAT, PHPTYPE_INT, PHPTYPE_NULL, PHPTYPE_STREAM_BASE,
    PHPTYPE_STRING_BASE, ParamDirection, SQLTYPE_BIGINT, SQLTYPE_BINARY, SQLTYPE_BIT, SQLTYPE_CHAR,
    SQLTYPE_DATE, SQLTYPE_DATETIME, SQLTYPE_DATETIME2, SQLTYPE_DATETIMEOFFSET, SQLTYPE_DECIMAL,
    SQLTYPE_FLOAT, SQLTYPE_IMAGE, SQLTYPE_INT, SQLTYPE_MONEY, SQLTYPE_NCHAR, SQLTYPE_NTEXT,
    SQLTYPE_NUMERIC, SQLTYPE_NVARCHAR, SQLTYPE_REAL, SQLTYPE_SMALLDATETIME, SQLTYPE_SMALLINT,
    SQLTYPE_SMALLMONEY, SQLTYPE_TEXT, SQLTYPE_TIME, SQLTYPE_TIMESTAMP, SQLTYPE_TINYINT,
    SQLTYPE_UDT, SQLTYPE_UNIQUEIDENTIFIER, SQLTYPE_VARBINARY, SQLTYPE_VARCHAR, SQLTYPE_XML,
    SqlParamValue, encode_phptype, encode_sqltype,
};
use crate::builtins::{arg, has_arg};

// ---- Constants ----------------------------------------------------------------

pub const ERR_ERRORS: i64 = 0;
pub const ERR_WARNINGS: i64 = 1;
pub const ERR_ALL: i64 = 2;

pub const FETCH_NUMERIC: i64 = 1;
pub const FETCH_ASSOC: i64 = 2;
pub const FETCH_BOTH: i64 = 3;

pub const SCROLL_NEXT: i64 = 1;
pub const SCROLL_FIRST: i64 = 2;
pub const SCROLL_LAST: i64 = 3;
pub const SCROLL_PRIOR: i64 = 4;
pub const SCROLL_ABSOLUTE: i64 = 5;
pub const SCROLL_RELATIVE: i64 = 6;

pub const PARAM_IN: i64 = 1;
pub const PARAM_INOUT: i64 = 2;
pub const PARAM_OUT: i64 = 4;

pub const LOG_SYSTEM_OFF: i64 = 0;
pub const LOG_SYSTEM_INIT: i64 = 1;
pub const LOG_SYSTEM_CONN: i64 = 2;
pub const LOG_SYSTEM_STMT: i64 = 4;
pub const LOG_SYSTEM_UTIL: i64 = 8;
pub const LOG_SYSTEM_ALL: i64 = -1;

pub const LOG_SEVERITY_ERROR: i64 = 1;
pub const LOG_SEVERITY_WARNING: i64 = 2;
pub const LOG_SEVERITY_NOTICE: i64 = 4;
pub const LOG_SEVERITY_ALL: i64 = -1;

macro_rules! sqlsrv_constants {
    ($($name:ident = $value:expr),* $(,)?) => {
        &[$(ConstantDefinition { name: stringify!($name), value: $value }),*]
    };
}

use ConstantValue::{Bytes, Integer};

pub const CONSTANTS: &[ConstantDefinition] = sqlsrv_constants! {
    SQLSRV_ERR_ERRORS = Integer(ERR_ERRORS),
    SQLSRV_ERR_WARNINGS = Integer(ERR_WARNINGS),
    SQLSRV_ERR_ALL = Integer(ERR_ALL),

    SQLSRV_LOG_SYSTEM_OFF = Integer(LOG_SYSTEM_OFF),
    SQLSRV_LOG_SYSTEM_INIT = Integer(LOG_SYSTEM_INIT),
    SQLSRV_LOG_SYSTEM_CONN = Integer(LOG_SYSTEM_CONN),
    SQLSRV_LOG_SYSTEM_STMT = Integer(LOG_SYSTEM_STMT),
    SQLSRV_LOG_SYSTEM_UTIL = Integer(LOG_SYSTEM_UTIL),
    SQLSRV_LOG_SYSTEM_ALL = Integer(LOG_SYSTEM_ALL),

    SQLSRV_LOG_SEVERITY_ERROR = Integer(LOG_SEVERITY_ERROR),
    SQLSRV_LOG_SEVERITY_WARNING = Integer(LOG_SEVERITY_WARNING),
    SQLSRV_LOG_SEVERITY_NOTICE = Integer(LOG_SEVERITY_NOTICE),
    SQLSRV_LOG_SEVERITY_ALL = Integer(LOG_SEVERITY_ALL),

    SQLSRV_FETCH_NUMERIC = Integer(FETCH_NUMERIC),
    SQLSRV_FETCH_ASSOC = Integer(FETCH_ASSOC),
    SQLSRV_FETCH_BOTH = Integer(FETCH_BOTH),

    SQLSRV_SCROLL_NEXT = Integer(SCROLL_NEXT),
    SQLSRV_SCROLL_FIRST = Integer(SCROLL_FIRST),
    SQLSRV_SCROLL_LAST = Integer(SCROLL_LAST),
    SQLSRV_SCROLL_PRIOR = Integer(SCROLL_PRIOR),
    SQLSRV_SCROLL_ABSOLUTE = Integer(SCROLL_ABSOLUTE),
    SQLSRV_SCROLL_RELATIVE = Integer(SCROLL_RELATIVE),

    SQLSRV_CURSOR_FORWARD = Bytes(b"forward"),
    SQLSRV_CURSOR_STATIC = Bytes(b"static"),
    SQLSRV_CURSOR_DYNAMIC = Bytes(b"dynamic"),
    SQLSRV_CURSOR_KEYSET = Bytes(b"keyset"),
    SQLSRV_CURSOR_CLIENT_BUFFERED = Bytes(b"buffered"),

    SQLSRV_PARAM_IN = Integer(PARAM_IN),
    SQLSRV_PARAM_INOUT = Integer(PARAM_INOUT),
    SQLSRV_PARAM_OUT = Integer(PARAM_OUT),

    SQLSRV_ENC_BINARY = Bytes(b"binary"),
    SQLSRV_ENC_CHAR = Bytes(b"char"),

    SQLSRV_NULLABLE_NO = Integer(NULLABLE_NO),
    SQLSRV_NULLABLE_YES = Integer(NULLABLE_YES),
    SQLSRV_NULLABLE_UNKNOWN = Integer(NULLABLE_UNKNOWN),

    SQLSRV_TXN_READ_UNCOMMITTED = Integer(TXN_READ_UNCOMMITTED),
    SQLSRV_TXN_READ_COMMITTED = Integer(TXN_READ_COMMITTED),
    SQLSRV_TXN_REPEATABLE_READ = Integer(TXN_REPEATABLE_READ),
    SQLSRV_TXN_SNAPSHOT = Integer(TXN_SNAPSHOT),
    SQLSRV_TXN_SERIALIZABLE = Integer(TXN_SERIALIZABLE),

    SQLSRV_PHPTYPE_INT = Integer(PHPTYPE_INT),
    SQLSRV_PHPTYPE_FLOAT = Integer(PHPTYPE_FLOAT),
    SQLSRV_PHPTYPE_DATETIME = Integer(PHPTYPE_DATETIME),
    SQLSRV_PHPTYPE_NULL = Integer(PHPTYPE_NULL),

    SQLSRV_SQLTYPE_BIGINT = Integer(SQLTYPE_BIGINT),
    SQLSRV_SQLTYPE_BIT = Integer(SQLTYPE_BIT),
    SQLSRV_SQLTYPE_DATE = Integer(SQLTYPE_DATE),
    SQLSRV_SQLTYPE_DATETIME = Integer(SQLTYPE_DATETIME),
    SQLSRV_SQLTYPE_DATETIME2 = Integer(SQLTYPE_DATETIME2),
    SQLSRV_SQLTYPE_DATETIMEOFFSET = Integer(SQLTYPE_DATETIMEOFFSET),
    SQLSRV_SQLTYPE_FLOAT = Integer(SQLTYPE_FLOAT),
    SQLSRV_SQLTYPE_IMAGE = Integer(SQLTYPE_IMAGE),
    SQLSRV_SQLTYPE_INT = Integer(SQLTYPE_INT),
    SQLSRV_SQLTYPE_MONEY = Integer(SQLTYPE_MONEY),
    SQLSRV_SQLTYPE_NTEXT = Integer(SQLTYPE_NTEXT),
    SQLSRV_SQLTYPE_REAL = Integer(SQLTYPE_REAL),
    SQLSRV_SQLTYPE_SMALLDATETIME = Integer(SQLTYPE_SMALLDATETIME),
    SQLSRV_SQLTYPE_SMALLINT = Integer(SQLTYPE_SMALLINT),
    SQLSRV_SQLTYPE_SMALLMONEY = Integer(SQLTYPE_SMALLMONEY),
    SQLSRV_SQLTYPE_TEXT = Integer(SQLTYPE_TEXT),
    SQLSRV_SQLTYPE_TIME = Integer(SQLTYPE_TIME),
    SQLSRV_SQLTYPE_TIMESTAMP = Integer(SQLTYPE_TIMESTAMP),
    SQLSRV_SQLTYPE_TINYINT = Integer(SQLTYPE_TINYINT),
    SQLSRV_SQLTYPE_UDT = Integer(SQLTYPE_UDT),
    SQLSRV_SQLTYPE_UNIQUEIDENTIFIER = Integer(SQLTYPE_UNIQUEIDENTIFIER),
    SQLSRV_SQLTYPE_XML = Integer(SQLTYPE_XML),

    SQLSRV_CLIENT_BUFFER_MAX_KB_SIZE = Bytes(b"ClientBufferMaxKBSize"),
};

const fn ini(name: &'static str, default: &'static [u8]) -> IniDefinition {
    IniDefinition {
        name,
        default: Some(default),
        access: IniAccess::ALL,
        on_modify: None,
    }
}

pub const INI: &[IniDefinition] = &[
    ini("sqlsrv.WarningsReturnAsErrors", b"1"),
    ini("sqlsrv.LogSeverity", b"0"),
    ini("sqlsrv.LogSubsystems", b"0"),
    ini("sqlsrv.ClientBufferMaxKBSize", b"10240"),
    ini("sqlsrv.SetLocaleInfo", b"2"),
];

macro_rules! sqlsrv_functions {
    ($($name:ident($params:literal)),* $(,)?) => {
        &[$(FunctionDefinition {
            name: stringify!($name),
            declaration: concat!("function ", stringify!($name), "(", $params, ") {}"),
            handler: $name,
        }),*]
    };
}

pub const FUNCTIONS: &[FunctionDefinition] = sqlsrv_functions![
    sqlsrv_connect("$serverName, ?array $connectionInfo = null"),
    sqlsrv_close("$conn"),
    sqlsrv_query("$conn, $sql, ?array $params = null, ?array $options = null"),
    sqlsrv_prepare("$conn, $sql, ?array $params = null, ?array $options = null"),
    sqlsrv_execute("$stmt"),
    sqlsrv_fetch("$stmt, ?int $row = null, ?int $offset = null"),
    sqlsrv_fetch_array("$stmt, ?int $fetchType = null, ?int $row = null, ?int $offset = null"),
    sqlsrv_fetch_object(
        "$stmt, ?string $className = null, ?array $ctorParams = null, ?int $row = null, ?int $offset = null"
    ),
    sqlsrv_get_field("$stmt, int $fieldIndex, ?int $getAsType = null"),
    sqlsrv_has_rows("$stmt"),
    sqlsrv_num_fields("$stmt"),
    sqlsrv_num_rows("$stmt"),
    sqlsrv_rows_affected("$stmt"),
    sqlsrv_field_metadata("$stmt"),
    sqlsrv_next_result("$stmt"),
    sqlsrv_cancel("$stmt"),
    sqlsrv_free_stmt("$stmt"),
    sqlsrv_begin_transaction("$conn"),
    sqlsrv_commit("$conn"),
    sqlsrv_rollback("$conn"),
    sqlsrv_errors("?int $errorsOrWarnings = null"),
    sqlsrv_configure("string $setting, $value"),
    sqlsrv_get_config("string $setting"),
    sqlsrv_client_info("$conn"),
    sqlsrv_server_info("$conn"),
    sqlsrv_send_stream_data("$stmt"),
    SQLSRV_PHPTYPE_STREAM("$encoding"),
    SQLSRV_PHPTYPE_STRING("$encoding"),
    SQLSRV_SQLTYPE_BINARY("$byteCount"),
    SQLSRV_SQLTYPE_CHAR("$charCount"),
    SQLSRV_SQLTYPE_DECIMAL("$precision, $scale"),
    SQLSRV_SQLTYPE_NCHAR("$charCount"),
    SQLSRV_SQLTYPE_NUMERIC("$precision, $scale"),
    SQLSRV_SQLTYPE_NVARCHAR("$charCount"),
    SQLSRV_SQLTYPE_VARBINARY("$byteCount"),
    SQLSRV_SQLTYPE_VARCHAR("$charCount"),
];

// ---- Resource handles ---------------------------------------------------------

pub struct SqlsrvConnectionHandle {
    pub conn: TdsConnection,
}

#[derive(Clone)]
struct BoundParamSpec {
    value: Zval,
    direction: ParamDirection,
    as_binary: bool,
}

pub struct SqlsrvStatementHandle {
    pub conn: Rc<RefCell<SqlsrvConnectionHandle>>,
    pub sql: String,
    pub rewritten_sql: String,
    params: Vec<BoundParamSpec>,
    pub cursor_kind: CursorKind,
    pub query_timeout: Option<u64>,
    pub client_buffer_max_kb: i64,
    pub format_opts: FormatOptions,
    pub cursor: Option<CursorState>,
    pub closed: bool,
}

// ---- Request-state helpers ----------------------------------------------------

fn clear_errors(vm: &mut Vm) {
    vm.ext.sqlsrv_mut().last_errors.clear();
}

fn push_error(vm: &mut Vm, err: SqlsrvError) {
    vm.ext.sqlsrv_mut().last_errors.push(err);
}

fn extract_conn(vm: &mut Vm, val: &Zval) -> Option<Rc<RefCell<SqlsrvConnectionHandle>>> {
    if let Zval::Resource(r) = val.deref()
        && let ResourceKind::SqlsrvConnection(h) = &*r.kind.borrow()
    {
        if h.borrow().conn.is_closed() {
            push_error(
                vm,
                SqlsrvError::new("08003", 0, "[php-rs][SQL Server]Connection is closed"),
            );
            return None;
        }
        return Some(h.clone());
    }
    push_error(
        vm,
        SqlsrvError::new(
            "IMSSP",
            -14,
            "[php-rs][SQL Server]An invalid parameter was passed (expected SQLSRV Connection resource)",
        ),
    );
    None
}

fn extract_stmt(vm: &mut Vm, val: &Zval) -> Option<Rc<RefCell<SqlsrvStatementHandle>>> {
    if let Zval::Resource(r) = val.deref()
        && let ResourceKind::SqlsrvStatement(h) = &*r.kind.borrow()
    {
        if h.borrow().closed {
            push_error(
                vm,
                SqlsrvError::new("IMSSP", -14, "[php-rs][SQL Server]Statement has been freed"),
            );
            return None;
        }
        return Some(h.clone());
    }
    push_error(
        vm,
        SqlsrvError::new(
            "IMSSP",
            -14,
            "[php-rs][SQL Server]An invalid parameter was passed (expected SQLSRV Statement resource)",
        ),
    );
    None
}

fn parse_stmt_options(
    vm: &mut Vm,
    opts_val: Option<&ZArray>,
    default_buf_kb: i64,
) -> Result<(CursorKind, Option<u64>, i64), SqlsrvError> {
    let mut cursor = CursorKind::Forward;
    let mut timeout = None;
    let mut max_kb = default_buf_kb;

    if let Some(opts) = opts_val {
        for (k, v) in opts.iter() {
            let Key::Str(kb) = &*k else {
                continue;
            };
            let key = String::from_utf8_lossy(kb.as_bytes());
            let val = v.deref();
            match key.to_ascii_lowercase().as_str() {
                "scrollable" => {
                    let s = String::from_utf8_lossy(&vm.zval_to_bytes_silent(&val)).into_owned();
                    cursor = CursorKind::parse_str(&s).ok_or_else(|| {
                        SqlsrvError::new(
                            "IMSSP",
                            -41,
                            format!("[php-rs][SQL Server]Invalid Scrollable cursor option: {s}"),
                        )
                    })?;
                }
                "querytimeout" => {
                    let n = to_long(&val);
                    if n < 0 {
                        return Err(SqlsrvError::new(
                            "IMSSP",
                            -28,
                            "[php-rs][SQL Server]Invalid QueryTimeout value",
                        ));
                    }
                    timeout = if n == 0 { None } else { Some(n as u64) };
                }
                "clientbuffermaxkbsize" => {
                    max_kb = to_long(&val);
                }
                "sendstreamparamsatexec" => {}
                _ => {}
            }
        }
    }
    Ok((cursor, timeout, max_kb))
}

fn parse_params(params_arr: Option<&ZArray>) -> Vec<BoundParamSpec> {
    let mut out = Vec::new();
    let Some(arr) = params_arr else {
        return out;
    };
    for (_, v) in arr.iter() {
        let deref = v.deref();
        if let Zval::Arr(sub) = &deref {
            let val = sub.get_int(0).map(|x| (*x).clone()).unwrap_or(Zval::Null);
            let dir = match sub.get_int(1).map(|d| to_long(&d.deref())) {
                Some(PARAM_OUT) => ParamDirection::Out,
                Some(PARAM_INOUT) => ParamDirection::InOut,
                _ => ParamDirection::In,
            };
            let php_type = sub.get_int(2).map(|t| to_long(&t.deref())).unwrap_or(0);
            let (_, enc) = super::types::decode_phptype(php_type);
            let as_binary = enc == ENC_BINARY;
            out.push(BoundParamSpec {
                value: val,
                direction: dir,
                as_binary,
            });
        } else {
            out.push(BoundParamSpec {
                value: v.clone(),
                direction: ParamDirection::In,
                as_binary: false,
            });
        }
    }
    out
}

fn parse_scroll(row: Option<i64>, offset: Option<i64>) -> Result<ScrollDirection, SqlsrvError> {
    match row.unwrap_or(SCROLL_NEXT) {
        SCROLL_NEXT => Ok(ScrollDirection::Next),
        SCROLL_FIRST => Ok(ScrollDirection::First),
        SCROLL_LAST => Ok(ScrollDirection::Last),
        SCROLL_PRIOR => Ok(ScrollDirection::Prior),
        SCROLL_ABSOLUTE => Ok(ScrollDirection::Absolute(offset.unwrap_or(0))),
        SCROLL_RELATIVE => Ok(ScrollDirection::Relative(offset.unwrap_or(0))),
        other => Err(SqlsrvError::new(
            "IMSSP",
            -39,
            format!("[php-rs][SQL Server]Invalid scroll direction: {other}"),
        )),
    }
}

fn execute_statement_inner(
    vm: &mut Vm,
    stmt_rc: &Rc<RefCell<SqlsrvStatementHandle>>,
) -> Result<(), SqlsrvError> {
    let (conn_rc, rewritten_sql, params_spec, cursor_kind, timeout, max_kb) = {
        let s = stmt_rc.borrow();
        (
            s.conn.clone(),
            s.rewritten_sql.clone(),
            s.params.clone(),
            s.cursor_kind,
            s.query_timeout,
            s.client_buffer_max_kb,
        )
    };

    let bound: Vec<SqlParamValue> = params_spec
        .iter()
        .map(|p| {
            let _ = p.direction;
            SqlParamValue::from_zval(vm, &p.value, p.as_binary)
        })
        .collect();

    let result = conn_rc.borrow_mut().conn.execute_query_with_counts(
        &rewritten_sql,
        &bound,
        timeout,
        max_kb,
    )?;

    stmt_rc.borrow_mut().cursor = Some(CursorState::new(cursor_kind, result));
    Ok(())
}

// ---- SQLSRV PHP Functions -----------------------------------------------------

fn sqlsrv_connect(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    clear_errors(vm);
    let server = String::from_utf8_lossy(&vm.zval_to_bytes_silent(&arg(args, 0))).into_owned();
    let opts = if has_arg(args, 1) {
        match arg(args, 1) {
            Zval::Arr(a) => Some(a),
            Zval::Null => None,
            _ => {
                push_error(
                    vm,
                    SqlsrvError::new(
                        "IMSSP",
                        -14,
                        "[php-rs][SQL Server]Connection info must be an array",
                    ),
                );
                return Zval::Bool(false);
            }
        }
    } else {
        None
    };

    let cfg = match ConnectionConfig::from_sqlsrv_connect(vm, &server, opts.as_deref()) {
        Ok(mut c) => {
            c.client_buffer_max_kb_size = vm.ext.sqlsrv_mut().client_buffer_max_kb_size;
            c
        }
        Err(msg) => {
            push_error(
                vm,
                SqlsrvError::new("IMSSP", -1, format!("[php-rs][SQL Server]{msg}")),
            );
            return Zval::Bool(false);
        }
    };

    match TdsConnection::connect(cfg) {
        Ok(conn) => make_resource(
            vm,
            ResourceKind::SqlsrvConnection(Rc::new(RefCell::new(SqlsrvConnectionHandle { conn }))),
        ),
        Err(err) => {
            push_error(vm, err);
            Zval::Bool(false)
        }
    }
}

fn sqlsrv_close(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    clear_errors(vm);
    let Some(conn_rc) = extract_conn(vm, &arg(args, 0)) else {
        return Zval::Bool(false);
    };
    conn_rc.borrow_mut().conn.close();
    if let Zval::Resource(r) = arg(args, 0) {
        *r.kind.borrow_mut() = ResourceKind::Closed;
    }
    Zval::Bool(true)
}

fn sqlsrv_prepare(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    clear_errors(vm);
    let Some(conn_rc) = extract_conn(vm, &arg(args, 0)) else {
        return Zval::Bool(false);
    };
    let sql = String::from_utf8_lossy(&vm.zval_to_bytes_silent(&arg(args, 1))).into_owned();
    let params_arr = if has_arg(args, 2) {
        match arg(args, 2) {
            Zval::Arr(a) => Some(a),
            Zval::Null => None,
            _ => None,
        }
    } else {
        None
    };
    let opts_arr = if has_arg(args, 3) {
        match arg(args, 3) {
            Zval::Arr(a) => Some(a),
            Zval::Null => None,
            _ => None,
        }
    } else {
        None
    };

    let default_buf_kb = vm.ext.sqlsrv_mut().client_buffer_max_kb_size;
    let (cursor_kind, query_timeout, client_buffer_max_kb) =
        match parse_stmt_options(vm, opts_arr.as_deref(), default_buf_kb) {
            Ok(v) => v,
            Err(e) => {
                push_error(vm, e);
                return Zval::Bool(false);
            }
        };

    let (rewritten_sql, _count) = rewrite_positional_placeholders(&sql);
    let format_opts = {
        let c = &conn_rc.borrow().conn.config;
        FormatOptions::for_sqlsrv(
            c.return_dates_as_strings,
            c.format_decimals,
            c.decimal_places,
        )
    };
    let params = parse_params(params_arr.as_deref());

    make_resource(
        vm,
        ResourceKind::SqlsrvStatement(Rc::new(RefCell::new(SqlsrvStatementHandle {
            conn: conn_rc,
            sql,
            rewritten_sql,
            params,
            cursor_kind,
            query_timeout,
            client_buffer_max_kb,
            format_opts,
            cursor: None,
            closed: false,
        }))),
    )
}

fn sqlsrv_execute(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    clear_errors(vm);
    let Some(stmt_rc) = extract_stmt(vm, &arg(args, 0)) else {
        return Zval::Bool(false);
    };
    match execute_statement_inner(vm, &stmt_rc) {
        Ok(()) => Zval::Bool(true),
        Err(e) => {
            push_error(vm, e);
            Zval::Bool(false)
        }
    }
}

fn sqlsrv_query(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let stmt_zval = sqlsrv_prepare(vm, args);
    if matches!(stmt_zval, Zval::Bool(false)) {
        return Zval::Bool(false);
    }
    let Some(stmt_rc) = extract_stmt(vm, &stmt_zval) else {
        return Zval::Bool(false);
    };
    match execute_statement_inner(vm, &stmt_rc) {
        Ok(()) => stmt_zval,
        Err(e) => {
            push_error(vm, e);
            Zval::Bool(false)
        }
    }
}

fn sqlsrv_fetch(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    clear_errors(vm);
    let Some(stmt_rc) = extract_stmt(vm, &arg(args, 0)) else {
        return Zval::Bool(false);
    };
    let row_opt = if has_arg(args, 1) && !matches!(arg(args, 1), Zval::Null) {
        Some(to_long(&arg(args, 1)))
    } else {
        None
    };
    let off_opt = if has_arg(args, 2) && !matches!(arg(args, 2), Zval::Null) {
        Some(to_long(&arg(args, 2)))
    } else {
        None
    };
    let dir = match parse_scroll(row_opt, off_opt) {
        Ok(d) => d,
        Err(e) => {
            push_error(vm, e);
            return Zval::Bool(false);
        }
    };

    let mut stmt = stmt_rc.borrow_mut();
    let Some(cursor) = stmt.cursor.as_mut() else {
        return Zval::Null;
    };
    match cursor.fetch(dir) {
        Ok(Some(_)) => Zval::Bool(true),
        Ok(None) => Zval::Null,
        Err(e) => {
            push_error(vm, e);
            Zval::Bool(false)
        }
    }
}

fn sqlsrv_fetch_array(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    clear_errors(vm);
    let Some(stmt_rc) = extract_stmt(vm, &arg(args, 0)) else {
        return Zval::Bool(false);
    };
    let fetch_type = if has_arg(args, 1) && !matches!(arg(args, 1), Zval::Null) {
        to_long(&arg(args, 1))
    } else {
        FETCH_BOTH
    };
    if !matches!(fetch_type, FETCH_NUMERIC | FETCH_ASSOC | FETCH_BOTH) {
        push_error(
            vm,
            SqlsrvError::new(
                "IMSSP",
                -15,
                "[php-rs][SQL Server]An invalid fetch type was specified",
            ),
        );
        return Zval::Bool(false);
    }
    let row_opt = if has_arg(args, 2) && !matches!(arg(args, 2), Zval::Null) {
        Some(to_long(&arg(args, 2)))
    } else {
        None
    };
    let off_opt = if has_arg(args, 3) && !matches!(arg(args, 3), Zval::Null) {
        Some(to_long(&arg(args, 3)))
    } else {
        None
    };
    let dir = match parse_scroll(row_opt, off_opt) {
        Ok(d) => d,
        Err(e) => {
            push_error(vm, e);
            return Zval::Bool(false);
        }
    };

    let (row_vals, col_names, format_opts) = {
        let mut stmt = stmt_rc.borrow_mut();
        let opts = stmt.format_opts;
        let Some(cursor) = stmt.cursor.as_mut() else {
            return Zval::Null;
        };
        match cursor.fetch(dir) {
            Ok(Some(r)) => {
                let vals = r.to_vec();
                let names: Vec<String> = cursor
                    .current_set()
                    .map(|s| s.columns.iter().map(|c| c.name.clone()).collect())
                    .unwrap_or_default();
                (vals, names, opts)
            }
            Ok(None) => return Zval::Null,
            Err(e) => {
                push_error(vm, e);
                return Zval::Bool(false);
            }
        }
    };

    let mut arr = ZArray::new();
    for (idx, val) in row_vals.iter().enumerate() {
        let z = val.to_zval(vm, &format_opts);
        if fetch_type == FETCH_ASSOC || fetch_type == FETCH_BOTH {
            let name = col_names.get(idx).map(String::as_str).unwrap_or("");
            arr.set(Key::Str(ZStr::from_slice(name.as_bytes())), z.clone());
        }
        if fetch_type == FETCH_NUMERIC || fetch_type == FETCH_BOTH {
            arr.set(Key::Int(idx as i64), z);
        }
    }
    Zval::arr(arr)
}

fn sqlsrv_fetch_object(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    clear_errors(vm);
    let Some(stmt_rc) = extract_stmt(vm, &arg(args, 0)) else {
        return Zval::Bool(false);
    };
    let class_name = if has_arg(args, 1) && !matches!(arg(args, 1), Zval::Null) {
        String::from_utf8_lossy(&vm.zval_to_bytes_silent(&arg(args, 1))).into_owned()
    } else {
        "stdClass".to_string()
    };
    let ctor_params: Vec<Zval> = if has_arg(args, 2)
        && let Zval::Arr(a) = arg(args, 2)
    {
        a.iter().map(|(_, v)| v.clone()).collect()
    } else {
        Vec::new()
    };
    let row_opt = if has_arg(args, 3) && !matches!(arg(args, 3), Zval::Null) {
        Some(to_long(&arg(args, 3)))
    } else {
        None
    };
    let off_opt = if has_arg(args, 4) && !matches!(arg(args, 4), Zval::Null) {
        Some(to_long(&arg(args, 4)))
    } else {
        None
    };
    let dir = match parse_scroll(row_opt, off_opt) {
        Ok(d) => d,
        Err(e) => {
            push_error(vm, e);
            return Zval::Bool(false);
        }
    };

    let (row_vals, col_names, format_opts) = {
        let mut stmt = stmt_rc.borrow_mut();
        let opts = stmt.format_opts;
        let Some(cursor) = stmt.cursor.as_mut() else {
            return Zval::Null;
        };
        match cursor.fetch(dir) {
            Ok(Some(r)) => {
                let vals = r.to_vec();
                let names: Vec<String> = cursor
                    .current_set()
                    .map(|s| s.columns.iter().map(|c| c.name.clone()).collect())
                    .unwrap_or_default();
                (vals, names, opts)
            }
            Ok(None) => return Zval::Null,
            Err(e) => {
                push_error(vm, e);
                return Zval::Bool(false);
            }
        }
    };

    let Some(ce) = vm.find_class(class_name.as_bytes()) else {
        push_error(
            vm,
            SqlsrvError::new(
                "IMSSP",
                -22,
                format!("[php-rs][SQL Server]Class '{class_name}' not found"),
            ),
        );
        return Zval::Bool(false);
    };
    let Some(obj) = vm.instantiate(&ce) else {
        return Zval::Bool(false);
    };

    for (idx, val) in row_vals.iter().enumerate() {
        let name = col_names
            .get(idx)
            .filter(|n| !n.is_empty())
            .cloned()
            .unwrap_or_else(|| idx.to_string());
        let z = val.to_zval(vm, &format_opts);
        vm.write_property_scoped(
            &obj,
            &ZStr::from_slice(name.as_bytes()),
            z,
            Some(&ce),
            false,
        );
    }

    if let Some(ctor) = ce.methods.get(b"__construct".as_slice()).cloned() {
        vm.call_method_func(obj.clone(), ctor, ctor_params);
    }
    Zval::Obj(obj)
}

fn sqlsrv_get_field(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    clear_errors(vm);
    let Some(stmt_rc) = extract_stmt(vm, &arg(args, 0)) else {
        return Zval::Bool(false);
    };
    let field_idx = to_long(&arg(args, 1));
    if field_idx < 0 {
        push_error(
            vm,
            SqlsrvError::new(
                "IMSSP",
                -14,
                "[php-rs][SQL Server]Field index must be non-negative",
            ),
        );
        return Zval::Bool(false);
    }
    let get_as = if has_arg(args, 2) && !matches!(arg(args, 2), Zval::Null) {
        Some(to_long(&arg(args, 2)))
    } else {
        None
    };

    let (val, format_opts) = {
        let stmt = stmt_rc.borrow();
        let Some(cursor) = stmt.cursor.as_ref() else {
            push_error(
                vm,
                SqlsrvError::new(
                    "IMSSP",
                    -28,
                    "[php-rs][SQL Server]The active result for the query contains no fields",
                ),
            );
            return Zval::Bool(false);
        };
        let Some(row) = cursor.current_row() else {
            push_error(
                vm,
                SqlsrvError::new(
                    "IMSSP",
                    -28,
                    "[php-rs][SQL Server]No current row; call sqlsrv_fetch() first",
                ),
            );
            return Zval::Bool(false);
        };
        let Some(v) = row.get(field_idx as usize) else {
            push_error(
                vm,
                SqlsrvError::new(
                    "07009",
                    0,
                    format!("[php-rs][SQL Server]Invalid field index {field_idx}"),
                ),
            );
            return Zval::Bool(false);
        };
        (v.clone(), stmt.format_opts)
    };

    match get_as {
        Some(phptype) => val.to_zval_as_phptype(vm, phptype, &format_opts),
        None => val.to_zval(vm, &format_opts),
    }
}

fn sqlsrv_has_rows(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    clear_errors(vm);
    let Some(stmt_rc) = extract_stmt(vm, &arg(args, 0)) else {
        return Zval::Bool(false);
    };
    let stmt = stmt_rc.borrow();
    let has = stmt
        .cursor
        .as_ref()
        .and_then(|c| c.current_set())
        .is_some_and(|s| s.has_rows());
    Zval::Bool(has)
}

fn sqlsrv_num_fields(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    clear_errors(vm);
    let Some(stmt_rc) = extract_stmt(vm, &arg(args, 0)) else {
        return Zval::Bool(false);
    };
    let stmt = stmt_rc.borrow();
    let count = stmt
        .cursor
        .as_ref()
        .and_then(|c| c.current_set())
        .map_or(0, |s| s.columns.len() as i64);
    Zval::Long(count)
}

fn sqlsrv_num_rows(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    clear_errors(vm);
    let Some(stmt_rc) = extract_stmt(vm, &arg(args, 0)) else {
        return Zval::Bool(false);
    };
    let stmt = stmt_rc.borrow();
    if !stmt.cursor_kind.is_buffered() {
        push_error(
            vm,
            SqlsrvError::new(
                "IMSSP",
                -29,
                "[php-rs][SQL Server]sqlsrv_num_rows requires a static, keyset, or client-buffered cursor",
            ),
        );
        return Zval::Bool(false);
    }
    let count = stmt
        .cursor
        .as_ref()
        .and_then(|c| c.current_set())
        .map_or(0, |s| s.rows.len() as i64);
    Zval::Long(count)
}

fn sqlsrv_rows_affected(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    clear_errors(vm);
    let Some(stmt_rc) = extract_stmt(vm, &arg(args, 0)) else {
        return Zval::Bool(false);
    };
    let stmt = stmt_rc.borrow();
    let affected = stmt
        .cursor
        .as_ref()
        .and_then(|c| c.current_set())
        .map_or(-1, |s| s.rows_affected);
    Zval::Long(affected)
}

fn sqlsrv_field_metadata(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    clear_errors(vm);
    let Some(stmt_rc) = extract_stmt(vm, &arg(args, 0)) else {
        return Zval::Bool(false);
    };
    let stmt = stmt_rc.borrow();
    let Some(set) = stmt.cursor.as_ref().and_then(|c| c.current_set()) else {
        return Zval::Bool(false);
    };
    let mut out = ZArray::new();
    for col in &set.columns {
        out.push(Zval::arr(col.to_sqlsrv_metadata_array()));
    }
    Zval::arr(out)
}

fn sqlsrv_next_result(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    clear_errors(vm);
    let Some(stmt_rc) = extract_stmt(vm, &arg(args, 0)) else {
        return Zval::Bool(false);
    };
    let mut stmt = stmt_rc.borrow_mut();
    let Some(cursor) = stmt.cursor.as_mut() else {
        return Zval::Null;
    };
    if cursor.next_result() {
        Zval::Bool(true)
    } else {
        Zval::Null
    }
}

fn sqlsrv_cancel(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    clear_errors(vm);
    let Some(stmt_rc) = extract_stmt(vm, &arg(args, 0)) else {
        return Zval::Bool(false);
    };
    stmt_rc.borrow_mut().cursor = None;
    Zval::Bool(true)
}

fn sqlsrv_free_stmt(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    clear_errors(vm);
    let Some(stmt_rc) = extract_stmt(vm, &arg(args, 0)) else {
        return Zval::Bool(false);
    };
    {
        let mut s = stmt_rc.borrow_mut();
        s.cursor = None;
        s.closed = true;
    }
    if let Zval::Resource(r) = arg(args, 0) {
        *r.kind.borrow_mut() = ResourceKind::Closed;
    }
    Zval::Bool(true)
}

fn sqlsrv_begin_transaction(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    clear_errors(vm);
    let Some(conn_rc) = extract_conn(vm, &arg(args, 0)) else {
        return Zval::Bool(false);
    };
    match conn_rc.borrow_mut().conn.begin_transaction() {
        Ok(()) => Zval::Bool(true),
        Err(e) => {
            push_error(vm, e);
            Zval::Bool(false)
        }
    }
}

fn sqlsrv_commit(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    clear_errors(vm);
    let Some(conn_rc) = extract_conn(vm, &arg(args, 0)) else {
        return Zval::Bool(false);
    };
    match conn_rc.borrow_mut().conn.commit() {
        Ok(()) => Zval::Bool(true),
        Err(e) => {
            push_error(vm, e);
            Zval::Bool(false)
        }
    }
}

fn sqlsrv_rollback(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    clear_errors(vm);
    let Some(conn_rc) = extract_conn(vm, &arg(args, 0)) else {
        return Zval::Bool(false);
    };
    match conn_rc.borrow_mut().conn.rollback() {
        Ok(()) => Zval::Bool(true),
        Err(e) => {
            push_error(vm, e);
            Zval::Bool(false)
        }
    }
}

fn sqlsrv_errors(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let filter = if has_arg(args, 0) && !matches!(arg(args, 0), Zval::Null) {
        to_long(&arg(args, 0))
    } else {
        ERR_ALL
    };

    let matched: Vec<ZArray> = vm
        .ext
        .sqlsrv_mut()
        .last_errors
        .iter()
        .filter(|e| match filter {
            ERR_ERRORS => !e.is_warning,
            ERR_WARNINGS => e.is_warning,
            _ => true,
        })
        .map(SqlsrvError::to_php_array)
        .collect();

    if matched.is_empty() {
        Zval::Null
    } else {
        let mut out = ZArray::new();
        for item in matched {
            out.push(Zval::arr(item));
        }
        Zval::arr(out)
    }
}

fn sqlsrv_configure(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    clear_errors(vm);
    let setting = String::from_utf8_lossy(&vm.zval_to_bytes_silent(&arg(args, 0))).into_owned();
    let val = arg(args, 1);
    match setting.to_ascii_lowercase().as_str() {
        "warningsreturnaserrors" => {
            vm.ext.sqlsrv_mut().warnings_return_as_errors = truthy(&val);
            Zval::Bool(true)
        }
        "logseverity" => {
            vm.ext.sqlsrv_mut().log_severity = to_long(&val);
            Zval::Bool(true)
        }
        "logsubsystems" => {
            vm.ext.sqlsrv_mut().log_subsystems = to_long(&val);
            Zval::Bool(true)
        }
        "clientbuffermaxkbsize" => {
            let n = to_long(&val);
            if n < 0 {
                push_error(
                    vm,
                    SqlsrvError::new(
                        "IMSSP",
                        -47,
                        "[php-rs][SQL Server]ClientBufferMaxKBSize must be a non-negative integer",
                    ),
                );
                return Zval::Bool(false);
            }
            vm.ext.sqlsrv_mut().client_buffer_max_kb_size = n;
            Zval::Bool(true)
        }
        _ => {
            push_error(
                vm,
                SqlsrvError::new(
                    "IMSSP",
                    -24,
                    format!("[php-rs][SQL Server]Invalid configuration setting '{setting}'"),
                ),
            );
            Zval::Bool(false)
        }
    }
}

fn sqlsrv_get_config(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    clear_errors(vm);
    let setting = String::from_utf8_lossy(&vm.zval_to_bytes_silent(&arg(args, 0))).into_owned();
    match setting.to_ascii_lowercase().as_str() {
        "warningsreturnaserrors" => {
            Zval::Long(i64::from(vm.ext.sqlsrv_mut().warnings_return_as_errors))
        }
        "logseverity" => Zval::Long(vm.ext.sqlsrv_mut().log_severity),
        "logsubsystems" => Zval::Long(vm.ext.sqlsrv_mut().log_subsystems),
        "clientbuffermaxkbsize" => Zval::Long(vm.ext.sqlsrv_mut().client_buffer_max_kb_size),
        _ => {
            push_error(
                vm,
                SqlsrvError::new(
                    "IMSSP",
                    -24,
                    format!("[php-rs][SQL Server]Invalid configuration setting '{setting}'"),
                ),
            );
            Zval::Bool(false)
        }
    }
}

fn sqlsrv_client_info(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    clear_errors(vm);
    let Some(_conn_rc) = extract_conn(vm, &arg(args, 0)) else {
        return Zval::Bool(false);
    };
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
    Zval::arr(arr)
}

fn sqlsrv_server_info(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    clear_errors(vm);
    let Some(conn_rc) = extract_conn(vm, &arg(args, 0)) else {
        return Zval::Bool(false);
    };
    match conn_rc.borrow_mut().conn.server_info() {
        Ok(info) => {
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
            Zval::arr(arr)
        }
        Err(e) => {
            push_error(vm, e);
            Zval::Bool(false)
        }
    }
}

fn sqlsrv_send_stream_data(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    clear_errors(vm);
    let Some(_stmt_rc) = extract_stmt(vm, &arg(args, 0)) else {
        return Zval::Bool(false);
    };
    // Stream params are sent at execute time; returning false indicates no more stream data.
    Zval::Bool(false)
}

// ---- SQLSRV_PHPTYPE_* / SQLSRV_SQLTYPE_* helper functions ---------------------

fn parse_encoding_arg(vm: &mut Vm, val: &Zval) -> i64 {
    match val.deref() {
        Zval::Long(n) => n,
        _ => {
            let s = String::from_utf8_lossy(&vm.zval_to_bytes_silent(val)).to_ascii_lowercase();
            match s.as_str() {
                "binary" => ENC_BINARY,
                "utf-8" | "utf8" => ENC_UTF8,
                _ => ENC_CHAR,
            }
        }
    }
}

#[allow(non_snake_case)]
fn SQLSRV_PHPTYPE_STREAM(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let enc = parse_encoding_arg(vm, &arg(args, 0));
    Zval::Long(encode_phptype(PHPTYPE_STREAM_BASE, enc))
}

#[allow(non_snake_case)]
fn SQLSRV_PHPTYPE_STRING(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let enc = parse_encoding_arg(vm, &arg(args, 0));
    Zval::Long(encode_phptype(PHPTYPE_STRING_BASE, enc))
}

fn parse_size_arg(vm: &mut Vm, val: &Zval) -> i64 {
    match val.deref() {
        Zval::Long(n) => n,
        _ => {
            let bytes = vm.zval_to_bytes_silent(val);
            let s = String::from_utf8_lossy(&bytes);
            if s.eq_ignore_ascii_case("max") {
                0
            } else {
                s.trim().parse().unwrap_or(0)
            }
        }
    }
}

#[allow(non_snake_case)]
fn SQLSRV_SQLTYPE_BINARY(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    Zval::Long(encode_sqltype(
        SQLTYPE_BINARY,
        parse_size_arg(vm, &arg(args, 0)),
        0,
    ))
}

#[allow(non_snake_case)]
fn SQLSRV_SQLTYPE_CHAR(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    Zval::Long(encode_sqltype(
        SQLTYPE_CHAR,
        parse_size_arg(vm, &arg(args, 0)),
        0,
    ))
}

#[allow(non_snake_case)]
fn SQLSRV_SQLTYPE_DECIMAL(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let prec = to_long(&arg(args, 0));
    let scale = to_long(&arg(args, 1));
    Zval::Long(encode_sqltype(SQLTYPE_DECIMAL, prec, scale))
}

#[allow(non_snake_case)]
fn SQLSRV_SQLTYPE_NCHAR(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    Zval::Long(encode_sqltype(
        SQLTYPE_NCHAR,
        parse_size_arg(vm, &arg(args, 0)),
        0,
    ))
}

#[allow(non_snake_case)]
fn SQLSRV_SQLTYPE_NUMERIC(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let prec = to_long(&arg(args, 0));
    let scale = to_long(&arg(args, 1));
    Zval::Long(encode_sqltype(SQLTYPE_NUMERIC, prec, scale))
}

#[allow(non_snake_case)]
fn SQLSRV_SQLTYPE_NVARCHAR(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    Zval::Long(encode_sqltype(
        SQLTYPE_NVARCHAR,
        parse_size_arg(vm, &arg(args, 0)),
        0,
    ))
}

#[allow(non_snake_case)]
fn SQLSRV_SQLTYPE_VARBINARY(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    Zval::Long(encode_sqltype(
        SQLTYPE_VARBINARY,
        parse_size_arg(vm, &arg(args, 0)),
        0,
    ))
}

#[allow(non_snake_case)]
fn SQLSRV_SQLTYPE_VARCHAR(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    Zval::Long(encode_sqltype(
        SQLTYPE_VARCHAR,
        parse_size_arg(vm, &arg(args, 0)),
        0,
    ))
}
