//! Synchronous TDS client bridge over `tiberius` + `crate::net::block_on`.

#![forbid(unsafe_code)]

use std::time::Duration;

use futures_util::StreamExt;
use tiberius::{Client, Query, QueryItem};
use tokio::net::TcpStream;
use tokio_util::compat::{Compat, TokioAsyncWriteCompatExt};

use super::config::{ConnectionConfig, CursorKind};
use super::errors::SqlsrvError;
use super::types::{ColumnMeta, SqlParamValue, SqlValue};

/// Scroll directions matching `SQLSRV_SCROLL_*` and `PDO::FETCH_ORI_*`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScrollDirection {
    Next,
    Prior,
    First,
    Last,
    Absolute(i64),
    Relative(i64),
}

/// One materialized result set from a TDS query/batch.
#[derive(Clone, Debug, Default)]
pub struct ResultSet {
    pub columns: Vec<ColumnMeta>,
    pub rows: Vec<Vec<SqlValue>>,
    pub rows_affected: i64,
}

impl ResultSet {
    pub fn has_columns(&self) -> bool {
        !self.columns.is_empty()
    }

    pub fn has_rows(&self) -> bool {
        !self.rows.is_empty()
    }
}

/// All result sets returned by one query execution.
#[derive(Clone, Debug, Default)]
pub struct QueryResult {
    pub sets: Vec<ResultSet>,
}

/// Stateful cursor over a `QueryResult`.
#[derive(Clone, Debug)]
pub struct CursorState {
    pub cursor_kind: CursorKind,
    pub result: QueryResult,
    pub set_index: usize,
    /// `None` before first fetch; `Some(idx)` for current row index; `Some(rows.len())` past end.
    pub row_pos: Option<usize>,
}

impl CursorState {
    pub fn new(cursor_kind: CursorKind, result: QueryResult) -> Self {
        Self {
            cursor_kind,
            result,
            set_index: 0,
            row_pos: None,
        }
    }

    pub fn current_set(&self) -> Option<&ResultSet> {
        self.result.sets.get(self.set_index)
    }

    pub fn current_row(&self) -> Option<&[SqlValue]> {
        let set = self.current_set()?;
        let pos = self.row_pos?;
        set.rows.get(pos).map(Vec::as_slice)
    }

    /// Advance or scroll the cursor, returning `Some(row)` if positioned on a valid row.
    pub fn fetch(&mut self, dir: ScrollDirection) -> Result<Option<&[SqlValue]>, SqlsrvError> {
        if !self.cursor_kind.is_scrollable() && !matches!(dir, ScrollDirection::Next) {
            return Err(SqlsrvError::new(
                "HY106",
                0,
                "[php-rs][SQL Server]Fetch type out of range for forward-only cursor",
            ));
        }

        let Some(set) = self.result.sets.get(self.set_index) else {
            return Ok(None);
        };
        let len = set.rows.len();
        if len == 0 {
            self.row_pos = Some(0);
            return Ok(None);
        }

        let next_pos: Option<usize> = match dir {
            ScrollDirection::Next => match self.row_pos {
                None => Some(0),
                Some(p) if p + 1 < len => Some(p + 1),
                Some(_) => {
                    self.row_pos = Some(len);
                    None
                }
            },
            ScrollDirection::First => Some(0),
            ScrollDirection::Last => Some(len - 1),
            ScrollDirection::Prior => match self.row_pos {
                None | Some(0) => {
                    self.row_pos = None;
                    None
                }
                Some(p) if p >= len => Some(len - 1),
                Some(p) => Some(p - 1),
            },
            ScrollDirection::Absolute(offset) => {
                // Both sqlsrv and PDO use 0-based absolute offsets in msphpsql
                // (negative offsets count from the end if supported, or out-of-range).
                if offset < 0 {
                    let from_end = len as i64 + offset;
                    if from_end >= 0 && (from_end as usize) < len {
                        Some(from_end as usize)
                    } else {
                        self.row_pos = None;
                        None
                    }
                } else if (offset as usize) < len {
                    Some(offset as usize)
                } else {
                    self.row_pos = Some(len);
                    None
                }
            }
            ScrollDirection::Relative(delta) => {
                let base: i64 = match self.row_pos {
                    None => -1,
                    Some(p) => p as i64,
                };
                let target = base + delta;
                if target < 0 {
                    self.row_pos = None;
                    None
                } else if (target as usize) < len {
                    Some(target as usize)
                } else {
                    self.row_pos = Some(len);
                    None
                }
            }
        };

        if let Some(p) = next_pos {
            self.row_pos = Some(p);
            Ok(self.result.sets[self.set_index]
                .rows
                .get(p)
                .map(Vec::as_slice))
        } else {
            Ok(None)
        }
    }

    /// Move to the next result set. Returns `true` if another result set exists.
    pub fn next_result(&mut self) -> bool {
        if self.set_index + 1 < self.result.sets.len() {
            self.set_index += 1;
            self.row_pos = None;
            true
        } else {
            false
        }
    }
}

/// Information returned by `sqlsrv_server_info()` / `PDO::ATTR_SERVER_INFO`.
#[derive(Clone, Debug)]
pub struct ServerInfo {
    pub current_database: String,
    pub sql_server_version: String,
    pub sql_server_name: String,
}

/// Live TDS connection wrapping `tiberius::Client`.
pub struct TdsConnection {
    pub config: ConnectionConfig,
    client: Option<Client<Compat<TcpStream>>>,
    tx_depth: u32,
}

impl TdsConnection {
    pub fn connect(config: ConnectionConfig) -> Result<Self, SqlsrvError> {
        let tib_cfg = config.to_tiberius_config();
        let addr = tib_cfg.get_addr();
        let timeout_dur = config.login_timeout_secs.map(Duration::from_secs);

        let connect_fut = async move {
            let tcp = TcpStream::connect(&addr).await.map_err(|e| {
                SqlsrvError::new(
                    "08001",
                    0,
                    format!("[php-rs][SQL Server]Unable to connect to {addr}: {e}"),
                )
            })?;
            let _ = tcp.set_nodelay(true);
            Client::connect(tib_cfg, tcp.compat_write())
                .await
                .map_err(|e| SqlsrvError::from_tiberius(&e))
        };

        let client = crate::net::block_on(async move {
            if let Some(dur) = timeout_dur {
                match tokio::time::timeout(dur, connect_fut).await {
                    Ok(res) => res,
                    Err(_) => Err(SqlsrvError::new(
                        "HYT00",
                        0,
                        "[php-rs][SQL Server]Login timeout expired",
                    )),
                }
            } else {
                connect_fut.await
            }
        })?;

        let mut conn = Self {
            config,
            client: Some(client),
            tx_depth: 0,
        };

        if let Some(iso_sql) = conn.config.isolation_level_sql() {
            conn.execute_batch(iso_sql, conn.config.login_timeout_secs)?;
        }

        Ok(conn)
    }

    pub fn is_closed(&self) -> bool {
        self.client.is_none()
    }

    pub fn close(&mut self) {
        if let Some(client) = self.client.take() {
            crate::net::block_on(async move {
                let _ = client.close().await;
            });
        }
        self.tx_depth = 0;
    }

    pub fn in_transaction(&self) -> bool {
        self.tx_depth > 0
    }

    pub fn begin_transaction(&mut self) -> Result<(), SqlsrvError> {
        self.execute_batch("BEGIN TRANSACTION", None)?;
        self.tx_depth = self.tx_depth.saturating_add(1);
        Ok(())
    }

    pub fn commit(&mut self) -> Result<(), SqlsrvError> {
        if self.tx_depth == 0 {
            return Err(SqlsrvError::new(
                "25000",
                3902,
                "[php-rs][SQL Server]The COMMIT TRANSACTION request has no corresponding BEGIN TRANSACTION.",
            ));
        }
        self.execute_batch("COMMIT TRANSACTION", None)?;
        self.tx_depth = self.tx_depth.saturating_sub(1);
        Ok(())
    }

    pub fn rollback(&mut self) -> Result<(), SqlsrvError> {
        if self.tx_depth == 0 {
            return Err(SqlsrvError::new(
                "25000",
                3903,
                "[php-rs][SQL Server]The ROLLBACK TRANSACTION request has no corresponding BEGIN TRANSACTION.",
            ));
        }
        self.execute_batch("ROLLBACK TRANSACTION", None)?;
        self.tx_depth = 0;
        Ok(())
    }

    pub fn rollback_if_in_tx(&mut self) {
        if self.tx_depth > 0 && self.client.is_some() {
            let _ = self.execute_batch("IF @@TRANCOUNT > 0 ROLLBACK TRANSACTION", None);
            self.tx_depth = 0;
        }
    }

    /// Execute a session-scoped SQL batch (transactions, SET, USE, DDL such as `CREATE TABLE #tmp`)
    /// via `simple_query` (TDS `SQL_BATCH`), avoiding `sp_executesql` nested-scope rules.
    pub fn execute_batch(
        &mut self,
        sql: &str,
        timeout_secs: Option<u64>,
    ) -> Result<(), SqlsrvError> {
        let client = self.client.as_mut().ok_or_else(closed_err)?;
        let dur = timeout_secs.filter(|&s| s > 0).map(Duration::from_secs);

        let fut = async move {
            let stream = client
                .simple_query(sql)
                .await
                .map_err(|e| SqlsrvError::from_tiberius(&e))?;
            let _ = stream
                .into_results()
                .await
                .map_err(|e| SqlsrvError::from_tiberius(&e))?;
            Ok(())
        };

        run_with_timeout(dur, fut)
    }

    /// Execute a simple SQL string with no parameters, returning total affected rows.
    pub fn execute_direct(
        &mut self,
        sql: &str,
        timeout_secs: Option<u64>,
    ) -> Result<i64, SqlsrvError> {
        if looks_like_session_scoped_batch(sql) {
            self.execute_batch(sql, timeout_secs)?;
            return Ok(0);
        }
        let client = self.client.as_mut().ok_or_else(closed_err)?;
        let dur = timeout_secs.filter(|&s| s > 0).map(Duration::from_secs);

        let fut = async move {
            let res = client
                .execute(sql, &[])
                .await
                .map_err(|e| SqlsrvError::from_tiberius(&e))?;
            let total: u64 = res.rows_affected().iter().sum();
            Ok(total as i64)
        };

        run_with_timeout(dur, fut)
    }

    /// Execute a SQL query (with optional positional `@P1..@Pn` parameters) and collect all result sets.
    pub fn execute_query(
        &mut self,
        sql: &str,
        params: &[SqlParamValue],
        timeout_secs: Option<u64>,
        max_buffer_kb: i64,
    ) -> Result<QueryResult, SqlsrvError> {
        let client = self.client.as_mut().ok_or_else(closed_err)?;
        let dur = timeout_secs.filter(|&s| s > 0).map(Duration::from_secs);
        let max_bytes: Option<usize> = if max_buffer_kb > 0 {
            Some((max_buffer_kb as usize).saturating_mul(1024))
        } else {
            None
        };

        let fut = async move {
            let mut stream = if params.is_empty() {
                client
                    .simple_query(sql)
                    .await
                    .map_err(|e| SqlsrvError::from_tiberius(&e))?
            } else {
                let mut q = Query::new(sql);
                for p in params {
                    p.bind_to_query(&mut q);
                }
                q.query(client)
                    .await
                    .map_err(|e| SqlsrvError::from_tiberius(&e))?
            };

            let mut sets: Vec<ResultSet> = Vec::new();
            let mut current: Option<ResultSet> = None;
            let mut buffered_bytes: usize = 0;

            while let Some(item) = stream.next().await {
                match item.map_err(|e| SqlsrvError::from_tiberius(&e))? {
                    QueryItem::Metadata(meta) => {
                        if let Some(prev) = current.take() {
                            sets.push(prev);
                        }
                        let cols = meta
                            .columns()
                            .iter()
                            .map(ColumnMeta::from_tiberius)
                            .collect::<Vec<_>>();
                        current = Some(ResultSet {
                            columns: cols,
                            rows: Vec::new(),
                            rows_affected: -1,
                        });
                    }
                    QueryItem::Row(row) => {
                        let rs = current.get_or_insert_with(ResultSet::default);
                        let mut vals = Vec::with_capacity(row.len());
                        for val in row.into_iter() {
                            let sv = SqlValue::from_column_data(&val);
                            buffered_bytes = buffered_bytes.saturating_add(sv.approx_bytes());
                            vals.push(sv);
                        }
                        if let Some(limit) = max_bytes
                            && buffered_bytes > limit
                        {
                            return Err(SqlsrvError::new(
                                "IMSSP",
                                -49,
                                format!(
                                    "[php-rs][SQL Server]Memory limit of {max_buffer_kb} KB exceeded for buffered query"
                                ),
                            ));
                        }
                        rs.rows.push(vals);
                    }
                }
            }

            if let Some(last) = current.take() {
                sets.push(last);
            }

            let counts = stream.into_results().await.ok();
            let _ = counts;

            // If no metadata/rows were produced (e.g., INSERT/UPDATE/DELETE), record an empty set.
            if sets.is_empty() {
                sets.push(ResultSet {
                    columns: Vec::new(),
                    rows: Vec::new(),
                    rows_affected: 0,
                });
            }

            Ok(QueryResult { sets })
        };

        run_with_timeout(dur, fut)
    }

    /// Execute a DML/DDL query when we want exact `rows_affected` (or mixed result sets).
    pub fn execute_query_with_counts(
        &mut self,
        sql: &str,
        params: &[SqlParamValue],
        timeout_secs: Option<u64>,
        max_buffer_kb: i64,
    ) -> Result<QueryResult, SqlsrvError> {
        // For pure DML (no SELECT/EXEC/OUTPUT), `client.execute` gives exact `rows_affected`.
        if looks_like_dml_without_resultset(sql) {
            let client = self.client.as_mut().ok_or_else(closed_err)?;
            let dur = timeout_secs.filter(|&s| s > 0).map(Duration::from_secs);
            let fut = async move {
                let res = if params.is_empty() {
                    client
                        .execute(sql, &[])
                        .await
                        .map_err(|e| SqlsrvError::from_tiberius(&e))?
                } else {
                    let mut q = Query::new(sql);
                    for p in params {
                        p.bind_to_query(&mut q);
                    }
                    q.execute(client)
                        .await
                        .map_err(|e| SqlsrvError::from_tiberius(&e))?
                };
                let total: u64 = res.rows_affected().iter().sum();
                Ok(QueryResult {
                    sets: vec![ResultSet {
                        columns: Vec::new(),
                        rows: Vec::new(),
                        rows_affected: total as i64,
                    }],
                })
            };
            return run_with_timeout(dur, fut);
        }

        self.execute_query(sql, params, timeout_secs, max_buffer_kb)
    }

    pub fn server_info(&mut self) -> Result<ServerInfo, SqlsrvError> {
        let res = self.execute_query(
            "SELECT CAST(DB_NAME() AS NVARCHAR(128)), CAST(SERVERPROPERTY('ProductVersion') AS NVARCHAR(128)), CAST(@@SERVERNAME AS NVARCHAR(128))",
            &[],
            None,
            0,
        )?;
        let row = res
            .sets
            .first()
            .and_then(|s| s.rows.first())
            .ok_or_else(|| {
                SqlsrvError::new(
                    "HY000",
                    0,
                    "[php-rs][SQL Server]Failed to fetch server info",
                )
            })?;
        let get = |i: usize| match row.get(i) {
            Some(SqlValue::String(s)) => s.clone(),
            _ => String::new(),
        };
        Ok(ServerInfo {
            current_database: get(0),
            sql_server_version: get(1),
            sql_server_name: get(2),
        })
    }

    pub fn last_insert_id(&mut self, name: Option<&str>) -> Result<Option<String>, SqlsrvError> {
        let res = if let Some(table) = name
            && !table.is_empty()
        {
            self.execute_query(
                "SELECT CAST(IDENT_CURRENT(@P1) AS NVARCHAR(64))",
                &[SqlParamValue::String(table.to_string())],
                None,
                0,
            )?
        } else {
            self.execute_query(
                "SELECT CAST(COALESCE(SCOPE_IDENTITY(), @@IDENTITY) AS NVARCHAR(64))",
                &[],
                None,
                0,
            )?
        };
        let val = res
            .sets
            .first()
            .and_then(|s| s.rows.first())
            .and_then(|r| r.first());
        Ok(match val {
            Some(SqlValue::String(s)) => Some(s.clone()),
            Some(SqlValue::I64(n)) => Some(n.to_string()),
            _ => None,
        })
    }
}

fn closed_err() -> SqlsrvError {
    SqlsrvError::new("08003", 0, "[php-rs][SQL Server]Connection is closed")
}

fn run_with_timeout<F, T>(dur: Option<Duration>, fut: F) -> Result<T, SqlsrvError>
where
    F: std::future::Future<Output = Result<T, SqlsrvError>>,
{
    crate::net::block_on(async move {
        if let Some(d) = dur {
            match tokio::time::timeout(d, fut).await {
                Ok(r) => r,
                Err(_) => Err(SqlsrvError::new(
                    "HYT00",
                    0,
                    "[php-rs][SQL Server]Query timeout expired",
                )),
            }
        } else {
            fut.await
        }
    })
}

/// Heuristic: detect simple single-statement DML (`INSERT`/`UPDATE`/`DELETE`/`MERGE`)
/// without an `OUTPUT` clause so we can use `client.execute()` and get exact `rows_affected`.
fn looks_like_dml_without_resultset(sql: &str) -> bool {
    let trimmed = skip_leading_sql_comments(sql).trim_start();
    let upper_prefix: String = trimmed
        .chars()
        .take(12)
        .map(|c| c.to_ascii_uppercase())
        .collect();
    let is_dml = upper_prefix.starts_with("INSERT")
        || upper_prefix.starts_with("UPDATE")
        || upper_prefix.starts_with("DELETE")
        || upper_prefix.starts_with("MERGE");
    if !is_dml {
        return false;
    }
    let upper = trimmed.to_ascii_uppercase();
    // If it contains OUTPUT or a second statement with SELECT, use query() so rows are returned.
    !upper.contains("OUTPUT ") && !upper.contains("OUTPUT\n") && !upper.contains("SELECT ")
}

/// Detect session-scoped DDL/control statements that must run as a raw `SQL_BATCH`
/// rather than inside `sp_executesql` (so `#temp` tables persist and `BEGIN TRAN`
/// does not trigger error 266).
fn looks_like_session_scoped_batch(sql: &str) -> bool {
    let trimmed = skip_leading_sql_comments(sql).trim_start();
    let upper_prefix: String = trimmed
        .chars()
        .take(12)
        .map(|c| c.to_ascii_uppercase())
        .collect();
    upper_prefix.starts_with("CREATE")
        || upper_prefix.starts_with("DROP")
        || upper_prefix.starts_with("ALTER")
        || upper_prefix.starts_with("TRUNCATE")
        || upper_prefix.starts_with("SET ")
        || upper_prefix.starts_with("USE ")
        || upper_prefix.starts_with("BEGIN")
        || upper_prefix.starts_with("COMMIT")
        || upper_prefix.starts_with("ROLLBACK")
}

fn skip_leading_sql_comments(mut s: &str) -> &str {
    loop {
        s = s.trim_start();
        if let Some(rest) = s.strip_prefix("--") {
            match rest.find('\n') {
                Some(idx) => s = &rest[idx + 1..],
                None => return "",
            }
        } else if let Some(rest) = s.strip_prefix("/*") {
            match rest.find("*/") {
                Some(idx) => s = &rest[idx + 2..],
                None => return "",
            }
        } else {
            return s;
        }
    }
}

/// One placeholder slot discovered when rewriting PDO SQL.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlaceholderSlot {
    Positional(usize),
    Named(String),
}

/// Rewrite `?` placeholders to `@P1`, `@P2`, ... skipping SQL string literals,
/// quoted identifiers, and comments.
pub fn rewrite_positional_placeholders(sql: &str) -> (String, usize) {
    let bytes = sql.as_bytes();
    let mut out = String::with_capacity(sql.len() + 16);
    let mut i = 0;
    let mut count = 0usize;
    while i < bytes.len() {
        if let Some(next_i) = literal_or_comment_end(sql, i) {
            out.push_str(&sql[i..next_i]);
            i = next_i;
            continue;
        }
        if bytes[i] == b'?' {
            count += 1;
            out.push_str(&format!("@P{count}"));
            i += 1;
        } else {
            let ch = sql[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    (out, count)
}

/// Rewrite both `?` and `:name` placeholders to `@P1`, `@P2`, ... for `pdo_sqlsrv`.
pub fn rewrite_pdo_placeholders(sql: &str) -> (String, Vec<PlaceholderSlot>) {
    let bytes = sql.as_bytes();
    let mut out = String::with_capacity(sql.len() + 16);
    let mut slots = Vec::new();
    let mut pos_idx = 0usize;
    let mut i = 0;
    while i < bytes.len() {
        if let Some(next_i) = literal_or_comment_end(sql, i) {
            out.push_str(&sql[i..next_i]);
            i = next_i;
            continue;
        }
        if bytes[i] == b'?' {
            pos_idx += 1;
            slots.push(PlaceholderSlot::Positional(pos_idx));
            out.push_str(&format!("@P{}", slots.len()));
            i += 1;
        } else if bytes[i] == b':'
            && (i == 0 || !bytes[i - 1].is_ascii_alphanumeric())
            && i + 1 < bytes.len()
            && (bytes[i + 1].is_ascii_alphabetic() || bytes[i + 1] == b'_')
        {
            let start = i;
            i += 1;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let name = sql[start..i].to_string();
            slots.push(PlaceholderSlot::Named(name));
            out.push_str(&format!("@P{}", slots.len()));
        } else {
            let ch = sql[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    (out, slots)
}

/// SQL Server can describe temp tables only in single-statement batches.
/// Isolate a leading SELECT without splitting quoted text or comments.
#[cfg(feature = "ext-pdo-sqlsrv")]
pub(super) fn first_result_sql(sql: &str) -> &str {
    let first = skip_leading_sql_comments(sql);
    if !first
        .get(..6)
        .is_some_and(|s| s.eq_ignore_ascii_case("select"))
    {
        return sql;
    }
    let mut i = 0;
    while i < first.len() {
        if first.as_bytes()[i] == b';' {
            return &first[..i];
        }
        i = literal_or_comment_end(first, i).unwrap_or(i + 1);
    }
    first
}

/// Return the byte offset after a string, quoted identifier or comment.
fn literal_or_comment_end(sql: &str, i: usize) -> Option<usize> {
    let bytes = sql.as_bytes();
    match bytes[i] {
        b'\'' => {
            let mut j = i + 1;
            while j < bytes.len() {
                if bytes[j] == b'\'' {
                    j += 1;
                    if j < bytes.len() && bytes[j] == b'\'' {
                        j += 1;
                        continue;
                    }
                    break;
                }
                j += 1;
            }
            Some(j)
        }
        b'"' => {
            let mut j = i + 1;
            while j < bytes.len() {
                if bytes[j] == b'"' {
                    j += 1;
                    if j < bytes.len() && bytes[j] == b'"' {
                        j += 1;
                        continue;
                    }
                    break;
                }
                j += 1;
            }
            Some(j)
        }
        b'[' => {
            let mut j = i + 1;
            while j < bytes.len() {
                if bytes[j] == b']' {
                    j += 1;
                    if j < bytes.len() && bytes[j] == b']' {
                        j += 1;
                        continue;
                    }
                    break;
                }
                j += 1;
            }
            Some(j)
        }
        b'-' if i + 1 < bytes.len() && bytes[i + 1] == b'-' => {
            let mut j = i + 2;
            while j < bytes.len() && bytes[j] != b'\n' {
                j += 1;
            }
            Some(j)
        }
        b'/' if i + 1 < bytes.len() && bytes[i + 1] == b'*' => {
            let mut j = i + 2;
            while j + 1 < bytes.len() && !(bytes[j] == b'*' && bytes[j + 1] == b'/') {
                j += 1;
            }
            j = (j + 2).min(bytes.len());
            Some(j)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "ext-pdo-sqlsrv")]
    #[test]
    fn describes_leading_select_without_splitting_quoted_semicolons() {
        let query = r#"SELECT N'你好;'';', [a;]],b], "x;y" /* ; */ -- ;
FROM #t"#;
        assert_eq!(first_result_sql(&format!("-- ;\n{query}; SELECT 2")), query);
        let batch = "DECLARE @n int = 1; SELECT @n";
        assert_eq!(first_result_sql(batch), batch);
    }

    #[test]
    fn rewrites_positional_skipping_literals_and_comments() {
        let sql = "SELECT 'a?b', [col?], -- ?\n/* ? */ ? + ?";
        let (rewritten, count) = rewrite_positional_placeholders(sql);
        assert_eq!(count, 2);
        assert_eq!(rewritten, "SELECT 'a?b', [col?], -- ?\n/* ? */ @P1 + @P2");
    }

    #[test]
    fn rewrites_pdo_named_and_positional() {
        let sql = "SELECT * FROM t WHERE a = :first AND b = :second AND c = ':ignored'";
        let (rewritten, slots) = rewrite_pdo_placeholders(sql);
        assert_eq!(
            rewritten,
            "SELECT * FROM t WHERE a = @P1 AND b = @P2 AND c = ':ignored'"
        );
        assert_eq!(
            slots,
            vec![
                PlaceholderSlot::Named(":first".to_string()),
                PlaceholderSlot::Named(":second".to_string()),
            ]
        );
    }

    #[test]
    fn scrollable_cursor_navigation() {
        let rs = ResultSet {
            columns: vec![],
            rows: vec![
                vec![SqlValue::I64(10)],
                vec![SqlValue::I64(20)],
                vec![SqlValue::I64(30)],
            ],
            rows_affected: -1,
        };
        let mut cur = CursorState::new(CursorKind::Static, QueryResult { sets: vec![rs] });
        assert_eq!(
            cur.fetch(ScrollDirection::Last).unwrap(),
            Some(&[SqlValue::I64(30)][..])
        );
        assert_eq!(
            cur.fetch(ScrollDirection::Prior).unwrap(),
            Some(&[SqlValue::I64(20)][..])
        );
        assert_eq!(
            cur.fetch(ScrollDirection::First).unwrap(),
            Some(&[SqlValue::I64(10)][..])
        );
        assert_eq!(
            cur.fetch(ScrollDirection::Absolute(1)).unwrap(),
            Some(&[SqlValue::I64(20)][..])
        );
        assert_eq!(
            cur.fetch(ScrollDirection::Relative(1)).unwrap(),
            Some(&[SqlValue::I64(30)][..])
        );
        assert_eq!(cur.fetch(ScrollDirection::Next).unwrap(), None);
    }
}
