//! Static extension definitions shared by registration and introspection.
//!
//! This is the reference build's module registry, including extensions whose
//! native implementation is still partial. Registrations record the owning
//! PHP extension alongside the native handler and signature.

#![forbid(unsafe_code)]

#[cfg(test)]
use crate::args::Arguments as CallArgs;
use std::sync::{Arc, LazyLock, Weak};

use super::classes::ObjectHandlers;
use super::{BuiltinClass, signatures};
use crate::extension::{
    ClassDefinition, ConstantDefinition, FunctionDefinition, IniDefinition, IniStage,
};
use crate::func::{BuiltinFn, ParamInfo, acc};
use crate::vm::Vm;

pub type FunctionTable = &'static [(&'static str, BuiltinFn)];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DependencyKind {
    Required,
    Optional,
    Conflict,
}

impl DependencyKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Required => "Required",
            Self::Optional => "Optional",
            Self::Conflict => "Conflicts",
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Dependency {
    pub name: &'static str,
    pub kind: DependencyKind,
}

pub struct ExtensionMetadata {
    pub ini_names: &'static [&'static str],
    pub class_names: &'static [&'static str],
    pub function_names: &'static [&'static str],
    pub name: &'static str,
    pub module_number: usize,
    pub dependencies: &'static [Dependency],
}

const fn same_name(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut i = 0;
    while i < left.len() {
        if !left[i].eq_ignore_ascii_case(&right[i]) {
            return false;
        }
        i += 1;
    }
    true
}

/// Hook bookkeeping belongs to a request, never to a shared definition.
#[derive(Default)]
pub(crate) struct RequestLifecycle {
    started: bool,
    active: usize,
    starting: bool,
    failure: Option<RequestStartError>,
    stopped: bool,
    post_stopped: bool,
    shutdown_started: bool,
}

impl RequestLifecycle {
    pub(crate) fn needs_startup(&self) -> bool {
        !self.started && !self.stopped && !self.shutdown_started
    }

    pub(crate) fn begin_shutdown(&mut self) -> bool {
        !std::mem::replace(&mut self.shutdown_started, true)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RequestStartError {
    Closed,
    InProgress,
    Module {
        module: &'static str,
        message: String,
    },
}

impl std::fmt::Display for RequestStartError {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Closed => out.write_str("extension request is already shut down"),
            Self::InProgress => out.write_str("extension request startup is already in progress"),
            Self::Module { module, message } => {
                write!(out, "Unable to start extension {module}: {message}")
            }
        }
    }
}

impl std::error::Error for RequestStartError {}

type FallibleRequestStart = fn(&mut Vm) -> Result<(), String>;
/// Builds the `(label, value)` rows of a module's `phpinfo()` section.
pub type ModuleInfo = fn(&Vm, &ExtensionDefinition) -> InfoRows;
/// Rows shown in a module's `phpinfo()` section.
pub type InfoRows = Vec<(&'static str, String)>;

type ClassHandlers = (&'static BuiltinClass, &'static ObjectHandlers);
/// Returns true when the native handler checks this parameter's type.
type CustomArgumentCheck = fn(&ParamInfo) -> bool;

type MethodArity = fn(&crate::func::Func) -> Option<(usize, usize)>;
type MethodArgumentType = fn(&crate::func::Func, usize) -> Option<crate::types::TypeDecl>;

/// Adjustments to argument parsing for the methods an in-tree module owns.
/// `flags` is resolved once per method; the callbacks run on each call only
/// when `flags` includes `call_policy::CALLBACKS`.
#[cfg_attr(
    not(any(
        all(unix, feature = "ext-ev"),
        all(not(target_os = "wasi"), feature = "ext-redis")
    )),
    allow(dead_code, reason = "used by optional extensions")
)]
pub(crate) struct MethodArguments {
    /// `call_policy` flags for a lowercase class name and a method name.
    pub flags: fn(&[u8], &[u8]) -> u32,
    /// Accepted argument count range.
    pub arity: Option<MethodArity>,
    /// Replacement type for a one-based argument number.
    pub argument_type: Option<MethodArgumentType>,
}

/// Immutable metadata and native handlers for one PHP extension.
///
/// Request-owned state remains in `Vm::ext`; definitions contain no PHP values
/// or mutable process-wide state. This is an internal Rust API, not a native ABI.
#[derive(Clone, Copy)]
pub struct ExtensionDefinition {
    builtin: bool,
    pub(crate) native: Option<&'static crate::extension::native::NativeModule>,
    pub name: &'static str,
    pub function_tables: &'static [FunctionTable],
    rust_functions: &'static [&'static [signatures::Function]],
    object_handlers: &'static [ClassHandlers],
    custom_argument_check: Option<CustomArgumentCheck>,
    method_arguments: Option<&'static MethodArguments>,
    pub function_definitions: &'static [FunctionDefinition],
    pub constants: &'static [ConstantDefinition],
    pub classes: &'static [ClassDefinition],
    pub ini: &'static [IniDefinition],
    pub dependencies: &'static [Dependency],
    pub module_number: usize,
    module_number_explicit: bool,
    install: Option<fn(&mut Vm)>,
    install_order: usize,
    request_start: Option<fn(&mut Vm)>,
    fallible_start: Option<FallibleRequestStart>,
    process_init: Option<crate::extension::ProcessInit>,
    request_shutdown: Option<fn(&mut Vm)>,
    post_shutdown: Option<fn(&mut Vm)>,
    /// An engine extension can also register a regular PHP module, as Opcache does.
    pub is_zend_extension: bool,
    version: fn() -> &'static str,
    info: Option<ModuleInfo>,
    in_tree: bool,
    deprecated_constants: &'static [crate::extension::ConstantDeprecation],
}

impl ExtensionDefinition {
    pub const fn new(name: &'static str) -> Self {
        let mut dependencies: &'static [Dependency] = &[];
        let mut module_number = 0;
        let mut i = 0;
        while i < super::extension_metadata::MODULES.len() {
            let metadata = &super::extension_metadata::MODULES[i];
            if same_name(metadata.name.as_bytes(), name.as_bytes()) {
                dependencies = metadata.dependencies;
                module_number = metadata.module_number;
                break;
            }
            i += 1;
        }
        Self {
            builtin: false,
            native: None,
            name,
            dependencies,
            module_number,
            module_number_explicit: false,
            function_tables: &[],
            rust_functions: &[],
            object_handlers: &[],
            custom_argument_check: None,
            method_arguments: None,
            function_definitions: &[],
            constants: &[],
            classes: &[],
            ini: &[],
            install: None,
            install_order: usize::MAX,
            request_start: None,
            fallible_start: None,
            process_init: None,
            request_shutdown: None,
            post_shutdown: None,
            is_zend_extension: false,
            version: php_version,
            info: None,
            in_tree: false,
            deprecated_constants: &[],
        }
    }

    pub(super) const fn builtin(name: &'static str) -> Self {
        let mut definition = Self::new(name);
        definition.builtin = true;
        definition
    }

    pub const fn with_tables(mut self, tables: &'static [FunctionTable]) -> Self {
        self.function_tables = tables;
        self
    }

    pub(super) const fn with_rust_functions(
        mut self,
        functions: &'static [&'static [signatures::Function]],
    ) -> Self {
        self.rust_functions = functions;
        self
    }

    pub(super) const fn with_object_handlers(mut self, handlers: &'static [ClassHandlers]) -> Self {
        self.object_handlers = handlers;
        self
    }

    pub(super) const fn with_custom_argument_check(mut self, check: CustomArgumentCheck) -> Self {
        self.custom_argument_check = Some(check);
        self
    }

    #[cfg(any(
        all(unix, feature = "ext-ev"),
        all(not(target_os = "wasi"), feature = "ext-redis")
    ))]
    pub(super) const fn with_method_arguments(mut self, rules: &'static MethodArguments) -> Self {
        self.method_arguments = Some(rules);
        self
    }

    pub const fn with_functions(mut self, functions: &'static [FunctionDefinition]) -> Self {
        self.function_definitions = functions;
        self
    }
    pub const fn with_classes(mut self, classes: &'static [ClassDefinition]) -> Self {
        self.classes = classes;
        self
    }
    /// Report a deprecation whenever PHP code reads these constants.
    pub const fn with_deprecated_constants(
        mut self,
        deprecations: &'static [crate::extension::ConstantDeprecation],
    ) -> Self {
        self.deprecated_constants = deprecations;
        self
    }
    fn install_constants(&self, vm: &mut Vm) -> Result<(), RegistryError> {
        for constant in self.constants {
            let attrs = self
                .deprecated_constants
                .iter()
                .find(|deprecation| deprecation.name == constant.name)
                .map(|deprecation| vec![deprecation.attribute()])
                .unwrap_or_default();
            if !vm.define_constant_ex(
                crate::zval::ZStr::from(constant.name),
                constant.value.instantiate(),
                true,
                attrs,
            ) {
                return Err(RegistryError::DuplicateConstant(constant.name));
            }
        }
        Ok(())
    }
    pub const fn with_constants(mut self, constants: &'static [ConstantDefinition]) -> Self {
        self.constants = constants;
        self
    }
    pub const fn with_ini(mut self, ini: &'static [IniDefinition]) -> Self {
        self.ini = ini;
        self
    }

    pub const fn with_dependencies(mut self, dependencies: &'static [Dependency]) -> Self {
        self.dependencies = dependencies;
        self
    }

    pub const fn with_module_number(mut self, number: usize) -> Self {
        self.module_number = number;
        self.module_number_explicit = true;
        self
    }

    pub const fn with_install(mut self, order: usize, install: fn(&mut Vm)) -> Self {
        self.install_order = order;
        self.install = Some(install);
        self
    }

    pub const fn with_request_hooks(
        mut self,
        start: Option<fn(&mut Vm)>,
        shutdown: Option<fn(&mut Vm)>,
    ) -> Self {
        self.request_start = start;
        self.fallible_start = None;
        self.request_shutdown = shutdown;
        self
    }

    /// Startup may fail after partially initializing native state. Cleanup
    /// includes this attempted module, then its dependencies, in reverse order.
    /// Custom modules not yet attempted receive no shutdown/post-shutdown hook.
    pub const fn with_fallible_request_start(mut self, start: FallibleRequestStart) -> Self {
        self.request_start = None;
        self.fallible_start = Some(start);
        self
    }

    pub const fn with_process_init(mut self, initialize: crate::extension::ProcessInit) -> Self {
        self.process_init = Some(initialize);
        self
    }

    pub const fn with_post_shutdown(mut self, callback: fn(&mut Vm)) -> Self {
        self.post_shutdown = Some(callback);
        self
    }

    pub const fn with_version(mut self, version: fn() -> &'static str) -> Self {
        self.version = version;
        self
    }

    /// Supply the rows shown by `phpinfo()` and `--ri` for a custom module.
    pub const fn with_info(mut self, info: ModuleInfo) -> Self {
        self.info = Some(info);
        self
    }

    pub(crate) fn info(&self, vm: &Vm) -> Option<InfoRows> {
        self.info.map(|info| info(vm, self))
    }

    pub const fn with_zend_extension(mut self) -> Self {
        self.is_zend_extension = true;
        self
    }

    pub fn version(&self) -> &'static str {
        self.native
            .map_or_else(|| (self.version)(), |module| module.version)
    }

    /// Bundled modules and the in-tree opt-in modules install only immutable
    /// functions and constants, so their tables can be shared per thread.
    /// INI defaults are still applied to every request.
    fn cacheable_startup(&self) -> bool {
        if self.builtin {
            return self.ini.is_empty();
        }
        self.in_tree
            && self.native.is_none()
            && self.install.is_none()
            && self.constants.iter().all(|constant| {
                constant.name != "SID"
                    && !matches!(constant.value, crate::extension::ConstantValue::Array(_))
            })
    }

    /// Whether this definition uses the bundled php-src declaration metadata.
    pub fn is_builtin(&self) -> bool {
        self.builtin
    }
}

fn php_version() -> &'static str {
    super::constants::PHP_VERSION
}

#[cfg(feature = "ext-dom")]
fn dom_version() -> &'static str {
    "20031129"
}

#[cfg(feature = "ext-zip")]
fn zip_version() -> &'static str {
    super::zip::VERSION
}

// Preserve the pinned reference build's module_registry iteration order.
pub static DEFINITIONS: &[ExtensionDefinition] = with_optional_extensions!(
    mark_in_tree,
    [
        ExtensionDefinition::builtin("Core")
            .with_install(0, install_core)
            .with_rust_functions(&[
                super::funcs::FUNCS,
                super::classobj::FUNCS,
                super::errfuncs::FUNCS,
                super::phpinfo::FUNCS,
                super::ini::FUNCS,
                super::constants::FUNCS,
                CORE_FUNCTIONS,
            ]),
        ExtensionDefinition::builtin("date")
            .with_install(1, super::datetime::register)
            .with_rust_functions(&[super::datetime::FUNCS]),
        ExtensionDefinition::builtin("lexbor"),
        #[cfg(feature = "ext-openssl")]
        ExtensionDefinition::builtin("openssl")
            .with_install(11, super::openssl::register)
            .with_rust_functions(&[super::openssl::FUNCS]),
        ExtensionDefinition::builtin("pcre")
            .with_install(3, super::pcre::register)
            .with_rust_functions(&[super::pcre::FUNCS]),
        #[cfg(feature = "ext-sqlite3")]
        ExtensionDefinition::builtin("sqlite3").with_rust_functions(&[super::sqlite3::FUNCS]),
        #[cfg(feature = "ext-zlib")]
        ExtensionDefinition::builtin("zlib")
            .with_install(5, super::zlib::register)
            .with_rust_functions(&[super::zlib::FUNCS]),
        ExtensionDefinition::builtin("bcmath").with_rust_functions(&[super::bcmath::FUNCS]),
        #[cfg(feature = "ext-bz2")]
        ExtensionDefinition::builtin("bz2").with_rust_functions(&[super::bz2::FUNCS]),
        ExtensionDefinition::builtin("calendar").with_rust_functions(&[super::calendar::FUNCS]),
        ExtensionDefinition::builtin("ctype")
            .with_rust_functions(&[super::locale::CTYPE_FUNCTIONS]),
        #[cfg(feature = "ext-curl")]
        ExtensionDefinition::builtin("curl").with_rust_functions(&[super::curl::FUNCS]),
        #[cfg(not(target_os = "wasi"))]
        ExtensionDefinition::builtin("dba").with_rust_functions(&[super::dba::FUNCS]),
        ExtensionDefinition::builtin("uri"),
        ExtensionDefinition::builtin("json").with_rust_functions(&[super::json::RUST_FUNCTIONS]),
        #[cfg(feature = "ext-mbstring")]
        ExtensionDefinition::builtin("mbstring")
            .with_install(4, super::mbregex::register)
            .with_rust_functions(&[super::mbstring::FUNCS, super::mbregex::FUNCS]),
        ExtensionDefinition::builtin("SPL"),
        #[cfg(not(target_os = "wasi"))]
        ExtensionDefinition::builtin("FFI").with_request_hooks(Some(super::ffi::rinit), None),
        #[cfg(not(target_os = "wasi"))]
        ExtensionDefinition::builtin("fileinfo").with_rust_functions(&[super::fileinfo::FUNCS]),
        ExtensionDefinition::builtin("filter").with_rust_functions(&[super::filter::FUNCS]),
        #[cfg(not(target_os = "wasi"))]
        ExtensionDefinition::builtin("ftp")
            .with_install(19, super::ftp::register)
            .with_rust_functions(&[super::ftp::FUNCS]),
        #[cfg(feature = "ext-gd")]
        ExtensionDefinition::builtin("gd")
            .with_install(13, super::gd::register)
            .with_rust_functions(&[super::gd::FUNCS]),
        #[cfg(feature = "ext-gettext")]
        ExtensionDefinition::builtin("gettext").with_rust_functions(&[super::gettext::FUNCS]),
        super::gmp::EXTENSION,
        ExtensionDefinition::builtin("hash")
            .with_rust_functions(&[super::hash::FUNCS, super::hashext::FUNCS]),
        ExtensionDefinition::builtin("iconv").with_rust_functions(&[super::iconv::FUNCS]),
        #[cfg(feature = "ext-intl")]
        ExtensionDefinition::builtin("intl")
            .with_install(16, super::intl::register)
            .with_rust_functions(&[
                super::intl::FUNCS,
                super::intl::locale::FUNCS,
                super::intl::collator::FUNCS,
                super::intl::normalizer::FUNCS,
                super::intl::grapheme::FUNCS,
                super::intl::idn::FUNCS,
                super::intl::formatter::FUNCS,
                super::intl::calendar::FUNCS,
                super::intl::timezone::FUNCS,
                super::intl::dateformat::FUNCS,
                super::intl::msgformat::FUNCS,
                super::intl::transliterator::FUNCS,
                super::intl::resourcebundle::FUNCS,
            ]),
        #[cfg(not(target_os = "wasi"))]
        ExtensionDefinition::builtin("session")
            .with_request_hooks(Some(super::session::rinit), Some(super::session::rshutdown))
            .with_install(6, super::session::register)
            .with_rust_functions(&[super::session::FUNCS]),
        #[cfg(feature = "ext-ldap")]
        ExtensionDefinition::builtin("ldap").with_rust_functions(&[super::ldap::FUNCS]),
        ExtensionDefinition::builtin("standard")
            .with_install(2, super::streams::register_stdio)
            .with_rust_functions(&[
                super::string::RUST_FUNCTIONS,
                super::array::RUST_FUNCTIONS,
                super::highlight::RUST_FUNCTIONS,
                super::phonetic::RUST_FUNCTIONS,
                super::uuencode::RUST_FUNCTIONS,
                super::iptc::RUST_FUNCTIONS,
                super::string::FUNCS,
                super::crypt::FUNCS,
                super::pack::FUNCS,
                super::scanf::FUNCS,
                super::html::FUNCS,
                super::array::FUNCS,
                super::var::FUNCS,
                super::serialize::FUNCS,
                super::math::FUNCS,
                super::locale::FUNCS,
                super::output::FUNCS,
                super::browscap::FUNCS,
                #[cfg(not(target_os = "wasi"))]
                super::exec::FUNCS,
                super::context::FUNCS,
                super::streams::FUNCS,
                #[cfg(not(target_os = "wasi"))]
                super::netfuncs::FUNCS,
                #[cfg(not(target_os = "wasi"))]
                super::mail::FUNCS,
                super::csv::FUNCS,
                super::fs::FUNCS,
                super::http::FUNCS,
                super::password::FUNCS,
            ]),
        #[cfg(feature = "ext-libxml")]
        ExtensionDefinition::builtin("libxml")
            .with_rust_functions(&[super::dom::libxml::FUNCS])
            .with_install(8, super::dom::libxml::register)
            .with_request_hooks(None, Some(super::dom::libxml::rshutdown))
            .with_post_shutdown(super::dom::libxml::post_deactivate),
        #[cfg(any(feature = "ext-mysqli", feature = "ext-pdo-mysql"))]
        ExtensionDefinition::builtin("mysqlnd").with_version(super::mysqli::mysqlnd_version),
        #[cfg(feature = "ext-mysqli")]
        ExtensionDefinition::builtin("mysqli").with_rust_functions(&[super::mysqli::FUNCS]),
        #[cfg(feature = "ext-odbc")]
        ExtensionDefinition::builtin("odbc").with_rust_functions(&[super::odbc::FUNCS]),
        ExtensionDefinition::builtin("Opcache")
            .with_zend_extension()
            .with_rust_functions(&[super::opcache::FUNCS]),
        #[cfg(not(target_os = "wasi"))]
        ExtensionDefinition::builtin("pcntl")
            .with_request_hooks(None, Some(super::pcntl::rshutdown))
            .with_rust_functions(&[super::pcntl::FUNCS]),
        ExtensionDefinition::builtin("PDO").with_rust_functions(&[super::pdo::FUNCS]),
        #[cfg(feature = "ext-pdo-dblib")]
        ExtensionDefinition::builtin("pdo_dblib"),
        #[cfg(feature = "ext-pdo-mysql")]
        ExtensionDefinition::builtin("pdo_mysql"),
        #[cfg(feature = "ext-pdo-odbc")]
        ExtensionDefinition::builtin("PDO_ODBC"),
        #[cfg(feature = "ext-pdo-pgsql")]
        ExtensionDefinition::builtin("pdo_pgsql"),
        #[cfg(feature = "ext-pdo-sqlite")]
        ExtensionDefinition::builtin("pdo_sqlite"),
        #[cfg(feature = "ext-pgsql")]
        ExtensionDefinition::builtin("pgsql").with_rust_functions(&[super::pgsql::FUNCS]),
        #[cfg(not(target_os = "wasi"))]
        ExtensionDefinition::builtin("Phar")
            .with_install(17, super::phar::register)
            .with_rust_functions(&[super::phar::objects::FUNCS]),
        #[cfg(not(target_os = "wasi"))]
        ExtensionDefinition::builtin("posix").with_rust_functions(&[super::posix::FUNCS]),
        ExtensionDefinition::builtin("random").with_rust_functions(&[super::random::FUNCS]),
        #[cfg(feature = "ext-readline")]
        ExtensionDefinition::builtin("readline").with_rust_functions(&[super::readline::FUNCS]),
        ExtensionDefinition::builtin("Reflection"),
        ExtensionDefinition::builtin("exif")
            .with_install(7, super::exif::register)
            .with_rust_functions(&[super::exif::FUNCS]),
        #[cfg(not(target_os = "wasi"))]
        ExtensionDefinition::builtin("shmop").with_rust_functions(&[super::shmop::FUNCS]),
        #[cfg(feature = "ext-simplexml")]
        ExtensionDefinition::builtin("SimpleXML").with_rust_functions(&[super::simplexml::FUNCS]),
        #[cfg(feature = "ext-snmp")]
        ExtensionDefinition::builtin("snmp").with_rust_functions(&[super::snmp::FUNCS]),
        #[cfg(not(feature = "ext-snmp"))]
        ExtensionDefinition::builtin("snmp"),
        #[cfg(feature = "ext-soap")]
        ExtensionDefinition::builtin("soap").with_rust_functions(&[super::soap::FUNCS]),
        #[cfg(not(target_os = "wasi"))]
        ExtensionDefinition::builtin("sockets")
            .with_rust_functions(&[super::sockets::FUNCS, super::sockext::FUNCS]),
        #[cfg(feature = "ext-sodium")]
        ExtensionDefinition::builtin("sodium")
            .with_install(12, super::sodium::register)
            .with_rust_functions(&[super::sodium::FUNCS]),
        #[cfg(not(target_os = "wasi"))]
        ExtensionDefinition::builtin("sysvmsg").with_rust_functions(&[super::sysvmsg::FUNCS]),
        #[cfg(not(target_os = "wasi"))]
        ExtensionDefinition::builtin("sysvsem").with_rust_functions(&[super::sysvsem::FUNCS]),
        #[cfg(not(target_os = "wasi"))]
        ExtensionDefinition::builtin("sysvshm").with_rust_functions(&[super::sysvshm::FUNCS]),
        #[cfg(feature = "ext-tidy")]
        ExtensionDefinition::builtin("tidy").with_rust_functions(&[super::tidy::FUNCS]),
        ExtensionDefinition::builtin("tokenizer").with_rust_functions(&[super::tokenizer::FUNCS]),
        #[cfg(feature = "ext-dom")]
        ExtensionDefinition::builtin("dom")
            .with_rust_functions(&[super::dom::FUNCS])
            .with_version(dom_version),
        #[cfg(feature = "ext-xml")]
        ExtensionDefinition::builtin("xml").with_rust_functions(&[super::xml::FUNCS]),
        #[cfg(feature = "ext-xmlreader")]
        ExtensionDefinition::builtin("xmlreader")
            .with_install(9, super::xmlreader::register)
            .with_rust_functions(&[super::xmlreader::FUNCS]),
        #[cfg(feature = "ext-xmlwriter")]
        ExtensionDefinition::builtin("xmlwriter").with_rust_functions(&[super::xmlwriter::FUNCS]),
        #[cfg(feature = "ext-xsl")]
        ExtensionDefinition::builtin("xsl").with_install(18, super::xsl::register),
        #[cfg(feature = "ext-zip")]
        ExtensionDefinition::builtin("zip")
            .with_rust_functions(&[super::zip::FUNCS])
            .with_version(zip_version),
    ]
);

/// Names in module registry order, also used by Composer's platform inventory.
/// Derived from definitions so enumeration and lookup cannot acquire new lists.
pub const EXTENSIONS: [&str; DEFINITIONS.len()] = {
    let mut names = [""; DEFINITIONS.len()];
    let mut i = 0;
    while i < DEFINITIONS.len() {
        names[i] = DEFINITIONS[i].name;
        i += 1;
    }
    names
};

/// PHP module lookup is ASCII case-insensitive and length-aware, including NULs.
pub fn find(name: &[u8]) -> Option<&'static ExtensionDefinition> {
    module_index(DEFINITIONS, name).map(|index| &DEFINITIONS[index])
}

fn module_index(modules: &[ExtensionDefinition], name: &[u8]) -> Option<usize> {
    let index = modules
        .iter()
        .position(|module| same_name(module.name.as_bytes(), name));
    // Older PHP applications may still query the upstream product name.
    if index.is_none() && name.eq_ignore_ascii_case(b"zend opcache") {
        return modules
            .iter()
            .position(|module| module.builtin && module.name == "Opcache");
    }
    index
}

fn install_core(vm: &mut Vm) {
    // the cli-server and FPM SAPIs add their own functions
    // (server_additional_functions; the FastCGI build registers the same set)
    if matches!(vm.sapi_name, "cli-server" | "fpm-fcgi") {
        let fns = std::rc::Rc::make_mut(&mut vm.builtin_fns);
        fns.insert(
            b"apache_request_headers".as_slice().into(),
            super::errfuncs::apache_request_headers,
        );
        fns.insert(
            b"getallheaders".as_slice().into(),
            super::errfuncs::apache_request_headers,
        );
        fns.insert(
            b"apache_response_headers".as_slice().into(),
            super::errfuncs::apache_response_headers,
        );
    }
    // FPM's own two: `fpm_main.c`'s additional_functions registers these and
    // `apache_request_headers` (which is the same function as getallheaders)
    if vm.sapi_name == "fpm-fcgi" {
        let fns = std::rc::Rc::make_mut(&mut vm.builtin_fns);
        fns.insert(
            b"fastcgi_finish_request".as_slice().into(),
            super::errfuncs::fastcgi_finish_request,
        );
        fns.insert(
            b"fpm_get_status".as_slice().into(),
            super::errfuncs::fpm_get_status,
        );
        fns.insert(
            b"fpm_handle_request".as_slice().into(),
            super::errfuncs::fpm_handle_request,
        );
    }
    super::constants::register(vm);
}

static CORE_FUNCTIONS: &[crate::builtins::signatures::Function] = &[
    crate::builtins::signatures::Function {
        name: "exit",
        module: "Core",
        handler: super::errfuncs::exit_fn,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![php_param!(status: (string|int) = php_default!(0))],
            return_type: php_type!(never),
            ..Default::default()
        }),
    },
    crate::builtins::signatures::Function {
        name: "die",
        module: "Core",
        handler: super::errfuncs::exit_fn,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![php_param!(status: (string|int) = php_default!(0))],
            return_type: php_type!(never),
            ..Default::default()
        }),
    },
];

#[derive(Clone, Copy)]
pub struct NativeFunction {
    pub name: &'static str,
    pub module: &'static str,
    pub handler: BuiltinFn,
    pub declaration: Option<&'static str>,
    signature: Option<fn() -> signatures::Signature>,
    custom_argument_check: Option<CustomArgumentCheck>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RegistryError {
    InvalidDeclaration {
        name: &'static str,
        message: String,
    },
    ProcessInitialization {
        module: &'static str,
        message: String,
    },
    DuplicateModuleNumber {
        module: &'static str,
        number: usize,
    },
    ModuleNumberExhausted,
    DuplicateClass(&'static str),
    DuplicateConstant(&'static str),
    InvalidConstant(&'static str),
    DuplicateIni(&'static str),
    InvalidIni(&'static str),
    Initialization {
        module: &'static str,
        name: &'static str,
    },
    UnknownModule(String),
    MissingCore,
    ModifiedBuiltinTables(&'static str),
    InvalidName(&'static str),
    DuplicateModule(&'static str),
    MissingDependency {
        module: &'static str,
        dependency: &'static str,
    },
    Conflict {
        module: &'static str,
        dependency: &'static str,
    },
    Cycle(&'static str),
    DuplicateFunction(&'static str),
    InvalidFunctionName(&'static str),
}

impl std::fmt::Display for RegistryError {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidDeclaration { name, message } => {
                write!(out, "invalid native declaration {name}: {message}")
            }
            Self::ProcessInitialization { module, message } => {
                write!(out, "unable to initialize extension {module}: {message}")
            }
            Self::DuplicateModuleNumber { module, number } => write!(
                out,
                "extension {module} duplicates registration number {number}"
            ),
            Self::ModuleNumberExhausted => {
                out.write_str("extension registration number space exhausted")
            }
            Self::DuplicateClass(name) => write!(out, "duplicate native class {name}"),
            Self::DuplicateConstant(name) => write!(out, "duplicate native constant {name}"),
            Self::InvalidConstant(name) => write!(out, "invalid native constant name {name:?}"),
            Self::DuplicateIni(name) => write!(out, "duplicate INI directive {name}"),
            Self::InvalidIni(name) => write!(out, "invalid INI directive name {name:?}"),
            Self::Initialization { module, name } => {
                write!(out, "extension {module} failed to initialize {name}")
            }
            Self::UnknownModule(name) => write!(out, "unknown builtin extension {name:?}"),
            Self::MissingCore => write!(out, "a VM requires the builtin Core extension"),
            Self::ModifiedBuiltinTables(name) => write!(
                out,
                "cannot replace builtin implementation tables for {name}; register a custom module instead"
            ),
            Self::InvalidName(name) => write!(out, "invalid extension name {name:?}"),
            Self::DuplicateModule(name) => write!(out, "duplicate extension {name}"),
            Self::MissingDependency { module, dependency } => {
                write!(out, "extension {module} requires {dependency}")
            }
            Self::Conflict { module, dependency } => {
                write!(out, "extension {module} conflicts with {dependency}")
            }
            Self::Cycle(name) => write!(out, "extension dependency cycle at {name}"),
            Self::DuplicateFunction(name) => write!(out, "duplicate native function {name}"),
            Self::InvalidFunctionName(name) => write!(
                out,
                "invalid native function name {name:?}; use a lowercase, nonempty name without NULs or a leading backslash"
            ),
        }
    }
}

impl std::error::Error for RegistryError {}

/// Prepared once before any VM is mutated. Dependency order is separate from
/// PHP's observable module enumeration and declaration registration orders.
pub struct ExtensionRegistry {
    // Separate from registry storage: hosts may move or uniquely replace a
    // registry, and cache entries must not retain native process state.
    startup_identity: Arc<()>,
    process_states: crate::extension::ProcessStates,
    definitions: Vec<ExtensionDefinition>,
    all_builtins: bool,
    /// Lowercase names of functions owned by custom modules.
    custom_functions: std::collections::HashSet<Box<[u8]>, crate::array::FastBuildHasher>,
    /// Whether every module can share the thread-local startup template.
    cacheable_startup: bool,
    disabled_ini: std::collections::HashSet<&'static [u8]>,
    activation_order: Vec<usize>,
    /// Lowercase module name to `(definition index, activation position)`.
    module_slots: crate::array::FastHashMap<Box<[u8]>, (usize, usize)>,
    install_order: Vec<usize>,
    functions: Vec<NativeFunction>,
    function_index: std::collections::HashMap<String, usize>,
    custom_classes:
        crate::array::FastHashMap<Vec<u8>, (&'static str, ClassDefinition, php_ast::ClassKind)>,
    /// Process-unique tag for per-function call policy memos; 0 disables them.
    call_policy_tag: u32,
    custom_constants: std::collections::HashMap<Vec<u8>, &'static str>,
    custom_ini: std::collections::HashMap<&'static [u8], (&'static str, IniDefinition)>,
}

impl ExtensionRegistry {
    pub fn new(definitions: impl AsRef<[ExtensionDefinition]>) -> Result<Self, RegistryError> {
        // Prepared registry data belongs to the host, not PHP's request heap.
        let _persistent = crate::mem::pause();
        let mut definitions = definitions.as_ref().to_vec();
        for (index, module) in definitions.iter().enumerate() {
            if module.name.is_empty() || module.name.as_bytes().contains(&0) {
                return Err(RegistryError::InvalidName(module.name));
            }
            if definitions[..index]
                .iter()
                .any(|previous| same_name(previous.name.as_bytes(), module.name.as_bytes()))
            {
                return Err(RegistryError::DuplicateModule(module.name));
            }
        }
        let mut numbers = std::collections::HashSet::new();
        let mut last = 0;
        for module in &definitions {
            if module.builtin || module.module_number_explicit {
                if !numbers.insert(module.module_number) {
                    return Err(RegistryError::DuplicateModuleNumber {
                        module: module.name,
                        number: module.module_number,
                    });
                }
                last = last.max(module.module_number);
            }
        }
        for module in &mut definitions {
            if !module.builtin && !module.module_number_explicit {
                last = last
                    .checked_add(1)
                    .ok_or(RegistryError::ModuleNumberExhausted)?;
                module.module_number = last;
                numbers.insert(last);
            }
        }
        let find = |name: &str| {
            definitions
                .iter()
                .position(|module| same_name(module.name.as_bytes(), name.as_bytes()))
        };
        for (i, module) in definitions.iter().enumerate() {
            if module.name.is_empty() || module.name.as_bytes().contains(&0) {
                return Err(RegistryError::InvalidName(module.name));
            }
            if find(module.name) != Some(i) {
                return Err(RegistryError::DuplicateModule(module.name));
            }
            for dependency in module.dependencies {
                match (dependency.kind, find(dependency.name)) {
                    (DependencyKind::Required, None) => {
                        return Err(RegistryError::MissingDependency {
                            module: module.name,
                            dependency: dependency.name,
                        });
                    }
                    (DependencyKind::Conflict, Some(_)) => {
                        return Err(RegistryError::Conflict {
                            module: module.name,
                            dependency: dependency.name,
                        });
                    }
                    _ => {}
                }
            }
        }
        fn visit(
            index: usize,
            definitions: &[ExtensionDefinition],
            marks: &mut [u8],
            order: &mut Vec<usize>,
        ) -> Result<(), RegistryError> {
            match marks[index] {
                2 => return Ok(()),
                1 => return Err(RegistryError::Cycle(definitions[index].name)),
                _ => {}
            }
            marks[index] = 1;
            for dependency in definitions[index].dependencies {
                if dependency.kind != DependencyKind::Conflict
                    && let Some(next) = definitions.iter().position(|module| {
                        same_name(module.name.as_bytes(), dependency.name.as_bytes())
                    })
                {
                    visit(next, definitions, marks, order)?;
                }
            }
            marks[index] = 2;
            order.push(index);
            Ok(())
        }
        let mut activation_order = Vec::with_capacity(definitions.len());
        let mut marks = vec![0; definitions.len()];
        for index in 0..definitions.len() {
            visit(index, &definitions, &mut marks, &mut activation_order)?;
        }
        let mut functions = Vec::new();
        let mut names = std::collections::HashMap::new();
        for module in &definitions {
            if module.builtin {
                let canonical = DEFINITIONS
                    .iter()
                    .find(|definition| definition.name == module.name)
                    .ok_or_else(|| RegistryError::UnknownModule(module.name.into()))?;
                // Const evaluation can duplicate promoted slices, so address
                // identity alone does not prove that a copied definition changed.
                let same_tables = canonical.function_tables.len() == module.function_tables.len()
                    && canonical
                        .function_tables
                        .iter()
                        .zip(module.function_tables)
                        .all(|(left, right)| {
                            left.len() == right.len()
                                && left.iter().zip(*right).all(|((ln, lf), (rn, rf))| {
                                    ln == rn && std::ptr::fn_addr_eq(*lf, *rf)
                                })
                        });
                if !same_tables
                    || !module.function_definitions.is_empty()
                    || !module.constants.is_empty()
                    || !module.classes.is_empty()
                    || !module.ini.is_empty()
                {
                    return Err(RegistryError::ModifiedBuiltinTables(module.name));
                }
                for function in builtin_functions()?
                    .iter()
                    .filter(|function| function.module == module.name)
                {
                    add_function(&mut functions, &mut names, *function)?;
                }
            } else {
                for table in module.function_tables {
                    for &(name, handler) in *table {
                        add_function(
                            &mut functions,
                            &mut names,
                            NativeFunction {
                                name,
                                module: module.name,
                                handler,
                                declaration: None,
                                signature: None,
                                custom_argument_check: None,
                            },
                        )?;
                    }
                }
                for &definition in module.function_definitions {
                    crate::extension::declarations::compile_function(definition).map_err(
                        |message| RegistryError::InvalidDeclaration {
                            name: definition.name,
                            message,
                        },
                    )?;
                    add_function(
                        &mut functions,
                        &mut names,
                        NativeFunction {
                            name: definition.name,
                            module: module.name,
                            handler: definition.handler,
                            declaration: Some(definition.declaration),
                            signature: None,
                            custom_argument_check: module.custom_argument_check,
                        },
                    )?;
                }
            }
        }
        let mut custom_classes = crate::array::FastHashMap::default();
        let mut custom_constants = std::collections::HashMap::new();
        let mut custom_ini = std::collections::HashMap::new();
        for module in &definitions {
            for &class in module.classes {
                let declaration =
                    crate::extension::declarations::compile_class(class).map_err(|message| {
                        RegistryError::InvalidDeclaration {
                            name: class.name,
                            message,
                        }
                    })?;
                let key = class.name.to_ascii_lowercase().into_bytes();
                // Engine-native handlers still recognize several reserved class
                // identities by name. Custom classes use their own namespace.
                let builtin = super::declarations::builtin_class_kind(&key).is_some()
                    || super::declarations::class_alias(&key).is_some()
                    || reference_class_owner(&key).is_some();
                if builtin
                    || custom_classes
                        .insert(key, (module.name, class, declaration.kind))
                        .is_some()
                {
                    return Err(RegistryError::DuplicateClass(class.name));
                }
            }
            for constant in module.constants {
                let name = constant.name;
                if name.is_empty()
                    || name.starts_with('\\')
                    || name.contains('\0')
                    || name.contains("::")
                    || ["true", "false", "null"]
                        .iter()
                        .any(|reserved| name.eq_ignore_ascii_case(reserved))
                {
                    return Err(RegistryError::InvalidConstant(name));
                }
                crate::extension::declarations::validate_constant(constant.value)
                    .map_err(|message| RegistryError::InvalidDeclaration { name, message })?;
                if ["STDIN", "STDOUT", "STDERR"].contains(&name) {
                    return Err(RegistryError::DuplicateConstant(name));
                }
                let key = crate::extension::declarations::constant_key(name.as_bytes());
                let builtin = super::declarations::const_module(&key).is_some_and(|owner| {
                    find(owner).is_some_and(|index| definitions[index].builtin)
                });
                if builtin || custom_constants.insert(key, module.name).is_some() {
                    return Err(RegistryError::DuplicateConstant(name));
                }
            }
            for &ini in module.ini {
                if ini.name.is_empty()
                    || ini.name.contains('\0')
                    || ini.name.eq_ignore_ascii_case("extension")
                    || ini.name.eq_ignore_ascii_case("zend_extension")
                {
                    return Err(RegistryError::InvalidIni(ini.name));
                }
                let builtin = super::extension_metadata::MODULES.iter().any(|metadata| {
                    find(metadata.name).is_some_and(|index| definitions[index].builtin)
                        && metadata.ini_names.contains(&ini.name)
                });
                if builtin
                    || custom_ini
                        .insert(ini.name.as_bytes(), (module.name, ini))
                        .is_some()
                {
                    return Err(RegistryError::DuplicateIni(ini.name));
                }
            }
        }
        let all_builtins = super::extension_metadata::MODULES
            .iter()
            .all(|builtin| find(builtin.name).is_some_and(|index| definitions[index].builtin));
        let disabled_ini = super::extension_metadata::MODULES
            .iter()
            .filter(|metadata| !find(metadata.name).is_some_and(|index| definitions[index].builtin))
            .flat_map(|metadata| metadata.ini_names.iter().map(|name| name.as_bytes()))
            .collect();
        let mut install_order: Vec<_> = (0..definitions.len()).collect();
        install_order.sort_by_key(|&i| definitions[i].install_order);
        let custom_functions = definitions
            .iter()
            .filter(|module| !module.builtin)
            .flat_map(|module| {
                module
                    .function_tables
                    .iter()
                    .flat_map(|table| table.iter().map(|(name, _)| *name))
                    .chain(module.function_definitions.iter().map(|f| f.name))
            })
            .map(|name| name.to_ascii_lowercase().into_bytes().into_boxed_slice())
            .collect();
        let cacheable_startup = definitions
            .iter()
            .all(ExtensionDefinition::cacheable_startup);
        let module_slots = activation_order
            .iter()
            .enumerate()
            .map(|(position, &index)| {
                let name = definitions[index].name.to_ascii_lowercase();
                (name.into_bytes().into_boxed_slice(), (index, position))
            })
            .collect();
        let mut registry = Self {
            startup_identity: Arc::new(()),
            process_states: Default::default(),
            definitions,
            custom_functions,
            cacheable_startup,
            all_builtins,
            disabled_ini,
            module_slots,
            activation_order,
            install_order,
            functions,
            function_index: names,
            custom_classes,
            call_policy_tag: next_call_policy_tag(),
            custom_constants,
            custom_ini,
        };
        for &index in &registry.activation_order {
            let module = &registry.definitions[index];
            if module.process_init.is_some() || module.native.is_some() {
                let context = crate::extension::ProcessContext {
                    registry: &registry,
                    module,
                };
                let data = if let Some(native) = module.native {
                    crate::extension::native::initialize_process(native, &context)
                } else {
                    module.process_init.unwrap()(&context)
                }
                .map_err(|message| RegistryError::ProcessInitialization {
                    module: module.name,
                    message,
                })?;
                registry.process_states.insert(module.name, data);
            }
        }
        Ok(registry)
    }

    /// Select builtin modules plus their required dependency closure. Optional
    /// dependencies are enabled only when explicitly selected or otherwise required.
    pub fn select_builtins(names: &[&str]) -> Result<Self, RegistryError> {
        let mut selected = vec![false; DEFINITIONS.len()];
        selected[0] = true; // Core is the VM's mandatory runtime surface.
        for name in names {
            let Some(index) = module_index(DEFINITIONS, name.as_bytes()) else {
                return Err(RegistryError::UnknownModule((*name).into()));
            };
            selected[index] = true;
        }
        loop {
            let mut changed = false;
            for (index, module) in DEFINITIONS.iter().enumerate() {
                if selected[index] {
                    for dependency in module.dependencies {
                        if dependency.kind == DependencyKind::Required {
                            let Some(next) = DEFINITIONS.iter().position(|module| {
                                same_name(module.name.as_bytes(), dependency.name.as_bytes())
                            }) else {
                                return Err(RegistryError::MissingDependency {
                                    module: module.name,
                                    dependency: dependency.name,
                                });
                            };
                            if !selected[next] {
                                selected[next] = true;
                                changed = true;
                            }
                        }
                    }
                }
            }
            if !changed {
                break;
            }
        }
        let definitions: Vec<_> = DEFINITIONS
            .iter()
            .zip(selected)
            .filter_map(|(definition, selected)| selected.then_some(*definition))
            .collect();
        Self::new(definitions)
    }

    pub fn find(&self, name: &[u8]) -> Option<&ExtensionDefinition> {
        self.module_slot(name)
            .map(|(index, _)| &self.definitions[index])
    }

    /// Canonical module name and its position in activation order.
    pub(crate) fn activation_slot(&self, name: &[u8]) -> Option<(&'static str, usize)> {
        self.module_slot(name)
            .map(|(index, position)| (self.definitions[index].name, position))
    }

    fn module_slot(&self, name: &[u8]) -> Option<(usize, usize)> {
        if let Some(&slot) = self.module_slots.get(name) {
            return Some(slot);
        }
        if name.iter().any(u8::is_ascii_uppercase)
            && let Some(&slot) = self.module_slots.get(name.to_ascii_lowercase().as_slice())
        {
            return Some(slot);
        }
        // Older PHP applications may still query the upstream product name.
        if name.eq_ignore_ascii_case(b"zend opcache") {
            return self
                .module_slots
                .get(b"opcache".as_slice())
                .copied()
                .filter(|&(index, _)| {
                    self.definitions[index].builtin && self.definitions[index].name == "Opcache"
                });
        }
        None
    }

    pub fn has_all_builtins(&self) -> bool {
        self.all_builtins
    }

    pub fn ini_module(&self, name: &[u8]) -> Option<&'static str> {
        if let Some((module, _)) = self.custom_ini.get(name) {
            return Some(*module);
        }
        super::extension_metadata::MODULES
            .iter()
            .find(|module| {
                module
                    .ini_names
                    .iter()
                    .any(|entry| entry.as_bytes() == name)
            })
            .map(|module| module.name)
    }

    pub fn builtin_enabled(&self, name: &[u8]) -> bool {
        self.find(name).is_some_and(|module| module.builtin)
    }

    /// True when `name` is an enabled in-tree module, including opt-in
    /// extensions whose `builtin` flag is false.
    #[cfg_attr(
        not(any(
            feature = "ext-zstd",
            feature = "ext-brotli",
            feature = "ext-lzf",
            all(feature = "apcu-codec", feature = "ext-apcu")
        )),
        allow(
            dead_code,
            reason = "only optional compression wrappers and filters call this"
        )
    )]
    pub(crate) fn in_tree_enabled(&self, name: &[u8]) -> bool {
        self.find(name).is_some_and(|module| module.in_tree)
    }

    /// Check whether the declaration belongs to an enabled builtin module.
    pub fn symbol_available(&self, name: &[u8]) -> bool {
        #[cfg(target_os = "wasi")]
        if [b"fiber".as_slice(), b"fibererror", b"reflectionfiber"]
            .iter()
            .any(|class| name.eq_ignore_ascii_case(class))
        {
            return false;
        }
        if self.all_builtins {
            return true;
        }
        let lowercase = name.to_ascii_lowercase();
        let owner = super::declarations::module_name(&lowercase)
            .or_else(|| reference_class_owner(&lowercase))
            .unwrap_or("Core");
        self.builtin_enabled(owner.as_bytes())
    }

    pub fn class_definition(&self, lowercase: &[u8]) -> Option<ClassDefinition> {
        self.custom_classes
            .get(lowercase)
            .map(|(_, definition, _)| *definition)
    }

    pub(crate) fn class_kind(&self, lowercase: &[u8]) -> Option<php_ast::ClassKind> {
        self.custom_classes.get(lowercase).map(|(_, _, kind)| *kind)
    }

    #[inline(always)]
    pub(crate) fn call_policy_tag(&self) -> u32 {
        self.call_policy_tag
    }

    #[inline(always)]
    pub(crate) fn has_custom_callables(&self) -> bool {
        !self.custom_functions.is_empty() || !self.custom_classes.is_empty()
    }

    pub(crate) fn is_custom_class(&self, lowercase: &[u8]) -> bool {
        self.custom_classes.contains_key(lowercase)
    }

    /// Argument parsing adjustments declared by the owner of a custom class.
    pub(crate) fn method_arguments(&self, lowercase: &[u8]) -> Option<&'static MethodArguments> {
        let (owner, _, _) = self.custom_classes.get(lowercase)?;
        self.find(owner.as_bytes())?.method_arguments
    }

    #[inline]
    pub(crate) fn has_custom_classes(&self) -> bool {
        !self.custom_classes.is_empty()
    }

    pub fn class_owner(&self, lowercase: &[u8]) -> Option<&'static str> {
        self.custom_classes
            .get(lowercase)
            .map(|(owner, _, _)| *owner)
            .or_else(|| super::declarations::module_name(lowercase))
            .or_else(|| reference_class_owner(lowercase))
    }

    /// Custom declarations in module/declaration registration order, including
    /// classes not yet materialized in this request.
    pub(crate) fn class_names_by_kind(
        &self,
        kind: php_ast::ClassKind,
    ) -> impl Iterator<Item = &'static str> + '_ {
        self.class_definitions().filter_map(move |definition| {
            let (_, _, actual) = self
                .custom_classes
                .get(definition.handlers.name.as_bytes())?;
            ((*actual == kind)
                || (kind == php_ast::ClassKind::Class && *actual == php_ast::ClassKind::Enum))
                .then_some(definition.name)
        })
    }

    pub fn class_definitions(&self) -> impl Iterator<Item = ClassDefinition> + '_ {
        self.definitions
            .iter()
            .flat_map(|module| module.classes.iter().copied())
    }

    pub fn constant_available(&self, name: &[u8]) -> bool {
        self.all_builtins
            || self.builtin_enabled(
                super::declarations::const_module(name)
                    .unwrap_or("Core")
                    .as_bytes(),
            )
    }

    pub fn ini_available(&self, name: &[u8]) -> bool {
        self.all_builtins || self.custom_ini.contains_key(name) || !self.disabled_ini.contains(name)
    }

    pub fn process_state<T: std::any::Any + Send + Sync>(
        &self,
        name: &[u8],
    ) -> Result<Option<crate::extension::ProcessState<T>>, crate::extension::ProcessStateError>
    {
        let module = self.find(name).ok_or_else(|| {
            crate::extension::ProcessStateError::UnknownModule(
                String::from_utf8_lossy(name).into_owned(),
            )
        })?;
        self.process_states.get(module.name)
    }

    pub fn definitions(&self) -> &[ExtensionDefinition] {
        &self.definitions
    }

    pub fn functions(&self) -> &[NativeFunction] {
        &self.functions
    }

    pub fn ini_definition(&self, name: &[u8]) -> Option<IniDefinition> {
        self.custom_ini.get(name).map(|(_, definition)| *definition)
    }
    pub(crate) fn registered_constant_owner(&self, name: &[u8]) -> Option<&'static str> {
        if self.custom_constants.is_empty() {
            return None;
        }
        self.custom_constants
            .get(&crate::extension::declarations::constant_key(name))
            .copied()
    }
    pub fn constant_owner(&self, name: &[u8]) -> Option<&'static str> {
        if self.custom_constants.is_empty() {
            return super::declarations::const_module(name);
        }
        self.custom_constants
            .get(&crate::extension::declarations::constant_key(name))
            .copied()
            .or_else(|| super::declarations::const_module(name))
    }
    pub fn constant_names(&self, module: &str) -> Vec<&'static str> {
        let Some(definition) = self.find(module.as_bytes()) else {
            return Vec::new();
        };
        if definition.builtin {
            super::declarations::const_order()
                .iter()
                .filter(|(_, owner)| *owner == definition.name)
                .map(|(name, _)| *name)
                .collect()
        } else {
            definition
                .constants
                .iter()
                .map(|constant| constant.name)
                .collect()
        }
    }
    pub fn function_declaration(&self, name: &[u8]) -> Option<FunctionDefinition> {
        let function = self.registered_function(name)?;
        Some(FunctionDefinition {
            name: function.name,
            declaration: function.declaration?,
            handler: function.handler,
        })
    }

    pub(super) fn materialize_rust_function(&self, name: &[u8]) -> Option<crate::func::FuncRef> {
        let function = self.registered_function(name)?;
        let mut signature = (function.signature?)();
        if function
            .custom_argument_check
            .is_some_and(|check| signature.params.iter().any(check))
        {
            signature.flags |= acc::CUSTOM_ARGUMENT_CHECK;
        }
        Some(signature.materialize(function.name.as_bytes(), function.handler))
    }

    pub(crate) fn custom_argument_check(&self, name: &[u8]) -> Option<CustomArgumentCheck> {
        self.registered_function(name)?.custom_argument_check
    }

    fn registered_function(&self, name: &[u8]) -> Option<&NativeFunction> {
        let lowercase;
        let name = if name.iter().any(u8::is_ascii_uppercase) {
            lowercase = name.to_ascii_lowercase();
            lowercase.as_slice()
        } else {
            name
        };
        self.functions
            .get(*self.function_index.get(std::str::from_utf8(name).ok()?)?)
    }

    #[inline(always)]
    pub(crate) fn is_custom_function(&self, name: &[u8]) -> bool {
        if self.custom_functions.is_empty() {
            return false;
        }
        self.is_custom_function_slow(name)
    }

    #[inline(never)]
    fn is_custom_function_slow(&self, name: &[u8]) -> bool {
        if name.iter().any(u8::is_ascii_uppercase) {
            let mut buffer = [0u8; 64];
            let Some(lowercase) = buffer.get_mut(..name.len()) else {
                return self
                    .custom_functions
                    .contains(name.to_ascii_lowercase().as_slice());
            };
            lowercase.copy_from_slice(name);
            lowercase.make_ascii_lowercase();
            return self.custom_functions.contains(&*lowercase);
        }
        self.custom_functions.contains(name)
    }

    pub fn function_owner(&self, lowercase: &[u8]) -> Option<&'static str> {
        let name = std::str::from_utf8(lowercase).ok()?;
        self.function_index
            .get(name)
            .map(|&index| self.functions[index].module)
    }

    pub fn function_names(&self, module: &str) -> Vec<&'static str> {
        let Some(definition) = self.find(module.as_bytes()) else {
            return Vec::new();
        };
        let module = definition.name;
        // The metadata was generated with libedit. GNU readline also
        // exposes readline_list_history in its native registration order.
        if definition.builtin && !(cfg!(target_os = "linux") && module == "readline") {
            super::extension_metadata::MODULES
                .iter()
                .find(|metadata| metadata.name == module)
                .into_iter()
                .flat_map(|metadata| metadata.function_names.iter().copied())
                // Keep the reference declaration surface for partially
                // implemented modules. FTP's independently optional TLS
                // entry is absent when that build capability is disabled.
                .filter(|name| *name != "ftp_ssl_connect" || cfg!(feature = "ftp-tls"))
                .filter(|name| {
                    #[cfg(target_os = "wasi")]
                    {
                        self.function_owner(name.to_ascii_lowercase().as_bytes()) == Some(module)
                    }
                    #[cfg(not(target_os = "wasi"))]
                    {
                        let _ = name;
                        true
                    }
                })
                .collect()
        } else {
            self.functions
                .iter()
                .filter(|function| function.module == module)
                .map(|function| function.name)
                .collect()
        }
    }

    pub fn activation_order(&self) -> impl Iterator<Item = &ExtensionDefinition> {
        self.activation_order.iter().map(|&i| &self.definitions[i])
    }

    pub fn install(&self, vm: &mut Vm) -> Result<(), RegistryError> {
        // Fast path: for registries of in-tree modules (every standard CLI /
        // serve / FPM / php-runtime configuration), reuse the thread-local
        // startup template of ~1,500 builtin functions and ~2,500 pure-value
        // constants via O(1) `Rc::clone`, running only the tiny per-request
        // state hooks.
        if self.cacheable_startup {
            self.install_cached(vm)?;
            return if self.custom_ini.is_empty() {
                Ok(())
            } else {
                self.install_ini_defaults(vm)
            };
        }
        self.install_uncached(vm)
    }

    fn install_cached(&self, vm: &mut Vm) -> Result<(), RegistryError> {
        // Weak identity keeps the token's allocation distinct after registry
        // retirement without retaining the registry or its process callbacks.
        let key = (Arc::downgrade(&self.startup_identity), vm.sapi_name);
        let cached = STARTUP_TEMPLATES.with(|cell| {
            cell.borrow()
                .iter()
                .find(|((identity, sapi), _)| *sapi == key.1 && Weak::ptr_eq(identity, &key.0))
                .map(|(_, tpl)| tpl.clone())
        });
        let tpl = if let Some(tpl) = cached {
            tpl
        } else {
            let built = self.build_startup_template(vm)?;
            STARTUP_TEMPLATES.with(|cell| {
                let mut list = cell.borrow_mut();
                if list.len() >= 8 {
                    let _pause = crate::mem::pause();
                    list.remove(0);
                }
                list.push((key, built.clone()));
            });
            built
        };

        let inner = tpl.inner.as_deref().expect("live startup template");
        vm.ext.wrappers = inner.wrappers.clone();
        vm.builtin_fns = inner.builtin_fns.clone();
        vm.builtin_constants = inner.builtin_constants.clone();

        // Lightweight per-request state hooks (STDIN/STDOUT/STDERR resources,
        // zlib/session/phar defaults).
        if inner.has_standard {
            super::streams::register_stdio(vm);
        }
        #[cfg(feature = "ext-zlib")]
        if inner.has_zlib {
            super::zlib::register(vm);
        }
        if inner.has_session {
            super::session::register(vm);
        }
        if inner.has_phar {
            super::phar::register(vm);
        }
        Ok(())
    }

    /// Build a reusable thread-local `StartupTemplate` under `mem::pause()` so
    /// cached tables never perturb per-request PHP heap accounting.
    fn build_startup_template(
        &self,
        vm: &mut Vm,
    ) -> Result<std::rc::Rc<CachedStartupTemplate>, RegistryError> {
        let _pause = crate::mem::pause();
        let wrappers: Vec<crate::zval::ZStr> = super::streams::BUILTIN_WRAPPERS
            .iter()
            .filter(|name| super::streams::wrapper_available(vm, name))
            .map(|w| crate::zval::ZStr::from(*w))
            .collect();
        vm.ext.wrappers = wrappers.clone();

        let mut fns_map = crate::array::FastHashMap::with_capacity_and_hasher(
            self.functions.len() + 8,
            Default::default(),
        );
        for function in &self.functions {
            let name = if function.name.bytes().any(|byte| byte.is_ascii_uppercase()) {
                std::borrow::Cow::Owned(function.name.to_ascii_lowercase().into_bytes())
            } else {
                std::borrow::Cow::Borrowed(function.name.as_bytes())
            };
            fns_map.insert(name, function.handler);
        }
        vm.builtin_fns = std::rc::Rc::new(fns_map);

        let mut has_standard = false;
        #[cfg(feature = "ext-zlib")]
        let mut has_zlib = false;
        let mut has_session = false;
        let mut has_phar = false;

        for &index in &self.install_order {
            let def = &self.definitions[index];
            match def.name {
                "standard" => {
                    has_standard = true;
                    // Record STDIN/STDOUT/STDERR in exact registration order so
                    // `get_defined_constants()` preserves byte-identical order.
                    for name in ["STDIN", "STDOUT", "STDERR"] {
                        vm.constant_order.push(crate::zval::ZStr::from(name));
                    }
                    continue;
                }
                #[cfg(feature = "ext-zlib")]
                "zlib" => {
                    has_zlib = true;
                    continue;
                }
                "session" => {
                    has_session = true;
                    continue;
                }
                "Phar" => {
                    has_phar = true;
                    continue;
                }
                _ => {}
            }
            if let Some(install) = def.install {
                install(vm);
            }
        }

        for module in self.activation_order() {
            module.install_constants(vm)?;
        }

        let builtin_fns = std::mem::take(&mut vm.builtin_fns);
        // ZStr caches its hash through a Cell; the key bytes never change.
        #[allow(clippy::mutable_key_type)]
        let const_map = std::mem::take(&mut vm.constants);
        let const_order = std::mem::take(&mut vm.constant_order);
        let builtin_constants = std::rc::Rc::new(crate::vm::BuiltinConstants {
            map: const_map,
            order: const_order,
            has_stdio: has_standard,
        });

        Ok(std::rc::Rc::new(CachedStartupTemplate {
            inner: Some(Box::new(StartupTemplateInner {
                builtin_fns,
                builtin_constants,
                wrappers,
                has_standard,
                #[cfg(feature = "ext-zlib")]
                has_zlib,
                has_session,
                has_phar,
            })),
        }))
    }

    fn install_uncached(&self, vm: &mut Vm) -> Result<(), RegistryError> {
        vm.ext.wrappers = super::streams::BUILTIN_WRAPPERS
            .iter()
            .filter(|name| super::streams::wrapper_available(vm, name))
            .map(|w| crate::zval::ZStr::from(*w))
            .collect();
        let fns = std::rc::Rc::make_mut(&mut vm.builtin_fns);
        fns.reserve(self.functions.len() + 8);
        for function in &self.functions {
            let name = if function.name.bytes().any(|byte| byte.is_ascii_uppercase()) {
                std::borrow::Cow::Owned(function.name.to_ascii_lowercase().into_bytes())
            } else {
                std::borrow::Cow::Borrowed(function.name.as_bytes())
            };
            fns.insert(name, function.handler);
        }
        // These install VM-local constants and native hooks. Their historical
        // order is explicit; it is not the order of PHP's module name listing.
        for &index in &self.install_order {
            if let Some(install) = self.definitions[index].install {
                install(vm);
            }
        }
        for module in self.activation_order() {
            module.install_constants(vm)?;
            Self::install_module_ini(vm, module)?;
        }
        Ok(())
    }

    fn install_ini_defaults(&self, vm: &mut Vm) -> Result<(), RegistryError> {
        for module in self.activation_order() {
            Self::install_module_ini(vm, module)?;
        }
        Ok(())
    }

    fn install_module_ini(vm: &mut Vm, module: &ExtensionDefinition) -> Result<(), RegistryError> {
        for &ini in module.ini {
            let default = ini.default.map(crate::zval::ZStr::from_slice);
            vm.native_ini.masters.insert(ini.name, default.clone());
            if !crate::extension::declarations::modify_ini(vm, ini, default, IniStage::Startup) {
                return Err(RegistryError::Initialization {
                    module: module.name,
                    name: ini.name,
                });
            }
        }
        Ok(())
    }

    pub fn request_start(&self, vm: &mut Vm) -> Result<(), RequestStartError> {
        if let Some(error) = &vm.extension_lifecycle.failure {
            return Err(error.clone());
        }
        if vm.extension_lifecycle.stopped {
            return Err(RequestStartError::Closed);
        }
        if vm.extension_lifecycle.starting {
            return Err(RequestStartError::InProgress);
        }
        if vm.extension_lifecycle.started {
            return Ok(());
        }
        vm.extension_lifecycle.started = true;
        vm.extension_lifecycle.starting = true;
        for module in self.activation_order() {
            // Record before invoking a callback: partial initialization must
            // also receive cleanup, and startup may reenter the VM.
            vm.extension_lifecycle.active += 1;
            if let Some(start) = module.request_start {
                start(vm);
            }
            let result = if let Some(native) = module.native {
                crate::extension::native::start_request(vm, native)
            } else {
                module.fallible_start.map_or(Ok(()), |start| start(vm))
            };
            let failure = result.err().or_else(|| {
                (vm.exception.is_some()
                    || vm.bailout
                    || vm.exiting
                    || vm.extension_lifecycle.shutdown_started)
                    .then(|| "request startup interrupted".to_string())
            });
            if let Some(message) = failure {
                let error = RequestStartError::Module {
                    module: module.name,
                    message,
                };
                vm.extension_lifecycle.starting = false;
                vm.extension_lifecycle.failure = Some(error.clone());
                return Err(error);
            }
        }
        vm.extension_lifecycle.starting = false;
        Ok(())
    }

    pub fn request_shutdown(&self, vm: &mut Vm) {
        if vm.extension_lifecycle.stopped {
            return;
        }
        // Mark before callbacks: user session handlers can reenter the VM.
        vm.extension_lifecycle.stopped = true;
        // collect_module_handlers reverses the dependency-sorted module
        // registry. Registration numbers are reflection metadata, not order.
        // Bundled state is installed at VM construction and can be used by
        // another module's startup callback. Always clean it, including on a
        // compile/startup failure. Custom hooks cover only attempted modules.
        for (position, &index) in self.activation_order.iter().enumerate().rev() {
            if !self.definitions[index].builtin
                && (!vm.extension_lifecycle.started || position >= vm.extension_lifecycle.active)
            {
                continue;
            }
            if let Some(native) = self.definitions[index].native {
                crate::extension::native::shutdown_request(vm, native, false);
            }
            if let Some(shutdown) = self.definitions[index].request_shutdown {
                shutdown(vm);
            }
        }
    }
    pub fn post_request_shutdown(&self, vm: &mut Vm) {
        if vm.extension_lifecycle.post_stopped {
            return;
        }
        vm.extension_lifecycle.post_stopped = true;
        // Bundled state is installed at VM construction and can be used by
        // another module's startup callback. Always clean it, including on a
        // compile/startup failure. Custom hooks cover only attempted modules.
        for (position, &index) in self.activation_order.iter().enumerate().rev() {
            if !self.definitions[index].builtin
                && (!vm.extension_lifecycle.started || position >= vm.extension_lifecycle.active)
            {
                continue;
            }
            if let Some(native) = self.definitions[index].native {
                crate::extension::native::shutdown_request(vm, native, true);
            }
            if let Some(callback) = self.definitions[index].post_shutdown {
                callback(vm);
            }
        }
    }
}

struct StartupTemplateInner {
    builtin_fns: std::rc::Rc<
        crate::array::FastHashMap<std::borrow::Cow<'static, [u8]>, crate::func::BuiltinFn>,
    >,
    builtin_constants: std::rc::Rc<crate::vm::BuiltinConstants>,
    wrappers: Vec<crate::zval::ZStr>,
    has_standard: bool,
    #[cfg(feature = "ext-zlib")]
    has_zlib: bool,
    has_session: bool,
    has_phar: bool,
}

/// Wrapper ensuring symmetric `crate::mem::pause()` when thread-local templates
/// are dropped on worker thread exit.
struct CachedStartupTemplate {
    inner: Option<Box<StartupTemplateInner>>,
}

impl Drop for CachedStartupTemplate {
    fn drop(&mut self) {
        let _pause = crate::mem::pause();
        self.inner.take();
    }
}

type StartupTemplateEntry = ((Weak<()>, &'static str), std::rc::Rc<CachedStartupTemplate>);

thread_local! {
    static STARTUP_TEMPLATES: std::cell::RefCell<
        Vec<StartupTemplateEntry>,
    > = const { std::cell::RefCell::new(Vec::new()) };
}

static REGISTRY: LazyLock<Arc<ExtensionRegistry>> = LazyLock::new(|| {
    Arc::new(ExtensionRegistry::new(DEFINITIONS).expect("invalid builtin extension registry"))
});

pub fn registry() -> &'static ExtensionRegistry {
    &REGISTRY
}

pub fn shared_registry() -> Arc<ExtensionRegistry> {
    Arc::clone(&REGISTRY)
}

fn next_call_policy_tag() -> u32 {
    use std::sync::atomic::{AtomicU32, Ordering};
    const STEP: u32 = crate::func::call_policy::MASK + 1;
    static NEXT: AtomicU32 = AtomicU32::new(STEP);
    let mut tag = NEXT.load(Ordering::Relaxed);
    while tag != 0 {
        let next = tag.checked_add(STEP).unwrap_or(0);
        match NEXT.compare_exchange_weak(tag, next, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => return tag,
            Err(current) => tag = current,
        }
    }
    0
}

fn add_function(
    functions: &mut Vec<NativeFunction>,
    names: &mut std::collections::HashMap<String, usize>,
    function: NativeFunction,
) -> Result<(), RegistryError> {
    let name = function.name;
    if name.is_empty()
        || name.starts_with('\\')
        || name.as_bytes().contains(&0)
        || (function.declaration.is_none()
            && function.signature.is_none()
            && name.bytes().any(|b| b.is_ascii_uppercase()))
    {
        return Err(RegistryError::InvalidFunctionName(name));
    }
    let key = name.to_ascii_lowercase();
    if let Some(&previous) = names.get(&key) {
        let previous = &functions[previous];
        let same_signature = match (previous.signature, function.signature) {
            (None, None) => true,
            (Some(left), Some(right)) => std::ptr::fn_addr_eq(left, right),
            _ => false,
        };
        if previous.module != function.module
            || !std::ptr::fn_addr_eq(previous.handler, function.handler)
            || previous.declaration != function.declaration
            || !same_signature
        {
            return Err(RegistryError::DuplicateFunction(name));
        }
        return Ok(());
    }
    names.insert(key, functions.len());
    functions.push(function);
    Ok(())
}

/// Mixed Rust implementation tables are normalized once independently of the
/// selected modules, so selecting ctype does not require enabling standard.
fn builtin_functions() -> Result<&'static [NativeFunction], RegistryError> {
    static FUNCTIONS: LazyLock<Result<Vec<NativeFunction>, RegistryError>> = LazyLock::new(|| {
        let _persistent = crate::mem::pause();
        let mut functions = Vec::new();
        let mut names = std::collections::HashMap::new();
        for module in DEFINITIONS {
            for table in module.rust_functions {
                for function in *table {
                    let Some(owner) = DEFINITIONS
                        .iter()
                        .find(|definition| definition.name == function.module)
                    else {
                        continue;
                    };
                    add_function(
                        &mut functions,
                        &mut names,
                        NativeFunction {
                            name: function.name,
                            module: function.module,
                            handler: function.handler,
                            declaration: None,
                            signature: function.signature,
                            custom_argument_check: owner.custom_argument_check,
                        },
                    )?;
                }
            }
        }
        Ok(functions)
    });
    FUNCTIONS.as_ref().map(Vec::as_slice).map_err(Clone::clone)
}

fn reference_class_owner(lowercase: &[u8]) -> Option<&'static str> {
    static OWNERS: LazyLock<std::collections::HashMap<Vec<u8>, &'static str>> =
        LazyLock::new(|| {
            let _persistent = crate::mem::pause();
            super::extension_metadata::MODULES
                .iter()
                .flat_map(|module| {
                    module
                        .class_names
                        .iter()
                        .map(|name| (name.to_ascii_lowercase().into_bytes(), module.name))
                })
                .collect()
        });
    OWNERS.get(lowercase).copied()
}

fn class_handlers() -> &'static [ClassHandlers] {
    static HANDLERS: LazyLock<Vec<ClassHandlers>> = LazyLock::new(|| {
        let _persistent = crate::mem::pause();
        DEFINITIONS
            .iter()
            .flat_map(|definition| definition.object_handlers.iter().copied())
            .collect()
    });
    &HANDLERS
}

pub(super) fn class_with_object_handlers(name: &[u8]) -> Option<&'static BuiltinClass> {
    class_handlers()
        .iter()
        .find_map(|&(class, _)| (class.name.as_bytes() == name).then_some(class))
}

pub(crate) fn registered_object_handlers(class: &BuiltinClass) -> Option<&'static ObjectHandlers> {
    class_handlers()
        .iter()
        .find_map(|&(registered, handlers)| std::ptr::eq(class, registered).then_some(handlers))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::zval::{ZStr, Zval};

    #[test]
    fn builtin_registry_resolves_mixed_tables() {
        let registry = registry();
        for (name, owner) in [
            ("strlen", "Core"),
            ("array_map", "standard"),
            #[cfg(feature = "ext-zlib")]
            ("ob_gzhandler", "zlib"),
        ] {
            assert_eq!(
                registry
                    .functions()
                    .iter()
                    .find(|function| function.name == name)
                    .unwrap()
                    .module,
                owner
            );
        }
    }

    #[test]
    fn in_tree_modules_share_the_startup_template() {
        let registry = registry();
        assert!(registry.cacheable_startup);
        for function in registry.functions() {
            let owner = registry.find(function.module.as_bytes()).unwrap();
            let upper = function.name.to_ascii_uppercase();
            assert_eq!(
                registry.is_custom_function(upper.as_bytes()),
                !owner.builtin
            );
        }
        let host = ExtensionRegistry::new([
            DEFINITIONS[0],
            ExtensionDefinition::new("yaml").with_tables(&[&[("host_fn", |_, _| Zval::Null)]]),
        ])
        .unwrap();
        assert!(!host.cacheable_startup);
        assert!(host.is_custom_function(b"HOST_FN"));
    }

    #[test]
    fn validates_dependencies_before_installing_anything() {
        static DUPLICATES: &[ExtensionDefinition] = &[
            ExtensionDefinition::new("test"),
            ExtensionDefinition::new("TEST"),
        ];
        assert!(matches!(
            ExtensionRegistry::new(DUPLICATES),
            Err(RegistryError::DuplicateModule("TEST"))
        ));
        static MISSING: &[ExtensionDefinition] = &[ExtensionDefinition::new("test")
            .with_dependencies(&[Dependency {
                name: "absent",
                kind: DependencyKind::Required,
            }])];
        assert!(matches!(
            ExtensionRegistry::new(MISSING),
            Err(RegistryError::MissingDependency { .. })
        ));
        static CONFLICT: &[ExtensionDefinition] = &[
            ExtensionDefinition::new("test").with_dependencies(&[Dependency {
                name: "OTHER",
                kind: DependencyKind::Conflict,
            }]),
            ExtensionDefinition::new("other"),
        ];
        assert!(matches!(
            ExtensionRegistry::new(CONFLICT),
            Err(RegistryError::Conflict { .. })
        ));
        static CYCLE: &[ExtensionDefinition] = &[
            ExtensionDefinition::new("test").with_dependencies(&[Dependency {
                name: "other",
                kind: DependencyKind::Required,
            }]),
            ExtensionDefinition::new("other").with_dependencies(&[Dependency {
                name: "test",
                kind: DependencyKind::Required,
            }]),
        ];
        assert!(matches!(
            ExtensionRegistry::new(CYCLE),
            Err(RegistryError::Cycle(_))
        ));
        static OPTIONAL: &[ExtensionDefinition] = &[ExtensionDefinition::new("test")
            .with_dependencies(&[Dependency {
                name: "absent",
                kind: DependencyKind::Optional,
            }])];
        assert!(ExtensionRegistry::new(OPTIONAL).is_ok());
    }

    fn first(_vm: &mut Vm, _args: &mut CallArgs) -> Zval {
        Zval::Null
    }
    fn second(_vm: &mut Vm, _args: &mut CallArgs) -> Zval {
        Zval::Bool(false)
    }

    #[test]
    fn rejects_conflicting_native_handlers() {
        static MODULES: &[ExtensionDefinition] = &[ExtensionDefinition::new("test")
            .with_tables(&[&[("test_function", first), ("test_function", second)]])];
        assert!(matches!(
            ExtensionRegistry::new(MODULES),
            Err(RegistryError::DuplicateFunction("test_function"))
        ));
        static INVALID: &[ExtensionDefinition] =
            &[ExtensionDefinition::new("test").with_tables(&[&[("Test_Function", first)]])];
        assert!(matches!(
            ExtensionRegistry::new(INVALID),
            Err(RegistryError::InvalidFunctionName("Test_Function"))
        ));
    }

    fn record(vm: &mut Vm, marker: u8) {
        let mut log = vm
            .ini
            .get(b"extension_test".as_slice())
            .map(|s| s.as_bytes().to_vec())
            .unwrap_or_default();
        log.push(marker);
        vm.ini.insert(ZStr::from("extension_test"), ZStr::new(log));
    }
    fn start_a(vm: &mut Vm) {
        record(vm, b'A');
    }
    fn start_b(vm: &mut Vm) {
        record(vm, b'B');
    }
    fn stop_a(vm: &mut Vm) {
        record(vm, b'a');
    }
    fn stop_b(vm: &mut Vm) {
        record(vm, b'b');
    }
    fn post_a(vm: &mut Vm) {
        record(vm, b'1');
    }
    fn post_b(vm: &mut Vm) {
        record(vm, b'2');
    }

    #[test]
    fn request_hooks_respect_dependencies_and_are_idempotent() {
        static MODULES: &[ExtensionDefinition] = &[
            DEFINITIONS[0],
            ExtensionDefinition::new("test_b")
                .with_module_number(2)
                .with_dependencies(&[Dependency {
                    name: "TEST_A",
                    kind: DependencyKind::Required,
                }])
                .with_request_hooks(Some(start_b), Some(stop_b))
                .with_post_shutdown(post_b),
            ExtensionDefinition::new("test_a")
                .with_module_number(1)
                .with_request_hooks(Some(start_a), Some(stop_a))
                .with_post_shutdown(post_a),
        ];
        let registry = Arc::new(ExtensionRegistry::new(MODULES).unwrap());
        for _ in 0..2 {
            let mut vm = Vm::with_extensions("cli", registry.clone()).unwrap();
            registry.request_start(&mut vm).unwrap();
            registry.request_start(&mut vm).unwrap();
            registry.request_shutdown(&mut vm);
            registry.request_shutdown(&mut vm);
            registry.post_request_shutdown(&mut vm);
            registry.post_request_shutdown(&mut vm);
            assert_eq!(
                vm.ini.get(b"extension_test".as_slice()).unwrap().as_bytes(),
                b"ABba21"
            );
        }
    }
}
