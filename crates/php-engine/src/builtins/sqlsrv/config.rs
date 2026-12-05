//! Connection options, DSN parsing, and shared configuration for `sqlsrv` and `pdo_sqlsrv`.

#![forbid(unsafe_code)]

use crate::array::{Key, ZArray};
use crate::vm::Vm;
use crate::vm::ops::{to_long, truthy};
use crate::zval::Zval;

/// Transaction isolation level constants (`SQLSRV_TXN_*` / `PDO::SQLSRV_TXN_*`).
pub const TXN_READ_UNCOMMITTED: i64 = 1;
pub const TXN_READ_COMMITTED: i64 = 2;
pub const TXN_REPEATABLE_READ: i64 = 4;
pub const TXN_SERIALIZABLE: i64 = 8;
pub const TXN_SNAPSHOT: i64 = 32;

/// Parsed cursor kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum CursorKind {
    #[default]
    Forward,
    Static,
    Dynamic,
    Keyset,
    ClientBuffered,
}

impl CursorKind {
    pub fn parse_str(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "forward" => Some(Self::Forward),
            "static" => Some(Self::Static),
            "dynamic" => Some(Self::Dynamic),
            "keyset" => Some(Self::Keyset),
            "buffered" => Some(Self::ClientBuffered),
            _ => None,
        }
    }

    pub fn is_scrollable(self) -> bool {
        !matches!(self, Self::Forward)
    }

    pub fn is_buffered(self) -> bool {
        matches!(
            self,
            Self::Static | Self::Dynamic | Self::Keyset | Self::ClientBuffered
        )
    }
}

/// Connection configuration parsed from `sqlsrv_connect()` or `PDO("sqlsrv:...")`.
#[derive(Clone, Debug)]
pub struct ConnectionConfig {
    pub host: String,
    pub port: u16,
    pub instance_name: Option<String>,
    pub database: Option<String>,
    pub uid: Option<String>,
    pub pwd: Option<String>,
    pub encrypt: EncryptMode,
    pub trust_server_certificate: bool,
    pub login_timeout_secs: Option<u64>,
    pub app_name: Option<String>,
    pub wsid: Option<String>,
    pub return_dates_as_strings: bool,
    pub format_decimals: bool,
    pub decimal_places: i64,
    pub character_set: String,
    pub transaction_isolation: Option<i64>,
    pub multiple_active_result_sets: bool,
    pub connection_pooling: bool,
    pub client_buffer_max_kb_size: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EncryptMode {
    Required,
    Off,
    NotSupported,
}

impl Default for ConnectionConfig {
    fn default() -> Self {
        Self {
            host: "127.0.0.1".to_string(),
            port: 1433,
            instance_name: None,
            database: None,
            uid: None,
            pwd: None,
            encrypt: EncryptMode::Required,
            trust_server_certificate: false,
            login_timeout_secs: Some(15),
            app_name: Some("php-rs".to_string()),
            wsid: None,
            return_dates_as_strings: false,
            format_decimals: false,
            decimal_places: -1,
            character_set: "UTF-8".to_string(),
            transaction_isolation: None,
            multiple_active_result_sets: true,
            connection_pooling: true,
            client_buffer_max_kb_size: 10240,
        }
    }
}

impl ConnectionConfig {
    /// Parse a SQL Server `Server` specification such as:
    /// - `localhost`
    /// - `127.0.0.1,51433`
    /// - `tcp:127.0.0.1,51433`
    /// - `myhost\SQLEXPRESS`
    /// - `[::1],1433`
    /// - `(local)` or `.`
    pub fn apply_server(&mut self, raw: &str) -> Result<(), String> {
        let mut s = raw.trim();
        if s.is_empty() {
            return Err("Server name cannot be empty".to_string());
        }
        // Strip optional protocol prefix like "tcp:" or "np:" or "lpc:".
        if let Some(rest) = s
            .strip_prefix("tcp:")
            .or_else(|| s.strip_prefix("TCP:"))
            .or_else(|| s.strip_prefix("lpc:"))
            .or_else(|| s.strip_prefix("LPC:"))
        {
            s = rest.trim();
        }

        // Handle IPv6 bracket notation: [::1],1433
        if let Some(rest) = s.strip_prefix('[') {
            if let Some(end) = rest.find(']') {
                let host = &rest[..end];
                let after = rest[end + 1..].trim();
                self.host = host.to_string();
                if let Some(port_str) = after.strip_prefix(',') {
                    self.port = port_str
                        .trim()
                        .parse::<u16>()
                        .map_err(|_| format!("Invalid port in server specification: {raw}"))?;
                }
                return Ok(());
            }
            return Err(format!("Unterminated IPv6 address in server: {raw}"));
        }

        // Split optional ",port"
        let (host_part, port_part) = match s.rsplit_once(',') {
            Some((h, p)) => (h.trim(), Some(p.trim())),
            None => (s, None),
        };

        if let Some(p) = port_part {
            self.port = p
                .parse::<u16>()
                .map_err(|_| format!("Invalid port in server specification: {raw}"))?;
        }

        // Split optional "\instance"
        let (host_raw, instance) = match host_part.split_once('\\') {
            Some((h, inst)) => (h.trim(), Some(inst.trim())),
            None => (host_part, None),
        };

        self.host = match host_raw {
            "" | "." | "(local)" | "(Local)" | "(LOCAL)" => "127.0.0.1".to_string(),
            other => other.to_string(),
        };
        self.instance_name = instance.filter(|i| !i.is_empty()).map(str::to_string);
        Ok(())
    }

    /// Parse a PDO DSN body (the part after `sqlsrv:`).
    pub fn from_pdo_dsn(dsn: &str, user: Option<&str>, pass: Option<&str>) -> Result<Self, String> {
        let mut cfg = Self {
            // PDO sqlsrv returns dates as strings by default unless FETCH_DATETIME_TYPE is set.
            return_dates_as_strings: true,
            ..Self::default()
        };
        if let Some(u) = user
            && !u.is_empty()
        {
            cfg.uid = Some(u.to_string());
        }
        if let Some(p) = pass
            && !p.is_empty()
        {
            cfg.pwd = Some(p.to_string());
        }

        let mut saw_server = false;
        for pair in split_dsn_pairs(dsn) {
            let trimmed = pair.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Some((k, v)) = trimmed.split_once('=') else {
                return Err(format!("Invalid DSN keyword/value pair: {trimmed}"));
            };
            let key = k.trim();
            let val = unquote_dsn_value(v.trim());
            if key.eq_ignore_ascii_case("server") {
                saw_server = true;
            }
            cfg.apply_kv(key, &val)?;
        }

        if !saw_server {
            return Err("Invalid DSN: missing required Server keyword".to_string());
        }
        Ok(cfg)
    }

    /// Parse `sqlsrv_connect($serverName, $connectionInfo)` options.
    pub fn from_sqlsrv_connect(
        vm: &mut Vm,
        server: &str,
        options: Option<&ZArray>,
    ) -> Result<Self, String> {
        let mut cfg = Self::default();
        cfg.apply_server(server)?;

        if let Some(opts) = options {
            for (k, v) in opts.iter() {
                let Key::Str(key_bytes) = &*k else {
                    return Err("Connection option keys must be strings".to_string());
                };
                let key = String::from_utf8_lossy(key_bytes.as_bytes());
                let val = v.deref();
                cfg.apply_zval(vm, &key, &val)?;
            }
        }
        Ok(cfg)
    }

    fn apply_zval(&mut self, vm: &mut Vm, key: &str, val: &Zval) -> Result<(), String> {
        match key.to_ascii_lowercase().as_str() {
            "returnDatesAsStrings" | "returndatesasstrings" => {
                self.return_dates_as_strings = truthy(val);
            }
            "formatdecimals" => {
                self.format_decimals = truthy(val);
            }
            "decimalplaces" => {
                self.decimal_places = to_long(val);
            }
            "logintimeout" => {
                let n = to_long(val);
                if n < 0 {
                    return Err("LoginTimeout must be a non-negative integer".to_string());
                }
                self.login_timeout_secs = if n == 0 { None } else { Some(n as u64) };
            }
            "transactionisolation" => {
                let iso = to_long(val);
                if !matches!(
                    iso,
                    TXN_READ_UNCOMMITTED
                        | TXN_READ_COMMITTED
                        | TXN_REPEATABLE_READ
                        | TXN_SERIALIZABLE
                        | TXN_SNAPSHOT
                ) {
                    return Err(format!("Invalid TransactionIsolation value: {iso}"));
                }
                self.transaction_isolation = Some(iso);
            }
            "encrypt" => {
                self.encrypt = match val {
                    Zval::Bool(b) => {
                        if *b {
                            EncryptMode::Required
                        } else {
                            EncryptMode::NotSupported
                        }
                    }
                    Zval::Long(n) => {
                        if *n != 0 {
                            EncryptMode::Required
                        } else {
                            EncryptMode::NotSupported
                        }
                    }
                    _ => {
                        let s = String::from_utf8_lossy(&vm.zval_to_bytes_silent(val)).into_owned();
                        parse_encrypt_str(&s)?
                    }
                };
            }
            "trustservercertificate" => {
                self.trust_server_certificate = match val {
                    Zval::Bool(b) => *b,
                    Zval::Long(n) => *n != 0,
                    _ => {
                        let s = String::from_utf8_lossy(&vm.zval_to_bytes_silent(val)).into_owned();
                        parse_bool_str(&s)
                            .ok_or_else(|| format!("Invalid TrustServerCertificate value: {s}"))?
                    }
                };
            }
            "multipleactiveresultsets" => {
                self.multiple_active_result_sets = truthy(val);
            }
            "connectionpooling" => {
                self.connection_pooling = truthy(val);
            }
            _ => {
                let s = String::from_utf8_lossy(&vm.zval_to_bytes_silent(val)).into_owned();
                self.apply_kv(key, &s)?;
            }
        }
        Ok(())
    }

    pub fn apply_kv(&mut self, key: &str, val: &str) -> Result<(), String> {
        match key.to_ascii_lowercase().as_str() {
            "server" => self.apply_server(val)?,
            "database" => {
                if !val.is_empty() {
                    self.database = Some(val.to_string());
                }
            }
            "uid" => {
                if !val.is_empty() {
                    self.uid = Some(val.to_string());
                }
            }
            "pwd" => {
                self.pwd = Some(val.to_string());
            }
            "encrypt" => {
                self.encrypt = parse_encrypt_str(val)?;
            }
            "trustservercertificate" => {
                self.trust_server_certificate = parse_bool_str(val)
                    .ok_or_else(|| format!("Invalid TrustServerCertificate value: {val}"))?;
            }
            "logintimeout" => {
                let n: i64 = val
                    .trim()
                    .parse()
                    .map_err(|_| format!("Invalid LoginTimeout value: {val}"))?;
                if n < 0 {
                    return Err("LoginTimeout must be a non-negative integer".to_string());
                }
                self.login_timeout_secs = if n == 0 { None } else { Some(n as u64) };
            }
            "app" => {
                if !val.is_empty() {
                    self.app_name = Some(val.to_string());
                }
            }
            "wsid" => {
                if !val.is_empty() {
                    self.wsid = Some(val.to_string());
                }
            }
            "characterset" => {
                self.character_set = val.to_string();
            }
            "returndatesasstrings" => {
                self.return_dates_as_strings = parse_bool_str(val)
                    .ok_or_else(|| format!("Invalid ReturnDatesAsStrings value: {val}"))?;
            }
            "formatdecimals" => {
                self.format_decimals = parse_bool_str(val)
                    .ok_or_else(|| format!("Invalid FormatDecimals value: {val}"))?;
            }
            "decimalplaces" => {
                self.decimal_places = val
                    .trim()
                    .parse()
                    .map_err(|_| format!("Invalid DecimalPlaces value: {val}"))?;
            }
            "transactionisolation" => {
                let iso: i64 = match val.trim().to_ascii_uppercase().as_str() {
                    "READ_UNCOMMITTED" | "READ UNCOMMITTED" => TXN_READ_UNCOMMITTED,
                    "READ_COMMITTED" | "READ COMMITTED" => TXN_READ_COMMITTED,
                    "REPEATABLE_READ" | "REPEATABLE READ" => TXN_REPEATABLE_READ,
                    "SERIALIZABLE" => TXN_SERIALIZABLE,
                    "SNAPSHOT" => TXN_SNAPSHOT,
                    other => other
                        .parse()
                        .map_err(|_| format!("Invalid TransactionIsolation value: {val}"))?,
                };
                self.transaction_isolation = Some(iso);
            }
            "multipleactiveresultsets" => {
                self.multiple_active_result_sets = parse_bool_str(val).unwrap_or(true);
            }
            "connectionpooling" => {
                self.connection_pooling = parse_bool_str(val).unwrap_or(true);
            }
            "columnencryption" if val.eq_ignore_ascii_case("enabled") => {
                return Err(
                    "ColumnEncryption=Enabled (Always Encrypted) is not supported by the pure-Rust TDS backend"
                        .to_string(),
                );
            }
            "authentication" => {
                if !val.eq_ignore_ascii_case("SqlPassword") && !val.is_empty() {
                    return Err(format!(
                        "Authentication mode '{val}' is not supported by the pure-Rust TDS backend (only SqlPassword is supported)"
                    ));
                }
            }
            // Accept benign msphpsql/ODBC compatibility options without failing.
            "applicationintent"
            | "attachdbfilename"
            | "connectretrycount"
            | "connectretryinterval"
            | "driver"
            | "failover_partner"
            | "multisubnetfailover"
            | "quotedid"
            | "tracefile"
            | "traceon"
            | "transparentnetworkipresolution"
            | "columnencryption"
            | "hostnameincertificate" => {}
            _ => {
                return Err(format!("An invalid keyword '{key}' was specified"));
            }
        }
        Ok(())
    }

    pub fn to_tiberius_config(&self) -> tiberius::Config {
        let mut cfg = tiberius::Config::new();
        cfg.host(&self.host);
        cfg.port(self.port);
        if let Some(inst) = &self.instance_name {
            cfg.instance_name(inst);
        }
        if let Some(db) = &self.database {
            cfg.database(db);
        }
        if let Some(uid) = &self.uid {
            cfg.authentication(tiberius::AuthMethod::sql_server(
                uid,
                self.pwd.as_deref().unwrap_or(""),
            ));
        }
        if let Some(app) = &self.app_name {
            cfg.application_name(app);
        }
        match self.encrypt {
            EncryptMode::Required => cfg.encryption(tiberius::EncryptionLevel::Required),
            EncryptMode::Off => cfg.encryption(tiberius::EncryptionLevel::Off),
            EncryptMode::NotSupported => cfg.encryption(tiberius::EncryptionLevel::NotSupported),
        }
        if self.trust_server_certificate {
            cfg.trust_cert();
        }
        cfg
    }

    pub fn isolation_level_sql(&self) -> Option<&'static str> {
        match self.transaction_isolation? {
            TXN_READ_UNCOMMITTED => Some("SET TRANSACTION ISOLATION LEVEL READ UNCOMMITTED"),
            TXN_READ_COMMITTED => Some("SET TRANSACTION ISOLATION LEVEL READ COMMITTED"),
            TXN_REPEATABLE_READ => Some("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ"),
            TXN_SERIALIZABLE => Some("SET TRANSACTION ISOLATION LEVEL SERIALIZABLE"),
            TXN_SNAPSHOT => Some("SET TRANSACTION ISOLATION LEVEL SNAPSHOT"),
            _ => None,
        }
    }
}

fn parse_bool_str(s: &str) -> Option<bool> {
    match s.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Some(true),
        "0" | "false" | "no" | "off" => Some(false),
        _ => None,
    }
}

fn parse_encrypt_str(s: &str) -> Result<EncryptMode, String> {
    match s.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" | "mandatory" | "strict" => Ok(EncryptMode::Required),
        "0" | "false" | "no" | "off" | "optional" => Ok(EncryptMode::NotSupported),
        _ => Err(format!("Invalid Encrypt value: {s}")),
    }
}

/// Split a semicolon-separated DSN while respecting `{...}` braced values.
fn split_dsn_pairs(dsn: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let bytes = dsn.as_bytes();
    let mut start = 0usize;
    let mut in_braces = false;
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'{' => in_braces = true,
            b'}' => {
                if in_braces {
                    if i + 1 < bytes.len() && bytes[i + 1] == b'}' {
                        i += 1; // escaped `}}`
                    } else {
                        in_braces = false;
                    }
                }
            }
            b';' if !in_braces => {
                parts.push(&dsn[start..i]);
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    if start <= dsn.len() {
        parts.push(&dsn[start..]);
    }
    parts
}

fn unquote_dsn_value(v: &str) -> String {
    if v.starts_with('{') && v.ends_with('}') && v.len() >= 2 {
        v[1..v.len() - 1].replace("}}", "}")
    } else {
        v.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_specs_parse() {
        let mut c = ConnectionConfig::default();
        c.apply_server("tcp:127.0.0.1,51433").unwrap();
        assert_eq!(c.host, "127.0.0.1");
        assert_eq!(c.port, 51433);
        assert_eq!(c.instance_name, None);

        c.apply_server("db.example.com\\SQLEXPRESS").unwrap();
        assert_eq!(c.host, "db.example.com");
        assert_eq!(c.instance_name.as_deref(), Some("SQLEXPRESS"));

        c.apply_server("[::1],1434").unwrap();
        assert_eq!(c.host, "::1");
        assert_eq!(c.port, 1434);

        c.apply_server("(local)").unwrap();
        assert_eq!(c.host, "127.0.0.1");
    }

    #[test]
    fn pdo_dsn_parses_braced_values() {
        let cfg = ConnectionConfig::from_pdo_dsn(
            "Server=127.0.0.1,51433;Database=testdb;Encrypt=no;TrustServerCertificate=1;APP={my;app}}",
            Some("sa"),
            Some("secret"),
        )
        .unwrap();
        assert_eq!(cfg.host, "127.0.0.1");
        assert_eq!(cfg.port, 51433);
        assert_eq!(cfg.database.as_deref(), Some("testdb"));
        assert_eq!(cfg.uid.as_deref(), Some("sa"));
        assert_eq!(cfg.pwd.as_deref(), Some("secret"));
        assert_eq!(cfg.encrypt, EncryptMode::NotSupported);
        assert!(cfg.trust_server_certificate);
        assert_eq!(cfg.app_name.as_deref(), Some("my;app}"));
    }

    #[test]
    fn pdo_dsn_rejects_missing_server() {
        let err = ConnectionConfig::from_pdo_dsn("Database=master", None, None).unwrap_err();
        assert!(err.contains("Server"));
    }
}
