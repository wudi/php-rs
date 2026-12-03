// Default identity for distribution. A parity build can supply a reference
// table through PHPRS_BUILD_IDENTITY.
pub const BUILD_DATE: &str = "unknown";
pub const BUILD_SYSTEM: &str = std::env::consts::OS;
pub const BUILD_PROVIDER: Option<&str> = Some("php-rs");
pub const CONFIGURE_COMMAND: &str = "";
pub const DTRACE_SUPPORT: &str = "disabled";
pub const PHP_CONFIG_FILE_PATH: &str = "";
pub const PHP_EXTENSION_DIR: &str = "/usr/local/lib/php-rs/extensions";

pub const STRINGS: &[(&str, &str)] = &[
    ("PHP_BUILD_DATE", BUILD_DATE),
    ("PHP_BUILD_PROVIDER", "php-rs"),
    ("PHP_PREFIX", "/usr/local"),
    ("PHP_BINDIR", "/usr/local/bin"),
    ("PHP_SBINDIR", "/usr/local/sbin"),
    ("PHP_LIBDIR", "/usr/local/lib/php-rs"),
    ("PHP_DATADIR", "/usr/local/share/php-rs"),
    ("PHP_SYSCONFDIR", "/usr/local/etc"),
    ("PHP_LOCALSTATEDIR", "/usr/local/var"),
    ("PHP_CONFIG_FILE_PATH", PHP_CONFIG_FILE_PATH),
    ("PHP_CONFIG_FILE_SCAN_DIR", ""),
    ("PHP_EXTENSION_DIR", PHP_EXTENSION_DIR),
    ("PHP_MANDIR", "/usr/local/share/man"),
    ("PEAR_INSTALL_DIR", ""),
    ("PEAR_EXTENSION_DIR", PHP_EXTENSION_DIR),
];
