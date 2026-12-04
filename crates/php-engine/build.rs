//! Extract per-declaration source snippets from php-src's `.stub.php`
//! files (in `stubs/`) so builtin functions and classes get their exact
//! arginfo/declarations at runtime, parsed lazily on first use.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

fn class_name(trimmed: &str) -> Option<String> {
    let mut words = trimmed.split_whitespace();
    loop {
        let w = words.next()?;
        match w {
            "final" | "abstract" | "readonly" => continue,
            "class" | "interface" | "trait" | "enum" => {
                let n = words.next()?;
                let n = n.trim_end_matches(':').trim_end_matches('{');
                return Some(n.to_string());
            }
            _ => return None,
        }
    }
}

fn func_name(trimmed: &str) -> Option<String> {
    let rest = trimmed.strip_prefix("function ")?;
    let rest = rest.trim_start_matches('&');
    let end = rest.find('(')?;
    Some(rest[..end].trim().to_string())
}

fn indent_of(l: &str) -> usize {
    l.len() - l.trim_start().len()
}

/// A stub declaration closes with `{}`; a trailing line comment after it
/// (`function phpinfo(...): true {} // make return type void`) must not make
/// the scanner look for the close on a later declaration.
fn body_closed(l: &str) -> bool {
    let l = l.trim_end();
    if l.ends_with("{}") {
        return true;
    }
    l.rfind("{}")
        .is_some_and(|p| l[p + 2..].trim_start().starts_with("//"))
}

/// Extension a stub file belongs to (`ext_reflection_php_reflection.stub.php`
/// → `Reflection`), the module name Zend records on every declaration.
/// Skip generating `.rodata` stub strings for optional extensions that are not
/// enabled in the current Cargo feature set (keeps `php-rs-runtime` slim).
fn stub_enabled(module: &str) -> bool {
    let feature = match module {
        "bz2" => "CARGO_FEATURE_EXT_BZ2",
        "curl" => "CARGO_FEATURE_EXT_CURL",
        "dom" => "CARGO_FEATURE_EXT_DOM",
        "gd" => "CARGO_FEATURE_EXT_GD",
        "gettext" => "CARGO_FEATURE_EXT_GETTEXT",
        "intl" => "CARGO_FEATURE_EXT_INTL",
        "ldap" => "CARGO_FEATURE_EXT_LDAP",
        "snmp" => "CARGO_FEATURE_EXT_SNMP",
        "libxml" => "CARGO_FEATURE_EXT_LIBXML",
        "mbstring" => "CARGO_FEATURE_EXT_MBSTRING",
        "mysqli" => "CARGO_FEATURE_EXT_MYSQLI",
        "openssl" => "CARGO_FEATURE_EXT_OPENSSL",
        "odbc" => "CARGO_FEATURE_EXT_ODBC",
        "PDO_ODBC" => "CARGO_FEATURE_EXT_PDO_ODBC",
        "pdo_dblib" => "CARGO_FEATURE_EXT_PDO_DBLIB",
        "pdo_mysql" => "CARGO_FEATURE_EXT_PDO_MYSQL",
        "pdo_pgsql" => "CARGO_FEATURE_EXT_PDO_PGSQL",
        "pdo_sqlite" => "CARGO_FEATURE_EXT_PDO_SQLITE",
        "pgsql" => "CARGO_FEATURE_EXT_PGSQL",
        "readline" => "CARGO_FEATURE_EXT_READLINE",
        "SimpleXML" => "CARGO_FEATURE_EXT_SIMPLEXML",
        "soap" => "CARGO_FEATURE_EXT_SOAP",
        "sodium" => "CARGO_FEATURE_EXT_SODIUM",
        "sqlite3" => "CARGO_FEATURE_EXT_SQLITE3",
        "tidy" => "CARGO_FEATURE_EXT_TIDY",
        "xml" => "CARGO_FEATURE_EXT_XML",
        "xmlreader" => "CARGO_FEATURE_EXT_XMLREADER",
        "xmlwriter" => "CARGO_FEATURE_EXT_XMLWRITER",
        "xsl" => "CARGO_FEATURE_EXT_XSL",
        "zip" => "CARGO_FEATURE_EXT_ZIP",
        "zlib" => "CARGO_FEATURE_EXT_ZLIB",
        _ => return true,
    };
    std::env::var_os(feature).is_some()
}

fn module_of(path: &Path) -> String {
    let base = path
        .file_name()
        .and_then(|f| f.to_str())
        .unwrap_or("")
        .strip_suffix(".stub.php")
        .unwrap_or("");
    match base.strip_prefix("ext_").and_then(|r| r.split('_').next()) {
        Some("reflection") => "Reflection".into(),
        Some("spl") => "SPL".into(),
        Some("simplexml") => "SimpleXML".into(),
        // ext/pdo_sqlite is its own module, not part of pdo
        _ if base.starts_with("ext_pdo_sqlite") => "pdo_sqlite".into(),
        _ if base.starts_with("ext_pdo_mysql") => "pdo_mysql".into(),
        _ if base.starts_with("ext_pdo_dblib") => "pdo_dblib".into(),
        _ if base.starts_with("ext_pdo_odbc") => "PDO_ODBC".into(),
        _ if base.starts_with("ext_pdo_pgsql") => "pdo_pgsql".into(),
        Some("pdo") => "PDO".into(),
        // ext/intl's stubs are split per sub-directory, all one module
        Some("intl") => "intl".into(),
        Some(m) => m.to_string(),
        None => "Core".into(),
    }
}

/// One `key: 'value'` argument of a `#[\Deprecated(...)]` attribute.
fn attr_arg(attr: &str, key: &str) -> Option<String> {
    let p = attr.find(&format!("{key}:"))? + key.len() + 1;
    let rest = attr[p..].trim_start();
    let q = rest.chars().next()?;
    if q != '\'' && q != '"' {
        return None;
    }
    let end = rest[1..].find(q)?;
    Some(rest[1..1 + end].to_string())
}

/// Vendored timelib (php-src `ext/date/lib`), compiled as a C static library so
/// the date extension parses and resolves timezones exactly like the reference.
fn build_timelib() {
    let dir = Path::new("third_party/timelib");
    let sources = [
        "astro.c",
        "dow.c",
        "interval.c",
        "parse_date.c",
        "parse_iso_intervals.c",
        "parse_posix.c",
        "parse_tz.c",
        "timelib.c",
        "tm2unixtime.c",
        "unixtime2tm.c",
    ];
    let mut b = cc::Build::new();
    b.include(dir);
    for s in sources {
        b.file(dir.join(s));
        println!("cargo:rerun-if-changed={}", dir.join(s).display());
    }
    for h in [
        "timelib.h",
        "timelib_private.h",
        "timelib_config.h",
        "timezonedb.h",
        "timezonemap.h",
        "fallbackmap.h",
    ] {
        println!("cargo:rerun-if-changed={}", dir.join(h).display());
    }
    b.warnings(false).opt_level(2).compile("timelib");
}

/// Vendored lexbor (php-src `ext/lexbor/lexbor`): the WHATWG URL parser used by
/// `Uri\WhatWg\Url`, including its IDNA/punycode and encoding tables. Only the
/// subtrees ext/uri reaches are vendored; `core/*.c` follows the file list in
/// ext/lexbor/config.m4 so the code paths behave exactly like the reference.
fn build_lexbor() {
    let dir = Path::new("third_party/lexbor");
    let core = [
        "array_obj.c",
        "array.c",
        "avl.c",
        "bst.c",
        "conv.c",
        "diyfp.c",
        "dobject.c",
        "dtoa.c",
        "hash.c",
        "mem.c",
        "mraw.c",
        "plog.c",
        "print.c",
        "serialize.c",
        "shs.c",
        "str.c",
        "strtod.c",
    ];
    let mut sources: Vec<String> = core.iter().map(|f| format!("core/{f}")).collect();
    for f in [
        "decode.c",
        "encode.c",
        "encoding.c",
        "multi.c",
        "range.c",
        "res.c",
        "single.c",
    ] {
        sources.push(format!("encoding/{f}"));
    }
    // multi.c and single.c are the generated single/multi-byte encoding tables.
    // ext/uri only ever parses with the UTF-8 output encoding, but res.c links
    // every table, so the whole set is vendored rather than forked.
    for f in [
        "unicode/unicode.c",
        "unicode/idna.c",
        "punycode/punycode.c",
        "url/url.c",
    ] {
        sources.push(f.to_string());
    }
    // The CSS parser is only used by Dom\'s querySelector() engine.
    for f in [
        "at_rule.c",
        "at_rule/state.c",
        "blank.c",
        "css.c",
        "declaration.c",
        "log.c",
        "parser.c",
        "property.c",
        "property/state.c",
        "rule.c",
        "selectors/pseudo_state.c",
        "selectors/pseudo.c",
        "selectors/selector.c",
        "selectors/selectors.c",
        "selectors/state.c",
        "state.c",
        "stylesheet.c",
        "syntax/anb.c",
        "syntax/parser.c",
        "syntax/state.c",
        "syntax/syntax.c",
        "syntax/token.c",
        "syntax/tokenizer.c",
        "syntax/tokenizer/error.c",
        "unit.c",
        "value.c",
    ] {
        sources.push(format!("css/{f}"));
    }
    // The HTML parser and its DOM interfaces: every `.c` in these subtrees is
    // on ext/lexbor's config.m4 list, so compile the whole directories.
    let mut walk_dirs = vec![
        dir.join("dom"),
        dir.join("html"),
        dir.join("ns"),
        dir.join("tag"),
    ];
    while let Some(walk_dir) = walk_dirs.pop() {
        for entry in std::fs::read_dir(&walk_dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk_dirs.push(path);
            } else if path.extension().is_some_and(|ext| ext == "c") {
                sources.push(
                    path.strip_prefix(dir)
                        .unwrap()
                        .to_string_lossy()
                        .into_owned(),
                );
            }
        }
    }
    sources.sort();
    let mut b = cc::Build::new();
    // headers are included as `lexbor/core/base.h`, as in php-src's ext/lexbor
    b.include(dir.parent().unwrap())
        .define("LEXBOR_STATIC", None);
    for s in &sources {
        b.file(dir.join(s));
        println!("cargo:rerun-if-changed={}", dir.join(s).display());
    }
    println!(
        "cargo:rerun-if-changed={}",
        dir.join("core/lexbor.h").display()
    );
    b.file(Path::new("src/builtins/lexbor_memory.c"));
    b.warnings(false).opt_level(2).compile("lexbor");
}

/// php-src's ext/xml/compat.c (the expat-compatible layer over libxml2),
/// compiled verbatim against the system libxml2 the reference PHP links.
fn build_xml() {
    let dir = Path::new("third_party/xml");
    let inc = xml_include_dir();
    let mut b = cc::Build::new();
    b.include(dir);
    b.include(&inc);
    b.flag_if_supported("-Wno-deprecated-declarations");
    b.file(dir.join("compat.c"));
    println!("cargo:rerun-if-changed={}", dir.join("compat.c").display());
    println!(
        "cargo:rerun-if-changed={}",
        dir.join("xml_compat.h").display()
    );
    b.warnings(false).opt_level(2).compile("php_xml");
    println!("cargo:rustc-link-lib=xml2");
}

/// ext/dom's libxml2 struct accessors and error bridge (`third_party/dom`).
/// Same include path and dylib as `build_xml`; only the field accessors and
/// php's error accumulator live in C, everything else calls libxml2 directly.
fn build_dom() {
    let dir = Path::new("third_party/dom");
    let inc = xml_include_dir();
    let mut b = cc::Build::new();
    b.include(dir);
    // `lexbor/...` headers (the CSS selector parser) live beside dom/.
    b.include("third_party");
    b.include(&inc);
    b.flag_if_supported("-Wno-deprecated-declarations");
    for f in [
        "dom_compat.c",
        "xpath_compat.c",
        "css_compat.c",
        "css_selectors.c",
        "html_diagnostics.c",
    ] {
        b.file(dir.join(f));
        println!("cargo:rerun-if-changed={}", dir.join(f).display());
    }
    b.warnings(false).opt_level(2).compile("php_dom");
}

/// ext/xsl's libxslt/libexslt struct accessors and error bridge
/// (`third_party/xsl`). The reference PHP links the SYSTEM libxslt
/// (`otool -L /opt/homebrew/bin/php` → /usr/lib/libxslt.1.dylib, 3.26.0), not
/// the Homebrew one, so link that same dylib via the SDK's .tbd stubs and use
/// the SDK headers that describe it.
fn build_xsl() {
    let dir = Path::new("third_party/xsl");
    let inc = xml_include_dir();
    let Some(sys_inc) = inc.strip_suffix("/libxml2") else {
        panic!("cannot derive the libxslt include directory from {inc}");
    };
    if !Path::new(sys_inc).join("libxslt/xslt.h").exists() {
        panic!("libxslt headers not found under {sys_inc}");
    }
    let mut b = cc::Build::new();
    b.include(dir).include(sys_inc).include(&inc);
    b.flag_if_supported("-Wno-deprecated-declarations");
    b.file(dir.join("xsl_compat.c"));
    println!(
        "cargo:rerun-if-changed={}",
        dir.join("xsl_compat.c").display()
    );
    b.warnings(false).opt_level(2).compile("php_xsl");
    println!("cargo:rustc-link-lib=xslt");
    println!("cargo:rustc-link-lib=exslt");
}

/// Where `<libxml/parser.h>` lives. macOS keeps libxml2 inside the SDK, so ask
/// the compiler for its default search list; LINUX_LIBXML_INCLUDE overrides.
fn xml_include_dir() -> String {
    if let Ok(p) = std::env::var("LINUX_LIBXML_INCLUDE") {
        return p;
    }
    // macOS: the SDK headers must win over a stale /usr/local/include/libxml2,
    // because the binary links the system dylib they describe.
    for p in ["/usr/include/libxml2", "/opt/homebrew/include/libxml2"] {
        if Path::new(p).join("libxml/parser.h").exists() {
            return p.to_string();
        }
    }
    // macOS: the SDK path `cc` uses; the .tbd lives beside it.
    let out = std::process::Command::new("xcrun")
        .args(["--show-sdk-path"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string());
    if let Some(sdk) = out {
        let inc = format!("{sdk}/usr/include/libxml2");
        if Path::new(&inc).join("libxml/parser.h").exists() {
            // No `rustc-link-search` for the SDK lib dir: /usr/lib is a default
            // search path, and adding it flips -lcurl/-lxml2 onto the older
            // system dylibs instead of the Homebrew ones the rest of the build uses.
            return inc;
        }
    }
    "/usr/include/libxml2".into()
}

/// ext/pdo_mysql's client library. The reference PHP statically links mysqlnd
/// instead, so `third_party/pdo_mysql/mysql_shim.c` reproduces the mysqlnd
/// behaviour libmysql cannot express (binary-protocol rows as native zvals,
/// server status words) and hands the wire formats back to Rust.
/// ext/snmp's net-snmp bridge (`third_party/snmp/php_rs_snmp.c`). Links the
/// same Homebrew `libnetsnmp` the reference PHP uses.
fn build_snmp() {
    let dir = Path::new("third_party/snmp");
    let linux = std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux");
    println!("cargo:rerun-if-env-changed=SNMP_LIB_DIR");
    println!("cargo:rerun-if-env-changed=SNMP_INCLUDE_DIR");
    let snmp_inc = std::env::var("SNMP_INCLUDE_DIR")
        .ok()
        .filter(|p| Path::new(p).join("net-snmp/net-snmp-config.h").exists())
        .or_else(|| {
            let brew = "/opt/homebrew/opt/net-snmp/include";
            Path::new(brew)
                .join("net-snmp/net-snmp-config.h")
                .exists()
                .then(|| brew.to_string())
        });
    let snmp_lib = std::env::var("SNMP_LIB_DIR")
        .ok()
        .filter(|p| {
            Path::new(p)
                .join(if linux {
                    "libnetsnmp.so"
                } else {
                    "libnetsnmp.dylib"
                })
                .exists()
        })
        .or_else(|| {
            let brew = "/opt/homebrew/opt/net-snmp/lib";
            Path::new(brew)
                .join("libnetsnmp.dylib")
                .exists()
                .then(|| brew.to_string())
        });
    let mut b = cc::Build::new();
    b.include(dir);
    if let Some(ref inc) = snmp_inc {
        b.include(inc);
    }
    // net-snmp headers pull OpenSSL types on Homebrew builds.
    if !linux {
        let ssl = "/opt/homebrew/opt/openssl@4/include";
        if Path::new(ssl).exists() {
            b.include(ssl);
        } else {
            let ssl3 = "/opt/homebrew/opt/openssl@3/include";
            if Path::new(ssl3).exists() {
                b.include(ssl3);
            }
        }
    }
    // php-src's configure sets this when `shutdown_snmp_logging` is in
    // libnetsnmp (Homebrew net-snmp 5.9+); without it the shim falls back to
    // the private `logh_head` symbol that is no longer exported.
    b.define("HAVE_SHUTDOWN_SNMP_LOGGING", None);
    b.file(dir.join("php_rs_snmp.c"));
    println!(
        "cargo:rerun-if-changed={}",
        dir.join("php_rs_snmp.c").display()
    );
    println!(
        "cargo:rerun-if-changed={}",
        dir.join("php_rs_snmp.h").display()
    );
    b.warnings(false).opt_level(2).compile("php_rs_snmp");
    if let Some(dir) = snmp_lib {
        println!("cargo:rustc-link-search=native={dir}");
    }
    println!("cargo:rustc-link-lib=netsnmp");
}

fn build_pdo_mysql() {
    let dir = Path::new("third_party/pdo_mysql");
    println!("cargo:rerun-if-env-changed=MYSQL_INCLUDE_DIR");
    println!("cargo:rerun-if-env-changed=MYSQL_LIB_DIR");
    println!("cargo:rerun-if-env-changed=PHPRS_MYSQL_SHIM_STUB");
    let linux = std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux");
    let inc = std::env::var_os("MYSQL_INCLUDE_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(if linux {
                "/usr/include/mysql"
            } else {
                "/opt/homebrew/opt/mysql-client/include/mysql"
            })
        });
    let lib = std::env::var_os("MYSQL_LIB_DIR")
        .map(PathBuf::from)
        .or_else(|| (!linux).then(|| PathBuf::from("/opt/homebrew/opt/mysql-client/lib")));
    if !inc.join("mysql.h").exists() {
        if linux {
            panic!(
                "MySQL client headers not found in {}; set MYSQL_INCLUDE_DIR",
                inc.display()
            );
        }
        return;
    }
    if !linux
        && lib
            .as_ref()
            .is_some_and(|path| !path.join("libmysqlclient.dylib").exists())
    {
        return;
    }
    // PHPRS_MYSQL_SHIM_STUB selects a stand-in shim for builds whose system
    // MySQL client lacks the API mysql_shim.c compiles against (the Debian
    // test container; see docker/linux-test and docs/linux-testing.md).
    let src = std::env::var_os("PHPRS_MYSQL_SHIM_STUB")
        .map(PathBuf::from)
        .unwrap_or_else(|| dir.join("mysql_shim.c"));
    let mut b = cc::Build::new();
    b.include(dir).include(inc);
    b.file(&src);
    println!("cargo:rerun-if-changed={}", src.display());
    println!(
        "cargo:rerun-if-changed={}",
        dir.join("mysql_shim.h").display()
    );
    b.warnings(false).opt_level(2).compile("pdo_mysql_shim");
    if let Some(lib) = lib {
        println!("cargo:rustc-link-search=native={}", lib.display());
    }
    println!("cargo:rustc-link-lib=mysqlclient");
}

fn link_sodium(linux: bool) {
    println!("cargo:rerun-if-env-changed=SODIUM_STATIC_LIB_DIR");
    if let Some(dir) = std::env::var_os("SODIUM_STATIC_LIB_DIR") {
        let lib = PathBuf::from(dir).join("libsodium.a");
        assert!(
            lib.is_file(),
            "SODIUM_STATIC_LIB_DIR must contain {}",
            lib.display()
        );
        println!("cargo:rerun-if-changed={}", lib.display());
        println!(
            "cargo:rustc-link-search=native={}",
            lib.parent().unwrap().display()
        );
        println!("cargo:rustc-link-lib=static=sodium");
        return;
    }

    // Prefer Homebrew's libsodium on macOS. On Linux the linker uses the
    // distro version unless SODIUM_LIB_DIR points to a newer installation.
    println!("cargo:rerun-if-env-changed=SODIUM_LIB_DIR");
    let sodium_lib = std::env::var("SODIUM_LIB_DIR")
        .ok()
        .filter(|p| {
            let name = if linux {
                "libsodium.so"
            } else {
                "libsodium.dylib"
            };
            Path::new(p).join(name).exists()
        })
        .or_else(|| {
            let brew = "/opt/homebrew/opt/libsodium/lib";
            Path::new(brew)
                .join("libsodium.dylib")
                .exists()
                .then(|| brew.to_string())
        });
    match sodium_lib {
        Some(dir) if linux => {
            // Other native libraries can add the system library directory
            // earlier in the linker search path. Give this override a
            // distinct link name while retaining the library's ELF SONAME.
            let lib = Path::new(&dir).join("libsodium.so");
            let out = PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
            let alias = out.join("libphprs_sodium.so");
            match fs::remove_file(&alias) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => panic!("cannot remove {}: {error}", alias.display()),
            }
            std::os::unix::fs::symlink(fs::canonicalize(&lib).unwrap(), &alias).unwrap();
            println!("cargo:rerun-if-changed={}", lib.display());
            println!("cargo:rustc-link-search=native={}", out.display());
            println!("cargo:rustc-link-lib=phprs_sodium");
        }
        Some(dir) => {
            println!("cargo:rustc-link-search=native={dir}");
            println!("cargo:rustc-link-lib=sodium");
        }
        None => println!("cargo:rustc-link-lib=sodium"),
    }
}

fn main() {
    println!("cargo:rerun-if-env-changed=PHPRS_BUILD_IDENTITY");
    let identity = std::env::var_os("PHPRS_BUILD_IDENTITY")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("src/builtins/build_identity.rs"));
    println!("cargo:rerun-if-changed={}", identity.display());
    let out = PathBuf::from(std::env::var_os("OUT_DIR").expect("Cargo sets OUT_DIR"));
    fs::copy(&identity, out.join("build_identity.rs")).unwrap_or_else(|err| {
        panic!(
            "could not copy build identity {}: {err}",
            identity.display()
        )
    });

    let target_os = std::env::var("CARGO_CFG_TARGET_OS").expect("Cargo sets target OS");
    if target_os != "wasi" {
        println!("cargo:rerun-if-changed=shim/ffi_call.c");
        cc::Build::new()
            .file("shim/ffi_call.c")
            .define(
                "PHPRS_VERSION",
                Some(concat!("\"", env!("CARGO_PKG_VERSION"), "\"")),
            )
            .compile("php_rs_ffi_call");
        println!("cargo:rustc-link-lib=ffi");
    }
    build_timelib();
    if std::env::var_os("CARGO_FEATURE_EXT_EV").is_some()
        && std::env::var_os("CARGO_CFG_UNIX").is_some()
    {
        println!("cargo:rerun-if-changed=shim/ev_shim.c");
        println!("cargo:rerun-if-changed=third_party/libev");
        cc::Build::new()
            .file("shim/ev_shim.c")
            .include("third_party/libev")
            .std("gnu11")
            .define("NDEBUG", None)
            .warnings(false)
            .compile("php_rs_ev");
    }
    if std::env::var_os("CARGO_FEATURE_EXT_LIBXML").is_some() {
        build_xml();
        build_dom();
    }
    // cc emits link directives in build order. DOM's static archive must
    // precede its Lexbor dependency for one-pass ELF archive resolution.
    build_lexbor();
    if std::env::var_os("CARGO_FEATURE_EXT_XSL").is_some() {
        build_xsl();
    }
    if std::env::var_os("CARGO_FEATURE_EXT_MYSQLI").is_some()
        || std::env::var_os("CARGO_FEATURE_EXT_PDO_MYSQL").is_some()
    {
        build_pdo_mysql();
    }
    if std::env::var_os("CARGO_FEATURE_EXT_SNMP").is_some() {
        build_snmp();
    }
    // dns_get_record/dns_get_mx use libresolv's res_search, like dns.c
    if matches!(target_os.as_str(), "macos" | "linux") {
        println!("cargo:rustc-link-lib=resolv");
    }
    // ext/gettext is libintl itself, the same dylib the reference PHP links
    // (`otool -L /opt/homebrew/bin/php | grep intl`). macOS has no system
    // libintl, so Homebrew's copy is the only one that can match.
    let linux = std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux");
    if !linux && std::env::var_os("CARGO_FEATURE_EXT_GETTEXT").is_some() {
        println!("cargo:rustc-link-search=native=/opt/homebrew/opt/gettext/lib");
        println!("cargo:rustc-link-lib=intl");
    }
    if std::env::var_os("CARGO_FEATURE_EXT_INTL").is_some() {
        // Use the reference's ICU release on macOS and the distro ICU on Linux.
        // ICU renames every symbol with a `_<major>` suffix; builtins/intl/icu.rs
        // builds its `link_name`s from this.
        let icu_include = if linux {
            "/usr/include"
        } else {
            "/opt/homebrew/opt/icu4c@79/include"
        };
        if !linux {
            println!("cargo:rustc-link-search=native=/opt/homebrew/opt/icu4c@79/lib");
        }
        println!("cargo:rustc-link-lib=icui18n");
        println!("cargo:rustc-link-lib=icuuc");
        let icu_major = fs::read_to_string(format!("{icu_include}/unicode/uvernum.h"))
            .ok()
            .and_then(|s| {
                s.lines()
                    .find_map(|l| l.strip_prefix("#define U_ICU_VERSION_MAJOR_NUM "))
                    .map(|v| v.trim().to_string())
            })
            .unwrap_or_else(|| "79".into());
        println!("cargo:rustc-env=PHPRS_ICU_SYMSUFFIX=_{icu_major}");
        println!("cargo:rerun-if-changed={icu_include}/unicode/uvernum.h");
        // TimeZone/MessageFormat have no C entry points; shim/intl_shim.cpp calls
        // the same C++ classes php-src does.
        let mut b = cc::Build::new();
        b.cpp(true)
            .include(icu_include)
            .flag_if_supported("-std=c++17")
            .file("shim/intl_shim.cpp")
            .warnings(false)
            .opt_level(2);
        println!("cargo:rerun-if-changed=shim/intl_shim.cpp");
        b.compile("intl_shim");
        if cfg!(target_os = "macos") {
            println!("cargo:rustc-link-lib=c++");
        }
    }
    let dir = Path::new("stubs");
    println!("cargo:rerun-if-changed=stubs");
    let mut funcs: BTreeMap<String, String> = BTreeMap::new();
    let mut classes: BTreeMap<String, String> = BTreeMap::new();
    // declaration order, as `zend_register_internal_class` records it
    let mut class_order: Vec<String> = Vec::new();
    // lowercase function name -> declaration order
    let mut func_order: Vec<String> = Vec::new();
    // lowercase class/function name -> extension name
    let mut modules: BTreeMap<String, String> = BTreeMap::new();
    let mut not_serializable: Vec<String> = Vec::new();
    // `@alias Name` on a class docblock: `zend_register_class_alias`
    let mut class_aliases: Vec<(String, String)> = Vec::new();
    let mut strict_properties: Vec<String> = Vec::new();
    let mut virtual_props: Vec<(String, String)> = Vec::new();
    let mut deprecated_consts: BTreeMap<String, (String, String)> = BTreeMap::new();
    // top-level constants: name -> (extension, index within the stub file)
    let mut const_modules: BTreeMap<String, (String, usize)> = BTreeMap::new();
    let mut files: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    files.sort();
    for path in files {
        println!("cargo:rerun-if-changed={}", path.display());
        let module = module_of(&path);
        if !stub_enabled(&module) {
            continue;
        }
        let src = fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = src.lines().collect();
        let mut ns = String::new();
        let mut i = 0;
        while i < lines.len() {
            let line = lines[i];
            let t = line.trim();
            if let Some(rest) = t.strip_prefix("namespace") {
                let rest = rest.trim();
                if rest.starts_with('{') || rest.is_empty() {
                    ns.clear();
                } else {
                    ns = rest
                        .trim_end_matches(';')
                        .trim_end_matches('{')
                        .trim()
                        .to_string();
                }
                i += 1;
                continue;
            }
            // attribute lines directly above a declaration
            let attr_start = {
                let mut j = i;
                while j > 0 && lines[j - 1].trim().starts_with("#[") {
                    j -= 1;
                }
                j
            };
            // `#[\Deprecated]` on a top-level constant (only `since`/`message` are used)
            if ns.is_empty() && t.starts_with("const ") {
                let attr = &lines[attr_start..i];
                let name = t["const ".len()..]
                    .split(['=', ';'])
                    .next()
                    .unwrap_or("")
                    .trim()
                    .to_string();
                if attr.iter().any(|l| l.contains("Deprecated")) {
                    let attr = attr.join(" ");
                    deprecated_consts.insert(
                        name.clone(),
                        (
                            attr_arg(&attr, "since").unwrap_or_default(),
                            attr_arg(&attr, "message").unwrap_or_default(),
                        ),
                    );
                }
                // `ReflectionExtension::getConstants` groups by declaring module
                let next = const_modules.len();
                const_modules.entry(name).or_insert((module.clone(), next));
                i += 1;
                continue;
            }
            if let Some(name) = func_name(t) {
                let mut j = i;
                while j < lines.len() && !body_closed(lines[j]) {
                    j += 1;
                }
                let body = lines[attr_start..=j.min(lines.len() - 1)].join("\n");
                let full = if ns.is_empty() {
                    name.clone()
                } else {
                    format!("{ns}\\{name}")
                };
                let snippet = if ns.is_empty() {
                    body
                } else {
                    format!("namespace {ns};\n{body}")
                };
                modules
                    .entry(full.to_ascii_lowercase())
                    .or_insert_with(|| module.clone());
                funcs.entry(full.to_ascii_lowercase()).or_insert(snippet);
                func_order.push(full.to_ascii_lowercase());
                i = j + 1;
                continue;
            }
            if let Some(name) = class_name(t) {
                let ind = indent_of(line);
                let mut j = i + 1;
                // single-line `class X {}`
                if !t.ends_with("{}") {
                    while j < lines.len() {
                        let l = lines[j];
                        if l.trim() == "}" && indent_of(l) == ind {
                            break;
                        }
                        j += 1;
                    }
                } else {
                    j = i;
                }
                let body = lines[attr_start..=j.min(lines.len() - 1)].join("\n");
                let full = if ns.is_empty() {
                    name.clone()
                } else {
                    format!("{ns}\\{name}")
                };
                // `/** @virtual */ public ... $x;` properties (no backing slot)
                for (off, l) in lines[i..=j.min(lines.len() - 1)].iter().enumerate() {
                    // the property name is the first `$token` after the last
                    // "public" (type words precede it; `function` lines have none)
                    let pname = match l.rsplit_once("public ") {
                        Some((_, r)) => r
                            .split(|c: char| c != '$' && !c.is_ascii_alphanumeric() && c != '_')
                            .find(|t| t.starts_with('$') && t.len() > 1)
                            .map(|t| t[1..].to_string())
                            .unwrap_or_default(),
                        None => continue,
                    };
                    if pname.is_empty() {
                        continue;
                    }
                    // docblock on this line or above (skip attribute lines;
                    // the docblock may span several lines)
                    let docbed = lines[i + off].contains("@virtual")
                        || (off > 0 && {
                            let mut k = off;
                            while k > 0 && lines[i + k - 1].trim().starts_with("#[") {
                                k -= 1;
                            }
                            let mut found = k > 0 && lines[i + k - 1].contains("@virtual");
                            if k > 0 && lines[i + k - 1].trim_end().ends_with("*/") {
                                let mut a = k;
                                while a > 0 && !lines[i + a - 1].trim_start().starts_with("/**") {
                                    found |= lines[i + a - 1].contains("@virtual");
                                    a -= 1;
                                }
                                found |= a > 0 && lines[i + a - 1].contains("@virtual");
                            }
                            found
                        });
                    if docbed {
                        virtual_props.push((full.to_ascii_lowercase(), pname.to_ascii_lowercase()));
                    }
                }
                // docblock directly above: `@not-serializable`
                if attr_start > 0 && lines[attr_start - 1].trim_end().ends_with("*/") {
                    let mut k = attr_start - 1;
                    while k > 0 && !lines[k].trim_start().starts_with("/**") {
                        k -= 1;
                    }
                    let doc = &lines[k..attr_start];
                    if doc.iter().any(|l| l.contains("@not-serializable")) {
                        not_serializable.push(full.to_ascii_lowercase());
                    }
                    if doc.iter().any(|l| l.contains("@strict-properties")) {
                        strict_properties.push(full.to_ascii_lowercase());
                    }
                    // `/** @alias Dom\DOMException */`: a class alias shares the
                    // target's class entry (`zend_register_class_alias_ex`)
                    if let Some(alias) = doc.iter().find_map(|l| {
                        let r = l.split_once("@alias ")?.1;
                        let name = r.split([' ', '*']).next()?.trim();
                        (!name.is_empty() && !name.contains("::")).then_some(name)
                    }) {
                        class_aliases.push((alias.to_ascii_lowercase(), full.to_ascii_lowercase()));
                    }
                }
                let snippet = if ns.is_empty() {
                    body
                } else {
                    format!("namespace {ns};\n{body}")
                };
                modules
                    .entry(full.to_ascii_lowercase())
                    .or_insert_with(|| module.clone());
                classes.entry(full.to_ascii_lowercase()).or_insert(snippet);
                class_order.push(full);
                i = j + 1;
                continue;
            }
            i += 1;
        }
    }
    let mut out = String::new();
    out.push_str("pub static FUNC_STUBS: &[(&str, &str)] = &[\n");
    for (k, v) in &funcs {
        out.push_str(&format!("    ({k:?}, r####\"{v}\"####),\n"));
    }
    out.push_str("];\n");
    out.push_str("pub static CLASS_STUBS: &[(&str, &str)] = &[\n");
    for (k, v) in &classes {
        out.push_str(&format!("    ({k:?}, r####\"{v}\"####),\n"));
    }
    out.push_str("];\n");
    out.push_str("pub static CLASS_ORDER: &[&str] = &[\n");
    for n in &class_order {
        out.push_str(&format!("    {n:?},\n"));
    }
    out.push_str("];\n");
    class_aliases.sort();
    out.push_str("pub static CLASS_ALIASES: &[(&str, &str)] = &[\n");
    for (a, t) in &class_aliases {
        out.push_str(&format!("    ({a:?}, {t:?}),\n"));
    }
    out.push_str("];\n");
    out.push_str("pub static FUNC_ORDER: &[&str] = &[\n");
    for n in &func_order {
        out.push_str(&format!("    {n:?},\n"));
    }
    out.push_str("];\n");
    let mut module_names: Vec<&String> = modules.values().collect();
    module_names.sort();
    module_names.dedup();
    out.push_str(&format!(
        "pub static MODULE_NAMES: &[&str] = &{module_names:?};\n"
    ));
    out.push_str("pub static MODULES: &[(&str, &str)] = &[\n");
    for (k, v) in &modules {
        out.push_str(&format!("    ({k:?}, {v:?}),\n"));
    }
    out.push_str("];\n");
    not_serializable.sort();
    out.push_str(&format!(
        "pub static NOT_SERIALIZABLE: &[&str] = &{not_serializable:?};\n"
    ));
    strict_properties.sort();
    out.push_str(&format!(
        "pub static STRICT_PROPERTIES: &[&str] = &{strict_properties:?};\n"
    ));
    virtual_props.sort();
    out.push_str(&format!(
        "pub static VIRTUAL_PROPS: &[(&str, &str)] = &{virtual_props:?};\n"
    ));
    let mut consts_by_module: Vec<(&String, &String, &usize)> =
        const_modules.iter().map(|(n, (m, i))| (n, m, i)).collect();
    consts_by_module.sort_by_key(|(_, _, i)| **i);
    out.push_str("pub static CONST_MODULES: &[(&str, &str)] = &[\n");
    for (n, m, _) in &consts_by_module {
        out.push_str(&format!("    ({n:?}, {m:?}),\n"));
    }
    out.push_str("];\n");
    out.push_str("pub static DEPRECATED_CONSTS: &[(&str, &str, &str)] = &[\n");
    for (k, (since, message)) in &deprecated_consts {
        out.push_str(&format!("    ({k:?}, {since:?}, {message:?}),\n"));
    }
    out.push_str("];\n");
    let dest = Path::new(&std::env::var("OUT_DIR").unwrap()).join("stubs_gen.rs");
    fs::write(dest, out).unwrap();

    // The curl crate links `-l curl`, which on macOS resolves to the system
    // libcurl. The reference PHP uses Homebrew's, so prefer it when present.
    // shortcut: only the Homebrew prefix is checked; set CURL_LIB_DIR for any
    // other install, otherwise the system libcurl is used.
    if std::env::var_os("CARGO_FEATURE_EXT_CURL").is_some() {
        let curl_lib = std::env::var("CURL_LIB_DIR")
            .ok()
            .filter(|p| Path::new(p).join("libcurl.dylib").exists())
            .or_else(|| {
                let brew = "/opt/homebrew/opt/curl/lib";
                Path::new(brew)
                    .join("libcurl.dylib")
                    .exists()
                    .then(|| brew.to_string())
            });
        if let Some(dir) = curl_lib {
            println!("cargo:rustc-link-search=native={dir}");
        }
    }

    if std::env::var_os("CARGO_FEATURE_EXT_TIDY").is_some() {
        println!("cargo:rerun-if-env-changed=TIDY_LIB_DIR");
        if let Some(dir) = std::env::var_os("TIDY_LIB_DIR") {
            println!(
                "cargo:rustc-link-search=native={}",
                Path::new(&dir).display()
            );
        } else if !linux {
            println!("cargo:rustc-link-search=native=/opt/homebrew/opt/tidy-html5/lib");
        }
        println!("cargo:rustc-link-lib=tidy");
    }

    if std::env::var_os("CARGO_FEATURE_EXT_ZIP").is_some() {
        println!("cargo:rerun-if-env-changed=ZIP_LIB_DIR");
        // libzip is not a system library on macOS; the reference PHP links
        // Homebrew's. shortcut: only /opt/homebrew is checked; set ZIP_LIB_DIR for
        // any other install.
        let zip_lib = std::env::var("ZIP_LIB_DIR")
            .ok()
            .filter(|p| {
                Path::new(p)
                    .join(if linux { "libzip.so" } else { "libzip.dylib" })
                    .exists()
            })
            .or_else(|| {
                let brew = "/opt/homebrew/lib";
                Path::new(brew)
                    .join("libzip.dylib")
                    .exists()
                    .then(|| brew.to_string())
            });
        if let Some(dir) = zip_lib {
            println!("cargo:rustc-link-search=native={dir}");
        }
        println!("cargo:rustc-link-lib=zip");
    }

    if std::env::var_os("CARGO_FEATURE_EXT_SQLITE3").is_some()
        || std::env::var_os("CARGO_FEATURE_EXT_PDO_SQLITE").is_some()
    {
        // Homebrew's libsqlite3 first: pkg-config resolves an SDK copy whose
        // version differs from the one the reference PHP links and reports.
        // shortcut: only /opt/homebrew is checked; set SQLITE3_LIB_DIR for any
        // other install.
        println!("cargo:rerun-if-env-changed=SQLITE3_LIB_DIR");
        let sqlite_lib = std::env::var("SQLITE3_LIB_DIR")
            .ok()
            .filter(|p| {
                Path::new(p)
                    .join(if linux {
                        "libsqlite3.so"
                    } else {
                        "libsqlite3.dylib"
                    })
                    .exists()
            })
            .or_else(|| {
                let brew = "/opt/homebrew/opt/sqlite/lib";
                Path::new(brew)
                    .join("libsqlite3.dylib")
                    .exists()
                    .then(|| brew.to_string())
            });
        if let Some(dir) = sqlite_lib {
            println!("cargo:rustc-link-search=native={dir}");
        }
    }

    if std::env::var_os("CARGO_FEATURE_EXT_SODIUM").is_some() {
        link_sodium(linux);
    }

    // libargon2 backs password_hash()'s Argon2i/Argon2id, the same dylib the
    // reference PHP links (`otool -L /opt/homebrew/bin/php | grep argon2`).
    if std::env::var_os("CARGO_FEATURE_PASSWORD_ARGON2").is_some() {
        println!("cargo:rustc-link-search=native=/opt/homebrew/opt/argon2/lib");
        println!("cargo:rustc-link-lib=argon2");
    }

    if std::env::var_os("CARGO_FEATURE_EXT_GD").is_some() {
        println!("cargo:rustc-link-search=native=/opt/homebrew/opt/gd/lib");
        println!("cargo:rustc-link-lib=gd");
    }

    if std::env::var_os("CARGO_FEATURE_EXT_PDO_DBLIB").is_some() {
        // ext/pdo_dblib is FreeTDS's DB-lib, the same dylib the reference PHP links
        // (`otool -L /opt/homebrew/bin/php | grep sybdb`). No crate wrapper exists,
        // so the declarations live in builtins/pdo_dblib.rs.
        println!("cargo:rerun-if-env-changed=SYBDB_LIB_DIR");
        if let Ok(dir) = std::env::var("SYBDB_LIB_DIR") {
            println!("cargo:rustc-link-search=native={dir}");
        } else if !linux {
            println!("cargo:rustc-link-search=native=/opt/homebrew/opt/freetds/lib");
        }
        println!("cargo:rustc-link-lib=sybdb");
    }

    if std::env::var_os("CARGO_FEATURE_EXT_ODBC").is_some()
        || std::env::var_os("CARGO_FEATURE_EXT_PDO_ODBC").is_some()
    {
        // ext/odbc and ext/pdo_odbc share Homebrew unixODBC, the same
        // libodbc.2.dylib the reference PHP links.
        println!("cargo:rerun-if-env-changed=ODBC_LIB_DIR");
        let odbc_lib = std::env::var("ODBC_LIB_DIR").ok().filter(|p| {
            Path::new(p)
                .join(if linux { "libodbc.so" } else { "libodbc.dylib" })
                .exists()
        });
        if let Some(dir) = odbc_lib {
            println!("cargo:rustc-link-search=native={dir}");
        } else if !linux {
            println!("cargo:rustc-link-search=native=/opt/homebrew/opt/unixodbc/lib");
        }
        println!("cargo:rustc-link-lib=odbc");
    }

    if std::env::var_os("CARGO_FEATURE_EXT_PGSQL").is_some()
        || std::env::var_os("CARGO_FEATURE_EXT_PDO_PGSQL").is_some()
    {
        // ext/pdo_pgsql: the same libpq the reference PHP links (5.18), not the
        // SDK's. shortcut: only /opt/homebrew is checked; set PQ_LIB_DIR for any
        // other install.
        println!("cargo:rerun-if-env-changed=PQ_LIB_DIR");
        let pq_lib = std::env::var("PQ_LIB_DIR")
            .ok()
            .filter(|p| {
                Path::new(p)
                    .join(if linux { "libpq.so" } else { "libpq.dylib" })
                    .exists()
            })
            .or_else(|| {
                let brew = "/opt/homebrew/opt/libpq/lib";
                Path::new(brew)
                    .join("libpq.5.dylib")
                    .exists()
                    .then(|| brew.to_string())
            });
        if let Some(dir) = pq_lib {
            println!("cargo:rustc-link-search=native={dir}");
        }
        println!("cargo:rustc-link-lib=pq");
    }

    if std::env::var_os("CARGO_FEATURE_EXT_LDAP").is_some() {
        // ext/ldap is OpenLDAP itself: the reference links Homebrew's libldap and
        // liblber (`otool -L /opt/homebrew/bin/php | grep ldap`), so every error
        // string and option value comes from the same build. shortcut: only
        // /opt/homebrew is checked; set LDAP_LIB_DIR for any other install.
        let ldap_lib = std::env::var("LDAP_LIB_DIR")
            .ok()
            .filter(|p| Path::new(p).join("libldap.dylib").exists())
            .or_else(|| {
                let brew = "/opt/homebrew/opt/openldap/lib";
                Path::new(brew)
                    .join("libldap.dylib")
                    .exists()
                    .then(|| brew.to_string())
            });
        if let Some(dir) = ldap_lib {
            println!("cargo:rustc-link-search=native={dir}");
        }
        println!("cargo:rustc-link-lib=ldap");
        println!("cargo:rustc-link-lib=lber");
        // The reference is built --with-ldap-sasl, so it links the system libsasl2
        // (`otool -L ... | grep sasl`); libldap's SASL front end is only active in
        // a process that has the Cyrus library loaded.
        println!("cargo:rustc-link-lib=sasl2");
    }

    emit_index_abi_hash();
}

/// Deterministic ABI fingerprint for precompiled bytecode embedded in `.phprs-idx` v2.
/// Any change to opcodes, template layout, AST enums, or target endianness/pointer
/// width changes this hash so stale precompiled bytecode gracefully falls back to source.
fn emit_index_abi_hash() {
    let files = [
        "src/opcode.rs",
        "src/constexpr.rs",
        "src/compile/template.rs",
        "src/compiled_cache.rs",
        "../php-ast/src/expr.rs",
        "../php-ast/src/stmt.rs",
    ];
    let mut hash: u64 = 0xcbf29ce484222325;
    let feed = |h: &mut u64, bytes: &[u8]| {
        for &b in bytes {
            *h ^= u64::from(b);
            *h = h.wrapping_mul(0x100000001b3);
        }
    };
    feed(&mut hash, b"PHPRSIDX-ABI-v2");
    if let Ok(target) = std::env::var("TARGET") {
        feed(&mut hash, target.as_bytes());
    }
    for rel in files {
        println!("cargo:rerun-if-changed={rel}");
        if let Ok(bytes) = std::fs::read(rel) {
            feed(&mut hash, rel.as_bytes());
            feed(&mut hash, &bytes);
        }
    }
    println!("cargo:rustc-env=PHPRS_INDEX_ABI_HASH={hash}");
}
