//! SQL Server diagnostic and error types shared by `ext/sqlsrv` and `ext/pdo_sqlsrv`.

#![forbid(unsafe_code)]

use crate::array::{Key, ZArray};
use crate::zval::{ZStr, Zval};

/// One diagnostic record matching `msphpsql` error/warning entries.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SqlsrvError {
    pub sqlstate: String,
    pub code: i64,
    pub message: String,
    pub is_warning: bool,
}

impl SqlsrvError {
    pub fn new(sqlstate: impl Into<String>, code: i64, message: impl Into<String>) -> Self {
        Self {
            sqlstate: sqlstate.into(),
            code,
            message: message.into(),
            is_warning: false,
        }
    }

    pub fn warning(sqlstate: impl Into<String>, code: i64, message: impl Into<String>) -> Self {
        Self {
            sqlstate: sqlstate.into(),
            code,
            message: message.into(),
            is_warning: true,
        }
    }

    pub fn from_tiberius(err: &tiberius::error::Error) -> Self {
        match err {
            tiberius::error::Error::Server(token) => {
                let code = i64::from(token.code());
                let sqlstate = sqlstate_for_server_code(code);
                let msg = format!("[php-rs][SQL Server]{}", token.message());
                // SQL Server severity <= 10 are informational messages / warnings.
                let is_warning = token.class() <= 10;
                Self {
                    sqlstate: sqlstate.to_string(),
                    code,
                    message: msg,
                    is_warning,
                }
            }
            tiberius::error::Error::Io { kind, message } => Self::new(
                "08001",
                0,
                format!("[php-rs][SQL Server]Connection I/O error ({kind:?}): {message}"),
            ),
            tiberius::error::Error::Tls(msg) => {
                Self::new("08001", 0, format!("[php-rs][SQL Server]TLS error: {msg}"))
            }
            tiberius::error::Error::Protocol(msg) => Self::new(
                "HY000",
                0,
                format!("[php-rs][SQL Server]Protocol error: {msg}"),
            ),
            tiberius::error::Error::Encoding(msg) => Self::new(
                "IMSSP",
                -1,
                format!("[php-rs][SQL Server]Encoding error: {msg}"),
            ),
            tiberius::error::Error::Conversion(msg) => Self::new(
                "22003",
                0,
                format!("[php-rs][SQL Server]Conversion error: {msg}"),
            ),
            other => Self::new("HY000", 0, format!("[php-rs][SQL Server]{other}")),
        }
    }

    /// Format as `sqlsrv_errors()` entry with both numeric and named keys.
    pub fn to_php_array(&self) -> ZArray {
        let mut arr = ZArray::new();
        arr.set(Key::Int(0), Zval::from(self.sqlstate.as_str()));
        arr.set(
            Key::Str(ZStr::from_slice(b"SQLSTATE")),
            Zval::from(self.sqlstate.as_str()),
        );
        arr.set(Key::Int(1), Zval::Long(self.code));
        arr.set(Key::Str(ZStr::from_slice(b"code")), Zval::Long(self.code));
        arr.set(Key::Int(2), Zval::from(self.message.as_str()));
        arr.set(
            Key::Str(ZStr::from_slice(b"message")),
            Zval::from(self.message.as_str()),
        );
        arr
    }
}

/// Map common SQL Server native error numbers to standard ODBC/ANSI SQLSTATEs.
pub fn sqlstate_for_server_code(code: i64) -> &'static str {
    match code {
        // Login failed / permission / auth
        18456 | 18452 | 4060 => "28000",
        // Syntax error / invalid object or column name
        102 | 156 | 207 | 208 => "42S02",
        // Duplicate key / unique constraint / primary key violation
        2601 | 2627 => "23000",
        // Foreign key / check constraint / NULL insert violation
        515 | 547 => "23000",
        // Divide by zero
        8134 => "22012",
        // Arithmetic overflow / string truncation
        8115 | 8152 | 2628 => "22001",
        // Conversion failed
        245 | 241 | 242 => "22018",
        // Deadlock victim
        1205 => "40001",
        // Lock request timeout
        1222 => "HYT00",
        // Transaction count mismatch / no active transaction
        3902 | 3903 | 266 => "25000",
        // General server error
        _ => "42000",
    }
}
