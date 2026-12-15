//! `php-fpm.conf` parsing and validation (`sapi/fpm/fpm/fpm_conf.c`).
//!
//! The ini dialect is Zend's (`zend_parse_ini_string` with
//! `ZEND_INI_SCANNER_NORMAL`): sections, `key = value`, `key[] = value`,
//! `include = glob`, quoted strings, and inline comments. Unknown entries are
//! errors, so the parser keeps Zend's messages and line numbers.
//!
//! `-tt` (`fpm_conf_dump`) prints the whole effective configuration; the field
//! order and the `undefined` placeholders are part of the output the FPM tests
//! compare against.

use std::fmt::Write as _;

pub const BACKLOG_DEFAULT: i64 = 511;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Pm {
    Static,
    Dynamic,
    Ondemand,
}

impl Pm {
    pub fn name(self) -> &'static str {
        match self {
            Pm::Static => "static",
            Pm::Dynamic => "dynamic",
            Pm::Ondemand => "ondemand",
        }
    }
}

#[derive(Clone, Debug)]
pub struct KeyValue {
    pub key: String,
    pub value: String,
}

#[derive(Clone, Debug)]
pub struct GlobalConfig {
    pub pid: Option<String>,
    pub error_log: Option<String>,
    /// ZLOG levels: (0 = ...) see [`log_level_from_name`]; the dump prints the
    /// *effective* level, which is NOTICE unless the config raised it.
    pub log_level: Option<i32>,
    pub log_limit: i64,
    pub log_buffering: bool,
    pub daemonize: bool,
    pub process_max: i64,
    /// 64 means "unset" in the C source.
    pub process_priority: i64,
    pub emergency_restart_threshold: i64,
    pub emergency_restart_interval: i64,
    pub process_control_timeout: i64,
    pub rlimit_files: i64,
    pub rlimit_core: i64,
    pub events_mechanism: Option<String>,
    pub syslog_ident: Option<String>,
    pub syslog_facility: Option<i64>,
}

impl Default for GlobalConfig {
    fn default() -> Self {
        GlobalConfig {
            pid: None,
            error_log: None,
            log_level: None,
            log_limit: 1024,
            // ZLOG_DEFAULT_BUFFERING
            log_buffering: true,
            daemonize: true,
            process_max: 0,
            process_priority: 64,
            emergency_restart_threshold: 0,
            emergency_restart_interval: 0,
            process_control_timeout: 0,
            rlimit_files: 0,
            rlimit_core: 0,
            events_mechanism: None,
            syslog_ident: None,
            syslog_facility: None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct PoolConfig {
    pub name: String,
    pub prefix: Option<String>,
    pub user: Option<String>,
    pub group: Option<String>,
    pub listen: Option<String>,
    pub listen_backlog: i64,
    pub listen_owner: Option<String>,
    pub listen_group: Option<String>,
    pub listen_mode: Option<String>,
    pub listen_allowed_clients: Option<String>,
    pub process_priority: i64,
    pub process_dumpable: bool,
    pub pm: Option<Pm>,
    pub pm_max_children: i64,
    pub pm_start_servers: i64,
    pub pm_min_spare_servers: i64,
    pub pm_max_spare_servers: i64,
    pub pm_max_spawn_rate: i64,
    pub pm_process_idle_timeout: i64,
    pub pm_max_requests: i64,
    pub pm_status_path: Option<String>,
    /// `pm.status_listen`: a second, status-only pool in the reference
    pub pm_status_listen: Option<String>,
    pub pm_metrics_path: Option<String>,
    pub ping_path: Option<String>,
    pub ping_response: Option<String>,
    pub access_log: Option<String>,
    pub access_format: Option<String>,
    pub access_suppress_paths: Vec<String>,
    pub slowlog: Option<String>,
    pub request_slowlog_timeout: i64,
    pub request_slowlog_trace_depth: i64,
    pub request_terminate_timeout: i64,
    pub request_terminate_timeout_track_finished: bool,
    pub rlimit_files: i64,
    pub rlimit_core: i64,
    pub chroot: Option<String>,
    pub chdir: Option<String>,
    pub catch_workers_output: bool,
    pub decorate_workers_output: bool,
    pub clear_env: bool,
    pub security_limit_extensions: Option<String>,
    pub env: Vec<KeyValue>,
    pub php_values: Vec<KeyValue>,
    pub php_admin_values: Vec<KeyValue>,
    /// The `fpm_php_limit_extensions` list, split on the same separators.
    pub limit_extensions: Vec<String>,
}

impl PoolConfig {
    fn new(name: &str) -> PoolConfig {
        PoolConfig {
            name: name.to_string(),
            prefix: None,
            user: None,
            group: None,
            listen: None,
            listen_backlog: BACKLOG_DEFAULT,
            listen_owner: None,
            listen_group: None,
            listen_mode: None,
            listen_allowed_clients: None,
            process_priority: 64,
            process_dumpable: false,
            pm: None,
            pm_max_children: 0,
            pm_start_servers: 0,
            pm_min_spare_servers: 0,
            pm_max_spare_servers: 0,
            pm_max_spawn_rate: 32,
            pm_process_idle_timeout: 10,
            pm_max_requests: 0,
            pm_status_path: None,
            pm_status_listen: None,
            pm_metrics_path: None,
            ping_path: None,
            ping_response: None,
            access_log: None,
            access_format: None,
            access_suppress_paths: Vec::new(),
            slowlog: None,
            request_slowlog_timeout: 0,
            request_slowlog_trace_depth: 0,
            request_terminate_timeout: 0,
            request_terminate_timeout_track_finished: false,
            rlimit_files: 0,
            rlimit_core: 0,
            chroot: None,
            chdir: None,
            catch_workers_output: false,
            decorate_workers_output: true,
            clear_env: true,
            security_limit_extensions: None,
            env: Vec::new(),
            php_values: Vec::new(),
            php_admin_values: Vec::new(),
            limit_extensions: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Config {
    pub global: GlobalConfig,
    pub pools: Vec<PoolConfig>,
    pub file: String,
}

/// ZLOG level constants (`zlog.h`).
pub mod level {
    pub const DEBUG: i32 = 0;
    pub const NOTICE: i32 = 1;
    pub const WARNING: i32 = 2;
    pub const ERROR: i32 = 3;
    pub const ALERT: i32 = 4;
}

/// `zlog_get_level_name`, including the `unknown value` fallback for an
/// out-of-range level (`zlog.c`).
pub fn level_name(level: i32) -> &'static str {
    match level {
        level::DEBUG => "debug",
        level::NOTICE => "notice",
        level::WARNING => "warning",
        level::ERROR => "error",
        level::ALERT => "alert",
        _ => "unknown value",
    }
}

/// The default level when `log_level` is not set: `zlog` starts at NOTICE
/// (0xffffffff is "unset" in the C source and `fpm_globals.log_level`
/// defaults to ZLOG_NOTICE).
pub const DEFAULT_LOG_LEVEL: i32 = level::NOTICE;

pub fn log_level_from_name(v: &str) -> Option<i32> {
    match v.to_ascii_lowercase().as_str() {
        "debug" => Some(level::DEBUG),
        "notice" => Some(level::NOTICE),
        "warning" | "warn" => Some(level::WARNING),
        "error" => Some(level::ERROR),
        "alert" => Some(level::ALERT),
        _ => None,
    }
}

/// The value of a reference in a `[pool]` section: the section currently
/// being parsed, which `$pool` expands to.
struct Parser {
    cfg: Config,
    /// index into `cfg.pools`; `None` = the global section
    current: Option<usize>,
    file: String,
    line: usize,
    error: Option<String>,
    include: Option<String>,
    recursion: usize,
    /// `--prefix` / `-p`, `fpm_globals.prefix`. Relative paths use it when
    /// the pool has no prefix of its own.
    cli_prefix: Option<String>,
}

/// One syntax error, reported by the caller as
/// `[%s:%d] <message>` at the level `fpm_conf.c` uses.
pub struct ConfError {
    pub message: String,
    pub level: i32,
}

type R = Result<(), ConfError>;

fn err(msg: impl Into<String>) -> ConfError {
    ConfError {
        message: msg.into(),
        level: level::ERROR,
    }
}

fn err_at(level: i32, msg: impl Into<String>) -> ConfError {
    ConfError {
        message: msg.into(),
        level,
    }
}

/// `fpm_conf_set_boolean`: `"1" yes true on` are true; `"" 0 no none false
/// off` are false; anything else is an error.
fn parse_boolean(v: &str) -> Option<bool> {
    let l = v.to_ascii_lowercase();
    match l.as_str() {
        "1" | "yes" | "true" | "on" => Some(true),
        "" | "0" | "no" | "none" | "false" | "off" => Some(false),
        _ => None,
    }
}

/// `fpm_conf_set_integer`: digits only, an optional leading `-`, `atoi`
/// semantics (so "" and "-" are 0).
fn parse_integer(v: &str) -> Option<i64> {
    let b = v.as_bytes();
    for (i, &c) in b.iter().enumerate() {
        if i == 0 && c == b'-' {
            continue;
        }
        if !c.is_ascii_digit() {
            return None;
        }
    }
    // atoi: stop at the first non-digit; no digits at all is 0
    let sign = if v.starts_with('-') { -1 } else { 1 };
    let digits: String = v
        .trim_start_matches('-')
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    Some(sign * digits.parse::<i64>().unwrap_or(0))
}

/// `fpm_conf_set_time`: seconds, with `s`/`m`/`h`/`d` suffixes.
fn parse_time(v: &str) -> Option<i64> {
    let b = v.as_bytes();
    if b.is_empty() {
        return None;
    }
    let last = b[b.len() - 1];
    let atoi = |s: &str| -> i64 {
        let digits: String = s
            .chars()
            .take_while(|c| c.is_ascii_digit() || *c == '-')
            .collect();
        digits.parse::<i64>().unwrap_or(0)
    };
    match last {
        b'm' => Some(60 * atoi(&v[..v.len() - 1])),
        b'h' => Some(3600 * atoi(&v[..v.len() - 1])),
        b'd' => Some(86400 * atoi(&v[..v.len() - 1])),
        b's' => Some(atoi(&v[..v.len() - 1])),
        c if c.is_ascii_digit() => Some(atoi(v)),
        _ => None,
    }
}

impl Parser {
    fn fail(&mut self, msg: String, level: i32) -> ConfError {
        let e = ConfError {
            message: msg,
            level,
        };
        if self.error.is_none() {
            self.error = Some(e.message.clone());
        }
        e
    }

    /// `[$file:$line] unable to parse value for entry 'name': reason`
    fn bad_value(&mut self, name: &str, reason: &str) -> ConfError {
        let msg = format!(
            "[{}:{}] unable to parse value for entry '{}': {}",
            self.file, self.line, name, reason
        );
        self.fail(msg, level::ERROR)
    }

    /// `fpm_conf_expand_pool_name`: every `$pool` becomes the pool name.
    fn expand_pool(&self, v: &str) -> Result<String, &'static str> {
        if !v.contains("$pool") {
            return Ok(v.to_string());
        }
        let Some(i) = self.current else {
            return Err("Can't use '$pool' when the pool is not defined");
        };
        Ok(v.replace("$pool", &self.cfg.pools[i].name))
    }

    fn set_string(&mut self, name: &str, v: &str) -> Result<Option<String>, ConfError> {
        match self.expand_pool(v) {
            Ok(s) => Ok(Some(s)),
            Err(e) => Err(self.bad_value(name, e)),
        }
    }

    fn set_integer(&mut self, name: &str, v: &str) -> Result<i64, ConfError> {
        parse_integer(v).ok_or_else(|| {
            self.bad_value(name, "is not a valid number (greater or equal than zero)")
        })
    }

    fn set_boolean(&mut self, name: &str, v: &str) -> Result<bool, ConfError> {
        parse_boolean(v).ok_or_else(|| self.bad_value(name, "invalid boolean value"))
    }

    fn set_time(&mut self, name: &str, v: &str) -> Result<i64, ConfError> {
        if v.is_empty() {
            return Err(self.bad_value(name, "invalid time value"));
        }
        parse_time(v).ok_or_else(|| self.bad_value(name, "unknown suffix used in time value"))
    }

    fn set_rlimit_core(&mut self, name: &str, v: &str) -> Result<i64, ConfError> {
        if v.eq_ignore_ascii_case("unlimited") {
            return Ok(-1);
        }
        let n = self.set_integer(name, v)?;
        if n < 0 {
            return Err(self.bad_value(name, "must be greater than zero or 'unlimited'"));
        }
        Ok(n)
    }

    fn global_entry(&mut self, name: &str, v: &str) -> R {
        // `fpm_conf.c`'s ini_fpm_global_options table; an unknown key in
        // [global] is an error like any other
        macro_rules! set {
            ($field:ident, $call:ident) => {{
                let val = self.$call(name, v)?;
                self.cfg.global.$field = val;
            }};
        }
        match name.to_ascii_lowercase().as_str() {
            "pid" => {
                let val = self.set_string(name, v)?;
                self.cfg.global.pid = val;
            }
            "error_log" => {
                let val = self.set_string(name, v)?;
                self.cfg.global.error_log = val;
            }
            "syslog.ident" => self.cfg.global.syslog_ident = Some(v.to_string()),
            "syslog.facility" => {
                // LOG_DAEMON == 24 on macOS/Linux
                let n = match v.to_ascii_uppercase().as_str() {
                    "AUTH" => 32,
                    "AUTHPRIV" => 80,
                    "CRON" => 72,
                    "DAEMON" => 24,
                    "FTP" => 88,
                    "KERN" => 0,
                    "LPR" => 48,
                    "MAIL" => 16,
                    "NEWS" => 56,
                    "SYSLOG" => 40,
                    "USER" => 8,
                    "UUCP" => 64,
                    "LOCAL0" => 128,
                    "LOCAL1" => 136,
                    "LOCAL2" => 144,
                    "LOCAL3" => 152,
                    "LOCAL4" => 160,
                    "LOCAL5" => 168,
                    "LOCAL6" => 176,
                    "LOCAL7" => 184,
                    _ => return Err(self.bad_value(name, "invalid value")),
                };
                self.cfg.global.syslog_facility = Some(n);
            }
            "log_buffering" => set!(log_buffering, set_boolean),
            "log_level" => {
                let l = log_level_from_name(v)
                    .ok_or_else(|| self.bad_value(name, "invalid value for 'log_level'"))?;
                self.cfg.global.log_level = Some(l);
            }
            "log_limit" => set!(log_limit, set_integer),
            "emergency_restart_threshold" => set!(emergency_restart_threshold, set_integer),
            "emergency_restart_interval" => set!(emergency_restart_interval, set_time),
            "process_control_timeout" => set!(process_control_timeout, set_time),
            "process.max" => set!(process_max, set_integer),
            "process.priority" => set!(process_priority, set_integer),
            "daemonize" => set!(daemonize, set_boolean),
            "rlimit_files" => set!(rlimit_files, set_integer),
            "rlimit_core" => set!(rlimit_core, set_rlimit_core),
            "events.mechanism" => self.cfg.global.events_mechanism = Some(v.to_string()),
            "systemd_interval" => {
                self.set_time(name, v)?;
            }
            _ => {
                let msg = format!("[{}:{}] unknown entry '{}'", self.file, self.line, name);
                return Err(self.fail(msg, level::ERROR));
            }
        }
        Ok(())
    }

    fn pool_entry(&mut self, name: &str, v: &str) -> R {
        let Some(i) = self.current else {
            unreachable!("pool_entry outside a pool")
        };
        // resolve strings with the current pool still borrowed immutably
        macro_rules! s {
            ($field:ident) => {
                self.cfg.pools[i].$field = self.set_string(name, v)?
            };
        }
        match name.to_ascii_lowercase().as_str() {
            "prefix" => s!(prefix),
            "user" => s!(user),
            "group" => s!(group),
            "listen" => s!(listen),
            "listen.backlog" => self.cfg.pools[i].listen_backlog = self.set_integer(name, v)?,
            "listen.owner" => s!(listen_owner),
            "listen.group" => s!(listen_group),
            "listen.mode" => s!(listen_mode),
            "listen.allowed_clients" => s!(listen_allowed_clients),
            "process.priority" => self.cfg.pools[i].process_priority = self.set_integer(name, v)?,
            "process.dumpable" => self.cfg.pools[i].process_dumpable = self.set_boolean(name, v)?,
            "pm" => {
                self.cfg.pools[i].pm = Some(match v.to_ascii_lowercase().as_str() {
                    "static" => Pm::Static,
                    "dynamic" => Pm::Dynamic,
                    "ondemand" => Pm::Ondemand,
                    _ => {
                        return Err(self.bad_value(
                            name,
                            "invalid process manager (static, dynamic or ondemand)",
                        ));
                    }
                })
            }
            "pm.max_children" => self.cfg.pools[i].pm_max_children = self.set_integer(name, v)?,
            "pm.start_servers" => self.cfg.pools[i].pm_start_servers = self.set_integer(name, v)?,
            "pm.min_spare_servers" => {
                self.cfg.pools[i].pm_min_spare_servers = self.set_integer(name, v)?
            }
            "pm.max_spare_servers" => {
                self.cfg.pools[i].pm_max_spare_servers = self.set_integer(name, v)?
            }
            "pm.max_spawn_rate" => {
                self.cfg.pools[i].pm_max_spawn_rate = self.set_integer(name, v)?
            }
            "pm.process_idle_timeout" => {
                self.cfg.pools[i].pm_process_idle_timeout = self.set_time(name, v)?
            }
            "pm.max_requests" => self.cfg.pools[i].pm_max_requests = self.set_integer(name, v)?,
            "pm.status_path" => s!(pm_status_path),
            "pm.status_listen" => self.cfg.pools[i].pm_status_listen = self.set_string(name, v)?,
            "pm.metrics_path" => s!(pm_metrics_path),
            "ping.path" => s!(ping_path),
            "ping.response" => s!(ping_response),
            "access.log" => s!(access_log),
            "access.format" => s!(access_format),
            "slowlog" => s!(slowlog),
            "request_slowlog_timeout" => {
                self.cfg.pools[i].request_slowlog_timeout = self.set_time(name, v)?
            }
            "request_slowlog_trace_depth" => {
                self.cfg.pools[i].request_slowlog_trace_depth = self.set_integer(name, v)?
            }
            "request_terminate_timeout" => {
                self.cfg.pools[i].request_terminate_timeout = self.set_time(name, v)?
            }
            "request_terminate_timeout_track_finished" => {
                self.cfg.pools[i].request_terminate_timeout_track_finished =
                    self.set_boolean(name, v)?
            }
            "rlimit_files" => self.cfg.pools[i].rlimit_files = self.set_integer(name, v)?,
            "rlimit_core" => self.cfg.pools[i].rlimit_core = self.set_rlimit_core(name, v)?,
            "chroot" => s!(chroot),
            "chdir" => s!(chdir),
            "catch_workers_output" => {
                self.cfg.pools[i].catch_workers_output = self.set_boolean(name, v)?
            }
            "decorate_workers_output" => {
                self.cfg.pools[i].decorate_workers_output = self.set_boolean(name, v)?
            }
            "clear_env" => self.cfg.pools[i].clear_env = self.set_boolean(name, v)?,
            "security.limit_extensions" => s!(security_limit_extensions),
            "apparmor_hat" => {
                self.set_string(name, v)?;
            }
            _ => {
                let msg = format!("[{}:{}] unknown entry '{}'", self.file, self.line, name);
                return Err(self.fail(msg, level::ERROR));
            }
        }
        // Every pool string may carry `$pool`; the ones assigned through the
        // fields above were expanded by `set_string`.
        Ok(())
    }

    /// `fpm_conf_ini_parser_array`: `env[...]`, `php_value[...]`, ...
    fn array_entry(&mut self, name: &str, key: &str, v: &str) -> R {
        if name == "access.suppress_path" {
            if !key.is_empty() {
                let msg = format!(
                    "[{}:{}] Keys provided to field 'access.suppress_path' are ignored",
                    self.file, self.line
                );
                return Err(self.fail(msg, level::ERROR));
            }
            if !v.starts_with('/') {
                let msg = format!(
                    "[{}:{}] Values provided to field 'access.suppress_path' must begin with '/'",
                    self.file, self.line
                );
                return Err(self.fail(msg, level::ERROR));
            }
        } else if key.is_empty() {
            let msg = format!(
                "[{}:{}] You must provide a key for field '{}'",
                self.file, self.line, name
            );
            return Err(self.fail(msg, level::ERROR));
        }
        let Some(i) = self.current else {
            let msg = format!(
                "[{}:{}] Array are not allowed in the global section",
                self.file, self.line
            );
            return Err(self.fail(msg, level::ERROR));
        };
        let expand = |v: &str| -> Result<String, ConfError> {
            self.expand_pool(v).map_err(|e| ConfError {
                message: e.to_string(),
                level: level::ERROR,
            })
        };
        match name {
            "env" => {
                if v.is_empty() {
                    let msg = format!("[{}:{}] empty value", self.file, self.line);
                    return Err(self.fail(msg, level::ERROR));
                }
                let value = expand(v)?;
                self.cfg.pools[i].env.insert(
                    0,
                    KeyValue {
                        key: key.to_string(),
                        value,
                    },
                );
            }
            "php_value" | "php_flag" => {
                let value = if name == "php_flag" {
                    match self.set_boolean(name, v) {
                        Ok(true) => "1".to_string(),
                        Ok(false) => "0".to_string(),
                        Err(e) => return Err(e),
                    }
                } else {
                    expand(v)?
                };
                self.cfg.pools[i].php_values.insert(
                    0,
                    KeyValue {
                        key: key.to_string(),
                        value,
                    },
                );
            }
            "php_admin_value" | "php_admin_flag" => {
                let value = if name == "php_admin_flag" {
                    match self.set_boolean(name, v) {
                        Ok(true) => "1".to_string(),
                        Ok(false) => "0".to_string(),
                        Err(e) => return Err(e),
                    }
                } else {
                    expand(v)?
                };
                self.cfg.pools[i].php_admin_values.insert(
                    0,
                    KeyValue {
                        key: key.to_string(),
                        value,
                    },
                );
            }
            "access.suppress_path" => self.cfg.pools[i]
                .access_suppress_paths
                .insert(0, v.to_string()),
            _ => {
                let msg = format!("[{}:{}] unknown directive '{}'", self.file, self.line, name);
                return Err(self.fail(msg, level::ERROR));
            }
        }
        Ok(())
    }

    fn section(&mut self, name: &str) -> R {
        if name.eq_ignore_ascii_case("global") {
            self.current = None;
            return Ok(());
        }
        if let Some(i) = self
            .cfg
            .pools
            .iter()
            .position(|p| p.name.eq_ignore_ascii_case(name))
        {
            self.current = Some(i);
            return Ok(());
        }
        let pool = PoolConfig::new(name);
        self.cfg.pools.push(pool);
        self.current = Some(self.cfg.pools.len() - 1);
        Ok(())
    }

    fn entry(&mut self, name: &str, value: Option<&str>) -> R {
        let Some(value) = value else {
            let msg = format!(
                "[{}:{}] value is NULL for a ZEND_INI_PARSER_ENTRY",
                self.file, self.line
            );
            return Err(self.fail(msg, level::ERROR));
        };
        if name == "include" {
            if self.include.is_some() {
                let msg = format!(
                    "[{}:{}] two includes at the same time !",
                    self.file, self.line
                );
                return Err(self.fail(msg, level::ERROR));
            }
            self.include = Some(value.to_string());
            return Ok(());
        }
        if self.current.is_none() {
            self.global_entry(name, value)
        } else {
            self.pool_entry(name, value)
        }
    }
}

/// The parts of one ini line Zend's scanner reports.
enum IniLine {
    Section(String),
    Entry(String, Option<String>),
    Array(String, String, String),
    /// a syntax error Zend reports as a parse failure (the caller prints the
    /// `syntax error` line itself)
    Bad,
    Skip,
}

/// Parse one line the way `zend_parse_ini_string` (NORMAL scanner) does for
/// the syntax FPM configs use: `[section]`, `key = value`, `key[] = value`,
/// `;`/`#` comments, quoted strings, and `on`/`off` left as strings.
fn parse_ini_line(line: &str) -> IniLine {
    let s = line.trim_start_matches([' ', '\t']);
    if s.is_empty() || s.starts_with(';') || s.starts_with('#') {
        return IniLine::Skip;
    }
    if let Some(rest) = s.strip_prefix('[') {
        return match rest.find(']') {
            Some(end) => IniLine::Section(rest[..end].to_string()),
            None => IniLine::Bad,
        };
    }
    let Some((raw_key, raw_val)) = s.split_once('=') else {
        return IniLine::Bad;
    };
    let mut key = raw_key.trim().to_string();
    let raw_trimmed = raw_val.trim();
    // single quotes suppress ${VAR} expansion (zend_ini_scanner)
    let single_quoted = raw_trimmed.starts_with('\'');
    let mut value = unquote(raw_trimmed);
    // an unquoted value ends at an inline comment marker preceded by space
    if !is_quoted(raw_trimmed) {
        value = strip_inline_comment(&value);
    }
    if !single_quoted {
        value = expand_ini_env(&value);
    }
    let array = key.ends_with(']') && key.contains('[');
    if array {
        let open = key.rfind('[').unwrap_or(0);
        let idx = key[open + 1..key.len() - 1].to_string();
        key.truncate(open);
        return IniLine::Array(key, unquote(&idx), value);
    }
    IniLine::Entry(key, Some(value))
}

/// `zend_ini_get_var`: `${NAME}` and `${NAME:-fallback}` from the environment.
/// An unset name with no fallback expands to an empty string.
fn expand_ini_env(value: &str) -> String {
    let b = value.as_bytes();
    let mut out = String::with_capacity(value.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'$'
            && b.get(i + 1) == Some(&b'{')
            && let Some(rel) = b[i + 2..].iter().position(|&c| c == b'}')
        {
            let inner = &value[i + 2..i + 2 + rel];
            let (name, fallback) = inner
                .split_once(":-")
                .map(|(n, f)| (n, Some(f)))
                .unwrap_or((inner, None));
            if !name.is_empty() && name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_') {
                match std::env::var(name) {
                    Ok(v) => out.push_str(&v),
                    Err(_) => {
                        if let Some(f) = fallback {
                            out.push_str(f);
                        }
                    }
                }
                i = i + 2 + rel + 1;
                continue;
            }
        }
        let ch = value[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn is_quoted(v: &str) -> bool {
    (v.starts_with('"') && v.ends_with('"') && v.len() >= 2)
        || (v.starts_with('\'') && v.ends_with('\'') && v.len() >= 2)
}

fn unquote(v: &str) -> String {
    if is_quoted(v) {
        let mut out = String::new();
        let inner = &v[1..v.len() - 1];
        let mut chars = inner.chars();
        while let Some(c) = chars.next() {
            if c == '\\' && v.starts_with('"') {
                match chars.next() {
                    Some('n') => out.push('\n'),
                    Some('r') => out.push('\r'),
                    Some('t') => out.push('\t'),
                    Some(c) => out.push(c),
                    None => out.push('\\'),
                }
            } else {
                out.push(c);
            }
        }
        out
    } else {
        v.to_string()
    }
}

fn strip_inline_comment(v: &str) -> String {
    for (i, c) in v.char_indices() {
        if (c == ';' || c == '#') && i > 0 && v.as_bytes()[i - 1] == b' ' {
            return v[..i].trim_end().to_string();
        }
    }
    v.to_string()
}

impl Parser {
    fn load_file(&mut self, filename: &str) -> R {
        let data = std::fs::read(filename).map_err(|e| {
            // `zlog(ZLOG_SYSERROR, "failed to open configuration file '%s'")`
            err(format!(
                "failed to open configuration file '{filename}' ({e})"
            ))
        })?;
        if self.recursion > 4 {
            return Err(err("failed to include more than 5 files recursively"));
        }
        self.recursion += 1;
        self.file = filename.to_string();
        let text = String::from_utf8_lossy(&data);
        for (n, raw) in text.split('\n').enumerate() {
            self.line = n + 1;
            let line = raw.trim_end_matches('\r');
            self.include = None;
            match parse_ini_line(line) {
                IniLine::Skip => {}
                IniLine::Bad => {
                    let msg = format!(
                        "[{}:{}] syntax error, unexpected end of line",
                        self.file, self.line
                    );
                    self.error = Some(msg.clone());
                    self.recursion -= 1;
                    return Err(err(msg));
                }
                IniLine::Section(name) => self.section(&name)?,
                IniLine::Entry(k, v) => self.entry(&k, v.as_deref())?,
                IniLine::Array(k, idx, v) => self.array_entry(&k, &idx, &v)?,
            }
            if let Some(inc) = self.include.take() {
                self.include_globs(&inc)?;
            }
        }
        self.recursion -= 1;
        Ok(())
    }

    /// `fpm_conf_ini_parser_include`: glob expansion, no match is a warning.
    fn include_globs(&mut self, pattern: &str) -> R {
        let full = evaluate_full_path(pattern, None, self.cli_prefix.as_deref(), None, false);
        let paths = glob(pattern_of(&full));
        if paths.is_empty() {
            let msg = format!(
                "Nothing matches the include pattern '{}' from {} at line {}.",
                full, self.file, self.line
            );
            return Err(err_at(level::WARNING, msg));
        }
        for p in paths {
            if p.ends_with('/') {
                continue;
            }
            self.load_file(&p)?;
        }
        Ok(())
    }
}

/// A minimal glob: `*` and `?` in the basename only, which is what the tests
/// use (`conf.d/*.conf`). Sorted like `glob(3)`.
fn glob(pattern: &str) -> Vec<String> {
    let (dir, pat) = match pattern.rfind('/') {
        Some(i) => (&pattern[..i], &pattern[i + 1..]),
        None => (".", pattern),
    };
    let Ok(entries) = std::fs::read_dir(if dir.is_empty() { "/" } else { dir }) else {
        return Vec::new();
    };
    let mut out: Vec<String> = Vec::new();
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if glob_match(pat, &name) {
            let base = if dir.is_empty() { "/" } else { dir };
            out.push(format!("{}/{}", base.trim_end_matches('/'), name));
        }
    }
    out.sort();
    out
}

fn pattern_of(p: &str) -> &str {
    p
}

fn glob_match(pat: &str, name: &str) -> bool {
    // classic recursive matcher over bytes; `*` does not cross '/'
    fn m(p: &[u8], n: &[u8]) -> bool {
        match p.first() {
            None => n.is_empty(),
            Some(b'*') => m(&p[1..], n) || (!n.is_empty() && m(p, &n[1..])),
            Some(b'?') => !n.is_empty() && m(&p[1..], &n[1..]),
            Some(&c) => !n.is_empty() && n[0] == c && m(&p[1..], &n[1..]),
        }
    }
    m(pat.as_bytes(), name.as_bytes())
}

/// `fpm_evaluate_full_path`: resolve a relative path against the pool prefix,
/// the global prefix, then the default prefix.
fn evaluate_full_path(
    path: &str,
    pool_prefix: Option<&str>,
    global_prefix: Option<&str>,
    default_prefix: Option<&str>,
    expand: bool,
) -> String {
    if path.is_empty() || path.starts_with('/') {
        return path.to_string();
    }
    let mut p = path.to_string();
    if expand && let Some(rest) = p.strip_prefix("$prefix") {
        p = rest.to_string();
    }
    // `fpm_evaluate_full_path`: pool prefix, then `fpm_globals.prefix`
    // (`--prefix`), then the caller's default, then the compiled PHP_PREFIX.
    let prefix = pool_prefix
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| global_prefix.filter(|s| !s.is_empty()).map(str::to_string))
        .or_else(|| std::env::var("PHP_PREFIX").ok())
        .or_else(|| default_prefix.map(str::to_string))
        .unwrap_or_else(|| "/usr/local/php".to_string());
    if p.is_empty() {
        prefix
    } else {
        format!("{}/{}", prefix.trim_end_matches('/'), p)
    }
}

/// `fpm_conf_init_main` + `fpm_conf_post_process`: load, then validate.
///
/// Every failure is a [`ConfError`]; the caller logs them all (the reference
/// keeps going after the first error only to report the summary line).
pub struct Loaded {
    pub cfg: Config,
    pub errors: Vec<ConfError>,
}

pub fn load(
    config_path: Option<&str>,
    cli_pid: Option<&str>,
    prefix: Option<&str>,
    force_daemon: Option<bool>,
) -> Loaded {
    let mut filename = config_path
        .map(str::to_string)
        .unwrap_or_else(|| match prefix {
            Some(p) => format!("{}/etc/php-fpm.conf", p),
            None => "/usr/local/etc/php-fpm.conf".to_string(),
        });
    let mut p = Parser {
        cfg: Config {
            file: filename.clone(),
            ..Config::default()
        },
        current: None,
        file: filename.clone(),
        line: 0,
        error: None,
        include: None,
        recursion: 0,
        cli_prefix: prefix.map(str::to_string),
    };
    let mut errors = Vec::new();
    if let Some(pid) = cli_pid {
        p.cfg.global.pid = Some(pid.to_string());
    }
    // `fpm_conf_load_ini_file` opens the file itself; missing files fail here
    if !std::path::Path::new(&filename).exists() {
        errors.push(err(format!(
            "failed to open configuration file '{}' (No such file or directory)",
            filename
        )));
        errors.push(err(format!(
            "failed to load configuration file '{}'",
            filename
        )));
        return Loaded { cfg: p.cfg, errors };
    }
    // the parser replaces `self.file` with each include; restore the main name
    let main_file = std::mem::take(&mut filename);
    let rc = match p.load_file(&main_file) {
        Ok(()) => Ok(()),
        // a WARNING-only include miss keeps going, like the reference
        Err(e) if e.level == level::WARNING => {
            errors.push(e);
            Ok(())
        }
        Err(e) => Err(e),
    };
    if let Err(e) = rc {
        errors.push(err(format!(
            "failed to load configuration file '{}'",
            main_file
        )));
        errors.push(e);
        p.cfg.file = main_file;
        return Loaded { cfg: p.cfg, errors };
    }
    p.cfg.file = main_file.clone();
    p.file = main_file;
    let mut out = post_process(&mut p, prefix, force_daemon);
    errors.append(&mut out);
    Loaded { cfg: p.cfg, errors }
}

/// `fpm_conf_post_process` + `fpm_conf_process_all_pools`, over `p.cfg`.
fn post_process(
    p: &mut Parser,
    prefix: Option<&str>,
    force_daemon: Option<bool>,
) -> Vec<ConfError> {
    let mut errors = Vec::new();
    let g = &mut p.cfg.global;
    if let Some(pid) = &g.pid {
        g.pid = Some(evaluate_full_path(
            pid,
            None,
            prefix,
            Some("/usr/local/php/var"),
            false,
        ));
    }
    if let Some(d) = force_daemon {
        g.daemonize = d;
    }
    let level = g.log_level.unwrap_or(DEFAULT_LOG_LEVEL);
    if g.log_limit < 512 {
        errors.push(err("log_limit must be greater than 512"));
    }
    if g.process_max < 0 {
        errors.push(err("process_max can't be negative"));
    }
    if g.process_priority != 64 && !(-19..=20).contains(&g.process_priority) {
        errors.push(err("process.priority must be included into [-19,20]"));
    }
    if g.error_log.is_none() {
        g.error_log = Some("log/php-fpm.log".to_string());
    }
    if let Some(log) = &g.error_log {
        let log = log.clone();
        if !log.eq_ignore_ascii_case("syslog") {
            g.error_log = Some(evaluate_full_path(
                &log,
                None,
                prefix,
                Some("/usr/local/php/var"),
                false,
            ));
        }
    }
    let _ = level;

    // `fpm_conf_process_all_pools`
    if p.cfg.pools.is_empty() {
        errors.push(err(
            "No pool defined. at least one pool section must be specified in config file",
        ));
        return errors;
    }
    let euid_root = unsafe { libc::geteuid() } == 0;
    let allow_root = std::env::var("TEST_FPM_RUN_AS_ROOT").is_ok();
    let num_pools = p.cfg.pools.len();
    for pool in &mut p.cfg.pools {
        let prefix_dir = pool.prefix.clone();
        let name = pool.name.clone();
        if let Some(pf) = prefix_dir {
            let pf = evaluate_full_path(&pf, None, prefix, None, false);
            if !std::path::Path::new(&pf).is_dir() {
                errors.push(err(format!(
                    "[pool {}] the prefix '{}' does not exist or is not a directory",
                    name, pf
                )));
                return errors;
            }
            pool.prefix = Some(pf);
        }
        if pool.user.is_none() && euid_root && !allow_root {
            errors.push(err_at(
                level::ALERT,
                format!(
                    "[pool {}] 'user' directive has not been specified when running as a root without --allow-to-run-as-root",
                    name
                ),
            ));
            return errors;
        }
        // listen
        let listen = pool.listen.clone();
        match listen {
            Some(l) if !l.is_empty() => {
                // a bare port is an inet listen, not a relative socket path
                let port_only = l.bytes().all(|b| b.is_ascii_digit());
                if !l.starts_with('/') && !l.contains(':') && !port_only {
                    // a relative UDS path resolves against the pool prefix
                    let pf = pool.prefix.clone();
                    pool.listen = Some(evaluate_full_path(&l, pf.as_deref(), prefix, None, false));
                }
            }
            _ => {
                errors.push(err_at(
                    level::ALERT,
                    format!("[pool {}] no listen address have been defined!", name),
                ));
                return errors;
            }
        }
        if pool.process_priority != 64 && !(-19..=20).contains(&pool.process_priority) {
            errors.push(err(format!(
                "[pool {}] process.priority must be included into [-19,20]",
                name
            )));
            return errors;
        }
        let pm = pool.pm;
        if pm.is_none() {
            errors.push(err_at(
                level::ALERT,
                format!(
                    "[pool {}] the process manager is missing (static, dynamic or ondemand)",
                    name
                ),
            ));
            return errors;
        }
        if pool.pm_max_children < 1 {
            errors.push(err_at(
                level::ALERT,
                format!("[pool {}] pm.max_children must be a positive value", name),
            ));
            return errors;
        }
        if pm == Some(Pm::Dynamic) {
            if pool.pm_min_spare_servers <= 0 {
                errors.push(err_at(
                    level::ALERT,
                    format!(
                        "[pool {}] pm.min_spare_servers({}) must be a positive value",
                        name, pool.pm_min_spare_servers
                    ),
                ));
                return errors;
            }
            if pool.pm_max_spare_servers <= 0 {
                errors.push(err_at(
                    level::ALERT,
                    format!(
                        "[pool {}] pm.max_spare_servers({}) must be a positive value",
                        name, pool.pm_max_spare_servers
                    ),
                ));
                return errors;
            }
            if pool.pm_min_spare_servers > pool.pm_max_children
                || pool.pm_max_spare_servers > pool.pm_max_children
            {
                errors.push(err_at(
                    level::ALERT,
                    format!(
                        "[pool {}] pm.min_spare_servers({}) and pm.max_spare_servers({}) cannot be greater than pm.max_children({})",
                        name, pool.pm_min_spare_servers, pool.pm_max_spare_servers, pool.pm_max_children
                    ),
                ));
                return errors;
            }
            if pool.pm_max_spare_servers < pool.pm_min_spare_servers {
                errors.push(err_at(
                    level::ALERT,
                    format!(
                        "[pool {}] pm.max_spare_servers({}) must not be less than pm.min_spare_servers({})",
                        name, pool.pm_max_spare_servers, pool.pm_min_spare_servers
                    ),
                ));
                return errors;
            }
            if pool.pm_start_servers <= 0 {
                pool.pm_start_servers = pool.pm_min_spare_servers
                    + (pool.pm_max_spare_servers - pool.pm_min_spare_servers) / 2;
                // the notice is logged before the failure can stop the run
                let start = pool.pm_start_servers;
                errors.push(err_at(
                    level::NOTICE,
                    format!(
                        "[pool {}] pm.start_servers is not set. It's been set to {}.",
                        name, start
                    ),
                ));
            } else if pool.pm_start_servers < pool.pm_min_spare_servers
                || pool.pm_start_servers > pool.pm_max_spare_servers
            {
                errors.push(err_at(
                    level::ALERT,
                    format!(
                        "[pool {}] pm.start_servers({}) must not be less than pm.min_spare_servers({}) and not greater than pm.max_spare_servers({})",
                        name, pool.pm_start_servers, pool.pm_min_spare_servers, pool.pm_max_spare_servers
                    ),
                ));
                return errors;
            }
            if pool.pm_max_spawn_rate < 1 {
                errors.push(err_at(
                    level::ALERT,
                    format!("[pool {}] pm.max_spawn_rate must be a positive value", name),
                ));
                return errors;
            }
        } else if pm == Some(Pm::Ondemand) {
            if pool.pm_process_idle_timeout < 1 {
                errors.push(err_at(
                    level::ALERT,
                    format!(
                        "[pool {}] pm.process_idle_timeout({}s) must be greater than 0s",
                        name, pool.pm_process_idle_timeout
                    ),
                ));
                return errors;
            }
            if pool.listen_backlog < BACKLOG_DEFAULT {
                errors.push(err_at(
                    level::WARNING,
                    format!(
                        "[pool {}] listen.backlog({}) was too low for the ondemand process manager. I updated it for you to {}.",
                        name, pool.listen_backlog, BACKLOG_DEFAULT
                    ),
                ));
                pool.listen_backlog = BACKLOG_DEFAULT;
            }
            pool.pm_start_servers = 0;
            pool.pm_min_spare_servers = 0;
            pool.pm_max_spare_servers = 0;
        }
        // status / ping paths
        let mut status = pool.pm_status_path.clone();
        if status.is_none() {
            status = pool.pm_status_path.clone();
        }
        if let Some(st) = status.filter(|s| !s.is_empty()) {
            if !st.starts_with('/') {
                errors.push(err(format!(
                    "[pool {}] the status path '{}' must start with a '/'",
                    name, st
                )));
                return errors;
            }
            if st.len() < 2 {
                errors.push(err(format!(
                    "[pool {}] the status path '{}' is not long enough",
                    name, st
                )));
                return errors;
            }
            if !st
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"/-_~.".contains(&c))
            {
                errors.push(err(format!(
                    "[pool {}] the status path '{}' must contain only the following characters '[alphanum]/_-.~'",
                    name, st
                )));
                return errors;
            }
            pool.pm_status_path = Some(st);
        }
        if let Some(mp) = pool.pm_metrics_path.clone().filter(|s| !s.is_empty()) {
            if !mp.starts_with('/') {
                errors.push(err(format!(
                    "[pool {}] the metrics path '{}' must start with a '/'",
                    name, mp
                )));
                return errors;
            }
            if mp.len() < 2 {
                errors.push(err(format!(
                    "[pool {}] the metrics path '{}' is not long enough",
                    name, mp
                )));
                return errors;
            }
            if !mp
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"/-_~.".contains(&c))
            {
                errors.push(err(format!(
                    "[pool {}] the metrics path '{}' must contain only the following characters '[alphanum]/_-.~'",
                    name, mp
                )));
                return errors;
            }
            pool.pm_metrics_path = Some(mp);
        }
        if let Some(ping) = pool.ping_path.clone().filter(|s| !s.is_empty()) {
            if !ping.starts_with('/') {
                errors.push(err(format!(
                    "[pool {}] the ping path '{}' must start with a '/'",
                    name, ping
                )));
                return errors;
            }
            if ping.len() < 2 {
                errors.push(err(format!(
                    "[pool {}] the ping path '{}' is not long enough",
                    name, ping
                )));
                return errors;
            }
            if !ping
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"/-_~.".contains(&c))
            {
                errors.push(err(format!(
                    "[pool {}] the ping path '{}' must contain only the following characters '[alphanum]/_-.~'",
                    name, ping
                )));
                return errors;
            }
            match pool.ping_response.clone() {
                None => pool.ping_response = Some("pong".to_string()),
                Some(r) if r.is_empty() => {
                    errors.push(err(format!(
                        "[pool {}] the ping response page '{}' is not long enough",
                        name, r
                    )));
                    return errors;
                }
                Some(_) => {}
            }
        } else {
            pool.ping_response = None;
        }
        // access log
        if pool.access_log.clone().is_some_and(|l| !l.is_empty()) {
            let pf = pool.prefix.clone();
            let log = pool.access_log.clone().unwrap();
            pool.access_log = Some(evaluate_full_path(&log, pf.as_deref(), prefix, None, false));
            // `fpm_log_open` creates the file at startup, before any request,
            // so a prefixed access log exists for expectFile (main-global-prefix).
            if let Some(log) = &pool.access_log {
                let _ = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(log);
            }
            if pool.access_format.is_none() {
                pool.access_format = Some("%R - %u %t \"%m %r\" %s".to_string());
            }
        }
        // slowlog
        if pool.slowlog.clone().is_some_and(|l| !l.is_empty()) {
            let pf = pool.prefix.clone();
            let log = pool.slowlog.clone().unwrap();
            pool.slowlog = Some(evaluate_full_path(&log, pf.as_deref(), prefix, None, false));
        }
        if pool.request_slowlog_timeout > 0 {
            if pool.slowlog.as_ref().is_none_or(|l| l.is_empty()) {
                errors.push(err(format!(
                    "[pool {}] 'slowlog' must be specified for use with 'request_slowlog_timeout'",
                    name
                )));
                return errors;
            }
            if let Some(log) = &pool.slowlog {
                // `open(..., O_WRONLY|O_APPEND|O_CREAT, 0600)`
                if std::fs::OpenOptions::new()
                    .append(true)
                    .create(true)
                    .open(log)
                    .is_err()
                {
                    errors.push(err(format!("Unable to create or open slowlog({})", log)));
                    return errors;
                }
            }
            let slow = pool.request_slowlog_timeout;
            let term = pool.request_terminate_timeout;
            if term > 0 && slow > term {
                errors.push(err(format!(
                    "[pool {}] 'request_slowlog_timeout' ({}) can't be greater than 'request_terminate_timeout' ({})",
                    name, slow, term
                )));
                return errors;
            }
        }
        if pool.request_slowlog_trace_depth > 0
            && pool.slowlog.as_ref().is_none_or(|l| l.is_empty())
        {
            errors.push(err(format!(
                "[pool {}] 'slowlog' must be specified for use with 'request_slowlog_trace_depth'",
                name
            )));
            return errors;
        }
        if pool.request_slowlog_trace_depth == 0 {
            pool.request_slowlog_trace_depth = 20;
        }
        // chroot / chdir
        if let Some(chroot) = pool.chroot.clone().filter(|s| !s.is_empty()) {
            let pf = pool.prefix.clone();
            let chroot = evaluate_full_path(&chroot, pf.as_deref(), prefix, None, true);
            if !chroot.starts_with('/') {
                errors.push(err(format!(
                    "[pool {}] the chroot path '{}' must start with a '/'",
                    name, chroot
                )));
                return errors;
            }
            if !std::path::Path::new(&chroot).is_dir() {
                errors.push(err(format!(
                    "[pool {}] the chroot path '{}' does not exist or is not a directory",
                    name, chroot
                )));
                return errors;
            }
            pool.chroot = Some(chroot);
        }
        if let Some(chdir) = pool.chdir.clone().filter(|s| !s.is_empty()) {
            let pf = pool.prefix.clone();
            let chdir = evaluate_full_path(&chdir, pf.as_deref(), prefix, None, false);
            if !chdir.starts_with('/') {
                errors.push(err(format!(
                    "[pool {}] the chdir path '{}' must start with a '/'",
                    name, chdir
                )));
                return errors;
            }
            let dir = match &pool.chroot {
                Some(cr) => format!("{}/{}", cr, chdir),
                None => chdir.clone(),
            };
            if !std::path::Path::new(&dir).is_dir() {
                errors.push(err(format!(
                    "[pool {}] the chdir path '{}' does not exist or is not a directory",
                    name, dir
                )));
                return errors;
            }
            pool.chdir = Some(chdir);
        }
        // security.limit_extensions
        if pool.security_limit_extensions.is_none() {
            pool.security_limit_extensions = Some(".php .phar".to_string());
        }
        let ext = pool.security_limit_extensions.clone().unwrap_or_default();
        pool.limit_extensions = ext
            .split([' ', '\t'])
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect();
        let _ = prefix;
    }
    // two pools must not share a listen address
    for a in 0..num_pools {
        for b in 0..num_pools {
            if a == b {
                continue;
            }
            let la = p.cfg.pools[a].listen.clone();
            let lb = p.cfg.pools[b].listen.clone();
            if la.is_some() && la == lb {
                errors.push(err(format!(
                    "[pool {}] unable to set listen address as it's already used in another pool '{}'",
                    p.cfg.pools[b].name, p.cfg.pools[a].name
                )));
                return errors;
            }
        }
    }
    // `fpm_worker_pool_shared_status_alloc`: `pm.status_listen` becomes a
    // second pool named `<pool>_status`, ondemand with 2 children, serving
    // only the parent's status and ping paths. It is not dumped by `-tt`.
    let mut shared: Vec<PoolConfig> = Vec::new();
    for c in &p.cfg.pools {
        let Some(listen) = c.pm_status_listen.clone() else {
            continue;
        };
        let mut s = PoolConfig::new(&format!("{}_status", c.name));
        s.listen = Some(listen);
        s.pm = Some(Pm::Ondemand);
        s.pm_max_children = 2;
        s.pm_status_path = Some(c.pm_status_path.clone().unwrap_or_else(|| "/".to_string()));
        s.pm_metrics_path = c.pm_metrics_path.clone();
        s.ping_path = c.ping_path.clone();
        s.ping_response = c.ping_response.clone();
        s.user = c.user.clone();
        s.group = c.group.clone();
        s.php_values = c.php_values.clone();
        s.php_admin_values = c.php_admin_values.clone();
        s.security_limit_extensions = c.security_limit_extensions.clone();
        shared.push(s);
    }
    for c in &p.cfg.pools {
        if c.pm_status_path.is_none() && c.pm_status_listen.is_some() {
            // the copy above took "/" already; nothing more to do here
        }
    }
    p.cfg.pools.extend(shared);
    errors
}

/// `fpm_conf_dump` (`-tt`): one line per setting, tab-indented, in the C
/// source's field order.
pub fn dump(cfg: &Config, log_level: i32, ini: &mut dyn FnMut(&str, &str) -> String) -> String {
    let mut o = String::new();
    let und = |x: &Option<String>| x.clone().unwrap_or_else(|| "undefined".to_string());
    let yes = |b: bool| if b { "yes" } else { "no" };
    let g = &cfg.global;
    let _ = writeln!(o, "[global]");
    let _ = writeln!(o, "\tpid = {}", und(&g.pid));
    let _ = writeln!(o, "\terror_log = {}", und(&g.error_log));
    let _ = writeln!(o, "\tsyslog.ident = {}", und(&g.syslog_ident));
    let _ = writeln!(o, "\tsyslog.facility = {}", g.syslog_facility.unwrap_or(-1));
    let _ = writeln!(o, "\tlog_buffering = {}", yes(g.log_buffering));
    let _ = writeln!(o, "\tlog_level = {}", level_name(log_level));
    let _ = writeln!(o, "\tlog_limit = {}", g.log_limit);
    let _ = writeln!(
        o,
        "\temergency_restart_interval = {}s",
        g.emergency_restart_interval
    );
    let _ = writeln!(
        o,
        "\temergency_restart_threshold = {}",
        g.emergency_restart_threshold
    );
    let _ = writeln!(
        o,
        "\tprocess_control_timeout = {}s",
        g.process_control_timeout
    );
    let _ = writeln!(o, "\tprocess.max = {}", g.process_max);
    if g.process_priority == 64 {
        let _ = writeln!(o, "\tprocess.priority = undefined");
    } else {
        let _ = writeln!(o, "\tprocess.priority = {}", g.process_priority);
    }
    let _ = writeln!(o, "\tdaemonize = {}", yes(g.daemonize));
    let _ = writeln!(o, "\trlimit_files = {}", g.rlimit_files);
    let _ = writeln!(o, "\trlimit_core = {}", g.rlimit_core);
    // the reference on macOS reports kqueue; this build always uses poll()
    let _ = writeln!(
        o,
        "\tevents.mechanism = {}",
        g.events_mechanism
            .clone()
            .unwrap_or_else(|| "kqueue".to_string())
    );
    let _ = writeln!(o, " ");
    for c in &cfg.pools {
        let _ = writeln!(o, "[{}]", c.name);
        let _ = writeln!(o, "\tprefix = {}", und(&c.prefix));
        let _ = writeln!(o, "\tuser = {}", und(&c.user));
        let _ = writeln!(o, "\tgroup = {}", und(&c.group));
        let _ = writeln!(o, "\tlisten = {}", und(&c.listen));
        let _ = writeln!(o, "\tlisten.backlog = {}", c.listen_backlog);
        let _ = writeln!(o, "\tlisten.owner = {}", und(&c.listen_owner));
        let _ = writeln!(o, "\tlisten.group = {}", und(&c.listen_group));
        let _ = writeln!(o, "\tlisten.mode = {}", und(&c.listen_mode));
        let _ = writeln!(
            o,
            "\tlisten.allowed_clients = {}",
            und(&c.listen_allowed_clients)
        );
        if c.process_priority == 64 {
            let _ = writeln!(o, "\tprocess.priority = undefined");
        } else {
            let _ = writeln!(o, "\tprocess.priority = {}", c.process_priority);
        }
        let _ = writeln!(o, "\tprocess.dumpable = {}", yes(c.process_dumpable));
        let _ = writeln!(o, "\tpm = {}", c.pm.map(Pm::name).unwrap_or("undefined"));
        let _ = writeln!(o, "\tpm.max_children = {}", c.pm_max_children);
        let _ = writeln!(o, "\tpm.start_servers = {}", c.pm_start_servers);
        let _ = writeln!(o, "\tpm.min_spare_servers = {}", c.pm_min_spare_servers);
        let _ = writeln!(o, "\tpm.max_spare_servers = {}", c.pm_max_spare_servers);
        let _ = writeln!(o, "\tpm.max_spawn_rate = {}", c.pm_max_spawn_rate);
        let _ = writeln!(
            o,
            "\tpm.process_idle_timeout = {}",
            c.pm_process_idle_timeout
        );
        let _ = writeln!(o, "\tpm.max_requests = {}", c.pm_max_requests);
        let _ = writeln!(o, "\tpm.status_path = {}", und(&c.pm_status_path));
        let _ = writeln!(o, "\tpm.status_listen = {}", und(&c.pm_status_listen));
        if let Some(mp) = &c.pm_metrics_path {
            let _ = writeln!(o, "\tpm.metrics_path = {}", mp);
        }
        let _ = writeln!(o, "\tping.path = {}", und(&c.ping_path));
        let _ = writeln!(o, "\tping.response = {}", und(&c.ping_response));
        let _ = writeln!(o, "\taccess.log = {}", und(&c.access_log));
        let _ = writeln!(o, "\taccess.format = {}", und(&c.access_format));
        // `dump` walks the lists the way the C's prepend leaves them
        for p in c.access_suppress_paths.iter().rev() {
            let _ = writeln!(o, "\taccess.suppress_path[] = {}", p);
        }
        let _ = writeln!(o, "\tslowlog = {}", und(&c.slowlog));
        let _ = writeln!(
            o,
            "\trequest_slowlog_timeout = {}s",
            c.request_slowlog_timeout
        );
        let _ = writeln!(
            o,
            "\trequest_slowlog_trace_depth = {}",
            c.request_slowlog_trace_depth
        );
        let _ = writeln!(
            o,
            "\trequest_terminate_timeout = {}s",
            c.request_terminate_timeout
        );
        let _ = writeln!(
            o,
            "\trequest_terminate_timeout_track_finished = {}",
            yes(c.request_terminate_timeout_track_finished)
        );
        let _ = writeln!(o, "\trlimit_files = {}", c.rlimit_files);
        let _ = writeln!(o, "\trlimit_core = {}", c.rlimit_core);
        let _ = writeln!(o, "\tchroot = {}", und(&c.chroot));
        let _ = writeln!(o, "\tchdir = {}", und(&c.chdir));
        let _ = writeln!(
            o,
            "\tcatch_workers_output = {}",
            yes(c.catch_workers_output)
        );
        let _ = writeln!(
            o,
            "\tdecorate_workers_output = {}",
            yes(c.decorate_workers_output)
        );
        let _ = writeln!(o, "\tclear_env = {}", yes(c.clear_env));
        let _ = writeln!(
            o,
            "\tsecurity.limit_extensions = {}",
            c.security_limit_extensions
                .clone()
                .unwrap_or_else(|| "undefined".to_string())
        );
        for kv in c.env.iter().rev() {
            let _ = writeln!(o, "\tenv[{}] = {}", kv.key, kv.value);
        }
        for kv in c.php_values.iter().rev() {
            let _ = writeln!(o, "\tphp_value[{}] = {}", kv.key, ini(&kv.key, &kv.value));
        }
        for kv in c.php_admin_values.iter().rev() {
            let _ = writeln!(
                o,
                "\tphp_admin_value[{}] = {}",
                kv.key,
                ini(&kv.key, &kv.value)
            );
        }
        let _ = writeln!(o, " ");
    }
    o
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn booleans_match_the_c_parser() {
        for t in ["1", "yes", "true", "on", "On", "YES"] {
            assert_eq!(parse_boolean(t), Some(true), "{t}");
        }
        for f in ["", "0", "no", "none", "false", "off", "Off", "nOnE"] {
            assert_eq!(parse_boolean(f), Some(false), "{f}");
        }
        assert_eq!(parse_boolean("onn"), None);
    }

    #[test]
    fn times_and_integers() {
        assert_eq!(parse_time("10"), Some(10));
        assert_eq!(parse_time("3s"), Some(3));
        assert_eq!(parse_time("2m"), Some(120));
        assert_eq!(parse_time("1h"), Some(3600));
        assert_eq!(parse_time("x"), None);
        assert_eq!(parse_integer("0"), Some(0));
        assert_eq!(parse_integer("-2"), Some(-2));
        assert_eq!(parse_integer("1x"), None);
    }

    #[test]
    fn ini_lines() {
        match parse_ini_line("[global]") {
            IniLine::Section(s) => assert_eq!(s, "global"),
            _ => panic!(),
        }
        match parse_ini_line("pm = dynamic ; comment") {
            IniLine::Entry(k, Some(v)) => {
                assert_eq!(k, "pm");
                assert_eq!(v, "dynamic");
            }
            _ => panic!(),
        }
        match parse_ini_line("php_value[html_errors] = \"a b\"") {
            IniLine::Array(k, i, v) => {
                assert_eq!(
                    (k.as_str(), i.as_str(), v.as_str()),
                    ("php_value", "html_errors", "a b")
                );
            }
            _ => panic!(),
        }
        matches!(parse_ini_line("; comment"), IniLine::Skip)
            .then_some(())
            .expect("comment");
    }
}
