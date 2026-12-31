//! Pure-Rust Microsoft SQL Server extensions (`ext/sqlsrv` and `ext/pdo_sqlsrv`)
//! backed by `tiberius` (TDS 7.x + `rustls`) over the shared `tokio` runtime.

#![forbid(unsafe_code)]

#[cfg(feature = "ext-sqlsrv")]
pub mod api;
pub mod client;
pub mod config;
pub mod errors;
#[cfg(feature = "ext-pdo-sqlsrv")]
pub mod pdo_driver;
pub mod types;

use crate::extension::{Dependency, DependencyKind, ExtensionDefinition};

pub const EXTENSION_VERSION: &str = "5.12.0";

/// Per-request state for `ext/sqlsrv` (stored in `Vm::ext.sqlsrv`).
#[cfg(feature = "ext-sqlsrv")]
#[derive(Debug)]
pub struct SqlsrvRequestState {
    pub last_errors: Vec<errors::SqlsrvError>,
    pub warnings_return_as_errors: bool,
    pub log_severity: i64,
    pub log_subsystems: i64,
    pub client_buffer_max_kb_size: i64,
}

#[cfg(feature = "ext-sqlsrv")]
impl Default for SqlsrvRequestState {
    fn default() -> Self {
        Self {
            last_errors: Vec::new(),
            warnings_return_as_errors: true,
            log_severity: 0,
            log_subsystems: 0,
            client_buffer_max_kb_size: 10240,
        }
    }
}

#[cfg(feature = "ext-sqlsrv")]
fn sqlsrv_request_start(vm: &mut crate::vm::Vm) {
    let mut state = SqlsrvRequestState::default();
    if let Some(v) = vm.ini.get(b"sqlsrv.WarningsReturnAsErrors".as_slice()) {
        let s = String::from_utf8_lossy(v.as_bytes());
        state.warnings_return_as_errors = !matches!(
            s.trim().to_ascii_lowercase().as_str(),
            "0" | "false" | "off" | "no"
        );
    }
    if let Some(v) = vm.ini.get(b"sqlsrv.LogSeverity".as_slice())
        && let Ok(n) = String::from_utf8_lossy(v.as_bytes()).trim().parse::<i64>()
    {
        state.log_severity = n;
    }
    if let Some(v) = vm.ini.get(b"sqlsrv.LogSubsystems".as_slice())
        && let Ok(n) = String::from_utf8_lossy(v.as_bytes()).trim().parse::<i64>()
    {
        state.log_subsystems = n;
    }
    if let Some(v) = vm.ini.get(b"sqlsrv.ClientBufferMaxKBSize".as_slice())
        && let Ok(n) = String::from_utf8_lossy(v.as_bytes()).trim().parse::<i64>()
    {
        state.client_buffer_max_kb_size = n;
    }
    vm.ext.sqlsrv = Some(Box::new(state));
}

#[cfg(feature = "ext-sqlsrv")]
fn sqlsrv_request_shutdown(vm: &mut crate::vm::Vm) {
    if let Some(s) = vm.ext.sqlsrv.as_mut() {
        s.last_errors.clear();
    }
}

#[cfg(feature = "ext-sqlsrv")]
pub(super) const SQLSRV_DEFINITION: ExtensionDefinition = ExtensionDefinition::new("sqlsrv")
    .with_info(|_, m| {
        crate::builtins::ext_kit::info_rows(&[
            ("sqlsrv support", "enabled"),
            ("ExtensionVer", m.version()),
            ("Backend", "pure-rust TDS (tiberius)"),
        ])
    })
    .with_version(|| EXTENSION_VERSION)
    .with_dependencies(&[Dependency {
        name: "date",
        kind: DependencyKind::Optional,
    }])
    .with_constants(api::CONSTANTS)
    .with_ini(api::INI)
    .with_functions(api::FUNCTIONS)
    .with_request_hooks(Some(sqlsrv_request_start), Some(sqlsrv_request_shutdown));

#[cfg(feature = "ext-pdo-sqlsrv")]
pub(super) const PDO_SQLSRV_DEFINITION: ExtensionDefinition =
    ExtensionDefinition::new("pdo_sqlsrv")
        .with_info(|_, m| {
            crate::builtins::ext_kit::info_rows(&[
                ("pdo_sqlsrv support", "enabled"),
                ("ExtensionVer", m.version()),
                ("Backend", "pure-rust TDS (tiberius)"),
            ])
        })
        .with_version(|| EXTENSION_VERSION)
        .with_dependencies(&[Dependency {
            name: "PDO",
            kind: DependencyKind::Required,
        }])
        .with_ini(pdo_driver::INI);
