//! Builtin classes: lazy loading from declarations, native method binding, and the
//! object-handler hook points used by the VM.

use crate::args::Arguments as CallArgs;
use std::rc::Rc;

use super::{BuiltinClass, declarations};
use crate::array::ZArray;
use crate::class::{ClassEntry, cflags};
use crate::func::{BuiltinFn, FuncRef};
use crate::object::{Extra, ZObj};
use crate::vm::Vm;
use crate::vm::ops::Num;
use crate::zval::{ZStr, Zval};

type ObjectOperation = fn(&mut Vm, crate::opcode::Opcode, &Zval, &Zval) -> Option<Zval>;
type ObjectComparison = fn(&mut Vm, &Zval, &Zval) -> Option<i32>;
type LegacyUnserialize = fn(&mut Vm, &ZObj, &[u8]) -> bool;
type DimRead = fn(&mut Vm, &ZObj, &Zval, bool) -> Option<Zval>;
type DimReadW = fn(&mut Vm, &ZObj, Option<&Zval>) -> Option<Zval>;
type DimWrite = fn(&mut Vm, &ZObj, Option<&Zval>, &Zval) -> bool;
type DimIsset = fn(&mut Vm, &ZObj, &Zval, bool) -> Option<bool>;
type DimUnset = fn(&mut Vm, &ZObj, &Zval) -> bool;
type ReadProperty = fn(&mut Vm, &ZObj, &ZStr, bool) -> Option<Zval>;
type WriteProperty = fn(&mut Vm, &ZObj, &ZStr, &Zval) -> Option<Option<Zval>>;
type UnsetProperty = fn(&mut Vm, &ZObj, &ZStr) -> bool;
type IssetProperty = fn(&mut Vm, &ZObj, &ZStr, bool) -> Option<bool>;
type ObjectProperties = fn(&mut Vm, &ZObj, bool) -> Option<ZArray>;
type CastNumber = fn(&mut Vm, &ZObj, NumWant) -> Option<Zval>;

/// Native foreach cursor supplied by an optional extension.
#[derive(Clone, Copy)]
pub struct NativeForeach {
    /// Prepare the object that `fetch` walks. Returning `None` aborts foreach.
    pub start: fn(&mut Vm, &ZObj) -> Option<ZObj>,
    pub fetch: fn(&mut Vm, &ZObj, usize) -> Option<(Zval, Zval)>,
    /// Error class and message used when foreach is by reference.
    pub by_ref: Option<(&'static str, &'static str)>,
}

/// A public instance method that can run without a call frame.
///
/// `call` receives the exact positional arguments, none of them references or
/// undefined. It must validate arity and types itself and return `None`
/// without side effects whenever the call needs the ordinary path. It cannot
/// run PHP code, raise diagnostics or release the last owner of an object.
#[allow(dead_code, reason = "used by optional extensions")]
pub(crate) struct DirectMethod {
    /// The declared spelling. Other spellings take the ordinary path.
    pub name: &'static [u8],
    pub call: fn(&ZObj, &[&Zval]) -> Option<Zval>,
}

/// Optional callbacks supplied by a native class.
pub(crate) struct ObjectHandlers {
    /// Frameless methods; honored only on internal classes.
    pub direct_methods: &'static [DirectMethod],
    /// `None` falls back to the standard cast.
    pub cast_number: Option<CastNumber>,
    pub cast_bool: Option<fn(&ZObj) -> bool>,
    pub cast_string: Option<fn(&ZObj) -> ZStr>,
    pub operation: Option<ObjectOperation>,
    pub bitwise_not: Option<fn(&mut Vm, &ZObj) -> Zval>,
    pub compare: Option<ObjectComparison>,
    pub debug_info: Option<fn(&mut Vm, &ZObj) -> ZArray>,
    pub clone: Option<fn(&ZObj) -> Extra>,
    pub serialize: Option<fn(&mut Vm, &ZObj) -> Vec<u8>>,
    pub unserialize: Option<LegacyUnserialize>,
    pub dim_read: Option<DimRead>,
    pub dim_read_w: Option<DimReadW>,
    pub dim_write: Option<DimWrite>,
    pub dim_isset: Option<DimIsset>,
    pub dim_unset: Option<DimUnset>,
    pub foreach: Option<NativeForeach>,
    pub read_property: Option<ReadProperty>,
    pub write_property: Option<WriteProperty>,
    pub unset_property: Option<UnsetProperty>,
    pub isset_property: Option<IssetProperty>,
    pub object_properties: Option<ObjectProperties>,
}

impl ObjectHandlers {
    /// No callbacks; fill individual fields with struct update syntax.
    #[allow(dead_code, reason = "used by optional extensions")]
    pub(crate) const NONE: Self = Self {
        direct_methods: &[],
        cast_number: None,
        cast_bool: None,
        cast_string: None,
        operation: None,
        bitwise_not: None,
        compare: None,
        debug_info: None,
        clone: None,
        serialize: None,
        unserialize: None,
        dim_read: None,
        dim_read_w: None,
        dim_write: None,
        dim_isset: None,
        dim_unset: None,
        foreach: None,
        read_property: None,
        write_property: None,
        unset_property: None,
        isset_property: None,
        object_properties: None,
    };
}

fn object_handlers(o: &ZObj) -> Option<&'static ObjectHandlers> {
    o.ce().object_handlers
}

fn operand_object_handlers(operand: &Zval) -> Option<&'static ObjectHandlers> {
    match operand {
        Zval::Obj(object) => object.ce().object_handlers,
        Zval::Ref(reference) => match &*reference.borrow() {
            Zval::Obj(object) => object.ce().object_handlers,
            _ => None,
        },
        _ => None,
    }
}

fn binary_object_handlers(
    left: &Zval,
    right: &Zval,
) -> impl Iterator<Item = &'static ObjectHandlers> {
    let left = operand_object_handlers(left);
    let right = operand_object_handlers(right)
        .filter(|right| !left.is_some_and(|left| std::ptr::eq(left, *right)));
    left.into_iter().chain(right)
}

/// All builtin classes with native behavior.
static REGISTRY: &[&BuiltinClass] = &[
    &super::exceptions::EXCEPTION,
    &super::exceptions::ERROR,
    &super::exceptions::ERROR_EXCEPTION,
    &super::datetime::DATETIME,
    &super::datetime::DATETIME_IMMUTABLE,
    &super::datetime::DATETIME_ZONE,
    &super::datetime::DATE_INTERVAL,
    &super::datetime::DATE_PERIOD,
    &super::datetime::INTERNAL_ITERATOR,
    &super::funcs::CLOSURE,
    &super::funcs::GENERATOR,
    &super::enums::UNIT_ENUM,
    &super::enums::BACKED_ENUM,
    &super::classobj::STDCLASS,
    &super::classobj::WEAK_REFERENCE,
    &super::classobj::WEAK_MAP,
    &super::classobj::SENSITIVE_PARAMETER_VALUE,
    &super::classobj::ATTRIBUTE,
    &super::classobj::RETURN_TYPE_WILL_CHANGE,
    &super::classobj::ALLOW_DYNAMIC_PROPERTIES,
    &super::classobj::SENSITIVE_PARAMETER,
    &super::classobj::OVERRIDE,
    &super::classobj::DEPRECATED,
    &super::classobj::NODISCARD,
    #[cfg(not(target_os = "wasi"))]
    &super::dba::CONNECTION,
    #[cfg(not(target_os = "wasi"))]
    &super::fiber::FIBER,
    #[cfg(not(target_os = "wasi"))]
    &super::fiber::FIBER_ERROR,
    &super::spl_array::ARRAY_OBJECT,
    &super::spl_array::ARRAY_ITERATOR,
    &super::spl_dllist::SPL_DOUBLY_LINKED_LIST,
    &super::spl_dllist::SPL_QUEUE,
    &super::spl_dllist::SPL_STACK,
    &super::spl_storage::SPL_OBJECT_STORAGE,
    &super::spl_multiple::MULTIPLE_ITERATOR,
    &super::spl_fixed::SPL_FIXED_ARRAY,
    &super::spl_heap::SPL_HEAP,
    &super::spl_heap::SPL_MIN_HEAP,
    &super::spl_heap::SPL_MAX_HEAP,
    &super::spl_heap::SPL_PRIORITY_QUEUE,
    &super::spl_array::RECURSIVE_ARRAY_ITERATOR,
    &super::spl_directory::SPL_FILE_INFO,
    &super::spl_directory::DIRECTORY_ITERATOR,
    &super::spl_directory::FILESYSTEM_ITERATOR,
    &super::spl_directory::RECURSIVE_DIRECTORY_ITERATOR,
    &super::spl_directory::GLOB_ITERATOR,
    &super::spl_directory::SPL_FILE_OBJECT,
    &super::spl_directory::SPL_TEMP_FILE_OBJECT,
    &super::spl_iterators::ITERATOR_ITERATOR,
    &super::spl_iterators::FILTER_ITERATOR,
    &super::spl_iterators::RECURSIVE_FILTER_ITERATOR,
    &super::spl_iterators::CALLBACK_FILTER_ITERATOR,
    &super::spl_iterators::RECURSIVE_CALLBACK_FILTER_ITERATOR,
    &super::spl_iterators::PARENT_ITERATOR,
    &super::spl_iterators::LIMIT_ITERATOR,
    &super::spl_iterators::CACHING_ITERATOR,
    &super::spl_iterators::RECURSIVE_CACHING_ITERATOR,
    &super::spl_iterators::NOREWIND_ITERATOR,
    &super::spl_iterators::INFINITE_ITERATOR,
    &super::spl_iterators::APPEND_ITERATOR,
    &super::spl_iterators::REGEX_ITERATOR,
    &super::spl_iterators::RECURSIVE_REGEX_ITERATOR,
    &super::spl_iterators::EMPTY_ITERATOR,
    &super::spl_iterators::RECURSIVE_ITERATOR_ITERATOR,
    &super::spl_iterators::RECURSIVE_TREE_ITERATOR,
    &super::random::MT19937,
    &super::random::PCG,
    &super::random::XOSHIRO,
    &super::random::SECURE,
    &super::random::RANDOMIZER,
    &super::reflection::REFLECTION_CLASS,
    &super::reflection::REFLECTION_OBJECT,
    &super::reflection::REFLECTION_FUNCTION_ABSTRACT,
    &super::reflection::REFLECTION_METHOD,
    &super::reflection::REFLECTION_FUNCTION,
    &super::reflection::REFLECTION_PARAMETER,
    &super::reflection::REFLECTION_PROPERTY,
    &super::reflection::REFLECTION_TYPE,
    &super::reflection::REFLECTION_NAMED_TYPE,
    &super::reflection::REFLECTION_UNION_TYPE,
    &super::reflection::REFLECTION_INTERSECTION_TYPE,
    &super::reflection::REFLECTION_ATTRIBUTE,
    &super::reflection::REFLECTION_CLASS_CONSTANT,
    &super::reflection::REFLECTION_EXCEPTION,
    &super::reflection::REFLECTION,
    &super::reflection::REFLECTION_EXTENSION,
    &super::reflection::REFLECTION_GENERATOR,
    #[cfg(not(target_os = "wasi"))]
    &super::reflection::REFLECTION_FIBER,
    &super::reflection::REFLECTION_CONSTANT,
    &super::reflection::REFLECTION_ENUM,
    &super::reflection::REFLECTION_ENUM_UNIT_CASE,
    &super::reflection::REFLECTION_ENUM_BACKED_CASE,
    &super::reflection::REFLECTION_REFERENCE,
    &super::reflection::REFLECTION_ZEND_EXTENSION,
    &super::hashext::HASH_CONTEXT,
    #[cfg(not(target_os = "wasi"))]
    &super::sockext::SOCKET,
    #[cfg(not(target_os = "wasi"))]
    &super::sockext::ADDRESS_INFO,
    #[cfg(feature = "ext-curl")]
    &super::curl::CURL_HANDLE,
    #[cfg(feature = "ext-curl")]
    &super::curl::CURL_MULTI_HANDLE,
    #[cfg(feature = "ext-curl")]
    &super::curl::CURL_SHARE_HANDLE,
    #[cfg(feature = "ext-curl")]
    &super::curl::CURL_SHARE_PERSISTENT_HANDLE,
    #[cfg(feature = "ext-curl")]
    &super::curl::CURLFILE,
    #[cfg(feature = "ext-curl")]
    &super::curl::CURLSTRINGFILE,
    &super::fs::DIRECTORY,
    &super::filters::PHP_USER_FILTER,
    &super::filters::STREAM_BUCKET,
    #[cfg(feature = "ext-zlib")]
    &super::zlib::INFLATE_CONTEXT,
    #[cfg(feature = "ext-zlib")]
    &super::zlib::DEFLATE_CONTEXT,
    &super::bcmath::NUMBER,
    #[cfg(not(target_os = "wasi"))]
    &super::ffi::FFI,
    #[cfg(not(target_os = "wasi"))]
    &super::ffi::CTYPE,
    #[cfg(feature = "ext-soap")]
    &super::soap::SOAP_FAULT,
    #[cfg(feature = "ext-soap")]
    &super::soap::SOAP_CLIENT,
    #[cfg(feature = "ext-soap")]
    &super::soap::SOAP_SERVER,
    #[cfg(feature = "ext-soap")]
    &super::soap::SOAP_HEADER,
    #[cfg(feature = "ext-soap")]
    &super::soap::SOAP_PARAM,
    #[cfg(feature = "ext-soap")]
    &super::soap::SOAP_VAR,
    #[cfg(feature = "ext-tidy")]
    &super::tidy::TIDY,
    #[cfg(feature = "ext-tidy")]
    &super::tidy::NODE,
    &super::session::SESSION_HANDLER,
    #[cfg(not(target_os = "wasi"))]
    &super::shmop::SHMOP,
    #[cfg(not(target_os = "wasi"))]
    &super::sysvmsg::QUEUE,
    #[cfg(not(target_os = "wasi"))]
    &super::sysvsem::SEMAPHORE,
    #[cfg(not(target_os = "wasi"))]
    &super::sysvshm::SHARED_MEMORY,
    #[cfg(feature = "ext-zip")]
    &super::zip::ZIP_ARCHIVE,
    #[cfg(not(target_os = "wasi"))]
    &super::ftp::CONNECTION,
    &super::phar::objects::PHAR,
    &super::phar::objects::PHAR_DATA,
    &super::phar::objects::PHAR_FILE_INFO,
    #[cfg(feature = "ext-xml")]
    &super::xml::XML_PARSER,
    &super::uri::RFC3986_URI,
    &super::uri::WHATWG_URL_CLASS,
    &super::uri::INVALID_URL_EXCEPTION_CLASS,
    &super::uri::VALIDATION_ERROR_CLASS,
    #[cfg(feature = "ext-sqlite3")]
    &super::sqlite3::SQLITE3,
    #[cfg(feature = "ext-sqlite3")]
    &super::sqlite3::SQLITE3_STMT,
    #[cfg(feature = "ext-sqlite3")]
    &super::sqlite3::SQLITE3_RESULT,
    &super::pdo::PDO,
    &super::pdo::PDO_STATEMENT,
    &super::pdo::PDO_ROW,
    #[cfg(feature = "ext-pdo-sqlite")]
    &super::pdo_sqlite::PDO_SQLITE,
    #[cfg(feature = "ext-pdo-mysql")]
    &super::pdo_mysql::PDO_MYSQL,
    #[cfg(feature = "ext-pdo-dblib")]
    &super::pdo_dblib::PDO_DBLIB,
    #[cfg(feature = "ext-pdo-pgsql")]
    &super::pdo_pgsql::PDO_PGSQL,
    #[cfg(feature = "ext-pdo-odbc")]
    &super::pdo_odbc::PDO_ODBC,
    #[cfg(feature = "ext-mysqli")]
    &super::mysqli::MYSQLI,
    #[cfg(feature = "ext-mysqli")]
    &super::mysqli::MYSQLI_RESULT,
    #[cfg(feature = "ext-mysqli")]
    &super::mysqli::MYSQLI_STMT,
    #[cfg(feature = "ext-mysqli")]
    &super::mysqli::MYSQLI_DRIVER,
    #[cfg(feature = "ext-mysqli")]
    &super::mysqli::MYSQLI_WARNING,
    #[cfg(feature = "ext-mysqli")]
    &super::mysqli::MYSQLI_SQL_EXCEPTION,
    #[cfg(feature = "ext-openssl")]
    &super::openssl::PKEY_CLASS,
    #[cfg(feature = "ext-openssl")]
    &super::openssl::CERT_CLASS,
    #[cfg(feature = "ext-openssl")]
    &super::openssl::CSR_CLASS,
    #[cfg(not(target_os = "wasi"))]
    &super::fileinfo::FINFO,
    #[cfg(feature = "ext-gd")]
    &super::gd::GD_IMAGE,
    #[cfg(feature = "ext-gd")]
    &super::gd::GD_FONT,
    &super::tokenizer::PHP_TOKEN,
    #[cfg(feature = "ext-pgsql")]
    &super::pgsql::PG_SQL_CONNECTION,
    #[cfg(feature = "ext-pgsql")]
    &super::pgsql::PG_SQL_RESULT,
    #[cfg(feature = "ext-pgsql")]
    &super::pgsql::PG_SQL_LOB,
    #[cfg(feature = "ext-odbc")]
    &super::odbc::ODBC_CONNECTION,
    #[cfg(feature = "ext-odbc")]
    &super::odbc::ODBC_RESULT,
    #[cfg(feature = "ext-dom")]
    &super::dom::registry::DOM_NODE,
    #[cfg(feature = "ext-dom")]
    &super::dom::registry::DOM_DOCUMENT,
    #[cfg(feature = "ext-dom")]
    &super::dom::registry::DOM_ELEMENT,
    #[cfg(feature = "ext-dom")]
    &super::dom::registry::DOM_ATTR,
    #[cfg(feature = "ext-dom")]
    &super::dom::registry::DOM_TEXT,
    #[cfg(feature = "ext-dom")]
    &super::dom::registry::DOM_COMMENT,
    #[cfg(feature = "ext-dom")]
    &super::dom::registry::DOM_CDATA,
    #[cfg(feature = "ext-dom")]
    &super::dom::registry::DOM_CHARACTERDATA,
    #[cfg(feature = "ext-dom")]
    &super::dom::registry::DOM_FRAGMENT,
    #[cfg(feature = "ext-dom")]
    &super::dom::registry::DOM_DOCUMENT_TYPE,
    #[cfg(feature = "ext-dom")]
    &super::dom::registry::DOM_ENTITY,
    #[cfg(feature = "ext-dom")]
    &super::dom::registry::DOM_NOTATION,
    #[cfg(feature = "ext-dom")]
    &super::dom::registry::DOM_ENTITY_REF,
    #[cfg(feature = "ext-dom")]
    &super::dom::registry::DOM_PI,
    #[cfg(feature = "ext-dom")]
    &super::dom::registry::DOM_NAMESPACE_NODE,
    #[cfg(feature = "ext-dom")]
    &super::dom::registry::DOM_NODE_MODERN,
    #[cfg(feature = "ext-dom")]
    &super::dom::registry::DOM_DOCUMENT_MODERN,
    #[cfg(feature = "ext-dom")]
    &super::dom::registry::DOM_FRAGMENT_MODERN,
    #[cfg(feature = "ext-dom")]
    &super::dom::registry::DOM_CHARACTERDATA_MODERN,
    #[cfg(feature = "ext-dom")]
    &super::dom::registry::DOM_TEXT_MODERN,
    #[cfg(feature = "ext-dom")]
    &super::dom::registry::DOM_CDATA_MODERN,
    #[cfg(feature = "ext-dom")]
    &super::dom::registry::DOM_COMMENT_MODERN,
    #[cfg(feature = "ext-dom")]
    &super::dom::registry::DOM_PI_MODERN,
    #[cfg(feature = "ext-dom")]
    &super::dom::registry::DOM_ATTR_MODERN,
    #[cfg(feature = "ext-dom")]
    &super::dom::registry::DOM_DOCUMENT_TYPE_MODERN,
    #[cfg(feature = "ext-dom")]
    &super::dom::registry::DOM_ENTITY_MODERN,
    #[cfg(feature = "ext-dom")]
    &super::dom::registry::DOM_ENTITY_REF_MODERN,
    #[cfg(feature = "ext-dom")]
    &super::dom::registry::DOM_NOTATION_MODERN,
    #[cfg(feature = "ext-dom")]
    &super::dom::registry::DOM_NODELIST,
    #[cfg(feature = "ext-dom")]
    &super::dom::registry::DOM_NAMEDNODEMAP,
    #[cfg(feature = "ext-dom")]
    &super::dom::registry::DOM_XPATH,
    #[cfg(feature = "ext-dom")]
    &super::dom::registry::DOM_IMPLEMENTATION,
    #[cfg(feature = "ext-dom")]
    &super::dom::registry::DOM_XML_DOCUMENT,
    #[cfg(feature = "ext-dom")]
    &super::dom::registry::DOM_HTML_DOCUMENT,
    #[cfg(feature = "ext-dom")]
    &super::dom::registry::DOM_ELEMENT_MODERN,
    #[cfg(feature = "ext-dom")]
    &super::dom::registry::DOM_HTMLELEMENT,
    #[cfg(feature = "ext-dom")]
    &super::dom::registry::DOM_NODELIST_MODERN,
    #[cfg(feature = "ext-dom")]
    &super::dom::registry::DOM_NAMEDNODEMAP_MODERN,
    #[cfg(feature = "ext-dom")]
    &super::dom::registry::DOM_DTD_NAMEDNODEMAP,
    #[cfg(feature = "ext-dom")]
    &super::dom::registry::DOM_HTML_COLLECTION,
    #[cfg(feature = "ext-dom")]
    &super::dom::registry::DOM_TOKEN_LIST,
    #[cfg(feature = "ext-dom")]
    &super::dom::registry::DOM_NAMESPACE_INFO,
    #[cfg(feature = "ext-dom")]
    &super::dom::registry::DOM_IMPLEMENTATION_MODERN,
    #[cfg(feature = "ext-dom")]
    &super::dom::registry::DOM_XPATH_MODERN,
    #[cfg(feature = "ext-simplexml")]
    &super::simplexml::methods::SIMPLE_XML_ELEMENT,
    #[cfg(feature = "ext-simplexml")]
    &super::simplexml::methods::SIMPLE_XML_ITERATOR,
    #[cfg(feature = "ext-xmlreader")]
    &super::xmlreader::XML_READER,
    #[cfg(feature = "ext-xmlwriter")]
    &super::xmlwriter::XML_WRITER,
    #[cfg(feature = "ext-xsl")]
    &super::xsl::XSLT_PROCESSOR,
    #[cfg(feature = "ext-ldap")]
    &super::ldap::CONNECTION,
    #[cfg(feature = "ext-ldap")]
    &super::ldap::RESULT,
    #[cfg(feature = "ext-ldap")]
    &super::ldap::RESULT_ENTRY,
    #[cfg(feature = "ext-snmp")]
    &super::snmp::SNMP_CLASS,
];

fn registry() -> &'static [&'static BuiltinClass] {
    REGISTRY
}

pub fn find_builtin(lc: &[u8]) -> Option<&'static BuiltinClass> {
    let found = registry()
        .iter()
        .copied()
        .find(|b| b.name.as_bytes() == lc)
        .or_else(|| super::extensions::class_with_object_handlers(lc));
    #[cfg(feature = "ext-intl")]
    let found = found.or_else(|| super::intl::classes::find(lc));
    found
}

pub fn is_builtin_class(vm: &Vm, lc: &[u8]) -> bool {
    vm.extension_registry().class_definition(lc).is_some()
        || declarations::has_class_prefix(lc)
            && (declarations::builtin_class_kind(lc).is_some()
                || declarations::class_alias(lc).is_some())
            && vm.extension_registry().symbol_available(lc)
}

pub(super) fn not_implemented(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let name = vm.current_function_name();
    vm.plain_error(format!("{name}() is not implemented in php-rs"));
    Zval::Null
}

/// Resolve class constant placeholders from the generated reference values.
fn resolve_cvalues(d: &mut crate::compile::ClassDecl) {
    use super::stub_consts::{CLASS_CONSTANTS, ConstVal};
    let lc = d.name.to_ascii_lowercase();
    let strip_ns = lc.rsplit(|&b| b == b'\\').next().unwrap_or(&lc);
    let mut i = 0;
    while i < d.consts.len() {
        let c = &mut d.consts[i];
        // A namespaced declaration can use "Ns\UNKNOWN" with "UNKNOWN" as
        // its fallback.
        if !matches!(&c.expr, crate::constexpr::CExpr::Const { name, fallback, .. }
            if name.as_bytes() == b"UNKNOWN"
                || fallback.as_ref().is_some_and(|f| f.as_bytes() == b"UNKNOWN"))
        {
            i += 1;
            continue;
        }
        // the table is keyed by the declaration's name; constant names keep
        // their case, so a direct comparison is enough
        let Some((_, _, v)) = CLASS_CONSTANTS.iter().find(|(cls, n, _)| {
            (cls.as_bytes() == lc.as_bytes() || cls.as_bytes() == strip_ns)
                && n.as_bytes() == c.name.as_bytes()
        }) else {
            // The reference omits conditional constants such as `PDO_USE_MYSQLND`
            // on some builds. Mirror that availability.
            d.consts.remove(i);
            continue;
        };
        c.expr = crate::constexpr::CExpr::Lit(match *v {
            ConstVal::Int(i) => Zval::Long(i),
            ConstVal::Float(f) => Zval::Double(f),
            ConstVal::Str(s) => Zval::from(s),
            ConstVal::Bool(b) => Zval::Bool(b),
            ConstVal::Null => Zval::Null,
        });
        i += 1;
    }
}

/// `ExposedDocComment::extractExposedComment`.
fn exposed_doc(d: &ZStr) -> bool {
    d.as_bytes()
        .windows(31)
        .any(|w| w == b"@genstubs-expose-comment-block")
}

/// The `Target::method` of a declaration's `@implementation-alias` annotation.
fn alias_target(doc: &ZStr) -> Option<(ZStr, ZStr)> {
    const TAG: &[u8] = b"@implementation-alias ";
    let d = doc.as_bytes();
    let i = d.windows(TAG.len()).position(|w| w == TAG)? + TAG.len();
    let end = d[i..]
        .iter()
        .position(|&c| c == b'\n' || c == b' ')
        .map(|e| i + e)
        .unwrap_or(d.len());
    let target = &d[i..end];
    let at = target.windows(2).position(|w| w == b"::")? + 2;
    Some((
        ZStr::from_slice(&target[..at - 2]).to_ascii_lowercase(),
        ZStr::from_slice(&target[at..]).to_ascii_lowercase(),
    ))
}

/// The handler a method name maps to: this class's table, then the named
/// alias target's table, then any table that declares the name.
fn resolve_handler(
    vm: &Vm,
    lc: &[u8],
    builtin: Option<&'static BuiltinClass>,
    target_ce: Option<&[u8]>,
) -> Option<BuiltinFn> {
    if let Some(b) = builtin
        && let Some((_, h)) = b.methods.iter().find(|(n, _)| n.as_bytes() == lc)
    {
        return Some(*h);
    }
    let target = target_ce.and_then(find_builtin);
    let tables = target.into_iter().chain(registry().iter().copied());
    for b in tables {
        if !vm.extension_registry().symbol_available(b.name.as_bytes()) {
            continue;
        }
        if let Some((_, h)) = b.methods.iter().find(|(n, _)| n.as_bytes() == lc) {
            return Some(*h);
        }
    }
    None
}

fn builtin_class_declaration(lc: &[u8]) -> Option<crate::compile::ClassDeclRef> {
    Some((declarations::class_declaration(lc)?.materialize)())
}

/// Inspect builtin declarations without adding any classes to the request.
pub(crate) fn inherited_methods(
    registry: &super::extensions::ExtensionRegistry,
    linked: impl Fn(&[u8]) -> Option<Rc<ClassEntry>>,
    class: &[u8],
    names: &[&[u8]],
) -> Vec<Option<FuncRef>> {
    fn fill(
        registry: &super::extensions::ExtensionRegistry,
        linked: &impl Fn(&[u8]) -> Option<Rc<ClassEntry>>,
        class: &[u8],
        names: &[&[u8]],
        methods: &mut [Option<FuncRef>],
        visited: &mut std::collections::HashSet<Vec<u8>>,
    ) {
        if methods.iter().all(Option::is_some) || !visited.insert(class.to_vec()) {
            return;
        }
        if let Some(ce) = linked(class) {
            for (&name, result) in names.iter().zip(methods) {
                if result.is_none() {
                    *result = ce
                        .methods
                        .get(name.to_ascii_lowercase().as_slice())
                        .cloned();
                }
            }
            return;
        }
        let declaration = if let Some(definition) = registry.class_definition(class) {
            crate::extension::declarations::compile_class(definition).ok()
        } else if !registry.symbol_available(class) {
            None
        } else if let Some(alias) = declarations::class_alias(class) {
            fill(registry, linked, alias.as_bytes(), names, methods, visited);
            return;
        } else {
            builtin_class_declaration(class)
        };
        let Some(declaration) = declaration else {
            return;
        };
        for (&name, result) in names.iter().zip(methods.iter_mut()) {
            if result.is_none() {
                *result = declaration
                    .methods
                    .iter()
                    .find(|m| m.name.eq_ignore_ascii_case(name))
                    .cloned();
            }
        }
        for ancestor in declaration
            .traits
            .iter()
            .chain(&declaration.parent)
            .chain(&declaration.interfaces)
        {
            fill(
                registry,
                linked,
                ancestor.to_ascii_lowercase().as_bytes(),
                names,
                methods,
                visited,
            );
        }
    }

    let _metadata = crate::mem::pause();
    let mut methods = vec![None; names.len()];
    fill(
        registry,
        &linked,
        class,
        names,
        &mut methods,
        &mut Default::default(),
    );
    methods
}

/// Materialize and link an internal class.
pub fn load_builtin_class(vm: &mut Vm, lc: &[u8]) -> Option<Rc<ClassEntry>> {
    // Internal class entries are persistent in PHP (registered in MINIT), so
    // their lazy materialization here must not show up in memory_get_usage().
    let _persistent = crate::mem::pause();
    if vm.fpm_fast_cache {
        let next_id = crate::class::class_count() as crate::class::ClassId;
        if let Some((name, parent_lc, iface_lcs)) =
            crate::compiled_cache::lookup_builtin_class_deps(lc, next_id)
        {
            if parent_lc.is_none() && iface_lcs.is_empty() {
                if let Some(ce) =
                    crate::compiled_cache::lookup_builtin_class(lc, next_id, None, &vm.classes)
                    && crate::class::register_next_class(ce.clone())
                {
                    vm.classes.insert(ce.lcname.clone(), ce.clone());
                    return Some(ce);
                }
            } else {
                let id = crate::class::reserve_class_id(&name);
                let parent = match &parent_lc {
                    Some(p) => vm.find_class(p),
                    None => None,
                };
                let mut all_ok = parent_lc.is_none() || parent.is_some();
                if all_ok {
                    for ic_lc in &iface_lcs {
                        if vm.find_class(ic_lc).is_none() {
                            all_ok = false;
                            break;
                        }
                    }
                }
                if all_ok
                    && let Some(ce) = crate::compiled_cache::lookup_builtin_class(
                        lc,
                        id,
                        parent.as_ref(),
                        &vm.classes,
                    )
                {
                    crate::class::register_class(ce.clone());
                    vm.classes.insert(ce.lcname.clone(), ce.clone());
                    return Some(ce);
                }
                crate::class::rollback_class_id(id);
            }
        }
    }
    if let Some(definition) = vm.extension_registry().class_definition(lc) {
        let mut declaration = crate::extension::declarations::compile_class(definition)
            .expect("registry validated native class declaration");
        if let Some(module) = vm
            .extension_registry()
            .class_owner(lc)
            .and_then(|owner| vm.extension_registry().find(owner.as_bytes()))
            .and_then(|definition| definition.native)
        {
            let decl = declaration
                .get_mut()
                .expect("fresh native class declaration");
            for method in &mut decl.methods {
                if let Some(binding) =
                    module.binding(Some(definition.handlers.name), &method.name.c_str())
                {
                    FuncRef::make_mut(method).body = crate::func::FuncBody::Native(binding);
                }
            }
        }

        let previous = vm.pending_builtin.replace(definition.handlers);
        let class = vm.declare_class(&declaration, true);
        vm.pending_builtin = previous;
        if vm.fpm_fast_cache
            && let Some(ref entry) = class
        {
            crate::compiled_cache::store_builtin_class(lc, entry);
        }
        return class;
    }
    if !vm.extension_registry().symbol_available(lc) {
        return None;
    }
    // a class alias: the same class entry registered under a second name
    if let Some(target) = declarations::class_alias(lc) {
        let ce = match vm.classes.get(target.as_bytes()).cloned() {
            Some(c) => c,
            None => load_builtin_class(vm, target.as_bytes())?,
        };
        vm.classes.insert(ZStr::from_slice(lc), ce.clone());
        return Some(ce);
    }
    // Each generated declaration is materialized for this load. Bind the
    // native handlers before linking without copying the declaration graph.
    let mut declaration = builtin_class_declaration(lc)?;
    let d = declaration
        .get_mut()
        .expect("fresh builtin class declaration");
    d.flags |= cflags::INTERNAL;
    if lc == b"pdo" {
        d.consts.retain(|constant| {
            super::pdo::constant_module(constant.name.as_bytes())
                .is_none_or(|module| vm.extension_registry().builtin_enabled(module.as_bytes()))
        });
        #[cfg(all(not(target_os = "wasi"), feature = "ext-pdo-sqlsrv"))]
        if vm.extension_registry().find(b"pdo_sqlsrv").is_some() {
            super::sqlsrv::pdo_driver::append_pdo_constants(&mut d.consts);
        }
    }
    resolve_cvalues(d);
    let builtin = find_builtin(lc);
    for method in &mut d.methods {
        let f = FuncRef::make_mut(method);
        // php-src arginfo marks these tentative (they only deprecate when an
        // override drops them, and Reflection hides them from hasReturnType)
        const TENTATIVE: &[u8] = b"@tentative-return-type";
        if f.doc
            .as_ref()
            .is_some_and(|d| d.windows(TENTATIVE.len()).any(|w| w == TENTATIVE))
        {
            f.flags |= crate::func::acc::TENTATIVE_RETURN_TYPE;
        }
        if !matches!(f.body, crate::func::FuncBody::None) {
            let lcm = f.name.to_ascii_lowercase();
            // An `@implementation-alias` method keeps its declared name and
            // uses the target's handler.
            let alias = f.doc.as_ref().and_then(alias_target);
            let (alias, target_ce) = match &alias {
                Some((ce, m)) => (m.clone(), Some(ce.as_bytes())),
                None => (lcm.clone(), None),
            };
            let h: BuiltinFn = resolve_handler(vm, alias.as_bytes(), builtin, target_ce)
                .unwrap_or(not_implemented);
            f.body = crate::func::FuncBody::Builtin(h);
        }
        // a variadic by-reference parameter is always ZPP's `*`/`+`
        // packing, which does not warn about a literal
        for (_index, p) in f.params.iter_mut().enumerate() {
            #[cfg(not(target_os = "wasi"))]
            if lc == b"ffi"
                && super::ffi::prefers_reference(f.name.to_ascii_lowercase().as_bytes(), _index)
            {
                p.by_ref = true;
                p.prefer_ref = true;
            }
            if p.variadic && p.by_ref {
                p.prefer_ref = true;
            }
        }
        for p in &mut f.params {
            if let Some(t) = &mut p.ty {
                super::declarations::expand_internal_type(t);
            }
        }
        if let Some(t) = &mut f.ret_type {
            super::declarations::expand_internal_type(t);
        }
        f.line_start = 0;
        f.line_end = 0;
    }
    // methods that belong to each object rather than the class (PDO drivers)
    super::pdo::split_instance_methods(lc, &mut d.methods);
    // gen_stub stores only `@genstubs-expose-comment-block` docblocks
    d.doc = d.doc.take().filter(exposed_doc);
    for m in &mut d.methods {
        let m = FuncRef::make_mut(m);
        m.doc = m.doc.take().filter(exposed_doc);
    }
    for p in &mut d.props {
        p.doc = p.doc.take().filter(exposed_doc);
        // gen_stub marks @virtual properties with ACC_VIRTUAL
        // (BcMath\Number's value/scale have no backing slot)
        if crate::builtins::declarations::is_virtual_prop(
            lc,
            &p.name.as_bytes().to_ascii_lowercase(),
        ) {
            p.flags |= crate::func::acc::VIRTUAL;
        }
    }
    for c in &mut d.consts {
        c.doc = c.doc.take().filter(exposed_doc);
    }
    for c in &mut d.cases {
        c.doc = c.doc.take().filter(exposed_doc);
    }
    vm.pending_builtin = builtin;
    let ce = vm.declare_class(d, true);
    vm.pending_builtin = None;
    if vm.fpm_fast_cache
        && let Some(ref entry) = ce
    {
        crate::compiled_cache::store_builtin_class(lc, entry);
    }
    ce
}

/// `instanceof_function(ce, reflection_ptr)`: a Reflection* class that is not
/// a ReflectionExtension.
fn is_reflection_class(ce: &crate::class::ClassEntry) -> bool {
    ce.name.as_bytes().starts_with(b"Reflection") && ce.builtin.is_some()
}

// ---- hook dispatch (all default to "not handled") -------------------------------------------

/// `closure_get_method`: a closure object answers `__invoke` from its
/// own function, which the class table does not contain.
pub fn get_method_hook(vm: &mut Vm, o: &ZObj, name: &ZStr) -> Option<FuncRef> {
    #[cfg(not(target_os = "wasi"))]
    if o.ce().lcname.as_bytes() == b"ffi" {
        return super::ffi::get_method(vm, o, name);
    }
    if o.ce().lcname.as_bytes() == b"closure" && name.as_bytes().eq_ignore_ascii_case(b"__invoke") {
        return super::reflection::closure_invoke_func(o);
    }
    // PDO's driver-specific methods (`dbh_method_get`)
    super::pdo::driver_method(vm, o, name.as_bytes())
}

/// Read-only override for `$obj->name`. Indirect writes keep the ordinary
/// property storage, as with a lone `read_property` handler in PHP.
#[inline]
pub fn read_property_override(vm: &mut Vm, o: &ZObj, name: &ZStr, is: bool) -> Option<Zval> {
    (object_handlers(o)?.read_property?)(vm, o, name, is)
}

pub fn read_property_hook(vm: &mut Vm, o: &ZObj, _name: &ZStr, _is: bool) -> Option<Zval> {
    #[cfg(not(target_os = "wasi"))]
    if let Some(value) = super::ffi::read_property(vm, o, _name) {
        return Some(value);
    }
    #[cfg(feature = "ext-parallel")]
    if super::parallel::deny_access(vm, o, "properties") {
        return Some(Zval::Undef);
    }
    #[cfg(all(unix, feature = "ext-ev"))]
    if let Some(value) = super::ev::read_property(vm, o, _name.as_bytes()) {
        return Some(value);
    }
    if !o.ce().has_internal_property_handlers {
        return None;
    }
    // sxe_property_read
    #[cfg(feature = "ext-libxml")]
    if let Some(v) = super::simplexml::properties::read_property(vm, o, _name, _is) {
        return Some(v);
    }
    // dom_read_property: the dom_prop_handler tables
    #[cfg(feature = "ext-libxml")]
    if let Some(v) = super::dom::registry::read_property(vm, o, _name) {
        return Some(v);
    }
    // pdo_row_read_property: PDORow columns live in the statement
    if let Some(v) = super::pdo::read_property(vm, o, _name, _is) {
        return Some(v);
    }
    // mysqli's property handlers (mysqli_read_property); `$is` is BP_VAR_IS
    #[cfg(feature = "ext-mysqli")]
    if let Some(v) = super::mysqli::read_property(vm, o, _name, _is) {
        return Some(v);
    }
    if let Some(v) = super::bcmath::number_read_property(vm, o, _name, _is) {
        return Some(v);
    }
    // xmlreader_read_property: the 14 virtual read handlers
    #[cfg(feature = "ext-libxml")]
    if let Some(v) = super::xmlreader::read_property(vm, o, _name) {
        return Some(v);
    }
    #[cfg(feature = "ext-zip")]
    if let Some(v) = super::zip::read_property(vm, o, _name) {
        return Some(v);
    }
    if let Some(v) = super::datetime::read_property(vm, o, _name) {
        return Some(v);
    }
    #[cfg(feature = "ext-snmp")]
    if let Some(v) = super::snmp::read_property(vm, o, _name) {
        return Some(v);
    }
    if let Some(v) = super::spl_array::read_property(vm, o, _name, _is) {
        return Some(v);
    }
    if super::serialize::is_incomplete_obj(o) {
        super::serialize::incomplete_access_warning(vm, o);
        return Some(Zval::Null);
    }
    None
}

/// `get_property_ptr_ptr` for handlers that hand back the location themselves
/// (`None` = fall through to the default slot/dynamic lookup).
pub(crate) fn property_location_hook(
    _vm: &mut Vm,
    o: &ZObj,
    _name: &ZStr,
    _mode: crate::vm::paths::FetchMode,
) -> Option<crate::vm::paths::Loc> {
    #[cfg(not(target_os = "wasi"))]
    use crate::vm::paths::{FetchMode, Loc};
    #[cfg(not(target_os = "wasi"))]
    if o.ce().lcname.as_bytes() == b"ffi"
        && matches!(_mode, FetchMode::W | FetchMode::Rw | FetchMode::IncDec)
    {
        return super::ffi::property_lvalue(_vm, o, _name).map(|value| {
            if _vm.exception.is_some() {
                Loc::Err
            } else {
                Loc::Temp(value)
            }
        });
    }
    if !o.ce().has_internal_property_handlers {
        return None;
    }
    #[cfg(feature = "ext-snmp")]
    if let Some(loc) = super::snmp::property_location(_vm, o, _name, _mode) {
        return Some(loc);
    }
    #[cfg(feature = "ext-libxml")]
    let (vm, name, mode) = (_vm, _name, _mode);
    #[cfg(feature = "ext-libxml")]
    if let Some(l) = super::simplexml::properties::property_location(vm, o, name, mode) {
        return Some(l);
    }
    // `dom_get_property_ptr_ptr` returns NULL for every handler property, so
    // chains like `$element->classList->value = ...` read into a temporary.
    #[cfg(feature = "ext-libxml")]
    if super::dom::is_dom_node(o)
        && super::dom::node::prop_handler(super::dom::kind_of(o), name.as_bytes()).is_some()
    {
        if mode == crate::vm::paths::FetchMode::Unset {
            return Some(crate::vm::paths::Loc::Stop);
        }
        return super::dom::registry::read_property(vm, o, name).map(crate::vm::paths::Loc::Temp);
    }
    #[cfg(feature = "ext-xsl")]
    {
        super::xsl::property_location(vm, o, name, mode)
    }
    #[cfg(not(feature = "ext-xsl"))]
    {
        let _ = (_vm, o, _name, _mode);
        None
    }
}

/// `get_property_ptr_ptr`: `None` = the default slot/dynamic location.
pub fn property_ptr_hook(vm: &mut Vm, o: &ZObj, name: &ZStr) -> Option<()> {
    #[cfg(feature = "ext-parallel")]
    if super::parallel::deny_access(vm, o, "properties") {
        return Some(());
    }
    if !o.ce().has_internal_property_handlers {
        return None;
    }
    // sxe_property_get_adr is handled by `property_location_hook`
    #[cfg(feature = "ext-libxml")]
    if super::simplexml::is_sxe(o) {
        let _ = (vm, name);
        return None;
    }
    // dom_get_property_ptr_ptr: a handler property has no ptr
    #[cfg(feature = "ext-libxml")]
    if super::dom::registry::prop_ptr_has_no_slot(o, name) {
        let _ = vm;
        return None;
    }
    super::datetime::period_write_error(vm, o, name);
    // php_zip_get_property_ptr_ptr: a handler property has no ptr, so a
    // compound/by-ref write reaches the read-only error before the typed slot
    #[cfg(feature = "ext-zip")]
    super::zip::write_property(vm, o, name);
    None
}

pub fn write_property_hook(vm: &mut Vm, o: &ZObj, _name: &ZStr, _v: &Zval) -> Option<Option<Zval>> {
    if let Some(write) = object_handlers(o).and_then(|handlers| handlers.write_property)
        && let Some(result) = write(vm, o, _name, _v)
    {
        return Some(result);
    }
    #[cfg(not(target_os = "wasi"))]
    if let Some(value) = super::ffi::write_property(vm, o, _name, _v) {
        return Some(value);
    }
    #[cfg(feature = "ext-parallel")]
    if super::parallel::deny_access(vm, o, "properties") {
        return Some(None);
    }
    #[cfg(all(unix, feature = "ext-ev"))]
    if let Some(value) = super::ev::write_property(vm, o, _name.as_bytes(), _v) {
        return Some(value);
    }
    if !o.ce().has_internal_property_handlers {
        return None;
    }
    // sxe_property_write
    #[cfg(feature = "ext-libxml")]
    if let Some(r) = super::simplexml::properties::write_property(vm, o, _name, _v) {
        return Some(r);
    }
    #[cfg(feature = "ext-libxml")]
    if let Some(r) = super::dom::registry::write_property(vm, o, _name, _v) {
        return Some(r);
    }
    // PDORow writes and PDOStatement::$queryString are both refused
    if let Some(r) = super::pdo::write_property(vm, o, _name, _v) {
        return Some(r);
    }
    // mysqli: every handler property but mysqli_driver::$report_mode is
    // read-only
    #[cfg(feature = "ext-mysqli")]
    if let Some(r) = super::mysqli::write_property(vm, o, _name, _v) {
        return Some(r);
    }
    if let Some(r) = super::bcmath::number_write_property(vm, o, _name, _v) {
        return Some(r);
    }
    // xmlreader_write_property: a virtual property is read-only
    #[cfg(feature = "ext-libxml")]
    if super::xmlreader::write_property(vm, o, _name) {
        return Some(None);
    }
    // php_zip_write_property: a handler property is read-only
    #[cfg(feature = "ext-zip")]
    if super::zip::write_property(vm, o, _name) {
        return Some(None);
    }
    if let Some(r) = super::datetime::write_property(vm, o, _name, _v) {
        return Some(r);
    }
    #[cfg(feature = "ext-snmp")]
    if let Some(r) = super::snmp::write_property(vm, o, _name, _v) {
        return Some(r);
    }
    if super::spl_array::write_property(vm, o, _name, _v).is_some() {
        return Some(Some(_v.clone()));
    }
    // `_reflection_write_property`: the `name`/`class` properties are read-only
    if is_reflection_class(o.ce()) && (_name.as_bytes() == b"name" || _name.as_bytes() == b"class")
    {
        vm.throw_error(
            "ReflectionException",
            format!(
                "Cannot set read-only property {}::${}",
                o.ce().name.to_string_lossy(),
                _name.to_string_lossy()
            ),
        );
        return Some(None);
    }
    if super::serialize::is_incomplete_obj(o) {
        super::serialize::incomplete_throw(vm, o, "modify a property");
        return Some(None);
    }
    None
}

/// `spl_array_unset_property`: true when the store handled the unset.
pub fn unset_property_hook(vm: &mut Vm, o: &ZObj, name: &ZStr) -> bool {
    if let Some(unset) = object_handlers(o).and_then(|handlers| handlers.unset_property)
        && unset(vm, o, name)
    {
        return true;
    }
    #[cfg(all(unix, feature = "ext-ev"))]
    if super::ev::preserves_data_on_unset(o, name.as_bytes()) {
        return true;
    }
    if !o.ce().has_internal_property_handlers {
        return false;
    }
    // sxe_property_delete
    #[cfg(feature = "ext-libxml")]
    if super::simplexml::properties::unset_property(vm, o, name) {
        return true;
    }
    #[cfg(feature = "ext-libxml")]
    if super::dom::registry::unset_property(vm, o, name) {
        return true;
    }
    #[cfg(feature = "ext-xsl")]
    if super::xsl::unset_property(vm, o, name) {
        return true;
    }
    if super::pdo::unset_property(vm, o, name) {
        return true;
    }
    if super::bcmath::number_unset_property(vm, o, name) {
        return true;
    }
    // xmlreader_unset_property
    #[cfg(feature = "ext-libxml")]
    if super::xmlreader::unset_property(vm, o, name) {
        return true;
    }
    if super::datetime::period_unset(vm, o, name) {
        return true;
    }
    super::spl_array::unset_property(vm, o, name).is_some()
}

/// `has_property` with `PROPERTY_EXISTS` (property_exists): true even for
/// a null value.
pub fn property_exists_hook(vm: &mut Vm, o: &ZObj, name: &ZStr) -> Option<bool> {
    #[cfg(all(unix, feature = "ext-ev"))]
    if super::ev::has_native_property(o, name.as_bytes()) {
        return Some(true);
    }
    if !o.ce().has_internal_property_handlers {
        return None;
    }
    #[cfg(feature = "ext-libxml")]
    if let Some(r) = super::dom::registry::property_exists(o, name) {
        return Some(r);
    }
    if let Some(r) = super::pdo::property_exists(vm, o, name) {
        return Some(r);
    }
    if let Some(r) = super::bcmath::number_property_exists(vm, o, name) {
        return Some(r);
    }
    // xmlreader_has_property with PROPERTY_EXISTS
    #[cfg(feature = "ext-libxml")]
    if let Some(r) = super::xmlreader::property_exists(vm, o, name) {
        return Some(r);
    }
    // php_zip_has_property: a handler property exists even when unreadable
    #[cfg(feature = "ext-zip")]
    if super::zip::has_property(vm, o, name, false) == Some(true) {
        return Some(true);
    }
    #[cfg(feature = "ext-snmp")]
    if super::snmp::has_property(vm, o, name, false) == Some(true) {
        return Some(true);
    }
    if super::datetime::read_property(vm, o, name).is_some() {
        return Some(true);
    }
    // an uninitialised DatePeriod still reports its internal properties
    if super::datetime::is_period_obj(o) && super::datetime::period_internal_prop(name.as_bytes()) {
        return Some(true);
    }
    super::spl_array::has_property(vm, o, name, false, true)
}

pub fn isset_property_hook(vm: &mut Vm, o: &ZObj, _name: &ZStr, _empty: bool) -> Option<bool> {
    if let Some(isset) = object_handlers(o).and_then(|handlers| handlers.isset_property)
        && let Some(result) = isset(vm, o, _name, _empty)
    {
        return Some(result);
    }
    #[cfg(all(unix, feature = "ext-ev"))]
    if let Some(result) = super::ev::isset_property(vm, o, _name.as_bytes(), _empty) {
        return Some(result);
    }
    if !o.ce().has_internal_property_handlers {
        return None;
    }
    // sxe_property_exists
    #[cfg(feature = "ext-libxml")]
    if let Some(r) = super::simplexml::properties::has_property(vm, o, _name, _empty) {
        return Some(r);
    }
    #[cfg(feature = "ext-libxml")]
    if let Some(r) = super::dom::registry::has_property(vm, o, _name, _empty) {
        return Some(r);
    }
    if let Some(r) = super::pdo::isset_property(vm, o, _name, _empty) {
        return Some(r);
    }
    // mysqli_object_has_property: a handler property exists even when its
    // read fails (a closed link, an unfetched result)
    #[cfg(feature = "ext-mysqli")]
    if let Some(r) = super::mysqli::has_property(vm, o, _name, _empty) {
        return Some(r);
    }
    #[cfg(feature = "ext-snmp")]
    if let Some(r) = super::snmp::has_property(vm, o, _name, _empty) {
        return Some(r);
    }
    if let Some(r) = super::bcmath::number_isset_property(vm, o, _name, _empty) {
        return Some(r);
    }
    // xmlreader_has_property with ISSET/NOT_EMPTY
    #[cfg(feature = "ext-libxml")]
    if let Some(r) = super::xmlreader::has_property(vm, o, _name, _empty) {
        return Some(r);
    }
    #[cfg(feature = "ext-zip")]
    if let Some(set) = super::zip::has_property(vm, o, _name, _empty) {
        return Some(set);
    }
    // date_interval_has_property / date_period_has_property read the property
    // first and fall back to the std handler
    if let Some(set) = super::datetime::period_isset(vm, o, _name) {
        // the hook answers "is set" for isset() and "is empty" for empty()
        return Some(if _empty { !set } else { set });
    }
    if let Some(v) = super::datetime::read_property(vm, o, _name) {
        if !_empty {
            return Some(!v.deref().is_null());
        }
        return Some(!crate::vm::ops::truthy(&v));
    }
    if let Some(r) = super::spl_array::has_property(vm, o, _name, _empty, false) {
        return Some(r);
    }
    if super::serialize::is_incomplete_obj(o) {
        super::serialize::incomplete_access_warning(vm, o);
        return Some(false);
    }
    None
}

/// Which `cast_object` conversion is being asked for.
#[derive(Clone, Copy, PartialEq)]
pub enum NumWant {
    /// `IS_LONG` (a `(int)` cast)
    Long,
    /// `IS_DOUBLE` (a `(float)` cast)
    Double,
    /// `_IS_NUMBER` (arithmetic coercion)
    Number,
    /// `_IS_BOOL`
    Bool,
}

pub fn object_cast_number(vm: &mut Vm, o: &ZObj, want: NumWant) -> Option<Zval> {
    let lc = o.ce().lcname.as_bytes();
    #[cfg(feature = "ext-tidy")]
    if super::tidy::is_document(o) {
        return Some(match want {
            NumWant::Long | NumWant::Number => Zval::Long(0),
            NumWant::Double => Zval::Double(0.0),
            NumWant::Bool => Zval::Bool(true),
        });
    }
    if lc == b"dba\\connection" && want == NumWant::Long {
        return Some(Zval::Long(o.handle() as i64));
    }
    // curl_cast_object: IS_LONG is the object handle
    #[cfg(feature = "ext-curl")]
    if want == NumWant::Long
        && let Some(n) = super::curl::cast_object(o)
    {
        return Some(Zval::Long(n));
    }
    if let Some(cast) = o
        .ce()
        .object_handlers
        .and_then(|handlers| handlers.cast_number)
    {
        return cast(vm, o, want);
    }
    // bcmath_number_cast_object: _IS_BOOL succeeds, otherwise std tostring
    if lc == b"bcmath\\number" && want == NumWant::Bool {
        return Some(Zval::Bool(super::bcmath::number_cast_bool(o)));
    }
    // sxe_object_cast_ex: the whole node set's text
    #[cfg(feature = "ext-libxml")]
    if super::simplexml::is_sxe(o) {
        return super::simplexml::properties::cast_number(vm, o, want);
    }
    None
}

/// `cast_object(_IS_BOOL)` without a Vm, for `truthy_vm`.
pub fn object_bool_cast(o: &ZObj) -> bool {
    let lc = o.ce().lcname.as_bytes();
    if let Some(cast) = o
        .ce()
        .object_handlers
        .and_then(|handlers| handlers.cast_bool)
    {
        return cast(o);
    }
    if lc == b"bcmath\\number" {
        return super::bcmath::number_cast_bool(o);
    }
    #[cfg(feature = "ext-libxml")]
    if super::simplexml::is_sxe(o) {
        return super::simplexml::properties::cast_bool(o);
    }
    true
}

pub fn object_do_operation_number(_vm: &mut Vm, _o: &ZObj) -> Option<Num> {
    // `try_convert_scalar_to_number`: cast_object(_IS_NUMBER) decides.
    #[cfg(feature = "ext-libxml")]
    if super::simplexml::is_sxe(_o) {
        return match super::simplexml::properties::cast_number(_vm, _o, NumWant::Number) {
            Some(Zval::Long(l)) => Some(Num::Long(l)),
            Some(Zval::Double(d)) => Some(Num::Double(d)),
            _ => None,
        };
    }
    None
}

/// Give native objects a chance to implement the binary operator.
pub fn object_do_operation(
    vm: &mut Vm,
    code: crate::opcode::Opcode,
    a: &Zval,
    b: &Zval,
) -> Option<Zval> {
    #[cfg(not(target_os = "wasi"))]
    if let Some(v) = super::ffi::operation(vm, code, a, b) {
        return Some(v);
    }
    for operation in binary_object_handlers(a, b).filter_map(|handlers| handlers.operation) {
        let value = operation(vm, code, a, b);
        if value.is_some() || vm.exception.is_some() {
            return value;
        }
    }
    if vm.exception.is_some() {
        return None;
    }
    super::bcmath::do_operation(vm, code, a, b)
}

/// Give a native object a chance to implement the bitwise complement.
pub fn object_bw_not(vm: &mut Vm, a: &Zval) -> Option<Zval> {
    let operation = operand_object_handlers(a)?.bitwise_not?;
    let Zval::Obj(object) = a.deref() else {
        return None;
    };
    Some(operation(vm, &object))
}

/// `closure_compare`: two fake closures are equal when they wrap the same
/// callable; anything else compares by identity.
fn closure_compare(x: &ZObj, y: &ZObj) -> i32 {
    let (dx, dy) = match (
        crate::vm::Vm::closure_data(x, |d| {
            (
                d.fake,
                d.func.clone(),
                d.this.clone(),
                d.called_scope.clone(),
                d.magic_name.clone(),
            )
        }),
        crate::vm::Vm::closure_data(y, |d| {
            (
                d.fake,
                d.func.clone(),
                d.this.clone(),
                d.called_scope.clone(),
                d.magic_name.clone(),
            )
        }),
    ) {
        (Some(a), Some(b)) => (a, b),
        _ => return if ZObj::ptr_eq(x, y) { 0 } else { 1 },
    };
    // both must be fake for the field comparison to apply
    if !dx.0 || !dy.0 {
        return if ZObj::ptr_eq(x, y) { 0 } else { 1 };
    }
    let same_this = match (&dx.2, &dy.2) {
        (None, None) => true,
        (Some(a), Some(b)) => ZObj::ptr_eq(a, b),
        _ => false,
    };
    let same_called = match (&dx.3, &dy.3) {
        (None, None) => true,
        (Some(a), Some(b)) => a.id == b.id,
        _ => false,
    };
    // a `__call` trampoline names the requested method in magic_name, so two
    // different missing methods are different closures
    let same_func = dx.1.name.as_bytes() == dy.1.name.as_bytes()
        && dx.1.scope == dy.1.scope
        && match (&dx.4, &dy.4) {
            (None, None) => true,
            (Some(a), Some(b)) => a == b,
            _ => false,
        };
    if same_this && same_called && same_func {
        0
    } else {
        1
    }
}

pub fn object_compare(vm: &mut Vm, a: &Zval, b: &Zval) -> Option<i32> {
    #[cfg(not(target_os = "wasi"))]
    if let Some(result) = super::ffi::compare(vm, a, b) {
        return Some(result);
    }
    #[cfg(feature = "ext-parallel")]
    if let Some(result) = super::parallel::compare(a, b) {
        return Some(result);
    }
    for compare in binary_object_handlers(a, b).filter_map(|handlers| handlers.compare) {
        let result = compare(vm, a, b);
        if result.is_some() || vm.exception.is_some() {
            return result;
        }
    }
    if vm.exception.is_some() {
        return None;
    }
    if let Some(r) = super::bcmath::number_compare(vm, a, b) {
        return Some(r);
    }
    if let Some(r) = super::datetime::compare(vm, a, b) {
        return Some(r);
    }
    #[cfg(feature = "ext-intl")]
    if let Some(r) = super::intl::timezone::compare(vm, a, b) {
        return Some(r);
    }
    #[cfg(any(feature = "ext-libxml", feature = "ext-intl"))]
    if let (Zval::Obj(x), Zval::Obj(y)) = (a, b) {
        #[cfg(feature = "ext-libxml")]
        if let Some(r) = super::simplexml::properties::compare(x, y) {
            return Some(r);
        }
        // BreakIterator objects compare by text, not by (absent) properties
        #[cfg(feature = "ext-intl")]
        if let Some(r) = super::intl::breakiter::compare(x, y) {
            return Some(r);
        }
    }
    // closures compare by identity only; enums are uncomparable unless identical
    match (a, b) {
        (Zval::Obj(x), Zval::Obj(y)) => {
            if x.ce().is_enum() || y.ce().is_enum() {
                return Some(if ZObj::ptr_eq(x, y) { 0 } else { 1 });
            }
            if x.ce().lcname.as_bytes() == b"closure" {
                return Some(closure_compare(x, y));
            }
            // objects_not_comparable: Socket / AddressInfo / PDO / SysV objects
            let lc = x.ce().lcname.as_bytes();
            if lc == b"socket"
                || lc == b"addressinfo"
                || lc == b"sysvmessagequeue"
                || lc == b"sysvsemaphore"
                || lc == b"sysvsharedmemory"
                || super::pdo::not_comparable(x)
            {
                return Some(1);
            }
            // spl_object_storage_compare_objects: only the exact class
            // compares by content; subclasses are uncomparable
            if x.ce().lcname.as_bytes() == b"splobjectstorage"
                && y.ce().lcname.as_bytes() == b"splobjectstorage"
            {
                return Some(super::spl_storage::compare_storages(vm, x, y));
            }
            // spl_array_compare_objects: compare the stores, then the
            // std properties (unless that is the same table).
            if super::spl_array::is_spl_array(x) && super::spl_array::is_spl_array(y) {
                let a = super::spl_array::store_array(x);
                let b = super::spl_array::store_array(y);
                let r = vm.compare_arrays(&a, &b);
                return Some(if r != 0 { r } else { vm.compare_objects(x, y) });
            }
            None
        }
        (Zval::Obj(x), _) | (_, Zval::Obj(x)) if x.ce().is_enum() => {
            // enum vs scalar: uncomparable (but == true only to true)
            if matches!(a, Zval::Bool(_)) || matches!(b, Zval::Bool(_)) {
                return None;
            }
            Some(1)
        }
        _ => None,
    }
}

/// `ce->serialize` for a native class (the C serialization format).
pub fn c_serialize(vm: &mut Vm, o: &ZObj) -> Option<Vec<u8>> {
    let serialize = o.ce().object_handlers?.serialize?;
    Some(serialize(vm, o))
}

pub fn has_c_serialize(ce: &ClassEntry) -> bool {
    ce.object_handlers
        .is_some_and(|handlers| handlers.serialize.is_some())
}

/// `ce->unserialize`: false on failure (the exception is already set).
pub fn c_unserialize(vm: &mut Vm, o: &ZObj, buf: &[u8]) -> Option<bool> {
    let unserialize = o.ce().object_handlers?.unserialize?;
    Some(unserialize(vm, o, buf))
}

pub fn object_cast_string(_vm: &mut Vm, _o: &ZObj) -> Option<Option<ZStr>> {
    #[cfg(not(target_os = "wasi"))]
    if let Some(value) = super::ffi::object_cast_string(_vm, _o) {
        return Some(value);
    }
    #[cfg(feature = "ext-tidy")]
    if super::tidy::is_document(_o)
        && let Some(value) = super::tidy::cast_string(_vm, _o)
    {
        return Some(Some(value));
    }
    // sxe_object_cast: `std_cast_object_tostring` first, so a subclass's
    // own `__toString` wins over the element text
    #[cfg(feature = "ext-libxml")]
    if super::simplexml::is_sxe(_o) {
        if _o.ce().magic.tostring.as_ref().is_some_and(|f| f.is_user()) {
            return None;
        }
        return super::simplexml::properties::cast_string(_vm, _o)
            .map(|b| Some(ZStr::from_slice(&b)));
    }
    let cast = _o.ce().object_handlers?.cast_string?;
    Some(Some(cast(_o)))
}

pub fn has_string_cast(o: &ZObj) -> bool {
    #[cfg(feature = "ext-tidy")]
    if super::tidy::is_document(o) {
        return true;
    }
    let lc = o.ce().lcname.as_bytes();
    o.ce()
        .object_handlers
        .is_some_and(|handlers| handlers.cast_string.is_some())
        || lc == b"simplexmlelement"
        || lc == b"simplexmliterator"
}

pub fn object_properties_hook(
    vm: &mut Vm,
    o: &ZObj,
    for_debug: bool,
    purpose_object_vars: bool,
) -> Option<ZArray> {
    if let Some(properties) = object_handlers(o).and_then(|handlers| handlers.object_properties)
        && let Some(array) = properties(vm, o, for_debug)
    {
        return Some(array);
    }
    #[cfg(all(unix, feature = "ext-ev"))]
    if !(purpose_object_vars && hooked_props(o))
        && let Some(properties) = super::ev::properties(vm, o, for_debug)
    {
        return Some(properties);
    }
    // attributes_sensitive_parameter_value_get_properties_for returns NULL for
    // every purpose, so var_export, `(array)` and json_encode see no fields
    if o.ce().lcname.as_bytes() == b"sensitiveparametervalue" {
        return Some(ZArray::new());
    }
    // lazy_object_debug_info: an initialized proxy reports ["instance"]
    if for_debug && o.flags() & crate::object::oflags::LAZY_PROXY != 0 {
        return super::lazy::proxy_debug_info(o);
    }
    #[cfg(feature = "ext-intl")]
    if for_debug && let Some(a) = super::intl::debug_props(o) {
        return Some(a);
    }
    // sxe_get_properties / sxe_get_debug_info
    #[cfg(feature = "ext-libxml")]
    if super::simplexml::is_sxe(o) {
        return super::simplexml::properties::properties_for(vm, o);
    }
    // xmlreader_get_debug_info: std properties plus the readable virtual ones
    #[cfg(feature = "ext-libxml")]
    if for_debug && let Some(a) = super::xmlreader::debug_props(vm, o) {
        return Some(a);
    }
    #[cfg(feature = "ext-libxml")]
    if for_debug && super::dom::registry::is_debug_target(o) {
        // `dom_get_debug_info` duplicates the std properties before it reads
        // the handlers, then appends the handler values (later reads cache
        // wrappers such as `children` into the object, not into this array).
        let std = super::var::debug_props_std(vm, o);
        #[cfg(feature = "ext-libxml")]
        if let Some(v) = super::dom::registry::debug_props(vm, o) {
            let mut a = ZArray::new();
            for (k, val, _) in std {
                // `std_get_properties` lists initialized slots only
                if val.is_undef() {
                    continue;
                }
                a.set(k, val);
            }
            for (k, val, _) in v {
                a.set(k, val);
            }
            return Some(a);
        }
    }
    if super::classobj::is_weakmap(o) && for_debug {
        // weakmap_get_properties_for: ["key" => obj, "value" => val] pairs
        return Some(super::classobj::debug_props(o));
    }
    if o.ce().lcname.as_bytes() == b"weakreference" && for_debug {
        return Some(super::classobj::debug_props_weakref(o));
    }
    if for_debug
        && let Some(debug_info) = o
            .ce()
            .object_handlers
            .and_then(|handlers| handlers.debug_info)
    {
        return Some(debug_info(vm, o));
    }
    if let Some(a) = super::pdo::object_properties(vm, o, for_debug) {
        return Some(a);
    }
    // `mysqli_object_get_debug_info` is only wired to `get_debug_info`, so
    // just DEBUG sees the virtual property table; every other purpose falls
    // through to `std_get_properties_for` (declared + dynamic slots).
    #[cfg(feature = "ext-mysqli")]
    if for_debug && let Some(a) = super::mysqli::object_properties(vm, o) {
        return Some(a);
    }
    #[cfg(feature = "ext-snmp")]
    if let Some(a) = super::snmp::object_properties(vm, o) {
        return Some(a);
    }
    if let Some(a) = super::bcmath::number_properties(vm, o, for_debug) {
        return Some(a);
    }
    #[cfg(feature = "ext-zip")]
    if let Some(a) = super::zip::object_properties(vm, o, for_debug) {
        return Some(a);
    }
    if let Some(a) = super::datetime::object_properties(vm, o) {
        return Some(a);
    }
    if o.ce().lcname.as_bytes() == b"closure" && for_debug {
        return Some(super::funcs::closure_debug_info(vm, o));
    }
    if super::reflection::is_reflection(o) && for_debug {
        return super::reflection::debug_info(o);
    }
    if super::spl_fixed::is_fixed(o) {
        // spl_fixedarray_object_get_properties_for: GET_OBJECT_VARS leaves
        // the elements out ("not *real properties*"), every other purpose
        // puts them first.
        return Some(super::spl_fixed::object_properties(
            o,
            for_debug,
            purpose_object_vars,
        ));
    }
    if super::spl_array::is_spl_array(o) && !super::spl_array::std_prop_list(o) {
        // spl_array_get_properties_for: only ARRAY_CAST, VAR_EXPORT and JSON
        // see the backing store; GET_OBJECT_VARS and debug fall through to
        // `std_get_properties_for`
        if !for_debug && !purpose_object_vars {
            // spl_array_get_hash_table initializes an object store first
            super::spl_array::init_store(vm, o);
            return Some(super::spl_array::store_symtable(o));
        }
        return None;
    }
    // `hooked_object_build_properties` (a class with hooked properties)
    // is not a handler: `std_get_properties_for` builds that table per
    // purpose, and each consumer asks for its own (see hooked_props_for).
    None
}

/// `ce->num_hooked_props`: the class declares (or inherited) a hooked property.
pub(crate) fn hooked_props(o: &ZObj) -> bool {
    // only a user-land class reaches hooked_object_build_properties; an
    // internal class with native properties keeps its own handler
    if o.ce().flags & crate::class::cflags::INTERNAL != 0 {
        return false;
    }
    o.ce()
        .props
        .values()
        .any(|p| p.hooks.iter().any(|h| h.is_some()))
}

/// `spl_array_read_dimension_ex(BP_VAR_W)`'s slot for a reference assignment.
pub(crate) enum DimSlot {
    Array(crate::array::BucketToken),
    NativeDeclared {
        identity: crate::object::ObjectIdentity,
        index: usize,
    },
    NativeReference(crate::reference_identity::ReferenceIdentity),
    WeakMapEntry(super::weakmap_storage::WeakMapEntryToken),
}

pub(crate) fn dim_ref_slot(vm: &mut Vm, o: &ZObj, d: Option<&Zval>) -> Option<DimSlot> {
    if super::spl_array::is_spl_array(o) {
        return super::spl_array::ref_slot(vm, o, d);
    }
    if super::classobj::is_weakmap(o) {
        // weakmap_read_dimension(BP_VAR_W): the entry's zval itself
        return super::classobj::read_dim_slot(vm, o, d);
    }
    None
}

/// `dom_modern_nodelist_read_dimension`, `dom_modern_nodemap_read_dimension`
/// and `dom_html_collection_read_dimension`.
#[cfg(feature = "ext-libxml")]
fn modern_list_read(vm: &mut Vm, o: &ZObj, d: &Zval, quiet: bool) -> Zval {
    use super::dom::nodelist as nl;
    match nl::modern_offset(vm, o, d, quiet) {
        None => Zval::Null,
        Some(nl::ModernOffset::Index(index)) => nl::list_item(vm, o, index),
        Some(nl::ModernOffset::Name(name)) => {
            if nl::is_html_collection(o) {
                super::dom::methods::collection_named_item_value(vm, o, d)
            } else if nl::is_modern_named_map(o) {
                nl::named_item(vm, o, name.as_bytes(), None)
            } else {
                // a NodeList has no named lookup
                nl::illegal_offset(vm, o, d, quiet);
                Zval::Null
            }
        }
    }
}

/// `dom_nodelist_read_dimension` / `dom_nodemap_read_dimension`, shared by
/// reads and write fetches.
#[cfg(feature = "ext-libxml")]
fn legacy_list_read(vm: &mut Vm, o: &ZObj, d: &Zval) -> Zval {
    use super::dom::nodelist as nl;
    let index = match d.deref() {
        Zval::Long(l) => l,
        Zval::Double(f) => crate::vm::ops::dval_to_lval_silent(f),
        Zval::Bool(b) => b as i64,
        Zval::Null | Zval::Undef => 0,
        Zval::Str(st) => match crate::vm::ops::is_numeric_str(&st, true) {
            Some(crate::vm::ops::NumInfo {
                num: crate::vm::ops::Num::Long(l),
                ..
            }) => l,
            Some(crate::vm::ops::NumInfo {
                num: crate::vm::ops::Num::Double(f),
                ..
            }) => crate::vm::ops::dval_to_lval_cap(f),
            None => {
                // only a map supports named lookup
                return if nl::is_legacy_named_map(o) {
                    nl::named_item(vm, o, st.as_bytes(), None)
                } else {
                    Zval::Null
                };
            }
        },
        _ => return Zval::Null,
    };
    if nl::is_legacy_named_map(o) && !(0..=i32::MAX as i64).contains(&index) {
        vm.value_error("must be between 0 and 2147483647");
        return Zval::Null;
    }
    nl::list_item(vm, o, index)
}

/// `dom_modern_nodelist_has_dimension` and its map/collection siblings.
#[cfg(feature = "ext-libxml")]
fn modern_list_isset(vm: &mut Vm, o: &ZObj, d: &Zval, empty: bool) -> bool {
    use super::dom::nodelist as nl;
    let exists = match nl::modern_offset(vm, o, d, true) {
        None => return false,
        Some(nl::ModernOffset::Index(index)) => index >= 0 && index < nl::list_length(vm, o),
        Some(nl::ModernOffset::Name(name)) => {
            if nl::is_html_collection(o) {
                super::dom::methods::collection_named_item_exists(vm, o, d)
            } else if nl::is_modern_named_map(o) {
                !nl::named_item(vm, o, name.as_bytes(), None).is_null()
            } else {
                nl::illegal_offset(vm, o, d, true);
                return false;
            }
        }
    };
    // nodes are never empty
    if empty { !exists } else { exists }
}

pub fn dim_read_hook(vm: &mut Vm, o: &ZObj, d: &Zval, is: bool) -> Option<Zval> {
    #[cfg(feature = "ext-parallel")]
    if super::parallel::deny_access(vm, o, "dimensions") {
        return Some(Zval::Undef);
    }
    #[cfg(not(target_os = "wasi"))]
    if let Some(v) = super::ffi::dim_read(vm, o, d) {
        return Some(v);
    }
    // sxe_dimension_read
    #[cfg(feature = "ext-libxml")]
    if let Some(v) = super::simplexml::properties::dim_read(vm, o, d, is) {
        return Some(v);
    }
    #[cfg(feature = "ext-libxml")]
    if super::dom::nodelist::is_token_list(o) {
        return Some(
            super::dom::nodelist::token_offset(vm, o, d, is).map_or(Zval::Null, |index| {
                super::dom::nodelist::list_item(vm, o, index)
            }),
        );
    }
    // dom_modern_nodelist / dom_modern_nodemap / dom_html_collection
    // read_dimension: a rejected offset is a TypeError, not a null result
    #[cfg(feature = "ext-libxml")]
    if super::dom::nodelist::is_modern_list(o) {
        return Some(modern_list_read(vm, o, d, is));
    }
    // dom_nodelist / dom_namednodemap read_dimension: `$list[0]`
    #[cfg(feature = "ext-libxml")]
    if super::dom::nodelist::is_list(o) {
        return Some(legacy_list_read(vm, o, d));
    }
    if let Some(v) = super::pdo::dim_read(vm, o, d, is) {
        return Some(v);
    }
    // resourcebundle_array_get: read_dimension on a plain (non-ArrayAccess) object
    #[cfg(feature = "ext-intl")]
    if let Some(v) = super::intl::resourcebundle::dim_read(vm, o, d, is) {
        return Some(v);
    }
    if super::classobj::is_weakmap(o) {
        // `weakmap_read_dimension`: a missing key in BP_VAR_IS is
        // uninitialized, in BP_VAR_R an error
        return Some(super::classobj::read_dim(vm, o, Some(d), false, is));
    }
    if super::spl_fixed::is_fixed(o) && !super::spl_fixed::overrides(o, b"offsetget") {
        // BP_VAR_IS on a missing index is uninitialized, not an exception
        if is {
            return Some(if super::spl_fixed::has_at(vm, o, d, false) {
                super::spl_fixed::read_at(vm, o, d).unwrap_or(Zval::Null)
            } else {
                Zval::Undef
            });
        }
        return Some(super::spl_fixed::read_at(vm, o, d).unwrap_or(Zval::Null));
    }
    if super::spl_storage::is_storage(o) && !super::spl_storage::overrides_read_dim(o) {
        let Zval::Obj(key) = d.deref() else {
            // std_read_dimension -> offsetGet
            return None;
        };
        return Some(super::spl_storage::read_dim(vm, o, &key, is));
    }
    if let Some(read) = object_handlers(o).and_then(|h| h.dim_read) {
        return Some(read(vm, o, d, is).unwrap_or(Zval::Undef));
    }
    None
}

pub fn dim_write_fetch_hook(
    vm: &mut Vm,
    o: &ZObj,
    d: Option<&Zval>,
    mode: crate::vm::paths::FetchMode,
) -> Option<Zval> {
    #[cfg(not(target_os = "wasi"))]
    if mode == crate::vm::paths::FetchMode::Ref
        && let Some(value) = super::ffi::dim_lvalue(vm, o, d)
    {
        return Some(value);
    }
    #[cfg(not(target_os = "wasi"))]
    if let Some(d) = d
        && let Some(value) = super::ffi::dim_read(vm, o, d)
    {
        return Some(value);
    }
    #[cfg(feature = "ext-parallel")]
    if super::parallel::deny_access(vm, o, "dimensions") {
        return Some(Zval::Undef);
    }
    if o.ce().lcname.as_bytes() == b"pdorow" {
        let Some(d) = d else {
            vm.plain_error("Cannot append to PDORow offset");
            return Some(Zval::Undef);
        };
        let value = super::pdo::dim_read(vm, o, d, false).unwrap_or(Zval::Null);
        if vm.exception.is_none() && !matches!(value, Zval::Obj(_)) {
            vm.notice("Indirect modification of overloaded element of PDORow has no effect");
        }
        return Some(value);
    }
    if d.is_none() {
        #[cfg(feature = "ext-intl")]
        if let Some(v) = super::intl::resourcebundle::dim_write_none(vm, o) {
            return Some(v);
        }
    }
    // sxe_dimension_read in a write context
    #[cfg(feature = "ext-libxml")]
    if let Some(v) = super::simplexml::properties::dim_write_fetch(vm, o, d, mode) {
        return Some(v);
    }
    #[cfg(feature = "ext-libxml")]
    if super::dom::nodelist::is_token_list(o) {
        let Some(d) = d else {
            vm.plain_error("Cannot append to Dom\\TokenList");
            return Some(Zval::Undef);
        };
        return Some(
            super::dom::nodelist::token_offset(vm, o, d, false).map_or(Zval::Null, |index| {
                super::dom::nodelist::list_item(vm, o, index)
            }),
        );
    }
    // `$list[0]->textContent = ...`: a write fetch must not reach the
    // "Cannot use object of type DOMNodeList as array" error
    #[cfg(feature = "ext-libxml")]
    if super::dom::nodelist::is_modern_list(o) {
        let Some(d) = d else {
            vm.plain_error(format!("Cannot append to {}", o.class_name().c_str()));
            return Some(Zval::Undef);
        };
        return Some(modern_list_read(vm, o, d, false));
    }
    #[cfg(feature = "ext-libxml")]
    if super::dom::nodelist::is_list(o) {
        let Some(d) = d else {
            vm.plain_error(format!(
                "Cannot access {} without offset",
                o.class_name().c_str()
            ));
            return Some(Zval::Undef);
        };
        return Some(legacy_list_read(vm, o, d));
    }
    if super::classobj::is_weakmap(o) {
        // W/RW keeps a reference into the table (`$map[$k][] = ...`)
        return Some(super::classobj::read_dim(vm, o, d, true, false));
    }
    if super::spl_array::is_spl_array(o) {
        return super::spl_array::read_dim_w(vm, o, d, mode);
    }
    if super::spl_fixed::is_fixed(o) && !super::spl_fixed::overrides(o, b"offsetget") {
        let Some(d) = d else {
            vm.plain_error("[] operator not supported for SplFixedArray");
            return Some(Zval::Undef);
        };
        // read_dimension returns NULL on error, which the VM turns into an
        // undefined result without the indirect-modification notice
        let Some(v) = super::spl_fixed::read_at(vm, o, d) else {
            return Some(Zval::Undef);
        };
        if !matches!(v.deref(), Zval::Obj(_)) {
            vm.notice(format!(
                "Indirect modification of overloaded element of {} has no effect",
                o.class_name().c_str()
            ));
        }
        return Some(v);
    }
    if super::spl_storage::is_storage(o) && !super::spl_storage::overrides_read_dim(o) {
        let Zval::Obj(key) = d?.deref() else {
            return None;
        };
        // BP_VAR_W/RW return a non-reference copy (spl_object_storage_read_dimension)
        let v = super::spl_storage::read_dim(vm, o, &key, false);
        if vm.exception.is_none() && !matches!(v, Zval::Undef) {
            vm.notice(format!(
                "Indirect modification of overloaded element of {} has no effect",
                o.class_name().c_str()
            ));
        }
        return Some(v);
    }
    if let Some(read) = object_handlers(o).and_then(|h| h.dim_read_w) {
        return Some(read(vm, o, d).unwrap_or(Zval::Undef));
    }
    None
}

pub fn dim_write_hook(vm: &mut Vm, o: &ZObj, d: Option<&Zval>, v: &Zval) -> bool {
    #[cfg(feature = "ext-parallel")]
    if super::parallel::deny_access(vm, o, "dimensions") {
        return true;
    }
    #[cfg(not(target_os = "wasi"))]
    if super::ffi::dim_write(vm, o, d, v) {
        return true;
    }
    // sxe_dimension_write
    #[cfg(feature = "ext-libxml")]
    if super::simplexml::properties::dim_write(vm, o, d, v) {
        return true;
    }
    if super::pdo::dim_write(vm, o, d) {
        return true;
    }
    if super::classobj::is_weakmap(o) {
        super::classobj::set_dim(vm, o, d.cloned(), v.clone());
        return true;
    }
    if super::spl_multiple::is_mi(o)
        && let Some(k) = d
    {
        return super::spl_multiple::write_dim(vm, o, k, v.clone());
    }
    if super::spl_fixed::is_fixed(o) && !super::spl_fixed::overrides(o, b"offsetset") {
        super::spl_fixed::write_at(vm, o, d, v.clone());
        return true;
    }
    if super::spl_storage::is_storage(o) && !super::spl_storage::overrides_write_dim(o) {
        match d.map(|d| d.deref()) {
            Some(Zval::Obj(key)) => {
                super::spl_storage::write_dim(vm, o, &key, v.clone());
                return true;
            }
            _ => return false,
        }
    }
    if let Some(write) = object_handlers(o).and_then(|h| h.dim_write) {
        return write(vm, o, d, v);
    }
    false
}

pub fn dim_isset_hook(vm: &mut Vm, o: &ZObj, d: &Zval, empty: bool) -> Option<bool> {
    // ResourceBundle overrides read_dimension only: std_has_dimension
    // finds no offsetExists function and reports the object as non-array
    #[cfg(feature = "ext-intl")]
    if super::intl::resourcebundle::is_resourcebundle(o) {
        vm.throw_error(
            "Error",
            format!(
                "Cannot use object of type {} as array",
                o.class_name().c_str()
            ),
        );
        return Some(false);
    }
    // sxe_dimension_exists
    #[cfg(feature = "ext-libxml")]
    if let Some(r) = super::simplexml::properties::dim_isset(vm, o, d, empty) {
        return Some(r);
    }
    if let Some(r) = super::pdo::dim_isset(vm, o, d, empty) {
        return Some(r);
    }
    if super::classobj::is_weakmap(o) {
        return Some(super::classobj::has_dim(vm, o, d, empty));
    }
    if super::spl_fixed::is_fixed(o) {
        // the helper returns "truthy"; the VM negates it for empty()
        let r = if super::spl_fixed::overrides(o, b"offsetexists") {
            // spl_fixedarray_object_has_dimension ignores check_empty when
            // offsetExists is overridden: no offsetGet call happens
            vm.call_method_by_name(&Zval::Obj(o.clone()), b"offsetexists", vec![d.clone()])
                .is_some_and(|v| crate::vm::ops::truthy(&v))
        } else {
            super::spl_fixed::has_at(vm, o, d, empty)
        };
        return Some(if empty { !r } else { r });
    }
    if super::spl_storage::is_storage(o) && !super::spl_storage::overrides_read_dim(o) {
        let Zval::Obj(key) = d.deref() else {
            return None;
        };
        return Some(super::spl_storage::has_dim(vm, o, &key, empty));
    }
    if let Some(isset) = object_handlers(o).and_then(|h| h.dim_isset) {
        return isset(vm, o, d, empty);
    }
    #[cfg(feature = "ext-libxml")]
    if super::dom::nodelist::is_token_list(o) {
        let Some(index) = super::dom::nodelist::token_offset(vm, o, d, true) else {
            return Some(false);
        };
        let item = super::dom::nodelist::list_item(vm, o, index);
        return Some(if empty {
            !crate::vm::ops::truthy(&item)
        } else {
            !item.is_null()
        });
    }
    #[cfg(feature = "ext-libxml")]
    if super::dom::nodelist::is_modern_list(o) {
        return Some(modern_list_isset(vm, o, d, empty));
    }
    // `dom_nodelist_has_dimension` / `dom_nodemap_has_dimension`
    #[cfg(feature = "ext-libxml")]
    if super::dom::nodelist::is_list(o) {
        // a non-numeric string names nothing on a NodeList (and is ignored);
        // on a NamedNodeMap it asks the named lookup
        let index = match d.deref() {
            Zval::Long(l) => Some(l),
            Zval::Double(f) => Some(crate::vm::ops::dval_to_lval_silent(f)),
            Zval::Bool(b) => Some(b as i64),
            Zval::Null | Zval::Undef => Some(0),
            Zval::Str(st) => match crate::vm::ops::is_numeric_str(&st, true) {
                Some(crate::vm::ops::NumInfo {
                    num: crate::vm::ops::Num::Long(l),
                    ..
                }) => Some(l),
                Some(crate::vm::ops::NumInfo {
                    num: crate::vm::ops::Num::Double(f),
                    ..
                }) => Some(crate::vm::ops::dval_to_lval_cap(f)),
                None => {
                    #[cfg(feature = "ext-libxml")]
                    if super::dom::nodelist::is_legacy_named_map(o) {
                        let found =
                            !super::dom::nodelist::named_item(vm, o, st.as_bytes(), None).is_null();
                        return Some(if empty { !found } else { found });
                    }
                    None
                }
            },
            _ => None,
        };
        let Some(i) = index else {
            return Some(false);
        };
        // `dom_nodelist_has_dimension` ignores check_empty; this hook returns
        // the final isset()/empty() answer, so an existing node is never empty
        let exists = i >= 0 && i < super::dom::nodelist::list_length(vm, o);
        return Some(if empty { !exists } else { exists });
    }
    if let Some(r) = super::spl_array::has_dimension(vm, o, d, empty) {
        return Some(r);
    }
    None
}

pub fn dim_unset_hook(vm: &mut Vm, o: &ZObj, d: &Zval) -> bool {
    // sxe_dimension_delete
    #[cfg(feature = "ext-libxml")]
    if super::simplexml::properties::dim_unset(vm, o, d) {
        return true;
    }
    if super::pdo::dim_unset(vm, o) {
        return true;
    }
    if super::classobj::is_weakmap(o) {
        super::classobj::unset_dim(vm, o, d);
        return true;
    }
    if super::spl_fixed::is_fixed(o) && !super::spl_fixed::overrides(o, b"offsetunset") {
        super::spl_fixed::unset_at(vm, o, d);
        return true;
    }
    if super::spl_storage::is_storage(o)
        && !super::spl_storage::overrides_unset_dim(o)
        && let Zval::Obj(key) = d.deref()
    {
        super::spl_storage::unset_dim(vm, o, &key);
        return true;
    }
    if let Some(unset) = object_handlers(o).and_then(|h| h.dim_unset) {
        return unset(vm, o, d);
    }
    false
}

pub fn clone_extra(vm: &mut Vm, o: &ZObj) -> Option<Extra> {
    #[cfg(not(target_os = "wasi"))]
    if o.ce().lcname.as_bytes() == b"ffi\\cdata" {
        return super::ffi::clone_cdata(vm, o);
    }
    if let Some(definition) = o.ce().builtin.and_then(|handlers| {
        vm.extension_registry()
            .class_definition(handlers.name.as_bytes())
    }) {
        let mut candidate = Some(definition);
        let mut parent = o.ce().parent.clone();
        while let Some(definition) = candidate {
            if let Some(clone) = definition.clone {
                return clone(vm, o);
            }
            if definition.handlers.create.is_some() {
                break;
            }
            let Some(class) = parent else {
                break;
            };
            candidate = class.builtin.and_then(|handlers| {
                vm.extension_registry()
                    .class_definition(handlers.name.as_bytes())
            });
            parent = class.parent.clone();
        }
        if matches!(*o.extra.borrow(), Extra::None) {
            return Some(Extra::None);
        }
        vm.plain_error(format!(
            "Trying to clone an uncloneable object of class {}",
            o.ce().name.c_str()
        ));
        return None;
    }
    #[cfg(feature = "ext-curl")]
    if let Some(e) = super::curl::clone_data(vm, o) {
        return Some(e);
    }
    #[cfg(feature = "ext-soap")]
    if let Some(e) = super::soap::clone_client_transport(o) {
        return Some(e);
    }
    #[cfg(feature = "ext-libxml")]
    if let Some(e) = super::simplexml::properties::clone_data(o) {
        return Some(e);
    }
    #[cfg(feature = "ext-libxml")]
    if let Some(e) = super::dom::registry::clone_data(vm, o) {
        return Some(e);
    }
    if let Some(e) = super::classobj::clone_data(o) {
        return Some(e);
    }
    if let Some(clone) = o.ce().object_handlers.and_then(|handlers| handlers.clone) {
        return Some(clone(o));
    }
    if let Some(e) = super::uri::clone_data(o) {
        return Some(e);
    }
    if let Some(e) = super::bcmath::number_clone(o) {
        return Some(e);
    }
    if let Some(e) = super::random::clone_engine(o) {
        return Some(e);
    }
    if let Some(e) = super::hashext::clone_ctx(vm, o) {
        return Some(e);
    }
    if let Some(e) = super::spl_dllist::clone_data(o) {
        return Some(e);
    }
    if let Some(e) = super::datetime::clone_native(o) {
        return Some(e);
    }
    if let Some(e) = super::spl_storage::clone_data(o) {
        return Some(e);
    }
    if let Some(e) = super::spl_multiple::clone_data(o) {
        return Some(e);
    }
    if let Some(e) = super::spl_fixed::clone_data(o) {
        return Some(e);
    }
    if let Some(e) = super::spl_heap::clone_data(o) {
        return Some(e);
    }
    if let Some(e) = super::spl_array::clone_data(o) {
        return Some(e);
    }
    if let Some(e) = super::spl_directory::clone_data(o) {
        return Some(e);
    }
    #[cfg(feature = "ext-intl")]
    if let Some(e) = super::intl::clone_data(vm, o) {
        return vm.exception.is_none().then_some(e);
    }
    #[cfg(feature = "ext-intl")]
    if let Some(e) = super::intl::calendar::clone_data(vm, o) {
        return Some(e);
    }
    #[cfg(feature = "ext-intl")]
    if let Some(e) = super::intl::timezone::clone_data(vm, o) {
        return Some(e);
    }
    #[cfg(feature = "ext-intl")]
    if let Some(e) = super::intl::formatter::clone_data(vm, o) {
        return Some(e);
    }
    #[cfg(feature = "ext-intl")]
    if let Some(e) = super::intl::dateformat::clone_data(vm, o) {
        return Some(e);
    }
    #[cfg(feature = "ext-intl")]
    if let Some(e) = super::intl::datepatterngenerator::clone_data(vm, o) {
        return Some(e);
    }
    #[cfg(feature = "ext-intl")]
    if let Some(e) = super::intl::msgformat::clone_data(vm, o) {
        return Some(e);
    }
    #[cfg(feature = "ext-intl")]
    if let Some(e) = super::intl::spoofchecker::clone_data(vm, o) {
        return Some(e);
    }
    #[cfg(feature = "ext-intl")]
    if let Some(e) = super::intl::transliterator::clone_data(vm, o) {
        return Some(e);
    }
    #[cfg(feature = "ext-intl")]
    if let Some(e) = super::intl::breakiter::clone_data(vm, o) {
        return Some(e);
    }
    Some(match &*o.extra.borrow() {
        Extra::Closure(c) => Extra::Closure(crate::vm::closure::ClosurePayload::boxed(
            crate::vm::closure::ClosureData {
                func: c.func.clone(),
                this: c.this.clone(),
                scope: c.scope.clone(),
                called_scope: c.called_scope.clone(),
                statics: if c.fake {
                    c.statics.clone()
                } else {
                    c.statics.duplicate()
                },
                fake: c.fake,
                magic_name: c.magic_name.clone(),
                extra_named: false,
            },
        )),
        _ => Extra::None,
    })
}

pub fn enter_clone(vm: &mut Vm, o: &ZObj) {
    vm.ext.clone_stack.push(o.as_ptr());
    o.set_all_slot_flags(o.props.borrow().len(), crate::object::SLOT_REINIT);
}

pub fn leave_clone(vm: &mut Vm, o: &ZObj) {
    vm.ext.clone_stack.pop();
    o.clear_all_slot_flags(o.props.borrow().len(), crate::object::SLOT_REINIT);
}

/// Readonly properties may be reinitialized inside __clone.
pub fn in_clone_scope(vm: &Vm, o: &ZObj) -> bool {
    vm.ext.clone_stack.last().is_some_and(|p| *p == o.as_ptr())
}

pub fn native_foreach(o: &ZObj) -> Option<NativeForeach> {
    object_handlers(o).and_then(|h| h.foreach)
}

pub fn has_native_iterator(o: &ZObj) -> bool {
    // ArrayObject is an IteratorAggregate: its getIterator() hands out a real
    // ArrayIterator, which the `iterator` check below picks up
    super::spl_dllist::is_dll(o)
        || super::spl_storage::is_storage(o)
        || super::spl_heap::is_heap(o)
        || native_foreach(o).is_some()
}

pub fn native_iterate(
    vm: &mut Vm,
    it: &ZObj,
    f: &mut dyn FnMut(&mut Vm, Zval, Zval) -> bool,
) -> Option<()> {
    // ResourceBundle's getIterator() is an InternalIterator with its own cursor
    #[cfg(feature = "ext-intl")]
    if super::intl::resourcebundle::is_rb_iter(it) {
        super::intl::resourcebundle::iter_call(vm, it, b"rewind");
        loop {
            #[cfg(feature = "ext-intl")]
            if vm.exception.is_some() || !super::intl::resourcebundle::iter_valid(vm, it) {
                break;
            }
            let k = super::intl::resourcebundle::iter_key(vm, it);
            let v = super::intl::resourcebundle::iter_current(vm, it);
            if !f(vm, k, v) {
                break;
            }
            super::intl::resourcebundle::iter_call(vm, it, b"next");
        }
        return Some(());
    }
    if super::spl_dllist::is_dll(it) {
        let (mut cur, mut pos, flags) = super::spl_dllist::iter_start(it)?;
        while let Some(id) = cur {
            let key = Zval::Long(pos);
            let Some(v) = super::spl_dllist::value_of(it, id) else {
                break;
            };
            super::spl_dllist::advance(it, &mut cur, &mut pos, flags);
            if !f(vm, key, v) {
                break;
            }
        }
        return Some(());
    }
    if super::spl_heap::is_heap(it) {
        // foreach on a heap consumes it: valid/current/key/next are the
        // object's own methods (spl_heap_it_move_forward deletes the top)
        loop {
            if vm.exception.is_some() {
                break;
            }
            if !super::spl_heap::iter_valid(it) {
                break;
            }
            let k = super::spl_heap::iter_key(it);
            let v = super::spl_heap::iter_current(vm, it);
            if !f(vm, k, v) {
                break;
            }
            if vm.exception.is_some() {
                break;
            }
            super::spl_heap::iter_next(vm, it);
        }
        return Some(());
    }
    if super::spl_multiple::is_mi(it) && !iterator_overridden(it) {
        // MultipleIterator has its own get_iterator: the five methods drive it
        if vm
            .call_method_by_name(&Zval::Obj(it.clone()), b"rewind", vec![])
            .is_none()
            && vm.exception.is_some()
        {
            return Some(());
        }
        loop {
            if vm.exception.is_some() {
                break;
            }
            let ok = vm
                .call_method_by_name(&Zval::Obj(it.clone()), b"valid", vec![])
                .is_some_and(|v| crate::vm::ops::truthy(&v));
            if !ok {
                break;
            }
            let k = vm
                .call_method_by_name(&Zval::Obj(it.clone()), b"key", vec![])
                .unwrap_or(Zval::Null);
            let v = vm
                .call_method_by_name(&Zval::Obj(it.clone()), b"current", vec![])
                .unwrap_or(Zval::Null);
            if !f(vm, k, v) {
                break;
            }
            if vm.exception.is_some() {
                break;
            }
            vm.call_method_by_name(&Zval::Obj(it.clone()), b"next", vec![]);
        }
        return Some(());
    }
    if super::spl_storage::is_storage(it) {
        // rewind() first: the C iterator uses the object's own index
        super::spl_storage::with_storage(it, |d| d.rewind());
        loop {
            let Some(obj) =
                super::spl_storage::with_storage(it, |d| d.current().map(|(k, _, _)| k.clone()))
                    .flatten()
            else {
                break;
            };
            let k = super::spl_storage::with_storage(it, |d| d.position() as i64).unwrap_or(0);
            super::spl_storage::with_storage(it, |d| d.advance());
            if !f(vm, Zval::Long(k), Zval::Obj(obj)) {
                break;
            }
        }
        return Some(());
    }
    if let Some(foreach) = native_foreach(it) {
        let Some(cursor) = (foreach.start)(vm, it) else {
            return Some(());
        };
        let mut pos = 0;
        while let Some((k, v)) = (foreach.fetch)(vm, &cursor, pos) {
            if vm.exception.is_some() {
                break;
            }
            if !f(vm, k, v) {
                break;
            }
            pos += 1;
        }
        return Some(());
    }
    None
}

/// `implement_iterator` keeps an internal `get_iterator` only while no
/// Iterator method is overridden; otherwise the VM has to call them.
fn iterator_overridden(it: &ZObj) -> bool {
    let ce = it.ce();
    // only a method *this* class declares counts: inherited internal ones
    // (RecursiveArrayIterator) keep the native get_iterator
    ["rewind", "valid", "key", "current", "next"]
        .iter()
        .any(|m| {
            ce.methods
                .get(m.as_bytes())
                .is_some_and(|f| f.is_user() && f.scope == Some(ce.id))
        })
}

/// `spl_array_get_iterator` (an SPL array iterator whose Iterator methods
/// are not overridden) — the object itself is its own cursor.
pub fn native_iter_spl_array(it: &ZObj) -> bool {
    super::spl_array::is_spl_array(it) && !iterator_overridden(it)
}
