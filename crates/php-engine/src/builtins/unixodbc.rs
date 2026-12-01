//! Shared unixODBC FFI and connection-string quoting helpers.
//!
//! Linked against Homebrew's `libodbc.2.dylib` (the same library the reference
//! PHP uses). The `php_odbc_connstr_*` helpers mirror `main/php_odbc_utils.c`
//! and are shared by ext/odbc and ext/pdo_odbc.

#![allow(non_camel_case_types, non_snake_case, dead_code)]

use std::os::raw::{c_short, c_ushort, c_void};

pub type SQLSMALLINT = c_short;
pub type SQLUSMALLINT = c_ushort;
pub type SQLRETURN = SQLSMALLINT;
pub type SQLINTEGER = i32;
pub type SQLUINTEGER = u32;
pub type SQLLEN = isize;
pub type SQLULEN = usize;
pub type SQLHANDLE = *mut c_void;
pub type SQLHENV = SQLHANDLE;
pub type SQLHDBC = SQLHANDLE;
pub type SQLHSTMT = SQLHANDLE;
pub type SQLHWND = *mut c_void;
pub type SQLCHAR = u8;
pub type SQLPOINTER = *mut c_void;

pub const SQL_SUCCESS: SQLRETURN = 0;
pub const SQL_SUCCESS_WITH_INFO: SQLRETURN = 1;
pub const SQL_NO_DATA: SQLRETURN = 100;
pub const SQL_NO_DATA_FOUND: SQLRETURN = 100;
pub const SQL_ERROR: SQLRETURN = -1;
pub const SQL_INVALID_HANDLE: SQLRETURN = -2;

pub const SQL_HANDLE_ENV: SQLSMALLINT = 1;
pub const SQL_HANDLE_DBC: SQLSMALLINT = 2;
pub const SQL_HANDLE_STMT: SQLSMALLINT = 3;
pub const SQL_NULL_HANDLE: SQLHANDLE = std::ptr::null_mut();
pub const SQL_NULL_HENV: SQLHENV = std::ptr::null_mut();
pub const SQL_NULL_HDBC: SQLHDBC = std::ptr::null_mut();
pub const SQL_NULL_HSTMT: SQLHSTMT = std::ptr::null_mut();

pub const SQL_NTS: SQLSMALLINT = -3;
pub const SQL_DRIVER_NOPROMPT: SQLUSMALLINT = 0;
pub const SQL_ATTR_ODBC_VERSION: SQLINTEGER = 200;
pub const SQL_OV_ODBC3: SQLINTEGER = 3;
pub const SQL_ATTR_AUTOCOMMIT: SQLINTEGER = 102;
pub const SQL_AUTOCOMMIT_ON: SQLUINTEGER = 1;
pub const SQL_AUTOCOMMIT_OFF: SQLUINTEGER = 0;
pub const SQL_ODBC_CURSORS: SQLINTEGER = 110;
pub const SQL_ATTR_ODBC_CURSORS: SQLINTEGER = SQL_ODBC_CURSORS;
pub const SQL_CUR_USE_IF_NEEDED: SQLULEN = 0;
pub const SQL_CUR_USE_ODBC: SQLULEN = 1;
pub const SQL_CUR_USE_DRIVER: SQLULEN = 2;
pub const SQL_CUR_DEFAULT: i64 = SQL_CUR_USE_DRIVER as i64;

pub const SQL_FETCH_NEXT: SQLSMALLINT = 1;
pub const SQL_FETCH_FIRST: SQLSMALLINT = 2;
pub const SQL_FETCH_ABSOLUTE: SQLUSMALLINT = 5;
pub const SQL_C_CHAR: SQLSMALLINT = 1;
pub const SQL_C_BINARY: SQLSMALLINT = -2;
pub const SQL_NULL_DATA: SQLLEN = -1;
pub const SQL_NO_TOTAL: SQLLEN = -4;
pub const SQL_IS_INTEGER: SQLINTEGER = -6;

pub const SQL_CHAR: SQLSMALLINT = 1;
pub const SQL_NUMERIC: SQLSMALLINT = 2;
pub const SQL_DECIMAL: SQLSMALLINT = 3;
pub const SQL_INTEGER: SQLSMALLINT = 4;
pub const SQL_SMALLINT: SQLSMALLINT = 5;
pub const SQL_FLOAT: SQLSMALLINT = 6;
pub const SQL_REAL: SQLSMALLINT = 7;
pub const SQL_DOUBLE: SQLSMALLINT = 8;
pub const SQL_DATE: SQLSMALLINT = 9;
pub const SQL_TIME: SQLSMALLINT = 10;
pub const SQL_TIMESTAMP: SQLSMALLINT = 11;
pub const SQL_VARCHAR: SQLSMALLINT = 12;
pub const SQL_LONGVARCHAR: SQLSMALLINT = -1;
pub const SQL_BINARY: SQLSMALLINT = -2;
pub const SQL_VARBINARY: SQLSMALLINT = -3;
pub const SQL_LONGVARBINARY: SQLSMALLINT = -4;
pub const SQL_BIGINT: SQLSMALLINT = -5;
pub const SQL_TINYINT: SQLSMALLINT = -6;
pub const SQL_BIT: SQLSMALLINT = -7;
pub const SQL_WCHAR: SQLSMALLINT = -8;
pub const SQL_WVARCHAR: SQLSMALLINT = -9;
pub const SQL_WLONGVARCHAR: SQLSMALLINT = -10;
pub const SQL_TYPE_DATE: SQLSMALLINT = 91;
pub const SQL_TYPE_TIME: SQLSMALLINT = 92;
pub const SQL_TYPE_TIMESTAMP: SQLSMALLINT = 93;

pub const SQL_COMMIT: SQLSMALLINT = 0;
pub const SQL_ROLLBACK: SQLSMALLINT = 1;
pub const SQL_ATTR_CURSOR_TYPE: SQLINTEGER = 6;
pub const SQL_CURSOR_FORWARD_ONLY: SQLULEN = 0;
pub const SQL_CURSOR_KEYSET_DRIVEN: SQLULEN = 1;
pub const SQL_CURSOR_DYNAMIC: SQLULEN = 2;
pub const SQL_CURSOR_STATIC: SQLULEN = 3;
pub const SQL_FD_FETCH_ABSOLUTE: SQLUINTEGER = 0x0000_0010;
pub const SQL_FETCH_DIRECTION: SQLUSMALLINT = 8;
pub const SQL_DESC_NAME: SQLSMALLINT = 1011;
pub const SQL_COLUMN_TYPE: SQLUSMALLINT = 2;
pub const SQL_COLUMN_DISPLAY_SIZE: SQLUSMALLINT = 6;
pub const SQL_DESC_OCTET_LENGTH: SQLSMALLINT = 1013;
pub const SQL_CLOSE: SQLUSMALLINT = 0;
pub const SQL_DROP: SQLUSMALLINT = 1;
pub const SQL_UNBIND: SQLUSMALLINT = 2;
pub const SQL_RESET_PARAMS: SQLUSMALLINT = 3;
pub const SQL_ATTR_CONNECTION_DEAD: SQLINTEGER = 1209;
pub const SQL_CD_TRUE: SQLUINTEGER = 1;
pub const SQL_CD_FALSE: SQLUINTEGER = 0;
pub const SQL_DATA_SOURCE_READ_ONLY: SQLUSMALLINT = 25;
pub const SQL_MAX_MESSAGE_LENGTH: usize = 512;
pub const SQL_PARAM_INPUT: SQLSMALLINT = 1;
pub const SQL_PARAM_INPUT_OUTPUT: SQLSMALLINT = 2;
pub const SQL_PARAM_OUTPUT: SQLSMALLINT = 4;
pub const SQL_CONCURRENCY: SQLINTEGER = 7;
pub const SQL_CONCUR_READ_ONLY: SQLULEN = 1;
pub const SQL_CONCUR_LOCK: SQLULEN = 2;
pub const SQL_CONCUR_ROWVER: SQLULEN = 3;
pub const SQL_CONCUR_VALUES: SQLULEN = 4;
pub const SQL_CURSOR_TYPE: SQLINTEGER = 6;
pub const SQL_KEYSET_SIZE: SQLINTEGER = 8;
pub const SQL_BEST_ROWID: SQLSMALLINT = 1;
pub const SQL_ROWVER: SQLSMALLINT = 2;
pub const SQL_SCOPE_CURROW: SQLSMALLINT = 0;
pub const SQL_SCOPE_TRANSACTION: SQLSMALLINT = 1;
pub const SQL_SCOPE_SESSION: SQLSMALLINT = 2;
pub const SQL_NO_NULLS: SQLSMALLINT = 0;
pub const SQL_NULLABLE: SQLSMALLINT = 1;
pub const SQL_INDEX_UNIQUE: SQLUSMALLINT = 0;
pub const SQL_INDEX_ALL: SQLUSMALLINT = 1;
pub const SQL_ENSURE: SQLUSMALLINT = 1;
pub const SQL_QUICK: SQLUSMALLINT = 0;

#[inline]
pub fn succeeded(rc: SQLRETURN) -> bool {
    rc == SQL_SUCCESS || rc == SQL_SUCCESS_WITH_INFO
}

unsafe extern "C" {
    pub fn SQLAllocHandle(
        handle_type: SQLSMALLINT,
        input: SQLHANDLE,
        output: *mut SQLHANDLE,
    ) -> SQLRETURN;
    pub fn SQLAllocEnv(henv: *mut SQLHENV) -> SQLRETURN;
    pub fn SQLAllocConnect(henv: SQLHENV, hdbc: *mut SQLHDBC) -> SQLRETURN;
    pub fn SQLFreeHandle(handle_type: SQLSMALLINT, handle: SQLHANDLE) -> SQLRETURN;
    pub fn SQLFreeEnv(henv: SQLHENV) -> SQLRETURN;
    pub fn SQLFreeConnect(hdbc: SQLHDBC) -> SQLRETURN;
    pub fn SQLFreeStmt(stmt: SQLHSTMT, option: SQLUSMALLINT) -> SQLRETURN;
    pub fn SQLSetEnvAttr(
        henv: SQLHENV,
        attribute: SQLINTEGER,
        value: SQLPOINTER,
        string_length: SQLINTEGER,
    ) -> SQLRETURN;
    pub fn SQLSetConnectAttr(
        hdbc: SQLHDBC,
        attribute: SQLINTEGER,
        value: SQLPOINTER,
        string_length: SQLINTEGER,
    ) -> SQLRETURN;
    pub fn SQLGetConnectAttr(
        hdbc: SQLHDBC,
        attribute: SQLINTEGER,
        value: SQLPOINTER,
        buffer_length: SQLINTEGER,
        string_length: *mut SQLINTEGER,
    ) -> SQLRETURN;
    pub fn SQLSetStmtAttr(
        stmt: SQLHSTMT,
        attribute: SQLINTEGER,
        value: SQLPOINTER,
        string_length: SQLINTEGER,
    ) -> SQLRETURN;
    pub fn SQLConnect(
        hdbc: SQLHDBC,
        server: *const SQLCHAR,
        server_len: SQLSMALLINT,
        user: *const SQLCHAR,
        user_len: SQLSMALLINT,
        auth: *const SQLCHAR,
        auth_len: SQLSMALLINT,
    ) -> SQLRETURN;
    pub fn SQLDriverConnect(
        hdbc: SQLHDBC,
        hwnd: SQLHWND,
        in_conn: *const SQLCHAR,
        in_len: SQLSMALLINT,
        out_conn: *mut SQLCHAR,
        out_max: SQLSMALLINT,
        out_len: *mut SQLSMALLINT,
        driver_completion: SQLUSMALLINT,
    ) -> SQLRETURN;
    pub fn SQLDisconnect(hdbc: SQLHDBC) -> SQLRETURN;
    pub fn SQLGetInfo(
        hdbc: SQLHDBC,
        info_type: SQLUSMALLINT,
        info_value: SQLPOINTER,
        buffer_length: SQLSMALLINT,
        string_length: *mut SQLSMALLINT,
    ) -> SQLRETURN;
    pub fn SQLExecDirect(stmt: SQLHSTMT, sql: *const SQLCHAR, sql_len: SQLINTEGER) -> SQLRETURN;
    pub fn SQLPrepare(stmt: SQLHSTMT, sql: *const SQLCHAR, sql_len: SQLINTEGER) -> SQLRETURN;
    pub fn SQLExecute(stmt: SQLHSTMT) -> SQLRETURN;
    pub fn SQLNumResultCols(stmt: SQLHSTMT, count: *mut SQLSMALLINT) -> SQLRETURN;
    pub fn SQLNumParams(stmt: SQLHSTMT, count: *mut SQLSMALLINT) -> SQLRETURN;
    pub fn SQLRowCount(stmt: SQLHSTMT, count: *mut SQLLEN) -> SQLRETURN;
    pub fn SQLFetch(stmt: SQLHSTMT) -> SQLRETURN;
    pub fn SQLExtendedFetch(
        stmt: SQLHSTMT,
        fetch_type: SQLUSMALLINT,
        row: SQLLEN,
        row_count: *mut SQLULEN,
        row_status: *mut SQLUSMALLINT,
    ) -> SQLRETURN;
    pub fn SQLGetData(
        stmt: SQLHSTMT,
        col: SQLUSMALLINT,
        target_type: SQLSMALLINT,
        target: SQLPOINTER,
        buffer_length: SQLLEN,
        strlen_or_ind: *mut SQLLEN,
    ) -> SQLRETURN;
    pub fn SQLBindCol(
        stmt: SQLHSTMT,
        col: SQLUSMALLINT,
        target_type: SQLSMALLINT,
        target: SQLPOINTER,
        buffer_length: SQLLEN,
        strlen_or_ind: *mut SQLLEN,
    ) -> SQLRETURN;
    pub fn SQLColAttribute(
        stmt: SQLHSTMT,
        col: SQLUSMALLINT,
        field_id: SQLUSMALLINT,
        character_attr: SQLPOINTER,
        buffer_length: SQLSMALLINT,
        string_length: *mut SQLSMALLINT,
        numeric_attr: *mut SQLLEN,
    ) -> SQLRETURN;
    pub fn SQLError(
        henv: SQLHENV,
        hdbc: SQLHDBC,
        stmt: SQLHSTMT,
        sqlstate: *mut SQLCHAR,
        native_error: *mut SQLINTEGER,
        message: *mut SQLCHAR,
        message_max: SQLSMALLINT,
        message_len: *mut SQLSMALLINT,
    ) -> SQLRETURN;
    pub fn SQLTransact(henv: SQLHENV, hdbc: SQLHDBC, completion: SQLUSMALLINT) -> SQLRETURN;
    pub fn SQLMoreResults(stmt: SQLHSTMT) -> SQLRETURN;
    pub fn SQLBindParameter(
        stmt: SQLHSTMT,
        param: SQLUSMALLINT,
        input_output: SQLSMALLINT,
        value_type: SQLSMALLINT,
        param_type: SQLSMALLINT,
        column_size: SQLULEN,
        decimal_digits: SQLSMALLINT,
        param_value: SQLPOINTER,
        buffer_length: SQLLEN,
        strlen_or_ind: *mut SQLLEN,
    ) -> SQLRETURN;
    pub fn SQLDescribeParam(
        stmt: SQLHSTMT,
        param: SQLUSMALLINT,
        data_type: *mut SQLSMALLINT,
        param_size: *mut SQLULEN,
        decimal_digits: *mut SQLSMALLINT,
        nullable: *mut SQLSMALLINT,
    ) -> SQLRETURN;
    pub fn SQLTables(
        stmt: SQLHSTMT,
        catalog: *mut SQLCHAR,
        catalog_len: SQLSMALLINT,
        schema: *mut SQLCHAR,
        schema_len: SQLSMALLINT,
        table: *mut SQLCHAR,
        table_len: SQLSMALLINT,
        table_type: *mut SQLCHAR,
        table_type_len: SQLSMALLINT,
    ) -> SQLRETURN;
    pub fn SQLColumns(
        stmt: SQLHSTMT,
        catalog: *mut SQLCHAR,
        catalog_len: SQLSMALLINT,
        schema: *mut SQLCHAR,
        schema_len: SQLSMALLINT,
        table: *mut SQLCHAR,
        table_len: SQLSMALLINT,
        column: *mut SQLCHAR,
        column_len: SQLSMALLINT,
    ) -> SQLRETURN;
    pub fn SQLPrimaryKeys(
        stmt: SQLHSTMT,
        catalog: *mut SQLCHAR,
        catalog_len: SQLSMALLINT,
        schema: *mut SQLCHAR,
        schema_len: SQLSMALLINT,
        table: *mut SQLCHAR,
        table_len: SQLSMALLINT,
    ) -> SQLRETURN;
    pub fn SQLForeignKeys(
        stmt: SQLHSTMT,
        pk_catalog: *mut SQLCHAR,
        pk_catalog_len: SQLSMALLINT,
        pk_schema: *mut SQLCHAR,
        pk_schema_len: SQLSMALLINT,
        pk_table: *mut SQLCHAR,
        pk_table_len: SQLSMALLINT,
        fk_catalog: *mut SQLCHAR,
        fk_catalog_len: SQLSMALLINT,
        fk_schema: *mut SQLCHAR,
        fk_schema_len: SQLSMALLINT,
        fk_table: *mut SQLCHAR,
        fk_table_len: SQLSMALLINT,
    ) -> SQLRETURN;
    pub fn SQLProcedures(
        stmt: SQLHSTMT,
        catalog: *mut SQLCHAR,
        catalog_len: SQLSMALLINT,
        schema: *mut SQLCHAR,
        schema_len: SQLSMALLINT,
        proc: *mut SQLCHAR,
        proc_len: SQLSMALLINT,
    ) -> SQLRETURN;
    pub fn SQLProcedureColumns(
        stmt: SQLHSTMT,
        catalog: *mut SQLCHAR,
        catalog_len: SQLSMALLINT,
        schema: *mut SQLCHAR,
        schema_len: SQLSMALLINT,
        proc: *mut SQLCHAR,
        proc_len: SQLSMALLINT,
        column: *mut SQLCHAR,
        column_len: SQLSMALLINT,
    ) -> SQLRETURN;
    pub fn SQLSpecialColumns(
        stmt: SQLHSTMT,
        identifier_type: SQLUSMALLINT,
        catalog: *mut SQLCHAR,
        catalog_len: SQLSMALLINT,
        schema: *mut SQLCHAR,
        schema_len: SQLSMALLINT,
        table: *mut SQLCHAR,
        table_len: SQLSMALLINT,
        scope: SQLUSMALLINT,
        nullable: SQLUSMALLINT,
    ) -> SQLRETURN;
    pub fn SQLStatistics(
        stmt: SQLHSTMT,
        catalog: *mut SQLCHAR,
        catalog_len: SQLSMALLINT,
        schema: *mut SQLCHAR,
        schema_len: SQLSMALLINT,
        table: *mut SQLCHAR,
        table_len: SQLSMALLINT,
        unique: SQLUSMALLINT,
        reserved: SQLUSMALLINT,
    ) -> SQLRETURN;
    pub fn SQLTablePrivileges(
        stmt: SQLHSTMT,
        catalog: *mut SQLCHAR,
        catalog_len: SQLSMALLINT,
        schema: *mut SQLCHAR,
        schema_len: SQLSMALLINT,
        table: *mut SQLCHAR,
        table_len: SQLSMALLINT,
    ) -> SQLRETURN;
    pub fn SQLColumnPrivileges(
        stmt: SQLHSTMT,
        catalog: *mut SQLCHAR,
        catalog_len: SQLSMALLINT,
        schema: *mut SQLCHAR,
        schema_len: SQLSMALLINT,
        table: *mut SQLCHAR,
        table_len: SQLSMALLINT,
        column: *mut SQLCHAR,
        column_len: SQLSMALLINT,
    ) -> SQLRETURN;
    pub fn SQLGetTypeInfo(stmt: SQLHSTMT, data_type: SQLSMALLINT) -> SQLRETURN;
    pub fn SQLDataSources(
        henv: SQLHENV,
        direction: SQLUSMALLINT,
        server_name: *mut SQLCHAR,
        buffer_length1: SQLSMALLINT,
        name_length1: *mut SQLSMALLINT,
        description: *mut SQLCHAR,
        buffer_length2: SQLSMALLINT,
        name_length2: *mut SQLSMALLINT,
    ) -> SQLRETURN;
}

/// `php_odbc_connstr_is_quoted` (main/php_odbc_utils.c).
pub fn connstr_is_quoted(s: &[u8]) -> bool {
    if s.first() != Some(&b'{') {
        return false;
    }
    let mut i = 0;
    while i < s.len() {
        if s[i] == b'}' {
            if i + 1 < s.len() && s[i + 1] == b'}' {
                i += 2;
                continue;
            }
            return i + 1 == s.len();
        }
        i += 1;
    }
    false
}

/// `php_odbc_connstr_should_quote`.
pub fn connstr_should_quote(s: &[u8]) -> bool {
    s.iter().any(|&c| b"[]{}(),;?*=!@ ".contains(&c))
}

/// `php_odbc_connstr_estimate_quote_length`.
pub fn connstr_estimate_quote_length(s: &[u8]) -> usize {
    s.len() * 2 + 3
}

/// `php_odbc_connstr_quote`: wrap in `{...}` and double every `}`.
pub fn connstr_quote(s: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(connstr_estimate_quote_length(s));
    out.push(b'{');
    for &c in s {
        if c == b'}' {
            out.push(b'}');
        }
        out.push(c);
    }
    out.push(b'}');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utils_fixtures_match_odbc_utils_phpt() {
        let cases: &[(&[u8], bool, bool, &[u8])] = &[
            (b"foo}bar", false, true, b"{foo}}bar}"),
            (b"{foo}bar}", false, true, b"{{foo}}bar}}}"),
            (b"{foo}}bar}", true, true, b"{{foo}}}}bar}}}"),
            (b"foobar", false, false, b"{foobar}"),
            (b"{foobar}", true, true, b"{{foobar}}}"),
            (b"  foobar  ", false, true, b"{  foobar  }"),
        ];
        for &(input, quoted, should, expected) in cases {
            assert_eq!(connstr_is_quoted(input), quoted, "is_quoted {:?}", input);
            assert_eq!(
                connstr_should_quote(input),
                should,
                "should_quote {:?}",
                input
            );
            assert_eq!(connstr_quote(input), expected, "quote {:?}", input);
        }
    }
}
