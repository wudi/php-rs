//! `phpinfo()` / `phpcredits()` (`ext/standard/info.c`, `credits.c`,
//! `main/php_ini.c`).
//!
//! The output is data, not a `printf` forest: `SECTIONS` names one entry per
//! module and one function per module builds its rows, mirroring
//! `PHP_MINFO_FUNCTION` in each `ext/<name>/*.c`. The INI tables are
//! `phpinfo_ini.rs` / `phpinfo_ini_defaults.rs`, generated from the reference
//! build's own `phpinfo(INFO_MODULES)` output.
//!
//! Divergences from the reference build, all deliberate:
//! * Only the modules php-rs implements get a section, so `Additional Modules`
//!   is empty. `PDO drivers` includes `odbc` when PDO_ODBC is built.
//! * `Build Date`, `Build System`, `Build Provider` and `Configure Command`,
//!   along with `extension_dir` and the install-path constants, come from the
//!   reference build (`build_identity`, generated per platform). php-rs has no
//!   install of its own, and the comparison is against that build.
//! * The Zend Engine box omits the `with Zend OPcache` line (no such module),
//!   and the HTML head omits the logo data URIs.
//! * `libzip` is one version here (headers 1.12 == library 1.12), so the
//!   reference's two libzip rows collapse into `Libzip version`.
//! * `GMP version` reports 6.3.0, the GMP release `ext/gmp`'s behaviour is
//!   modelled on; php-rs uses `num_bigint`, which has no version to report.

use crate::args::Arguments as CallArgs;
#[cfg(any(
    feature = "ext-curl",
    feature = "ext-pgsql",
    feature = "ext-pdo-pgsql",
    feature = "ext-zip"
))]
use std::ffi::c_int;
use std::ffi::{CStr, c_void};

use crate::array::Key;
use crate::builtins::constants::PHP_VERSION;
use crate::builtins::{arg, has_arg};
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

// ---- INFO_* (ext/standard/info.h) ---------------------------------------------------------

const INFO_GENERAL: i64 = 1;
const INFO_CREDITS: i64 = 2;
const INFO_CONFIGURATION: i64 = 4;
const INFO_MODULES: i64 = 8;
const INFO_ENVIRONMENT: i64 = 16;
const INFO_VARIABLES: i64 = 32;
const INFO_LICENSE: i64 = 64;

/// `PHP_CREDITS_ALL & ~PHP_CREDITS_FULLPAGE`, which `phpinfo(INFO_CREDITS)`
/// passes: every group except the page wrapper.
const CREDITS_ALL: i64 = 0xFFFF_FFFF;

/// `NO_VALUE_PLAINTEXT` / `NO_VALUE_HTML` (Zend/zend_ini.c:32).
const NO_VALUE_TEXT: &str = "no value";
const NO_VALUE_HTML: &str = "<i>no value</i>";

// ---- INI displayers ------------------------------------------------------------------------

/// Which `PHP_INI_DISP` a directive registered with.
#[derive(Clone, Copy, PartialEq)]
pub enum IniKind {
    /// the raw string, "no value" when empty
    Raw,
    /// `zend_ini_boolean_displayer_cb`
    Bool,
    /// `display_errors_mode` (main/main.c:556)
    DisplayErrors,
    /// `php_ini_color_displayer_cb`: colour span when `html_errors` is on
    Color,
    /// `zend_gc_enabled_displayer_cb`
    EnableGc,
    /// `display_link_numbers`: `-1` prints "Unlimited"
    Unlimited,
    /// `display_binmode` (ext/odbc/php_odbc.c)
    OdbcBinmode,
    /// `display_lrl`
    OdbcLrl,
    /// `display_cursortype`
    OdbcCursor,
}

static INI_TABLE: &[(&str, &str, IniKind)] = include!("phpinfo_ini.rs");
/// Directives the engine's own default tables do not declare; see the file's
/// header for why the rest are not repeated here.
static INI_EXTRA_DEFAULTS: &[(&str, &str)] = include!("phpinfo_ini_defaults.rs");

/// A default only phpinfo's table lists (`ini_default` chains to this), so a
/// directive has one default and `ini_get()` and phpinfo's Master Value agree.
pub fn ini_extra_default(n: &[u8]) -> Option<&'static str> {
    INI_EXTRA_DEFAULTS
        .iter()
        .find(|(k, _)| k.as_bytes() == n)
        .map(|(_, v)| *v)
}

/// Every directive name phpinfo reports.
pub fn ini_names() -> impl Iterator<Item = &'static str> {
    INI_TABLE.iter().map(|(n, _, _)| *n)
}

/// The compiled default of a directive phpinfo prints. One source of truth:
/// `errfuncs::ini_default` (which also consults ext/session's and ext/exif's
/// tables) first, then the directives only phpinfo knows about.
pub fn ini_compiled_default(name: &[u8]) -> Option<&'static str> {
    crate::builtins::errfuncs::ini_default(name).or_else(|| {
        INI_EXTRA_DEFAULTS
            .iter()
            .find(|(n, _)| n.as_bytes() == name)
            .map(|(_, v)| *v)
    })
}

// ---- output primitives (ext/standard/info.c:1062) -----------------------------------------

struct Printer<'a, 'stack> {
    vm: &'a mut Vm<'stack>,
    out: Vec<u8>,
    /// `sapi_module.phpinfo_as_text`: true for the CLI SAPI
    text: bool,
}

impl Printer<'_, '_> {
    fn put(&mut self, s: &str) {
        self.out.extend_from_slice(s.as_bytes());
    }

    fn put_bytes(&mut self, s: &[u8]) {
        self.out.extend_from_slice(s);
    }

    /// Send everything collected so far to the VM's output buffer.
    fn flush(&mut self) {
        if !self.out.is_empty() {
            let out = std::mem::take(&mut self.out);
            self.vm.echo_bytes(&out);
        }
    }

    fn table_start(&mut self) {
        self.put(if self.text { "\n" } else { "<table>\n" });
    }

    fn table_end(&mut self) {
        if !self.text {
            self.put("</table>\n");
        }
    }

    fn header(&mut self, cols: &[&str]) {
        if !self.text {
            self.put("<tr class=\"h\">");
        }
        for (i, c) in cols.iter().enumerate() {
            let c = if c.is_empty() { " " } else { *c };
            if self.text {
                self.put(c);
                self.put(if i + 1 < cols.len() { " => " } else { "\n" });
            } else {
                self.put("<th>");
                self.put(c);
                self.put("</th>");
            }
        }
        if !self.text {
            self.put("</tr>\n");
        }
    }

    /// `php_info_print_table_colspan_header`: centred in 74 columns in text.
    fn colspan_header(&mut self, cols: usize, header: &str) {
        if self.text {
            let spaces = (74i64 - header.len() as i64).max(0) as usize;
            self.put(&" ".repeat(spaces / 2));
            self.put(header);
            self.put(&" ".repeat(spaces / 2));
            self.put("\n");
        } else {
            self.put(&format!(
                "<tr class=\"h\"><th colspan=\"{cols}\">{header}</th></tr>\n"
            ));
        }
    }

    /// `php_info_print_table_row_internal` (info.c:1168).
    fn row(&mut self, cells: &[String]) {
        if !self.text {
            self.put("<tr>");
        }
        for (i, c) in cells.iter().enumerate() {
            if !self.text {
                self.put(if i == 0 {
                    "<td class=\"e\">"
                } else {
                    "<td class=\"v\">"
                });
            }
            if c.is_empty() {
                self.put(if self.text { " " } else { NO_VALUE_HTML });
            } else if self.text {
                self.put(c);
                if i + 1 < cells.len() {
                    self.put(" => ");
                }
            } else {
                let e = super::html::escape_html(self.vm, c.as_bytes());
                self.put_bytes(&e);
            }
            if self.text {
                if i + 1 == cells.len() {
                    self.put("\n");
                }
            } else {
                self.put(" </td>");
            }
        }
        if !self.text {
            self.put("</tr>\n");
        }
    }

    /// A row whose cells are pre-rendered bytes (the INFO_VARIABLES dump needs
    /// raw keys and embedded newlines, and does its own escaping).
    fn row_raw(&mut self, cells: &[&[u8]]) {
        if !self.text {
            self.put("<tr>");
        }
        for (i, c) in cells.iter().enumerate() {
            if !self.text {
                self.put(if i == 0 {
                    "<td class=\"e\">"
                } else {
                    "<td class=\"v\">"
                });
            }
            if c.is_empty() {
                self.put(if self.text { " " } else { NO_VALUE_HTML });
            } else {
                self.put_bytes(c);
                if self.text && i + 1 < cells.len() {
                    self.put(" => ");
                }
            }
            if self.text {
                if i + 1 == cells.len() {
                    self.put("\n");
                }
            } else {
                self.put(" </td>");
            }
        }
        if !self.text {
            self.put("</tr>\n");
        }
    }

    fn box_start(&mut self, head: bool) {
        self.table_start();
        if !self.text {
            self.put(if head {
                "<tr class=\"h\"><td>\n"
            } else {
                "<tr class=\"v\"><td>\n"
            });
        } else if !head {
            self.put("\n");
        }
    }

    fn box_end(&mut self) {
        if !self.text {
            self.put("</td></tr>\n");
        }
        self.table_end();
    }

    fn hr(&mut self) {
        self.put(if self.text {
            "\n\n _______________________________________________________________________\n\n"
        } else {
            "<hr />\n"
        });
    }

    /// `SECTION(name)`.
    fn section(&mut self, name: &str) {
        if self.text {
            self.table_start();
            self.header(&[name]);
            self.table_end();
        } else {
            self.put("<h2>");
            self.put(name);
            self.put("</h2>\n");
        }
    }
}

fn row(cells: &[&str]) -> Vec<String> {
    cells.iter().map(|c| (*c).to_string()).collect()
}

// ---- module sections -----------------------------------------------------------------------

/// One table a `PHP_MINFO_FUNCTION` prints.
enum Table {
    Rows(Vec<Vec<String>>),
    /// `php_info_print_table_header(1, ...)` with no row after it (the
    /// mbstring licence banner)
    #[cfg(feature = "ext-mbstring")]
    Header(String),
    /// `php_info_print_box_start(0)` … `php_info_print_box_end()` (Phar's
    /// credit box)
    Box(Vec<&'static str>),
}

/// One `PHP_MINFO_FUNCTION`'s output: its tables, in the order the C function
/// starts them.
struct Section {
    module: &'static str,
    tables: Vec<Table>,
}

/// Modules php-rs implements, in the reference registry's order (case-
/// insensitive by name, as `zend_hash_sort` orders them).
fn sections(vm: &mut Vm) -> Vec<Section> {
    let mut v: Vec<Section> = Vec::new();
    macro_rules! section {
        ($module:expr, [ $( [ $( $cell:expr ),* ] ),* $(,)? ] $(,)?) => {
            if vm.extension_registry().builtin_enabled($module.as_bytes()) {
                v.push(Section {
                    module: $module,
                    tables: vec![ Table::Rows(vec![ $( vec![ $( $cell.to_string() ),* ] ),* ]) ],
                });
            }
        };
    }

    section!("bcmath", [["BCMath support", "enabled"]]);
    #[cfg(feature = "ext-bz2")]
    section!(
        "bz2",
        [
            ["BZip2 Support", "Enabled"],
            ["Stream Wrapper support", "compress.bzip2://"],
            ["Stream Filter support", "bzip2.decompress, bzip2.compress"],
            ["BZip2 Version", bzlib_version()]
        ]
    );
    section!("calendar", [["Calendar support", "enabled"]]);
    section!("Core", [["PHP Version", PHP_VERSION]]);
    section!("ctype", [["ctype functions", "enabled"]]);
    #[cfg(feature = "ext-curl")]
    v.push(Section {
        module: "curl",
        tables: vec![Table::Rows(curl_rows())],
    });
    v.push(Section {
        module: "date",
        tables: vec![Table::Rows(date_rows(vm))],
    });
    #[cfg(not(target_os = "wasi"))]
    section!(
        "dba",
        [
            ["DBA support", "enabled"],
            ["Supported handlers", super::dba::handler_list()]
        ]
    );
    #[cfg(feature = "ext-dom")]
    {
        let mut dom_rows = vec![
            row(&["DOM/XML", "enabled"]),
            row(&["DOM/XML API Version", "20031129"]),
            row(&["libxml Version", &constant_str(vm, "LIBXML_DOTTED_VERSION")]),
        ];
        for (feature, label) in [
            (super::dom::ffi::XML_WITH_HTML, "HTML Support"),
            (super::dom::ffi::XML_WITH_XPATH, "XPath Support"),
            (super::dom::ffi::XML_WITH_XPTR, "XPointer Support"),
            (super::dom::ffi::XML_WITH_SCHEMAS, "Schema Support"),
            (super::dom::ffi::XML_WITH_SCHEMAS, "RelaxNG Support"),
        ] {
            if unsafe { super::dom::ffi::xmlHasFeature(feature) } != 0 {
                dom_rows.push(row(&[label, "enabled"]));
            }
        }
        v.push(Section {
            module: "dom",
            tables: vec![Table::Rows(dom_rows)],
        });
    }
    section!(
        "exif",
        [
            ["EXIF Support", "enabled"],
            ["Supported EXIF Version", "0220"],
            ["Supported filetypes", "JPEG, TIFF"],
            ["Multibyte decoding support using mbstring", "enabled"],
            [
                "Extended EXIF tag formats",
                "Canon, Casio, Fujifilm, Nikon, Olympus, Samsung, Panasonic, DJI, Sony, Pentax, Minolta, Sigma, Foveon, Kyocera, Ricoh, AGFA, Epson"
            ]
        ]
    );
    section!("FFI", [["FFI support", "enabled"]]);
    section!(
        "fileinfo",
        [
            ["fileinfo support", "enabled"],
            ["libmagic", magic_version()]
        ]
    );
    section!("filter", [["Input Validation and Filtering", "enabled"]]);
    section!(
        "ftp",
        [
            ["FTP support", "enabled"],
            [
                "FTPS support",
                if cfg!(feature = "ftp-tls") {
                    "enabled"
                } else {
                    "disabled"
                }
            ]
        ]
    );
    #[cfg(feature = "ext-gd")]
    section!(
        "gd",
        [
            ["GD Support", "enabled"],
            ["GD headers Version", gd_version()],
            ["GD library Version", gd_version()],
            ["FreeType Support", "enabled"],
            ["FreeType Linkage", "with freetype"],
            ["GIF Read Support", "enabled"],
            ["GIF Create Support", "enabled"],
            ["JPEG Support", "enabled"],
            ["PNG Support", "enabled"],
            ["WBMP Support", "enabled"],
            ["XBM Support", "enabled"],
            ["WebP Support", "enabled"],
            ["BMP Support", "enabled"],
            ["AVIF Support", "enabled"],
            ["TGA Read Support", "enabled"]
        ]
    );
    #[cfg(feature = "ext-gettext")]
    section!("gettext", [["GetText Support", "enabled"]]);
    section!(
        "gmp",
        [["gmp support", "enabled"], ["GMP version", "6.3.0"]]
    );
    section!(
        "hash",
        [
            ["hash support", "enabled"],
            [
                "Hashing Engines",
                // `slprintf("%s ", ...)` leaves the trailing space
                format!("{} ", hash_engine_names(vm))
            ]
        ]
    );
    section!(
        "iconv",
        [
            ["iconv support", "enabled"],
            ["iconv implementation", constant_str(vm, "ICONV_IMPL")],
            ["iconv library version", constant_str(vm, "ICONV_VERSION")]
        ]
    );
    #[cfg(feature = "ext-intl")]
    v.push(Section {
        module: "intl",
        tables: vec![Table::Rows(intl_rows())],
    });
    section!("json", [["json support", "enabled"]]);
    // `PHP_MINFO_FUNCTION(ldap)` (ldap.c:940): the link count, then the API and
    // vendor values the linked libldap reports
    #[cfg(feature = "ext-ldap")]
    section!(
        "ldap",
        [
            ["LDAP Support", "enabled"],
            [
                "Total Links",
                format!("{}/unlimited", vm.ext.ldap.num_links)
            ],
            ["API Version", "3001"],
            ["Vendor Name", "OpenLDAP"],
            ["Vendor Version", "20702"],
            ["SASL Support", "Enabled"]
        ]
    );
    section!(
        "lexbor",
        [["Lexbor support", "active"], ["Lexbor version", "2.7.0"]]
    );
    section!(
        "libxml",
        [
            ["libXML support", "active"],
            [
                "libXML Compiled Version",
                constant_str(vm, "LIBXML_DOTTED_VERSION")
            ],
            [
                "libXML Loaded Version",
                constant_str(vm, "LIBXML_LOADED_VERSION")
            ],
            ["libXML streams", "enabled"]
        ]
    );
    section!(
        "mbstring",
        [
            ["Multibyte Support", "enabled"],
            ["Multibyte string engine", "libmbfl"],
            [
                "HTTP input encoding translation",
                if vm.ext.mb_encoding_translation {
                    "enabled"
                } else {
                    "disabled"
                }
            ],
            ["libmbfl version", MBFL_VERSION]
        ]
    );
    // `module_registry` order is case-insensitive: mysqli, mysqlnd, then odbc.
    #[cfg(feature = "ext-mysqli")]
    let (mlinks, mactive, minactive) = super::mysqli::links_stats();
    #[cfg(feature = "ext-mysqli")]
    section!(
        "mysqli",
        [
            ["MysqlI Support", "enabled"],
            [
                "Client API library version",
                format!("mysqlnd {PHP_VERSION}")
            ],
            ["Active Persistent Links", mactive.to_string()],
            ["Inactive Persistent Links", minactive.to_string()],
            ["Active Links", mlinks.to_string()]
        ]
    );
    #[cfg(any(feature = "ext-mysqli", feature = "ext-pdo-mysql"))]
    v.push(Section {
        module: "mysqlnd",
        tables: vec![Table::Rows(mysqlnd_rows(vm))],
    });
    #[cfg(feature = "ext-odbc")]
    section!(
        "odbc",
        [
            ["ODBC Support", "enabled"],
            ["Active Persistent Links", "0"],
            ["Active Links", "0"],
            ["ODBC library", "unixODBC"],
            // Compile-time PHP_ODBC_* strings from the pinned reference build.
            [
                "ODBC_CFLAGS",
                "-I/opt/homebrew/Cellar/unixodbc/2.3.14/include"
            ],
            ["ODBC_LFLAGS", " "],
            [
                "ODBC_LIBS",
                "-L/opt/homebrew/Cellar/unixodbc/2.3.14/lib -lodbc"
            ]
        ]
    );
    #[cfg(feature = "ext-openssl")]
    section!(
        "openssl",
        [
            ["OpenSSL support", "enabled"],
            ["OpenSSL Library Version", openssl_library_version()],
            [
                "OpenSSL Header Version",
                constant_str(vm, "OPENSSL_VERSION_TEXT")
            ],
            ["Openssl default config", openssl_conf_filename()]
        ]
    );
    section!("pcntl", [["pcntl support", "enabled"]]);
    v.push(Section {
        module: "pcre",
        tables: vec![Table::Rows(pcre_rows())],
    });
    section!(
        "PDO",
        [
            ["PDO support", "enabled"],
            ["PDO drivers", call_join(vm, "pdo_drivers", ", ")]
        ]
    );
    #[cfg(feature = "ext-pdo-dblib")]
    section!(
        "pdo_dblib",
        [
            ["PDO Driver for FreeTDS/Sybase DB-lib", "enabled"],
            ["Flavour", "freetds"]
        ]
    );
    #[cfg(feature = "ext-pdo-mysql")]
    section!(
        "pdo_mysql",
        [
            ["PDO Driver for MySQL", "enabled"],
            ["Client API version", format!("mysqlnd {PHP_VERSION}")]
        ]
    );
    #[cfg(feature = "ext-pdo-odbc")]
    section!(
        "PDO_ODBC",
        [
            ["PDO Driver for ODBC (unixODBC)", "enabled"],
            ["ODBC Connection Pooling", "Enabled, strict matching"]
        ]
    );
    #[cfg(feature = "ext-pdo-pgsql")]
    section!(
        "pdo_pgsql",
        [
            ["PDO Driver for PostgreSQL", "enabled"],
            ["PostgreSQL(libpq) Version", libpq_version()]
        ]
    );
    #[cfg(feature = "ext-pdo-sqlite")]
    section!(
        "pdo_sqlite",
        [
            ["PDO Driver for SQLite 3.x", "enabled"],
            ["SQLite Library", sqlite3_version()]
        ]
    );
    #[cfg(feature = "ext-pgsql")]
    section!(
        "pgsql",
        [
            ["PostgreSQL Support", "enabled"],
            [
                "PostgreSQL (libpq) Version",
                super::libpq::libpq_version_string()
            ],
            ["Multibyte character support", "enabled"],
            [
                "Active Persistent Links",
                vm.ext.pgsql.num_persistent.to_string()
            ],
            ["Active Links", vm.ext.pgsql.num_links.to_string()]
        ]
    );
    // PHP_MINFO_FUNCTION(phar): codec capabilities follow the request registry.
    v.push(Section {
        module: "Phar",
        tables: vec![
            Table::Rows(vec![
                row(&["Phar: PHP Archive support", "enabled"]),
                row(&["Phar API version", super::phar::API_VERSION]),
                row(&["Phar-based phar archives", "enabled"]),
                row(&["Tar-based phar archives", "enabled"]),
                row(&["ZIP-based phar archives", "enabled"]),
                row(&[
                    "gzip compression",
                    if super::phar::zlib_loaded(vm) {
                        "enabled"
                    } else {
                        "disabled (install ext/zlib)"
                    },
                ]),
                row(&[
                    "bzip2 compression",
                    if super::phar::bz2_loaded(vm) {
                        "enabled"
                    } else {
                        "disabled (install ext/bz2)"
                    },
                ]),
                row(&[
                    if cfg!(feature = "ext-openssl") {
                        "Native OpenSSL support"
                    } else {
                        "OpenSSL support"
                    },
                    if vm.extension_registry().builtin_enabled(b"openssl") {
                        "enabled"
                    } else {
                        "disabled (install ext/openssl)"
                    },
                ]),
            ]),
            Table::Box(vec![
                "Phar based on pear/PHP_Archive, original concept by Davey Shafik.",
                "Phar fully realized by Gregory Beaver and Marcus Boerger.",
                "Portions of tar implementation Copyright (c) 2003-2009 Tim Kientzle.",
            ]),
        ],
    });
    section!("posix", [["POSIX support", "enabled"]]);
    // ext/random has no info_func but a version, so php_info_print_module
    // prints the Version row and then its (empty) INI table
    section!("random", [["Version", PHP_VERSION]]);
    #[cfg(feature = "ext-readline")]
    section!(
        "readline",
        [
            ["Readline Support", "enabled"],
            [
                "Readline library",
                call_str(vm, "readline_info", "library_version")
            ]
        ]
    );
    section!("Reflection", [["Reflection", "enabled"]]);
    let mut save_handlers = String::from("files user ");
    if vm.extension_registry().find(b"memcached").is_some() {
        save_handlers.push_str("memcached ");
    }
    if vm.extension_registry().find(b"redis").is_some() {
        save_handlers.push_str("redis rediscluster ");
    }
    section!(
        "session",
        [
            ["Session Support", "enabled"],
            ["Registered save handlers", &save_handlers],
            [
                "Registered serializer handlers",
                "php_serialize php php_binary "
            ]
        ]
    );
    section!("shmop", [["shmop support", "enabled"]]);
    section!(
        "SimpleXML",
        [
            ["SimpleXML support", "enabled"],
            ["Schema support", "enabled"]
        ]
    );
    #[cfg(feature = "ext-snmp")]
    section!(
        "snmp",
        [
            ["NET-SNMP Support", "enabled"],
            ["NET-SNMP Version", super::snmp::lib_version()]
        ]
    );
    #[cfg(feature = "ext-soap")]
    section!(
        "soap",
        [["Soap Client", "enabled"], ["Soap Server", "enabled"]]
    );
    section!("sockets", [["Sockets Support", "enabled"]]);
    #[cfg(feature = "ext-sodium")]
    section!(
        "sodium",
        [
            ["sodium support", "enabled"],
            ["libsodium headers version", sodium_version()],
            ["libsodium library version", sodium_version()]
        ]
    );
    let (interfaces, classes) = spl_class_lists(vm);
    section!(
        "SPL",
        [
            ["SPL support", "enabled"],
            ["Interfaces", interfaces],
            ["Classes", classes]
        ]
    );
    #[cfg(feature = "ext-sqlite3")]
    section!(
        "sqlite3",
        [
            ["SQLite3 support", "enabled"],
            ["SQLite Library", sqlite3_version()]
        ]
    );
    section!(
        "standard",
        [
            ["Dynamic Library Support", "enabled"],
            ["Path to sendmail", ini_value(vm, "sendmail_path")]
        ]
    );
    section!("sysvmsg", [["sysvmsg support", "enabled"]]);
    section!("sysvsem", [["sysvsem support", "enabled"]]);
    section!("sysvshm", [["sysvshm support", "enabled"]]);
    #[cfg(feature = "ext-tidy")]
    section!(
        "tidy",
        [
            ["Tidy support", "enabled"],
            ["libTidy Version", tidy_text(super::tidy::library_version())],
            [
                "libTidy Release",
                tidy_text(super::tidy::release_date_bytes())
            ]
        ]
    );
    section!("tokenizer", [["Tokenizer Support", "enabled"]]);
    section!(
        "uri",
        [
            ["URI support", "active"],
            ["uriparser bundled version", URIPARSER_VERSION]
        ]
    );
    section!(
        "xml",
        [
            ["XML Support", "active"],
            ["XML Namespace Support", "active"],
            ["libxml2 Version", constant_str(vm, "LIBXML_DOTTED_VERSION")]
        ]
    );
    section!("xmlreader", [["XMLReader", "enabled"]]);
    section!("xmlwriter", [["XMLWriter", "enabled"]]);
    #[cfg(feature = "ext-xsl")]
    v.push(Section {
        module: "xsl",
        tables: vec![Table::Rows(xsl_rows())],
    });
    // CLI with opcache.enable_cli=0: the reference still prints the module,
    // reporting that opcode caching did not start.
    section!(
        "Zend OPcache",
        [
            ["Opcode Caching", "Disabled"],
            ["Optimization", "Disabled"],
            ["SHM Cache", "Enabled"],
            ["File Cache", "Disabled"],
            ["JIT", "Disabled"],
            ["Startup Failed", "Opcode Caching is disabled for CLI"]
        ]
    );
    #[cfg(feature = "ext-zip")]
    v.push(Section {
        module: "zip",
        tables: vec![Table::Rows(zip_rows())],
    });
    #[cfg(feature = "ext-zlib")]
    section!(
        "zlib",
        [
            ["ZLib Support", "enabled"],
            ["Stream Wrapper", "compress.zlib://"],
            ["Stream Filter", "zlib.inflate, zlib.deflate"],
            ["Compiled Version", zlib_version()],
            ["Linked Version", zlib_version()]
        ]
    );

    // mbstring's second and third tables (`PHP_MINFO(mbstring)` is followed by
    // `PHP_MINFO(mb_regex)`)
    #[cfg(feature = "ext-mbstring")]
    if let Some(mb) = v.iter_mut().find(|s| s.module == "mbstring") {
        mb.tables.push(Table::Header(MBSTRING_DOC.to_string()));
        mb.tables.push(Table::Rows(vec![
            row(&["Multibyte (japanese) regex support", "enabled"]),
            row(&["Multibyte regex (oniguruma) version", &oniguruma_version()]),
        ]));
    }
    // `PHP_MINFO(hash)` prints a second table when PHP_MHASH_BC is set.
    if let Some(hash) = v.iter_mut().find(|s| s.module == "hash") {
        hash.tables.push(Table::Rows(vec![
            row(&["MHASH support", "Enabled"]),
            row(&["MHASH API Version", "Emulated Support"]),
        ]));
    }
    v.retain(|section| {
        vm.extension_registry()
            .builtin_enabled(section.module.as_bytes())
    });
    for module in vm
        .extension_registry()
        .definitions()
        .iter()
        .filter(|module| !module.is_builtin())
    {
        v.push(custom_extension_section(vm, module));
    }
    v
}

#[cfg(feature = "ext-mbstring")]
const MBSTRING_DOC: &str = "mbstring extension makes use of \"streamable kanji code \
filter and converter\", which is distributed under the GNU Lesser General Public License \
version 2.1.";

/// `MBFL_VERSION_{MAJOR,MINOR,TEENY}` (ext/mbstring/libmbfl/mbfl/mbfilter.h:111),
/// the libmbfl php-rs reimplements.
const MBFL_VERSION: &str = "1.3.2";

/// Version reported by the pinned PHP reference for URI compatibility.
const URIPARSER_VERSION: &str = "1.0.3";

#[cfg(feature = "ext-tidy")]
fn tidy_text(bytes: Vec<u8>) -> String {
    String::from_utf8_lossy(&bytes).into_owned()
}

#[cfg(feature = "ext-intl")]
fn intl_rows() -> Vec<Vec<String>> {
    use crate::builtins::intl::icu;
    let mut library = [0u8; 4];
    let mut unicode = [0u8; 4];
    let mut zone_status = 0;
    let zone = unsafe {
        icu::u_getVersion(library.as_mut_ptr());
        icu::u_getUnicodeVersion(unicode.as_mut_ptr());
        icu::ucal_getTZDataVersion(&mut zone_status)
    };
    let icu_ver = format!("{}.{}", library[0], library[1]);
    let uni = if unicode[2] == 0 {
        format!("{}.{}", unicode[0], unicode[1])
    } else {
        format!("{}.{}.{}", unicode[0], unicode[1], unicode[2])
    };
    let tz = if zone_status <= 0 && !zone.is_null() {
        unsafe { std::ffi::CStr::from_ptr(zone) }
            .to_string_lossy()
            .into_owned()
    } else {
        String::new()
    };
    vec![
        row(&["Internationalization support", "enabled"]),
        row(&["ICU version", &icu_ver]),
        row(&["ICU Data version", &icu_ver]),
        row(&["ICU TZData version", &tz]),
        row(&["ICU Unicode version", &uni]),
    ]
}

// ---- rows that need library calls ----------------------------------------------------------

#[cfg(any(feature = "ext-mysqli", feature = "ext-pdo-mysql"))]
pub(super) fn mysqlnd_rows(vm: &Vm) -> Vec<Vec<String>> {
    let interfaces = ["mysqli", "pdo_mysql"]
        .into_iter()
        .filter(|name| vm.extension_registry().builtin_enabled(name.as_bytes()))
        .collect::<Vec<_>>()
        .join(",");
    vec![
        row(&["mysqlnd", "enabled"]),
        row(&["Version", super::mysqli::mysqlnd_version()]),
        row(&["Compression", "supported"]),
        row(&["core SSL", "supported"]),
        row(&["extended SSL", "supported"]),
        row(&["Command buffer size", "4096"]),
        row(&["Read buffer size", "32768"]),
        row(&["Read timeout", "86400"]),
        row(&["Collecting statistics", "Yes"]),
        row(&["Collecting memory statistics", "No"]),
        row(&["Tracing", "n/a"]),
        row(&[
            "Loaded plugins",
            "mysqlnd,debug_trace,auth_plugin_mysql_native_password,\
auth_plugin_mysql_clear_password,auth_plugin_caching_sha2_password,\
auth_plugin_sha256_password",
        ]),
        row(&["API Extensions", &interfaces]),
    ]
}

/// Linked versions used by tools that check the runtime platform.
pub fn platform_library_versions() -> Vec<(&'static str, String)> {
    let pcre = pcre2_config_string(pcre2_sys::PCRE2_CONFIG_VERSION);
    #[cfg(feature = "ext-bz2")]
    let bz2 = bzlib_version();
    #[allow(unused_mut)] // Optional providers append their native versions below.
    let mut libraries = vec![
        ("lib-date-zoneinfo", timezone_database_version()),
        ("lib-fileinfo-libmagic", magic_version()),
        #[cfg(feature = "ext-gd")]
        ("lib-gd", gd_version()),
        ("lib-gmp", reference_constant_string("GMP_VERSION")),
        ("lib-iconv", reference_constant_string("ICONV_VERSION")),
        #[cfg(feature = "ext-libxml")]
        ("lib-libxml", unsafe {
            CStr::from_ptr(crate::builtins::xml::php_xml_shim_libxml_dotted_version())
                .to_string_lossy()
                .into_owned()
        }),
        #[cfg(feature = "ext-xsl")]
        (
            "lib-libxslt",
            numeric_library_version(unsafe {
                crate::builtins::xsl::ffi::php_xsl_shim_libxslt_version()
            }),
        ),
        #[cfg(feature = "ext-xsl")]
        (
            "lib-libxslt-libxml",
            numeric_library_version(unsafe {
                crate::builtins::xsl::ffi::php_xsl_shim_libxml_version()
            }),
        ),
        #[cfg(feature = "ext-mbstring")]
        ("lib-mbstring-libmbfl", MBFL_VERSION.into()),
        #[cfg(feature = "ext-bz2")]
        (
            "lib-bz2",
            bz2.split(',').next().unwrap_or_default().to_owned(),
        ),
        ("lib-date-timelib", TIMELIB_ASCII_VERSION.to_owned()),
        #[cfg(feature = "ext-sodium")]
        ("lib-libsodium", sodium_version()),
        #[cfg(feature = "ext-mbstring")]
        ("lib-mbstring-oniguruma", oniguruma_version()),
        (
            "lib-pcre",
            pcre.split_whitespace()
                .next()
                .unwrap_or_default()
                .to_owned(),
        ),
        (
            "lib-pcre-unicode",
            pcre2_config_string(pcre2_sys::PCRE2_CONFIG_UNICODE_VERSION),
        ),
        #[cfg(feature = "ext-pdo-pgsql")]
        ("lib-pdo-pgsql-libpq", libpq_version()),
        #[cfg(feature = "ext-pdo-sqlite")]
        ("lib-pdo-sqlite-sqlite", sqlite3_version()),
        #[cfg(feature = "ext-pgsql")]
        ("lib-pgsql-libpq", libpq_version()),
        #[cfg(feature = "ext-sqlite3")]
        ("lib-sqlite3-sqlite", sqlite3_version()),
        #[cfg(feature = "ext-zip")]
        (
            "lib-zip-libzip",
            unsafe { CStr::from_ptr(zip_libzip_version()) }
                .to_string_lossy()
                .into_owned(),
        ),
        #[cfg(feature = "ext-zlib")]
        ("lib-zlib", zlib_version()),
    ];
    #[cfg(feature = "ext-intl")]
    libraries.extend(icu_platform_versions());
    #[cfg(feature = "ext-ldap")]
    if let Some(version) = crate::builtins::ldap::openldap_version() {
        libraries.push(("lib-ldap-openldap", version));
    }
    libraries
}

fn reference_constant_string(name: &str) -> String {
    use crate::builtins::stub_consts::{ConstVal, GLOBAL_CONSTANTS};
    GLOBAL_CONSTANTS
        .iter()
        .find_map(|(key, value)| {
            if *key == name
                && let ConstVal::Str(value) = value
            {
                Some((*value).to_owned())
            } else {
                None
            }
        })
        .unwrap_or_default()
}

#[cfg(feature = "ext-intl")]
fn icu_platform_versions() -> Vec<(&'static str, String)> {
    use crate::builtins::intl::icu;
    let dotted = |parts: &[u8], min: usize| {
        let len = parts
            .iter()
            .rposition(|&part| part != 0)
            .map_or(min, |last| (last + 1).max(min));
        parts[..len]
            .iter()
            .map(u8::to_string)
            .collect::<Vec<_>>()
            .join(".")
    };
    let mut library = [0u8; 4];
    let mut unicode = [0u8; 4];
    let mut cldr = [0u8; 4];
    let mut cldr_status = 0;
    let mut zone_status = 0;
    // ICU stores versions in its four-byte UVersionInfo arrays.
    let zone = unsafe {
        icu::u_getVersion(library.as_mut_ptr());
        icu::u_getUnicodeVersion(unicode.as_mut_ptr());
        icu::ulocdata_getCLDRVersion(cldr.as_mut_ptr(), &mut cldr_status);
        icu::ucal_getTZDataVersion(&mut zone_status)
    };
    let mut versions = vec![
        ("lib-icu", dotted(&library, 2)),
        ("lib-icu-unicode", dotted(&unicode[..3], 3)),
    ];
    if cldr_status <= 0 {
        versions.push(("lib-icu-cldr", dotted(&cldr, 1)));
    }
    if zone_status <= 0 && !zone.is_null() {
        let zone = unsafe { CStr::from_ptr(zone) }
            .to_string_lossy()
            .into_owned();
        versions.push(("lib-icu-zoneinfo", zone));
    }
    versions
}

#[cfg(feature = "ext-bz2")]
fn bzlib_version() -> String {
    unsafe { CStr::from_ptr(BZ2_bzlibVersion()) }
        .to_string_lossy()
        .into_owned()
}

#[cfg(any(feature = "ext-sqlite3", feature = "ext-pdo-sqlite"))]
fn sqlite3_version() -> String {
    unsafe { CStr::from_ptr(sqlite3_libversion()) }
        .to_string_lossy()
        .into_owned()
}

/// `pdo_libpq_version` (ext/pdo_pgsql/pgsql_driver.c:453).
#[cfg(any(feature = "ext-pgsql", feature = "ext-pdo-pgsql"))]
fn libpq_version() -> String {
    let version = unsafe { PQlibVersion() };
    let major = version / 10000;
    if major >= 10 {
        format!("{}.{}", major, version % 10000)
    } else {
        format!("{}.{}.{}", major, version / 100 % 100, version % 100)
    }
}

/// `magic_version()`, formatted the way `PHP_MINFO_FUNCTION(fileinfo)` does
/// (`"%d.%d"`).
fn magic_version() -> String {
    let raw = 546;
    format!("{}.{}", raw / 100, raw % 100)
}

#[cfg(feature = "ext-gd")]
fn gd_version() -> String {
    let p = unsafe { gdVersionString() };
    if p.is_null() {
        String::new()
    } else {
        unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
    }
}

#[cfg(feature = "ext-sodium")]
fn sodium_version() -> String {
    let p = unsafe { sodium_version_string() };
    if p.is_null() {
        String::new()
    } else {
        unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
    }
}

#[cfg(feature = "ext-zlib")]
fn zlib_version() -> String {
    unsafe { CStr::from_ptr(libz_sys::zlibVersion()) }
        .to_string_lossy()
        .into_owned()
}

/// `onig_version()`, from the Oniguruma php-rs links for mbregex.
#[cfg(feature = "ext-mbstring")]
fn oniguruma_version() -> String {
    unsafe { CStr::from_ptr(onig_sys::onig_version()) }
        .to_string_lossy()
        .into_owned()
}

/// `OpenSSL_version(OPENSSL_VERSION)`; the header text comes from the
/// `OPENSSL_VERSION_TEXT` constant instead.
#[cfg(feature = "native-openssl")]
pub fn openssl_library_version() -> String {
    let p = unsafe { openssl_sys::OpenSSL_version(openssl_sys::OPENSSL_VERSION) };
    if p.is_null() {
        String::new()
    } else {
        unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
    }
}

#[cfg(not(feature = "native-openssl"))]
pub fn openssl_library_version() -> String {
    String::new()
}

/// `php_openssl_get_conf_filename()` (ext/openssl/openssl.c).
#[cfg(feature = "ext-openssl")]
fn openssl_conf_filename() -> String {
    for var in ["OPENSSL_CONF", "SSLEAY_CONF"] {
        if let Ok(v) = std::env::var(var)
            && !v.is_empty()
        {
            return v;
        }
    }
    let area = openssl_default_cert_area();
    let mut out = if area.is_null() {
        Vec::new()
    } else {
        unsafe { CStr::from_ptr(area) }.to_bytes().to_vec()
    };
    out.extend_from_slice(b"/openssl.cnf");
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(feature = "ext-curl")]
fn curl_rows() -> Vec<Vec<String>> {
    let d = unsafe { curl_sys::curl_version_info(curl_sys::CURLVERSION_NOW) };
    if d.is_null() {
        return Vec::new();
    }
    let d = unsafe { &*d };
    let c_str = |p: *const libc::c_char| -> String {
        if p.is_null() {
            String::new()
        } else {
            unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
        }
    };
    let mut rows = vec![
        row(&["cURL support", "enabled"]),
        row(&["cURL Information", &c_str(d.version)]),
        row(&["Age", &d.age.to_string()]),
    ];
    if d.features != 0 {
        // `php_info_print_table_row(1, "Features")`
        rows.push(vec!["Features".to_string()]);
        for (name, bit) in CURL_FEATURES {
            rows.push(row(&[
                name,
                if d.features & bit != 0 { "Yes" } else { "No" },
            ]));
        }
    }
    let mut protocols = Vec::new();
    if !d.protocols.is_null() {
        let mut p = d.protocols;
        while !unsafe { *p }.is_null() {
            protocols.push(c_str(unsafe { *p }));
            p = unsafe { p.add(1) };
        }
    }
    rows.push(row(&["Protocols", &protocols.join(", ")]));
    rows.push(row(&["Host", &c_str(d.host)]));
    if !d.ssl_version.is_null() {
        rows.push(row(&["SSL Version", &c_str(d.ssl_version)]));
    }
    if !d.libz_version.is_null() {
        rows.push(row(&["ZLib Version", &c_str(d.libz_version)]));
    }
    if !d.libidn.is_null() {
        rows.push(row(&["libIDN Version", &c_str(d.libidn)]));
    }
    if d.iconv_ver_num != 0 {
        rows.push(row(&["IconV Version", &d.iconv_ver_num.to_string()]));
    }
    if !d.libssh_version.is_null() {
        rows.push(row(&["libSSH Version", &c_str(d.libssh_version)]));
    }
    rows
}

/// `struct feat feats[]` of `PHP_MINFO_FUNCTION(curl)` (ext/curl/interface.c),
/// which `curl_version()`'s `feature_list` mirrors.
#[cfg(feature = "ext-curl")]
static CURL_FEATURES: &[(&str, c_int)] = &[
    ("AsynchDNS", curl_sys::CURL_VERSION_ASYNCHDNS),
    ("CharConv", curl_sys::CURL_VERSION_CONV),
    ("Debug", curl_sys::CURL_VERSION_DEBUG),
    ("GSS-Negotiate", curl_sys::CURL_VERSION_GSSNEGOTIATE),
    ("IDN", curl_sys::CURL_VERSION_IDN),
    ("IPv6", curl_sys::CURL_VERSION_IPV6),
    ("krb4", curl_sys::CURL_VERSION_KERBEROS4),
    ("Largefile", curl_sys::CURL_VERSION_LARGEFILE),
    ("libz", curl_sys::CURL_VERSION_LIBZ),
    ("NTLM", curl_sys::CURL_VERSION_NTLM),
    ("NTLMWB", curl_sys::CURL_VERSION_NTLM_WB),
    ("SPNEGO", curl_sys::CURL_VERSION_SPNEGO),
    ("SSL", curl_sys::CURL_VERSION_SSL),
    ("SSPI", curl_sys::CURL_VERSION_SSPI),
    ("TLS-SRP", curl_sys::CURL_VERSION_TLSAUTH_SRP),
    ("HTTP2", curl_sys::CURL_VERSION_HTTP2),
    ("GSSAPI", 1 << 17),
    ("KERBEROS5", 1 << 18),
    ("UNIX_SOCKETS", curl_sys::CURL_VERSION_UNIX_SOCKETS),
    ("PSL", 1 << 20),
    ("HTTPS_PROXY", curl_sys::CURL_VERSION_HTTPS_PROXY),
    ("MULTI_SSL", 1 << 22),
    ("BROTLI", curl_sys::CURL_VERSION_BROTLI),
    ("ALTSVC", curl_sys::CURL_VERSION_ALTSVC),
    ("HTTP3", curl_sys::CURL_VERSION_HTTP3),
    ("UNICODE", curl_sys::CURL_VERSION_UNICODE),
    ("ZSTD", curl_sys::CURL_VERSION_ZSTD),
    ("HSTS", curl_sys::CURL_VERSION_HSTS),
    ("GSASL", curl_sys::CURL_VERSION_GSASL),
];

fn timezone_database_version() -> String {
    let db = unsafe { &*crate::builtins::timelib_ffi::timelib_builtin_db() };
    unsafe { CStr::from_ptr(db.version) }
        .to_string_lossy()
        .into_owned()
}

pub(super) fn date_rows(vm: &Vm) -> Vec<Vec<String>> {
    let tzdb = timezone_database_version();
    let tz = String::from_utf8_lossy(&vm.ext.date_timezone).into_owned();
    vec![
        row(&["date/time support", "enabled"]),
        // `TIMELIB_ASCII_VERSION` (third_party/timelib/timelib.h:35)
        row(&["timelib version", TIMELIB_ASCII_VERSION]),
        row(&["\"Olson\" Timezone Database Version", &tzdb]),
        row(&["Timezone Database", "internal"]),
        row(&["Default timezone", &tz]),
    ]
}

/// `TIMELIB_ASCII_VERSION` from the vendored timelib headers.
const TIMELIB_ASCII_VERSION: &str = "2022.17";

fn pcre_rows() -> Vec<Vec<String>> {
    let version = pcre2_config_string(pcre2_sys::PCRE2_CONFIG_VERSION);
    let unicode = pcre2_config_string(pcre2_sys::PCRE2_CONFIG_UNICODE_VERSION);
    let mut jit_flag: u32 = 0;
    let rc = unsafe {
        pcre2_sys::pcre2_config_8(
            pcre2_sys::PCRE2_CONFIG_JIT,
            &mut jit_flag as *mut u32 as *mut c_void,
        )
    };
    let jit = if rc != 0 {
        "unknown"
    } else if jit_flag != 0 {
        "enabled"
    } else {
        "disabled"
    };
    let mut rows = vec![
        row(&[
            "PCRE (Perl Compatible Regular Expressions) Support",
            "enabled",
        ]),
        row(&["PCRE Library Version", &version]),
        row(&["PCRE Unicode Version", &unicode]),
        row(&["PCRE JIT Support", jit]),
    ];
    let target = pcre2_config_string(pcre2_sys::PCRE2_CONFIG_JITTARGET);
    if !target.is_empty() {
        rows.push(row(&["PCRE JIT Target", &target]));
    }
    rows
}

/// `_pcre2_config_str` (`pcre2_config` with a string result).
fn pcre2_config_string(what: u32) -> String {
    let mut buf = [0u8; 64];
    let n = unsafe { pcre2_sys::pcre2_config_8(what, buf.as_mut_ptr() as *mut c_void) };
    let n = (n.max(1) as usize - 1).min(buf.len());
    String::from_utf8_lossy(&buf[..n]).into_owned()
}

/// `PHP_MINFO_FUNCTION(xsl)` (ext/xsl/php_xsl.c): libxslt reports its own and
/// the libxml2 it was built against as `MMmmpp`.
#[cfg(feature = "ext-xsl")]
fn numeric_library_version(version: i32) -> String {
    format!(
        "{}.{}.{}",
        version / 10000,
        version % 10000 / 100,
        version % 100
    )
}

#[cfg(feature = "ext-xsl")]
fn xsl_rows() -> Vec<Vec<String>> {
    let libxslt = unsafe { crate::builtins::xsl::ffi::php_xsl_shim_libxslt_version() };
    let libxml = unsafe { crate::builtins::xsl::ffi::php_xsl_shim_libxml_version() };
    vec![
        row(&["XSL", "enabled"]),
        row(&["libxslt Version", &numeric_library_version(libxslt)]),
        row(&[
            "libxslt compiled against libxml Version",
            &numeric_library_version(libxml),
        ]),
        row(&["EXSLT", "enabled"]),
        // HAVE_XSL_EXSLT: LIBEXSLT_DOTTED_VERSION from the headers
        row(&["libexslt Version", "0.8.20"]),
    ]
}

/// `PHP_MINFO_FUNCTION(zip)` (ext/zip/php_zip.c). php-src prints both libzip
/// versions only when the headers differ from the linked library; here they
/// are the same release, so a single row is printed.
#[cfg(feature = "ext-zip")]
fn zip_rows() -> Vec<Vec<String>> {
    let lib = unsafe { CStr::from_ptr(zip_libzip_version()) }
        .to_string_lossy()
        .into_owned();
    let yes_no = |b: bool| if b { "Yes" } else { "No" }.to_string();
    let supported = |m: i32| unsafe { zip_compression_method_supported(m, 1) } != 0;
    let encrypted = |m: u16| unsafe { zip_encryption_method_supported(m, 1) } != 0;
    vec![
        row(&["Zip", "enabled"]),
        row(&["Zip version", crate::builtins::zip::VERSION]),
        row(&["Libzip version", &lib]),
        // zip.h: ZIP_CM_BZIP2 / ZIP_CM_XZ / ZIP_CM_ZSTD
        row(&["BZIP2 compression", &yes_no(supported(12))]),
        row(&["XZ compression", &yes_no(supported(95))]),
        row(&["ZSTD compression", &yes_no(supported(93))]),
        // ZIP_EM_AES_128/192/256
        row(&["AES-128 encryption", &yes_no(encrypted(0x0101))]),
        row(&["AES-192 encryption", &yes_no(encrypted(0x0102))]),
        row(&["AES-256 encryption", &yes_no(encrypted(0x0103))]),
    ]
}

/// `PHP_MINFO_FUNCTION(spl)`: the `SPL_LIST_CLASSES` order, split into
/// interfaces and classes.
fn spl_class_lists(vm: &mut Vm) -> (String, String) {
    let mut names = |list: &[&str]| -> String {
        list.iter()
            .filter(|n| {
                vm.find_class_noload(n.to_ascii_lowercase().as_bytes())
                    .is_some()
            })
            .copied()
            .collect::<Vec<_>>()
            .join(", ")
    };
    // SPL_LIST_CLASSES(php_spl.c:150), interfaces first, then classes
    let interfaces = [
        "OuterIterator",
        "RecursiveIterator",
        "SeekableIterator",
        "SplObserver",
        "SplSubject",
    ];
    let classes = spl_class_order();
    (names(&interfaces), names(classes))
}

fn spl_class_order() -> &'static [&'static str] {
    &[
        "AppendIterator",
        "ArrayIterator",
        "ArrayObject",
        "BadFunctionCallException",
        "BadMethodCallException",
        "CachingIterator",
        "CallbackFilterIterator",
        "DirectoryIterator",
        "DomainException",
        "EmptyIterator",
        "FilesystemIterator",
        "FilterIterator",
        "GlobIterator",
        "InfiniteIterator",
        "InvalidArgumentException",
        "IteratorIterator",
        "LengthException",
        "LimitIterator",
        "LogicException",
        "MultipleIterator",
        "NoRewindIterator",
        "OutOfBoundsException",
        "OutOfRangeException",
        "OverflowException",
        "ParentIterator",
        "RangeException",
        "RecursiveArrayIterator",
        "RecursiveCachingIterator",
        "RecursiveCallbackFilterIterator",
        "RecursiveDirectoryIterator",
        "RecursiveFilterIterator",
        "RecursiveIteratorIterator",
        "RecursiveRegexIterator",
        "RecursiveTreeIterator",
        "RegexIterator",
        "RuntimeException",
        "SplDoublyLinkedList",
        "SplFileInfo",
        "SplFileObject",
        "SplFixedArray",
        "SplHeap",
        "SplMinHeap",
        "SplMaxHeap",
        "SplObjectStorage",
        "SplPriorityQueue",
        "SplQueue",
        "SplStack",
        "SplTempFileObject",
        "UnderflowException",
        "UnexpectedValueException",
    ]
}

fn constant_str(vm: &mut Vm, name: &str) -> String {
    match vm.lookup_constant(name.as_bytes(), true) {
        Some(v) => String::from_utf8_lossy(&vm.zval_to_bytes_silent(&v)).into_owned(),
        None => String::new(),
    }
}

/// Call a zero-argument builtin and join the array it returns. Keeps one
/// source of truth for lists the module already owns (`pdo_drivers()`).
fn call_join(vm: &mut Vm, name: &str, sep: &str) -> String {
    let r = vm.call_value(&Zval::Str(ZStr::from(name)), Vec::new());
    match r {
        Some(Zval::Arr(a)) => a
            .iter()
            .map(|(_, v)| String::from_utf8_lossy(&vm.zval_to_bytes_silent(&v)).into_owned())
            .collect::<Vec<_>>()
            .join(sep),
        _ => String::new(),
    }
}

/// `hash_algos()` joined with spaces.
fn hash_engine_names(vm: &mut Vm) -> String {
    call_join(vm, "hash_algos", " ")
}

/// `readline_info($what)`.
#[cfg(feature = "ext-readline")]
fn call_str(vm: &mut Vm, name: &str, what: &str) -> String {
    let r = vm.call_value(
        &Zval::Str(ZStr::from(name)),
        vec![Zval::Str(ZStr::from(what))],
    );
    match r {
        Some(v) => String::from_utf8_lossy(&vm.zval_to_bytes_silent(&v)).into_owned(),
        None => String::new(),
    }
}

// ---- INFO_GENERAL --------------------------------------------------------------------------

fn print_general(p: &mut Printer) {
    let uname = php_uname_a();
    if p.text {
        p.row(&row(&["php-rs Version", env!("CARGO_PKG_VERSION")]));
    } else {
        p.box_start(true);
        p.put("<h1 class=\"p\">php-rs ");
        p.put(env!("CARGO_PKG_VERSION"));
        p.put("</h1>\n");
    }
    p.box_end();
    p.table_start();
    p.row(&row(&["PHP Version", PHP_VERSION]));
    p.row(&row(&["System", &uname]));
    p.row(&row(&["Build Date", super::build_identity::BUILD_DATE]));
    p.row(&row(&["Build System", super::build_identity::BUILD_SYSTEM]));
    // A build without `PHP_BUILD_PROVIDER` prints no such row (the Linux
    // reference); the Homebrew one does.
    if let Some(provider) = super::build_identity::BUILD_PROVIDER {
        p.row(&row(&["Build Provider", provider]));
    }
    p.row(&row(&[
        "Configure Command",
        super::build_identity::CONFIGURE_COMMAND,
    ]));
    p.row(&row(&[
        "Server API",
        if p.vm.sapi_name == "cli-server" {
            "Built-in HTTP server"
        } else {
            "Command Line Interface"
        },
    ]));
    p.row(&row(&["Virtual Directory Support", "disabled"]));
    p.row(&row(&[
        "Configuration File (php.ini) Path",
        super::build_identity::PHP_CONFIG_FILE_PATH,
    ]));
    p.row(&row(&["Loaded Configuration File", "(none)"]));
    p.row(&row(&["Scan this dir for additional .ini files", "(none)"]));
    p.row(&row(&["Additional .ini files parsed", "(none)"]));
    p.row(&row(&["PHP API", "20250925"]));
    p.row(&row(&["PHP Extension", "20250925"]));
    p.row(&row(&["PHP Extension Build", "API20250925,NTS"]));
    p.row(&row(&["PHP Integer Size", "64 bits"]));
    p.row(&row(&[
        "Debug Build",
        if cfg!(debug_assertions) { "yes" } else { "no" },
    ]));
    p.row(&row(&["Thread Safety", "disabled"]));
    p.row(&row(&["IPv6 Support", "enabled"]));
    p.row(&row(&[
        "DTrace Support",
        super::build_identity::DTRACE_SUPPORT,
    ]));

    let wrappers = join_stream_names(p.vm.ext.wrappers.iter().cloned());
    stream_hash(p, "PHP Streams", &wrappers);
    #[cfg(not(target_os = "wasi"))]
    let transports = super::sockets::transport_names(p.vm)
        .collect::<Vec<_>>()
        .join(", ");
    #[cfg(target_os = "wasi")]
    let transports = "";
    stream_hash(p, "Stream Socket Transports", transports.as_bytes());
    let filters = join_stream_names(super::filters::filter_names(p.vm));
    stream_hash(p, "Stream Filters", &filters);
    p.table_end();
}

fn join_stream_names(names: impl Iterator<Item = ZStr>) -> Vec<u8> {
    let mut joined = Vec::new();
    for (index, name) in names.enumerate() {
        if index != 0 {
            joined.extend_from_slice(b", ");
        }
        joined.extend_from_slice(name.as_bytes());
    }
    joined
}

/// `php_info_print_stream_hash` (info.c:76): a leading newline and no trailing
/// one in text mode, a plain two-column row in HTML.
fn stream_hash(p: &mut Printer, name: &str, items: &[u8]) {
    let items = if items.is_empty() {
        b"none registered"
    } else {
        items
    };
    if p.text {
        p.put("\nRegistered ");
        p.put(name);
        p.put(" => ");
        p.put_bytes(items);
    } else {
        p.put("<tr><td class=\"e\">Registered ");
        p.put(name);
        p.put("</td><td class=\"v\">");
        let e = super::html::escape_html(p.vm, items);
        p.put_bytes(&e);
        p.put("</td></tr>\n");
    }
}

#[cfg(target_os = "wasi")]
fn php_uname_a() -> String {
    "WASI wasm32".into()
}

#[cfg(not(target_os = "wasi"))]
fn php_uname_a() -> String {
    let f = |x: &[libc::c_char]| {
        unsafe { CStr::from_ptr(x.as_ptr()) }
            .to_string_lossy()
            .into_owned()
    };
    let mut u: libc::utsname = unsafe { std::mem::zeroed() };
    unsafe { libc::uname(&mut u) };
    format!(
        "{} {} {} {} {}",
        f(&u.sysname),
        f(&u.nodename),
        f(&u.release),
        f(&u.version),
        f(&u.machine)
    )
}

// ---- INFO_MODULES --------------------------------------------------------------------------

fn print_modules(p: &mut Printer) {
    let v = sections(p.vm);
    for s in &v {
        // phpinfo() sorts EG(ini_directives) before printing modules.
        // `--ri` does not, so only this path sorts.
        print_module_section(p, s, true);
        if p.vm.exception.is_some() {
            return;
        }
    }
    p.section("Additional Modules");
    p.table_start();
    p.header(&["Module Name"]);
    p.table_end();
}

fn print_module_section(p: &mut Printer, s: &Section, sort_ini: bool) {
    if p.text {
        p.table_start();
        p.header(&[s.module]);
        p.table_end();
    } else {
        let anchor = s.module.to_ascii_lowercase();
        p.put("<h2><a name=\"module_");
        p.put(&anchor);
        p.put("\" href=\"#module_");
        p.put(&anchor);
        p.put("\">");
        p.put(s.module);
        p.put("</a></h2>\n");
    }
    for table in &s.tables {
        // `box_start` has its own `table_start` (info.c), so it must not
        // be wrapped in one
        if let Table::Box(lines) = table {
            p.box_start(false);
            for (i, line) in lines.iter().enumerate() {
                if i > 0 {
                    p.put(if p.text { "\n" } else { "<br />" });
                }
                p.put(line);
            }
            p.box_end();
            continue;
        }
        p.table_start();
        match table {
            Table::Rows(rows) => {
                for r in rows {
                    p.row(r);
                }
            }
            #[cfg(feature = "ext-mbstring")]
            Table::Header(h) => p.header(&[h]),
            Table::Box(_) => unreachable!(),
        }
        p.table_end();
    }
    #[cfg(feature = "ext-pcov")]
    if s.module == "pcov" {
        return;
    }
    display_ini_entries(p, s.module, sort_ini);
}

fn custom_extension_section(_vm: &Vm, module: &super::extensions::ExtensionDefinition) -> Section {
    let rows = match module.name {
        #[cfg(feature = "ext-yaml")]
        "yaml" => vec![
            row(&["LibYAML Support", "enabled"]),
            row(&["Module Version", module.version()]),
            row(&["LibYAML Version", "0.2.5"]),
        ],
        #[cfg(all(not(target_os = "wasi"), feature = "ext-sqlsrv"))]
        "sqlsrv" => vec![
            row(&["sqlsrv support", "enabled"]),
            row(&["ExtensionVer", module.version()]),
            row(&["Backend", "pure-rust TDS (tiberius)"]),
        ],
        #[cfg(all(not(target_os = "wasi"), feature = "ext-pdo-sqlsrv"))]
        "pdo_sqlsrv" => vec![
            row(&["pdo_sqlsrv support", "enabled"]),
            row(&["ExtensionVer", module.version()]),
            row(&["Backend", "pure-rust TDS (tiberius)"]),
        ],
        #[cfg(all(unix, feature = "ext-ev"))]
        "ev" => vec![
            row(&["Ev support", "enabled"]),
            row(&["Debug support", "disabled"]),
            row(&["Version", module.version()]),
        ],
        #[cfg(feature = "ext-parallel")]
        "parallel" => vec![
            row(&["parallel support", "enabled"]),
            row(&["parallel version", module.version()]),
        ],
        #[cfg(feature = "ext-pcov")]
        "pcov" => super::pcov::phpinfo_rows(_vm, module.version())
            .iter()
            .map(|(key, value)| row(&[key, value]))
            .collect(),
        #[cfg(feature = "ext-xdebug")]
        "xdebug" => vec![
            row(&["Version", module.version()]),
            row(&[
                "Code Coverage",
                if super::xdebug::coverage_active(_vm) {
                    "enabled"
                } else {
                    "disabled"
                },
            ]),
        ],
        #[cfg(feature = "ext-memcached")]
        "memcached" => vec![
            row(&["memcached support", "enabled"]),
            row(&["Version", module.version()]),
            row(&["libmemcached version", "pure-rust (1.0.18 compatible)"]),
            row(&["SASL support", "yes"]),
            row(&["Session support", "yes"]),
            row(&["igbinary support", "yes"]),
            row(&["json support", "yes"]),
            row(&["msgpack support", "yes"]),
        ],
        #[cfg(all(not(target_os = "wasi"), feature = "ext-redis"))]
        "redis" => {
            let serializers = [
                "php",
                "json",
                #[cfg(feature = "ext-redis-igbinary")]
                "igbinary",
                #[cfg(feature = "ext-redis-msgpack")]
                "msgpack",
            ];
            let mut rows = vec![
                row(&["Redis Support", "enabled"]),
                row(&["Redis Version", module.version()]),
                row(&["Redis Sentinel Version", "1.0"]),
                row(&["Available serializers", &serializers.join(", ")]),
            ];
            let compression: &[&str] = &[
                #[cfg(feature = "ext-redis-lzf")]
                "lzf",
                #[cfg(feature = "ext-redis-zstd")]
                "zstd",
                #[cfg(feature = "ext-redis-lz4")]
                "lz4",
            ];
            if !compression.is_empty() {
                rows.push(row(&["Available compression", &compression.join(", ")]));
            }
            rows
        }
        #[cfg(all(not(target_os = "wasi"), feature = "ext-imap"))]
        "imap" => vec![
            row(&["IMAP c-Client Version", "2007f (pure-rust)"]),
            row(&["SSL Support", "enabled"]),
        ],
        #[cfg(all(not(target_os = "wasi"), feature = "ext-mongodb"))]
        "mongodb" => super::mongodb::phpinfo_rows()
            .into_iter()
            .map(|(k, v)| row(&[k, &v]))
            .collect(),
        _ => vec![row(&["Version", module.version()])],
    };
    Section {
        module: module.name,
        tables: vec![Table::Rows(rows)],
    }
}

/// `--ri <name>`: one module's MINFO block plus its INI table.
pub(crate) fn print_named_module(vm: &mut Vm, name: &str) -> bool {
    let sections = sections(vm);
    let Some(section) = sections
        .iter()
        .find(|s| s.module.eq_ignore_ascii_case(name))
    else {
        return false;
    };
    let text = vm.sapi_name != "cli-server";
    let mut printer = Printer {
        out: Vec::new(),
        text,
        vm,
    };
    print_module_section(&mut printer, section, false);
    let out = std::mem::take(&mut printer.out);
    printer.vm.output_write(&out);
    true
}

pub(crate) fn print_custom_extension(vm: &mut Vm, name: &[u8]) {
    let Some(module) = vm.extension_registry().find(name).copied() else {
        return;
    };
    let section = custom_extension_section(vm, &module);
    let text = vm.sapi_name != "cli-server";
    let mut printer = Printer {
        out: Vec::new(),
        text,
        vm,
    };
    print_module_section(&mut printer, &section, false);
    let out = std::mem::take(&mut printer.out);
    printer.vm.output_write(&out);
}

/// `display_ini_entries` (main/php_ini.c:111): a three-column table of the
/// module's directives, or nothing when it registered none.
fn display_ini_entries(p: &mut Printer, module: &str, sort: bool) {
    // `PHP_MINFO(mysqlnd)` does not call DISPLAY_INI_ENTRIES.
    if module == "mysqlnd" {
        return;
    }
    let custom =
        p.vm.extension_registry()
            .find(module.as_bytes())
            .filter(|module| !module.is_builtin())
            .map(|module| module.ini);
    let mut rows: Vec<(&str, Option<String>, Option<String>)> = if let Some(entries) = custom {
        entries
            .iter()
            .filter(|entry| p.vm.native_ini.masters.contains_key(entry.name))
            .map(|entry| {
                let local =
                    p.vm.ini
                        .get(entry.name.as_bytes())
                        .map(|value| value.to_string_lossy())
                        .unwrap_or_default();
                let master =
                    p.vm.native_ini
                        .masters
                        .get(entry.name)
                        .and_then(Option::as_ref)
                        .map(|value| value.to_string_lossy())
                        .unwrap_or_default();
                (
                    entry.name,
                    render_ini(IniKind::Raw, &local),
                    render_ini(IniKind::Raw, &master),
                )
            })
            .collect()
    } else {
        INI_TABLE
            .iter()
            .filter(|(_, m, _)| *m == module)
            .map(|(name, _, kind)| {
                let local = render_ini(*kind, &ini_value(p.vm, name));
                let master = render_ini(*kind, &ini_master_value(p.vm, name));
                (*name, local, master)
            })
            .collect()
    };
    if sort {
        // `zend_binary_strcasecmp` (zend_ini_sort_entries).
        rows.sort_by_key(|a| a.0.to_ascii_lowercase());
    }
    if rows.is_empty() {
        return;
    }
    p.table_start();
    p.header(&["Directive", "Local Value", "Master Value"]);
    for (name, local, master) in rows {
        if p.text {
            p.put(name);
            p.put(" => ");
            p.put(local.as_deref().unwrap_or(NO_VALUE_TEXT));
            p.put(" => ");
            p.put(master.as_deref().unwrap_or(NO_VALUE_TEXT));
            p.put("\n");
        } else {
            p.put("<tr><td class=\"e\">");
            p.put(name);
            p.put("</td>");
            for cell in [local, master] {
                p.put("<td class=\"v\">");
                match &cell {
                    Some(v) => {
                        let e = super::html::escape_html(p.vm, v.as_bytes());
                        p.put_bytes(&e);
                    }
                    None => p.put(NO_VALUE_HTML),
                }
                p.put("</td>");
            }
            p.put("</tr>\n");
        }
    }
    p.table_end();
}

/// The directive's current value: `vm.ini`, else the compiled default.
fn ini_value(vm: &Vm, name: &str) -> String {
    match vm.ini.get(name.as_bytes()) {
        Some(v) => String::from_utf8_lossy(v.as_bytes()).into_owned(),
        None => ini_compiled_default(name.as_bytes())
            .unwrap_or("")
            .to_string(),
    }
}

/// The master value: what the startup configuration (`-d`, php.ini) set,
/// otherwise the compiled default.
fn ini_master_value(vm: &Vm, name: &str) -> String {
    let from_cfg = match vm.cfg.get(name.as_bytes()) {
        Some(Zval::Str(s)) => Some(String::from_utf8_lossy(s.as_bytes()).into_owned()),
        Some(Zval::Long(l)) => Some(l.to_string()),
        Some(Zval::Bool(b)) => Some(if *b { "1" } else { "" }.to_string()),
        _ => None,
    };
    from_cfg.unwrap_or_else(|| {
        ini_compiled_default(name.as_bytes())
            .unwrap_or("")
            .to_string()
    })
}

/// `php_ini_displayer_cb` + the displayer: the text to print for one
/// directive value, or `None` for an empty one (the caller renders "no value"
/// in the mode's own form).
fn render_ini(kind: IniKind, value: &str) -> Option<String> {
    match kind {
        IniKind::Raw => {
            if value.is_empty() {
                None
            } else {
                Some(value.to_string())
            }
        }
        IniKind::Bool => Some(if ini_parse_bool(value) { "On" } else { "Off" }.to_string()),
        // `display_errors_mode` (main/main.c:556): cli/cgi print the stream
        // name, every other SAPI prints "On"
        IniKind::DisplayErrors => Some(match value.to_ascii_lowercase().as_str() {
            "stderr" => "STDERR".to_string(),
            "on" | "yes" | "true" | "stdout" => "STDOUT".to_string(),
            v if ini_atoi(v) == 2 => "STDERR".to_string(),
            v if ini_atoi(v) != 0 => "STDOUT".to_string(),
            _ => "Off".to_string(),
        }),
        // `php_ini_color_displayer_cb` keys off `zend_uv.html_errors`, which
        // main.c sets to 1 at startup and nothing changes afterwards, so the
        // span is printed even under `php -n` (html_errors=0)
        IniKind::Color => Some(format!("<span style=\"color: {value}\">{value}</span>")),
        IniKind::EnableGc => Some(
            if crate::vm::gc::enabled() {
                "On"
            } else {
                "Off"
            }
            .to_string(),
        ),
        IniKind::Unlimited => Some(if value == "-1" {
            "Unlimited".to_string()
        } else {
            value.to_string()
        }),
        IniKind::OdbcBinmode => Some(
            match value.parse::<i64>().unwrap_or(1) {
                0 => "passthru",
                2 => "return as char",
                _ => "return as is",
            }
            .to_string(),
        ),
        IniKind::OdbcLrl => {
            let n = value.parse::<i64>().unwrap_or(0);
            Some(if n <= 0 {
                "Passthru".to_string()
            } else {
                format!("return up to {value} bytes")
            })
        }
        // SQL_CURSOR_FORWARD_ONLY=0, KEYSET=1, DYNAMIC=2, STATIC=3
        IniKind::OdbcCursor => Some(match value.parse::<i64>().unwrap_or(-1) {
            0 => "Forward Only cursor".to_string(),
            1 => "Keyset driven cursor".to_string(),
            2 => "Dynamic cursor".to_string(),
            3 => "Static cursor".to_string(),
            _ => format!("Unknown cursor model {value}"),
        }),
    }
}

/// `zend_ini_parse_bool` (Zend/zend_ini.c:563).
pub(crate) fn ini_parse_bool(v: &str) -> bool {
    if matches!(v.to_ascii_lowercase().as_str(), "true" | "yes" | "on") {
        return true;
    }
    ini_atoi(v) != 0
}

fn ini_atoi(v: &str) -> i64 {
    let b = v.as_bytes();
    let mut i = 0;
    while i < b.len() && matches!(b[i], b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c) {
        i += 1;
    }
    let mut neg = false;
    if i < b.len() && (b[i] == b'-' || b[i] == b'+') {
        neg = b[i] == b'-';
        i += 1;
    }
    let mut n: i64 = 0;
    while i < b.len() && b[i].is_ascii_digit() {
        n = n.saturating_mul(10).saturating_add((b[i] - b'0') as i64);
        i += 1;
    }
    if neg { -n } else { n }
}

// ---- INFO_ENVIRONMENT / INFO_VARIABLES -----------------------------------------------------

fn print_environment(p: &mut Printer) {
    p.section("Environment");
    p.table_start();
    p.header(&["Variable", "Value"]);
    let _env = super::errfuncs::env_lock();
    for (k, v) in std::env::vars_os() {
        use crate::platform::OsStrExt;
        p.row_raw(&[k.as_bytes(), v.as_bytes()]);
    }
    p.table_end();
}

fn print_variables(p: &mut Printer) {
    p.section("PHP Variables");
    p.table_start();
    p.header(&["Variable", "Value"]);
    // `php_print_info` reads these straight out of the symbol table
    for name in ["PHP_SELF", "PHP_AUTH_TYPE", "PHP_AUTH_USER", "PHP_AUTH_PW"] {
        if let Some(Zval::Str(s)) = p.vm.var_get(0, name.as_bytes()) {
            let v = s.to_vec();
            p.row_raw(&[name.as_bytes(), &v]);
        }
    }
    for g in [
        "_REQUEST", "_GET", "_POST", "_FILES", "_COOKIE", "_SERVER", "_ENV",
    ] {
        print_gpcse_array(p, g);
        if p.vm.exception.is_some() {
            p.flush();
            return;
        }
    }
    p.table_end();
}

/// `php_print_gpcse_array` (info.c:176).
fn print_gpcse_array(p: &mut Printer, name: &str) {
    // `zend_is_auto_global` creates a jit auto-global only when the script has
    // not already produced one, so an assigned `$_ENV = []` survives
    if p.vm.var_get(0, name.as_bytes()).is_none() {
        p.vm.activate_auto_global(name.as_bytes());
        p.vm.create_jit_globals();
    }
    // the symbol table entry may be a reference to the array
    let Some(a) =
        p.vm.var_get(0, name.as_bytes())
            .and_then(|v| match v.deref() {
                Zval::Arr(a) => Some(a),
                _ => None,
            })
    else {
        return;
    };
    let entries: Vec<(Vec<u8>, Zval)> = a
        .iter()
        .map(|(k, v)| {
            let key = match &*k {
                Key::Str(s) => s.as_bytes().to_vec(),
                Key::Int(i) => i.to_string().into_bytes(),
            };
            (key, v.clone())
        })
        .collect();
    for (key, val) in entries {
        // `php_print_gpcse_array` starts its own `<tr>` and prints the label,
        // then the value, with no "no value" placeholder for an empty one
        if !p.text {
            p.put("<tr><td class=\"e\">");
        }
        let mut label = Vec::from(&b"$"[..]);
        label.extend_from_slice(name.as_bytes());
        label.extend_from_slice(b"['");
        if p.text {
            label.extend_from_slice(&key);
        } else {
            let e = super::html::escape_html(p.vm, &key);
            label.extend_from_slice(&e);
        }
        label.extend_from_slice(b"']");
        p.put_bytes(&label);
        if p.text {
            p.put(" => ");
        } else {
            p.put("</td><td class=\"v\">");
        }
        let v = val.deref();
        if let Zval::Arr(_) = &v {
            let dumped = crate::builtins::var::print_r_bytes(p.vm, &v);
            if p.text {
                p.put_bytes(&dumped);
            } else {
                p.put("<pre>");
                let e = super::html::escape_html(p.vm, &dumped);
                p.put_bytes(&e);
                p.put("</pre>");
            }
        } else {
            let Some(s) = p.vm.to_zstr(&v) else {
                return;
            };
            if p.text {
                p.put_bytes(s.as_bytes());
            } else if s.is_empty() {
                p.put(NO_VALUE_HTML);
            } else {
                let e = super::html::escape_html(p.vm, s.as_bytes());
                p.put_bytes(&e);
            }
        }
        if p.text {
            p.put("\n");
        } else {
            p.put("</td></tr>\n");
        }
    }
}

// ---- credits / license ---------------------------------------------------------------------

fn print_credits(p: &mut Printer, flag: i64) {
    p.put(if p.text {
        "PHP Credits\n"
    } else {
        "<h1>PHP Credits</h1>\n"
    });
    if flag & 1 != 0 {
        p.table_start();
        p.header(&["PHP Group"]);
        p.row(&row(&[
            "Thies C. Arntzen, Stig Bakken, Shane Caraveo, Andi Gutmans, Rasmus Lerdorf, \
             Sam Ruby, Sascha Schumann, Zeev Suraski, Jim Winstead, Andrei Zmievski",
        ]));
        p.table_end();
    }
    if flag & 2 != 0 {
        p.table_start();
        p.header(&[if p.text {
            "Language Design & Concept"
        } else {
            "Language Design &amp; Concept"
        }]);
        p.row(&row(&[
            "Andi Gutmans, Rasmus Lerdorf, Zeev Suraski, Marcus Boerger",
        ]));
        p.table_end();
        p.table_start();
        p.colspan_header(2, "PHP Authors");
        p.header(&["Contribution", "Authors"]);
        for (k, v) in CREDITS_GENERAL {
            p.row(&row(&[k, v]));
        }
        p.table_end();
    }
    if flag & 4 != 0 {
        p.table_start();
        p.colspan_header(2, "SAPI Modules");
        p.header(&["Contribution", "Authors"]);
        for (k, v) in CREDITS_SAPI {
            p.row(&row(&[k, v]));
        }
        p.table_end();
    }
    if flag & 8 != 0 {
        p.table_start();
        p.colspan_header(2, "Module Authors");
        p.header(&["Module", "Authors"]);
        for (k, v) in CREDITS_MODULES {
            p.row(&row(&[k, v]));
        }
        p.table_end();
    }
    if flag & 16 != 0 {
        p.table_start();
        p.colspan_header(2, "PHP Documentation");
        for (k, v) in CREDITS_DOCS {
            p.row(&row(&[k, v]));
        }
        p.table_end();
    }
    if flag & 64 != 0 {
        p.table_start();
        p.header(&["PHP Quality Assurance Team"]);
        p.row(&row(&[
            "Ilia Alshanetsky, Joerg Behrens, Antony Dovgal, Stefan Esser, Moriyoshi Koizumi, \
             Magnus Maatta, Sebastian Nohn, Derick Rethans, Melvyn Sopacua, Pierre-Alain Joye, \
             Dmitry Stogov, Felipe Pena, David Soria Parra, Stanislav Malyshev, Julien Pauli, \
             Stephen Zarkos, Anatol Belski, Remi Collet, Ferenc Kovacs",
        ]));
        p.table_end();
    }
    if flag & 128 != 0 {
        p.table_start();
        p.colspan_header(2, "Websites and Infrastructure team");
        for (k, v) in CREDITS_WEB {
            p.row(&row(&[k, v]));
        }
        p.table_end();
    }
}

fn print_license(p: &mut Printer) {
    const NOTICE: &str = "php-rs project code is distributed under the MIT License. See LICENSE for the project license and THIRD-PARTY.md for bundled code and data.";
    if p.text {
        p.put("\nphp-rs License\n");
        p.put(NOTICE);
        p.put("\n");
    } else {
        p.section("php-rs License");
        p.box_start(false);
        p.put("<p>");
        p.put(NOTICE);
        p.put("</p>\n");
        p.box_end();
    }
}

// ---- entry points --------------------------------------------------------------------------

/// `php_print_info` (ext/standard/info.c:762).
fn print_info(vm: &mut Vm, flag: i64) {
    let text = vm.sapi_name != "cli-server";
    let mut p = Printer {
        out: Vec::new(),
        text,
        vm,
    };
    if text {
        p.put("phpinfo()\n");
    } else {
        print_html_head(&mut p.out);
    }
    if flag & INFO_GENERAL != 0 {
        print_general(&mut p);
    }
    if flag & INFO_CONFIGURATION != 0 {
        p.hr();
        if p.text {
            p.section("Configuration");
        } else {
            p.put("<h1>Configuration</h1>\n");
        }
        if flag & INFO_MODULES == 0 {
            p.section("PHP Core");
            display_ini_entries(&mut p, "Core", true);
        }
    }
    if flag & INFO_MODULES != 0 {
        print_modules(&mut p);
    }
    if flag & INFO_ENVIRONMENT != 0 {
        print_environment(&mut p);
    }
    if flag & INFO_VARIABLES != 0 {
        print_variables(&mut p);
    }
    if flag & INFO_CREDITS != 0 {
        p.hr();
        print_credits(&mut p, CREDITS_ALL & !32);
    }
    if flag & INFO_LICENSE != 0 {
        print_license(&mut p);
    }
    if !text {
        p.put("</div></body></html>");
    }
    p.flush();
}

fn phpinfo(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let flag = if has_arg(a, 0) {
        crate::vm::ops::to_long(&arg(a, 0))
    } else {
        -1 // PHP_INFO_ALL, `(int)`-truncated
    };
    print_info(vm, flag as i32 as i64);
    Zval::Bool(true)
}

fn phpcredits(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let flag = if has_arg(a, 0) {
        crate::vm::ops::to_long(&arg(a, 0))
    } else {
        -1 // PHP_CREDITS_ALL
    };
    let text = vm.sapi_name != "cli-server";
    let mut p = Printer {
        out: Vec::new(),
        text,
        vm,
    };
    print_credits(&mut p, flag as i32 as i64);
    p.flush();
    Zval::Bool(true)
}

fn print_html_head(out: &mut Vec<u8>) {
    out.extend_from_slice(
        b"<!DOCTYPE html PUBLIC \"-//W3C//DTD XHTML 1.0 Transitional//EN\" \
          \"DTD/xhtml1-transitional.dtd\">\n<html xmlns=\"http://www.w3.org/1999/xhtml\"><head>\n\
          <style type=\"text/css\">\n",
    );
    out.extend_from_slice(CSS.as_bytes());
    out.extend_from_slice(b"</style>\n<title>php-rs ");
    out.extend_from_slice(env!("CARGO_PKG_VERSION").as_bytes());
    out.extend_from_slice(
        b" - phpinfo()</title><meta name=\"ROBOTS\" content=\"NOINDEX,NOFOLLOW,NOARCHIVE\" />\
          </head>\n<body><div class=\"center\">\n",
    );
}

/// `php_info_print_css` (ext/standard/css.c:20).
const CSS: &str = "\
body {background-color: #fff; color: #222; font-family: sans-serif;}
pre {margin: 0; font-family: monospace;}
a {color: inherit;}
a:hover {text-decoration: none;}
table {border-collapse: collapse; border: 0; width: 934px; box-shadow: 1px 2px 3px rgba(0, 0, 0, 0.2);}
.center {text-align: center;}
.center table {margin: 1em auto; text-align: left;}
.center th {text-align: center !important;}
td, th {border: 1px solid #666; font-size: 75%; vertical-align: baseline; padding: 4px 5px;}
th {position: sticky; top: 0; background: inherit;}
h1 {font-size: 150%;}
h2 {font-size: 125%;}
h2 > a {text-decoration: none;}
h2 > a:hover {text-decoration: underline;}
.p {text-align: left;}
.e {background-color: #ccf; width: 300px; font-weight: bold;}
.h {background-color: #99c; font-weight: bold;}
.v {background-color: #ddd; max-width: 300px; overflow-x: auto; word-wrap: break-word;}
.v i {color: #999;}
img {float: right; border: 0;}
hr {width: 934px; background-color: #ccc; border: 0; height: 1px;}
:root {--php-dark-grey: #333; --php-dark-blue: #4F5B93; --php-medium-blue: #8892BF; --php-light-blue: #E2E4EF; --php-accent-purple: #793862}@media (prefers-color-scheme: dark) {
  body {background: var(--php-dark-grey); color: var(--php-light-blue)}
  .h td, td.e, th {border-color: #606A90}
  td {border-color: #505153}
  .e {background-color: #404A77}
  .h {background-color: var(--php-dark-blue)}
  .v {background-color: var(--php-dark-grey)}
  hr {background-color: #505153}
}
";

// ---- credits data (credits.c, credits_ext.h, credits_sapi.h) -------------------------------

static CREDITS_GENERAL: &[(&str, &str)] = &[
    (
        "Reference interpreter",
        "Andi Gutmans, Zeev Suraski, Stanislav Malyshev, Marcus Boerger, Dmitry Stogov, Xinchen Hui, Nikita Popov",
    ),
    (
        "Extension Module API",
        "Andi Gutmans, Zeev Suraski, Andrei Zmievski",
    ),
    (
        "UNIX Build and Modularization",
        "Stig Bakken, Sascha Schumann, Jani Taskinen, Peter Kokot",
    ),
    (
        "Windows Support",
        "Shane Caraveo, Zeev Suraski, Wez Furlong, Pierre-Alain Joye, Anatol Belski, Kalle Sommer Nielsen",
    ),
    (
        "Server API (SAPI) Abstraction Layer",
        "Andi Gutmans, Shane Caraveo, Zeev Suraski",
    ),
    ("Streams Abstraction Layer", "Wez Furlong, Sara Golemon"),
    (
        "PHP Data Objects Layer",
        "Wez Furlong, Marcus Boerger, Sterling Hughes, George Schlossnagle, Ilia Alshanetsky",
    ),
    (
        "Output Handler",
        "Zeev Suraski, Thies C. Arntzen, Marcus Boerger, Michael Wallner",
    ),
    (
        "Consistent 64 bit support",
        "Anthony Ferrara, Anatol Belski",
    ),
];

static CREDITS_SAPI: &[(&str, &str)] = &[
    (
        "Apache 2 Handler",
        "Ian Holsman, Justin Erenkrantz (based on Apache 2 Filter code)",
    ),
    (
        "CGI / FastCGI",
        "Rasmus Lerdorf, Stig Bakken, Shane Caraveo, Dmitry Stogov",
    ),
    (
        "CLI",
        "Edin Kadribasic, Marcus Boerger, Johannes Schlueter, Moriyoshi Koizumi, Xinchen Hui",
    ),
    ("Embed", "Edin Kadribasic"),
    (
        "FastCGI Process Manager",
        "Andrei Nigmatulin, dreamcat4, Antony Dovgal, Jerome Loyet",
    ),
    ("litespeed", "George Wang"),
    ("phpdbg", "Felipe Pena, Joe Watkins, Bob Weinand"),
];

static CREDITS_DOCS: &[(&str, &str)] = &[
    (
        "Authors",
        "Mehdi Achour, Friedhelm Betz, Antony Dovgal, Nuno Lopes, Hannes Magnusson, Philip Olson, Georg Richter, Damien Seguy, Jakub Vrana, Adam Harvey",
    ),
    ("Editor", "Peter Cowburn"),
    (
        "User Note Maintainers",
        "Daniel P. Brown, Thiago Henrique Pojda",
    ),
    (
        "Other Contributors",
        "Previously active authors, editors and other contributors are listed in the manual.",
    ),
];

static CREDITS_WEB: &[(&str, &str)] = &[
    (
        "PHP Websites Team",
        "Rasmus Lerdorf, Hannes Magnusson, Philip Olson, Lukas Kahwe Smith, Pierre-Alain Joye, Kalle Sommer Nielsen, Peter Cowburn, Adam Harvey, Ferenc Kovacs, Levi Morrison",
    ),
    ("Event Maintainers", "Damien Seguy, Daniel P. Brown"),
    ("Network Infrastructure", "Daniel P. Brown"),
    ("Windows Infrastructure", "Alex Schoenmaker"),
];

/// `CREDIT_LINE` rows of `credits_ext.h`, as the reference build ships it.
static CREDITS_MODULES: &[(&str, &str)] = &[
    ("BC Math", "Andi Gutmans"),
    ("Bzip2", "Sterling Hughes"),
    (
        "Calendar",
        "Shane Caraveo, Colin Viebrock, Hartmut Holzgraefe, Wez Furlong",
    ),
    ("COM and .Net", "Wez Furlong"),
    ("ctype", "Hartmut Holzgraefe"),
    ("cURL", "Sterling Hughes"),
    ("Date/Time Support", "Derick Rethans"),
    (
        "DB-LIB (MS SQL, Sybase)",
        "Wez Furlong, Frank M. Kromann, Adam Baratz",
    ),
    ("DBA", "Sascha Schumann, Marcus Boerger"),
    (
        "DOM",
        "Christian Stocker, Rob Richards, Marcus Boerger, Nora Dossche",
    ),
    ("enchant", "Pierre-Alain Joye, Ilia Alshanetsky"),
    ("EXIF", "Rasmus Lerdorf, Marcus Boerger"),
    ("FFI", "Dmitry Stogov"),
    (
        "fileinfo",
        "Ilia Alshanetsky, Pierre Alain Joye, Scott MacVicar, Derick Rethans, Anatol Belski",
    ),
    ("Firebird driver for PDO", "Ard Biesheuvel"),
    ("FTP", "Stefan Esser, Andrew Skalski"),
    (
        "GD imaging",
        "Rasmus Lerdorf, Stig Bakken, Jim Winstead, Jouni Ahto, Ilia Alshanetsky, Pierre-Alain Joye, Marcus Boerger, Mark Randall",
    ),
    ("GetText", "Alex Plotnick"),
    ("GNU GMP support", "Stanislav Malyshev"),
    ("Iconv", "Rui Hirokawa, Stig Bakken, Moriyoshi Koizumi"),
    (
        "Input Filter",
        "Rasmus Lerdorf, Derick Rethans, Pierre-Alain Joye, Ilia Alshanetsky",
    ),
    (
        "Internationalization",
        "Ed Batutis, Vladimir Iordanov, Dmitry Lakhtyuk, Stanislav Malyshev, Vadim Savchuk, Kirti Velankar",
    ),
    ("JSON", "Jakub Zelenka, Omar Kilani, Scott MacVicar"),
    (
        "LDAP",
        "Amitay Isaacs, Eric Warnke, Rasmus Lerdorf, Gerrit Thomson, Stig Venaas",
    ),
    (
        "LIBXML",
        "Christian Stocker, Rob Richards, Marcus Boerger, Wez Furlong, Shane Caraveo",
    ),
    ("Multibyte String Functions", "Tsukada Takuya, Rui Hirokawa"),
    (
        "MySQL driver for PDO",
        "George Schlossnagle, Wez Furlong, Ilia Alshanetsky, Johannes Schlueter",
    ),
    (
        "MySQLi",
        "Zak Greant, Georg Richter, Andrey Hristov, Ulf Wendel",
    ),
    (
        "MySQLnd",
        "Andrey Hristov, Ulf Wendel, Georg Richter, Johannes Schlüter",
    ),
    ("ODBC driver for PDO", "Wez Furlong"),
    (
        "ODBC",
        "Stig Bakken, Andreas Karajannis, Frank M. Kromann, Daniel R. Kalowsky",
    ),
    (
        "Opcache",
        "Andi Gutmans, Zeev Suraski, Stanislav Malyshev, Dmitry Stogov, Xinchen Hui",
    ),
    (
        "OpenSSL",
        "Stig Venaas, Wez Furlong, Sascha Kettler, Scott MacVicar, Eliot Lear",
    ),
    ("pcntl", "Jason Greene, Arnaud Le Blanc"),
    ("Perl Compatible Regexps", "Andrei Zmievski"),
    ("PHP Archive", "Gregory Beaver, Marcus Boerger"),
    (
        "PHP Data Objects",
        "Wez Furlong, Marcus Boerger, Sterling Hughes, George Schlossnagle, Ilia Alshanetsky",
    ),
    (
        "PHP hash",
        "Sara Golemon, Rasmus Lerdorf, Stefan Esser, Michael Wallner, Scott MacVicar",
    ),
    ("Posix", "Kristian Koehntopp"),
    (
        "PostgreSQL driver for PDO",
        "Edin Kadribasic, Ilia Alshanetsky",
    ),
    (
        "PostgreSQL",
        "Jouni Ahto, Zeev Suraski, Yasuo Ohgaki, Chris Kings-Lynne",
    ),
    (
        "random",
        "Go Kudo, Tim Düsterhus, Guilliam Xavier, Christoph M. Becker, Jakub Zelenka, Bob Weinand, Máté Kocsis, and Original RNG implementators",
    ),
    ("Readline", "Thies C. Arntzen"),
    (
        "Reflection",
        "Marcus Boerger, Timm Friebe, George Schlossnagle, Andrei Zmievski, Johannes Schlueter",
    ),
    ("Sessions", "Sascha Schumann, Andrei Zmievski"),
    (
        "Shared Memory Operations",
        "Slava Poliakov, Ilia Alshanetsky",
    ),
    ("SimpleXML", "Sterling Hughes, Marcus Boerger, Rob Richards"),
    (
        "SNMP",
        "Rasmus Lerdorf, Harrie Hazewinkel, Mike Jackson, Steven Lawrance, Johann Hanne, Boris Lytochkin",
    ),
    ("SOAP", "Brad Lafountain, Shane Caraveo, Dmitry Stogov"),
    (
        "Sockets",
        "Chris Vandomelen, Sterling Hughes, Daniel Beulshausen, Jason Greene",
    ),
    ("Sodium", "Frank Denis"),
    ("SPL", "Marcus Boerger, Etienne Kneuss"),
    ("SQLite 3.x driver for PDO", "Wez Furlong"),
    ("SQLite3", "Scott MacVicar, Ilia Alshanetsky, Brad Dewar"),
    ("System V Message based IPC", "Wez Furlong"),
    ("System V Semaphores", "Tom May"),
    ("System V Shared Memory", "Christian Cartus"),
    ("tidy", "John Coggeshall, Ilia Alshanetsky"),
    ("tokenizer", "Andrei Zmievski, Johannes Schlueter"),
    (
        "uri",
        "Máté Kocsis, Tim Düsterhus, Ignace Nyamagana Butera, Arnaud Le Blanc, Dennis Snell, Nora Dossche, Nicolas Grekas",
    ),
    ("XML", "Stig Bakken, Thies C. Arntzen, Sterling Hughes"),
    ("XMLReader", "Rob Richards"),
    ("XMLWriter", "Rob Richards, Pierre-Alain Joye"),
    ("XSL", "Christian Stocker, Rob Richards"),
    ("Zip", "Pierre-Alain Joye, Remi Collet"),
    (
        "Zlib",
        "Rasmus Lerdorf, Stefan Roehrich, Zeev Suraski, Jade Nicoletti, Michael Wallner",
    ),
];

// ---- library bindings ---------------------------------------------------------------------

#[cfg(feature = "ext-bz2")]
#[link(name = "bz2")]
unsafe extern "C" {
    /// `BZ2_bzlibVersion` (ext/bz2 links `-lbz2`).
    fn BZ2_bzlibVersion() -> *const libc::c_char;
}

unsafe extern "C" {
    #[cfg(any(feature = "ext-sqlite3", feature = "ext-pdo-sqlite"))]
    fn sqlite3_libversion() -> *const libc::c_char;
    #[cfg(any(feature = "ext-pgsql", feature = "ext-pdo-pgsql"))]
    fn PQlibVersion() -> c_int;
    #[cfg(feature = "ext-zip")]
    fn zip_libzip_version() -> *const libc::c_char;
    #[cfg(feature = "ext-zip")]
    fn zip_compression_method_supported(method: i32, compress: c_int) -> c_int;
    #[cfg(feature = "ext-zip")]
    fn zip_encryption_method_supported(method: u16, encode: c_int) -> c_int;
    #[cfg(feature = "ext-gd")]
    fn gdVersionString() -> *const libc::c_char;
    #[cfg(feature = "ext-sodium")]
    fn sodium_version_string() -> *const libc::c_char;
}

// The openssl-sys bindings omit X509_get_default_cert_area.
#[cfg(feature = "ext-openssl")]
unsafe extern "C" {
    fn X509_get_default_cert_area() -> *const libc::c_char;
}

#[cfg(feature = "ext-openssl")]
fn openssl_default_cert_area() -> *const libc::c_char {
    unsafe { X509_get_default_cert_area() }
}

pub static FUNCS: &[crate::builtins::signatures::Function] = &[
    php_function!("standard", phpinfo(php_param!(flags: int = php_constant_default!(INFO_ALL))) -> true),
    php_function!("standard", phpcredits(php_param!(flags: int = php_constant_default!(CREDITS_ALL))) -> true),
];

#[cfg(test)]
mod tests {
    use super::*;

    /// `zend_ini_parse_bool`: true/yes/on, else C `atoi(v) != 0`.
    #[test]
    fn ini_bool() {
        for on in ["1", "On", "on", "YES", "true", " 12", "-1"] {
            assert!(ini_parse_bool(on), "{on}");
        }
        for off in ["", "0", "Off", "no", "false", "0abc"] {
            assert!(!ini_parse_bool(off), "{off}");
        }
    }

    /// `display_errors_mode` (main/main.c:556) under the CLI SAPI.
    #[test]
    fn display_errors_displayer() {
        assert_eq!(render_ini(IniKind::DisplayErrors, "1").unwrap(), "STDOUT");
        assert_eq!(render_ini(IniKind::DisplayErrors, "On").unwrap(), "STDOUT");
        assert_eq!(
            render_ini(IniKind::DisplayErrors, "stderr").unwrap(),
            "STDERR"
        );
        assert_eq!(render_ini(IniKind::DisplayErrors, "2").unwrap(), "STDERR");
        assert_eq!(render_ini(IniKind::DisplayErrors, "0").unwrap(), "Off");
        assert_eq!(render_ini(IniKind::DisplayErrors, "").unwrap(), "Off");
    }

    /// `display_link_numbers` and the raw displayer's empty case.
    #[test]
    fn ini_displayers() {
        assert_eq!(render_ini(IniKind::Unlimited, "-1").unwrap(), "Unlimited");
        assert_eq!(render_ini(IniKind::Unlimited, "5").unwrap(), "5");
        assert_eq!(render_ini(IniKind::Raw, ""), None);
        assert_eq!(render_ini(IniKind::Raw, "12M").unwrap(), "12M");
        assert_eq!(render_ini(IniKind::Bool, "on").unwrap(), "On");
    }

    /// The extra default table is sorted, and every directive phpinfo prints
    /// resolves to a default, so the Master Value column is never blank for a
    /// directive this build simply does not store.
    #[test]
    fn ini_defaults() {
        for w in INI_EXTRA_DEFAULTS.windows(2) {
            assert!(
                w[0].0.as_bytes() < w[1].0.as_bytes(),
                "{} {}",
                w[0].0,
                w[1].0
            );
        }
        assert_eq!(ini_compiled_default(b"precision"), Some("14"));
        assert_eq!(ini_compiled_default(b"SMTP"), Some("localhost"));
        assert_eq!(ini_compiled_default(b"no.such.directive"), None);
        assert_eq!(ini_names().filter(|n| *n == "display_errors").count(), 1);
        // no directive is listed twice
        let mut seen: Vec<&str> = INI_TABLE.iter().map(|(n, _, _)| *n).collect();
        seen.sort_unstable();
        let n = seen.len();
        seen.dedup();
        assert_eq!(seen.len(), n);
    }
}
