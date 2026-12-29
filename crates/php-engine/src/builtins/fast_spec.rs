//! Contracts for guarded builtin calls. The VM owns the numeric FastBuiltin
//! IDs. Direct handlers without a fused evaluator have no numeric ID.
//! All paths still require bundled identity and the call site's value guards.

use crate::func::{FastBuiltin, FuncRef, acc};
use crate::vm::Vm;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FastBuiltinKind {
    Fast(FastBuiltin),
    Direct,
}

/// Operand layouts that require more than the ordinary borrowed argument list.
/// Shape selection happens during compilation, before emitting any bridge call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Shape {
    General,
    Captures,
    Encoding,
    KeyExists,
    Length,
    Span { accept: bool },
    Position,
    Substring,
    Compare,
    StartsWith,
    Lowercase,
    Translate,
}

#[derive(Debug)]
pub(crate) struct FastBuiltinSpec {
    pub(crate) name: &'static [u8],
    pub(crate) min_args: u8,
    /// Declared parameter count, including the descriptor for a variadic tail.
    pub(crate) max_args: u8,
    pub(crate) kind: FastBuiltinKind,
    pub(crate) shape: Shape,
    flags: u16,
}

/// Outgoing argument slots reserved by the method compiler.
pub(crate) const MAX_INPUTS: usize = 5;

impl FastBuiltinSpec {
    // These variadic handlers have no VM ID. The direct ABI can compare
    // their names without searching the full registry on an integer pair.
    pub(crate) const MIN_NAME: &'static [u8] = b"min";
    pub(crate) const MAX_NAME: &'static [u8] = b"max";

    // Guarantees for successful, guarded evaluations. PURE excludes reads
    // of mutable request state. A replayable probe can still read that state.
    pub(crate) const PURE: u16 = (1 << 0) | Self::REPLAYABLE;
    pub(crate) const NO_ALLOC: u16 = 1 << 1;
    // Only non-owning zvals qualify. PHP strings are reference counted.
    pub(crate) const RETURNS_SCALAR: u16 = 1 << 2;
    pub(crate) const RETURNS_BOOL: u16 = (1 << 3) | Self::RETURNS_SCALAR;
    pub(crate) const RETURNS_INT: u16 = (1 << 4) | Self::RETURNS_SCALAR;
    pub(crate) const ACCEPTS_BY_VAL_ONLY: u16 = 1 << 5;
    pub(crate) const VARIADIC: u16 = 1 << 6;
    /// The actual internal handler can be considered for direct invocation
    /// without a caller frame, subject to the handler's argument checks.
    pub(crate) const FRAMELESS_SAFE: u16 = 1 << 7;
    pub(crate) const BYTE_TABLE: u16 = 1 << 8;
    /// A discarded nested probe has no observable effects. For example,
    /// preg_match can update the last PCRE error even without captures.
    pub(crate) const REPLAYABLE: u16 = 1 << 9;

    pub(crate) const fn has(&self, flags: u16) -> bool {
        self.flags & flags == flags
    }

    pub(crate) fn accepts_arity(&self, argc: usize) -> bool {
        argc >= self.min_args as usize
            && (argc <= self.max_args as usize || self.has(Self::VARIADIC))
    }

    pub(crate) fn accepts_inputs(&self, argc: usize) -> bool {
        (1..=MAX_INPUTS).contains(&argc) && self.accepts_arity(argc)
    }

    /// Constant IDs supplied by the emitter select a monomorphized bridge.
    pub(crate) const fn by_id(id: u8) -> Option<&'static Self> {
        BY_ID[id as usize]
    }

    pub(crate) fn lookup(name: &[u8]) -> Option<&'static Self> {
        SPECS
            .binary_search_by_key(&name, |spec| spec.name)
            .ok()
            .map(|i| &SPECS[i])
    }

    /// The cached ID is valid only for a resolved global builtin. Never
    /// grant an override or a method eligibility based on spelling alone.
    pub(crate) fn resolve(vm: &Vm<'_>, func: &FuncRef) -> Option<&'static Self> {
        if func.scope.is_some()
            || func.flags & (acc::DEPRECATED | acc::NODISCARD | acc::ABSTRACT) != 0
            || !vm.bundled_function_semantics(func)
        {
            return None;
        }
        if let Some(id) = func.fast_builtin() {
            return Some(id.spec());
        }
        func.builtin_handler()?;
        Self::lookup(func.name.as_bytes())
            .filter(|spec| spec.kind == Direct && spec.has(Self::FRAMELESS_SAFE))
    }
}

impl FastBuiltin {
    pub(crate) const fn spec(self) -> &'static FastBuiltinSpec {
        FastBuiltinSpec::by_id(self as u8).expect("missing fast builtin")
    }
}

// Derive the reverse index from the name-sorted rows, independent of the
// VM's discriminant order. Missing interior IDs and duplicates fail at build time.
const BY_ID: [Option<&FastBuiltinSpec>; 256] = {
    let mut index = [None; 256];
    let mut i = 0;
    let mut count = 0;
    while i < SPECS.len() {
        if let Fast(id) = SPECS[i].kind {
            assert!(index[id as usize].is_none());
            index[id as usize] = Some(&SPECS[i]);
            count += 1;
        }
        i += 1;
    }
    while count > 0 {
        count -= 1;
        assert!(index[count].is_some());
    }
    index
};

use FastBuiltin::*;
use FastBuiltinKind::{Direct, Fast};
use Shape::General;

const VALUE: u16 = FastBuiltinSpec::ACCEPTS_BY_VAL_ONLY;
const VARIADIC: u16 = FastBuiltinSpec::VARIADIC;
const HANDLER: u16 = FastBuiltinSpec::FRAMELESS_SAFE;
const PURE: u16 = FastBuiltinSpec::PURE;
const REPLAY: u16 = FastBuiltinSpec::REPLAYABLE;
const NO_ALLOC: u16 = FastBuiltinSpec::NO_ALLOC;
const SCALAR: u16 = FastBuiltinSpec::RETURNS_SCALAR;
const BOOL: u16 = FastBuiltinSpec::RETURNS_BOOL;
const INT: u16 = FastBuiltinSpec::RETURNS_INT;
const TABLE: u16 = FastBuiltinSpec::BYTE_TABLE;

const fn spec(
    name: &'static [u8],
    min_args: u8,
    max_args: u8,
    kind: FastBuiltinKind,
    shape: Shape,
    flags: u16,
) -> FastBuiltinSpec {
    FastBuiltinSpec {
        name,
        min_args,
        max_args,
        kind,
        shape,
        flags,
    }
}

// Keep aliases separate: they have their own cached function and ABI identity.
#[rustfmt::skip]
static SPECS: &[FastBuiltinSpec] = &[
    spec(b"abs", 1, 1, Direct, General, VALUE | HANDLER | SCALAR),
    spec(b"addcslashes", 2, 2, Direct, General, VALUE | HANDLER),
    spec(b"addslashes", 1, 1, Direct, General, VALUE | HANDLER),
    spec(b"array_change_key_case", 1, 2, Direct, General, VALUE | HANDLER),
    spec(b"array_count_values", 1, 1, Direct, General, VALUE | HANDLER),
    spec(b"array_diff_key", 1, 2, Direct, General, VALUE | VARIADIC | HANDLER),
    spec(b"array_first", 1, 1, Fast(ArrayFirst), General, VALUE | REPLAY),
    spec(b"array_flip", 1, 1, Direct, General, VALUE | HANDLER),
    spec(b"array_intersect_key", 1, 2, Direct, General, VALUE | VARIADIC | HANDLER),
    spec(b"array_is_list", 1, 1, Direct, General, VALUE | HANDLER | BOOL),
    spec(b"array_key_exists", 2, 2, Fast(ArrayKeyExists), Shape::KeyExists, VALUE | PURE | BOOL),
    spec(b"array_key_first", 1, 1, Fast(ArrayKeyFirst), General, VALUE | PURE),
    spec(b"array_key_last", 1, 1, Fast(ArrayKeyLast), General, VALUE | PURE),
    spec(b"array_keys", 1, 3, Fast(ArrayKeys), General, VALUE | PURE),
    spec(b"array_last", 1, 1, Fast(ArrayLast), General, VALUE | REPLAY),
    spec(b"array_merge", 0, 1, Fast(ArrayMerge), General, VALUE | VARIADIC | REPLAY),
    spec(b"array_merge_recursive", 0, 1, Direct, General, VALUE | VARIADIC | HANDLER),
    spec(b"array_pad", 3, 3, Fast(ArrayPad), General, VALUE | REPLAY),
    spec(b"array_product", 1, 1, Direct, General, VALUE | HANDLER | SCALAR),
    spec(b"array_replace", 1, 2, Direct, General, VALUE | VARIADIC | HANDLER),
    spec(b"array_replace_recursive", 1, 2, Direct, General, VALUE | VARIADIC | HANDLER),
    spec(b"array_reverse", 1, 2, Direct, General, VALUE | HANDLER),
    spec(b"array_search", 2, 3, Fast(ArraySearch), General, VALUE | REPLAY),
    spec(b"array_slice", 2, 4, Direct, General, VALUE | HANDLER),
    spec(b"array_sum", 1, 1, Direct, General, VALUE | HANDLER | SCALAR),
    spec(b"array_values", 1, 1, Fast(ArrayValues), General, VALUE | PURE),
    spec(b"base64_decode", 1, 2, Direct, General, VALUE | HANDLER),
    spec(b"base64_encode", 1, 1, Direct, General, VALUE | HANDLER),
    spec(b"basename", 1, 2, Direct, General, VALUE | HANDLER),
    spec(b"bin2hex", 1, 1, Direct, General, VALUE | HANDLER),
    spec(b"bindec", 1, 1, Direct, General, VALUE | HANDLER | SCALAR),
    spec(b"boolval", 1, 1, Direct, General, VALUE | HANDLER | BOOL),
    spec(b"ceil", 1, 1, Direct, General, VALUE | HANDLER | SCALAR),
    spec(b"chr", 1, 1, Direct, General, VALUE | HANDLER),
    spec(b"class_exists", 1, 2, Fast(ClassExists), General, VALUE | BOOL | REPLAY),
    spec(b"count", 1, 2, Fast(Count), General, VALUE | PURE | NO_ALLOC | INT),
    spec(b"crc32", 1, 1, Direct, General, VALUE | HANDLER | INT),
    spec(b"ctype_alnum", 1, 1, Direct, General, VALUE | HANDLER | BOOL),
    spec(b"ctype_alpha", 1, 1, Direct, General, VALUE | HANDLER | BOOL),
    spec(b"ctype_cntrl", 1, 1, Direct, General, VALUE | HANDLER | BOOL),
    spec(b"ctype_digit", 1, 1, Direct, General, VALUE | HANDLER | BOOL),
    spec(b"ctype_graph", 1, 1, Direct, General, VALUE | HANDLER | BOOL),
    spec(b"ctype_lower", 1, 1, Direct, General, VALUE | HANDLER | BOOL),
    spec(b"ctype_print", 1, 1, Direct, General, VALUE | HANDLER | BOOL),
    spec(b"ctype_punct", 1, 1, Direct, General, VALUE | HANDLER | BOOL),
    spec(b"ctype_space", 1, 1, Direct, General, VALUE | HANDLER | BOOL),
    spec(b"ctype_upper", 1, 1, Direct, General, VALUE | HANDLER | BOOL),
    spec(b"ctype_xdigit", 1, 1, Direct, General, VALUE | HANDLER | BOOL),
    spec(b"decbin", 1, 1, Direct, General, VALUE | HANDLER),
    spec(b"dechex", 1, 1, Direct, General, VALUE | HANDLER),
    spec(b"decoct", 1, 1, Direct, General, VALUE | HANDLER),
    spec(b"dirname", 1, 2, Direct, General, VALUE | HANDLER),
    spec(b"explode", 2, 3, Fast(Explode), General, VALUE | PURE),
    spec(b"floatval", 1, 1, Direct, General, VALUE | HANDLER | SCALAR),
    spec(b"floor", 1, 1, Direct, General, VALUE | HANDLER | SCALAR),
    spec(b"function_exists", 1, 1, Fast(FunctionExists), General, VALUE | BOOL | REPLAY),
    spec(b"get_class", 0, 1, Fast(GetClass), General, VALUE | REPLAY),
    spec(b"get_debug_type", 1, 1, Direct, General, VALUE | HANDLER),
    spec(b"gettype", 1, 1, Direct, General, VALUE | HANDLER),
    spec(b"hex2bin", 1, 1, Direct, General, VALUE | HANDLER),
    spec(b"hexdec", 1, 1, Direct, General, VALUE | HANDLER | SCALAR),
    spec(b"html_entity_decode", 1, 3, Direct, General, VALUE | HANDLER),
    spec(b"htmlentities", 1, 4, Direct, General, VALUE | HANDLER),
    spec(b"htmlspecialchars", 1, 4, Fast(HtmlSpecialChars), General, VALUE | HANDLER | REPLAY),
    spec(b"http_build_query", 1, 4, Direct, General, VALUE | HANDLER),
    spec(b"implode", 1, 2, Fast(Implode), General, VALUE | PURE),
    spec(b"in_array", 2, 3, Fast(InArray), General, VALUE | BOOL | REPLAY),
    spec(b"intdiv", 2, 2, Fast(Intdiv), General, VALUE | PURE | NO_ALLOC | INT),
    spec(b"interface_exists", 1, 2, Fast(InterfaceExists), General, VALUE | BOOL | REPLAY),
    spec(b"intval", 1, 2, Direct, General, VALUE | HANDLER | INT),
    spec(b"is_a", 2, 3, Fast(IsA), General, VALUE | BOOL | REPLAY),
    spec(b"is_array", 1, 1, Fast(IsArray), General, VALUE | PURE | NO_ALLOC | BOOL),
    spec(b"is_bool", 1, 1, Fast(IsBool), General, VALUE | PURE | NO_ALLOC | BOOL),
    spec(b"is_callable", 1, 3, Fast(IsCallable), General, BOOL | REPLAY),
    spec(b"is_double", 1, 1, Fast(IsDouble), General, VALUE | PURE | NO_ALLOC | BOOL),
    spec(b"is_float", 1, 1, Fast(IsFloat), General, VALUE | PURE | NO_ALLOC | BOOL),
    spec(b"is_int", 1, 1, Fast(IsInt), General, VALUE | PURE | NO_ALLOC | BOOL),
    spec(b"is_integer", 1, 1, Fast(IsInteger), General, VALUE | PURE | NO_ALLOC | BOOL),
    spec(b"is_long", 1, 1, Fast(IsLong), General, VALUE | PURE | NO_ALLOC | BOOL),
    spec(b"is_null", 1, 1, Fast(IsNull), General, VALUE | PURE | NO_ALLOC | BOOL),
    spec(b"is_numeric", 1, 1, Fast(IsNumeric), General, VALUE | PURE | BOOL),
    spec(b"is_object", 1, 1, Fast(IsObject), General, VALUE | PURE | NO_ALLOC | BOOL),
    spec(b"is_scalar", 1, 1, Fast(IsScalar), General, VALUE | PURE | NO_ALLOC | BOOL),
    spec(b"is_string", 1, 1, Fast(IsString), General, VALUE | PURE | NO_ALLOC | BOOL),
    spec(b"is_subclass_of", 2, 3, Fast(IsSubclassOf), General, VALUE | BOOL | REPLAY),
    spec(b"join", 1, 2, Fast(Join), General, VALUE | PURE),
    spec(b"json_decode", 1, 4, Direct, General, VALUE | HANDLER),
    spec(b"json_encode", 1, 3, Direct, General, VALUE | HANDLER),
    spec(b"key_exists", 2, 2, Fast(KeyExists), Shape::KeyExists, VALUE | PURE | BOOL),
    spec(b"lcfirst", 1, 1, Direct, General, VALUE | HANDLER),
    spec(b"ltrim", 1, 2, Fast(Ltrim), General, VALUE | PURE),
    spec(FastBuiltinSpec::MAX_NAME, 1, 2, Direct, General, VALUE | VARIADIC | HANDLER),
    spec(b"mb_check_encoding", 0, 2, Fast(MbCheckEncoding), Shape::Encoding, VALUE | BOOL | REPLAY),
    spec(b"mb_stripos", 2, 4, Direct, General, VALUE | HANDLER | SCALAR),
    spec(b"mb_strlen", 1, 2, Fast(MbStrlen), General, VALUE | HANDLER | INT | REPLAY),
    spec(b"mb_strpos", 2, 4, Direct, General, VALUE | HANDLER | SCALAR),
    spec(b"mb_strripos", 2, 4, Direct, General, VALUE | HANDLER | SCALAR),
    spec(b"mb_strrpos", 2, 4, Direct, General, VALUE | HANDLER | SCALAR),
    spec(b"mb_strtolower", 1, 2, Fast(MbStrtolower), General, VALUE | HANDLER | REPLAY),
    spec(b"mb_strtoupper", 1, 2, Fast(MbStrtoupper), General, VALUE | HANDLER | REPLAY),
    spec(b"mb_substr", 2, 4, Direct, General, VALUE | HANDLER),
    spec(b"md5", 1, 2, Direct, General, VALUE | HANDLER),
    spec(b"method_exists", 2, 2, Fast(MethodExists), General, VALUE | BOOL | REPLAY),
    spec(b"microtime", 0, 1, Fast(Microtime), General, VALUE | HANDLER | REPLAY),
    spec(FastBuiltinSpec::MIN_NAME, 1, 2, Direct, General, VALUE | VARIADIC | HANDLER),
    spec(b"nl2br", 1, 2, Direct, General, VALUE | HANDLER),
    spec(b"number_format", 1, 4, Fast(NumberFormat), General, VALUE | PURE),
    spec(b"octdec", 1, 1, Direct, General, VALUE | HANDLER | SCALAR),
    spec(b"ord", 1, 1, Fast(Ord), General, VALUE | PURE | NO_ALLOC | INT),
    spec(b"parse_url", 1, 2, Direct, General, VALUE | HANDLER),
    spec(b"pathinfo", 1, 2, Direct, General, VALUE | HANDLER),
    spec(b"pow", 2, 2, Direct, General, VALUE | HANDLER),
    spec(b"preg_last_error", 0, 0, Direct, General, VALUE | HANDLER | INT),
    spec(b"preg_last_error_msg", 0, 0, Direct, General, VALUE | HANDLER),
    spec(b"preg_match", 2, 5, Fast(PregMatch), Shape::Captures, SCALAR),
    spec(b"preg_quote", 1, 2, Direct, General, VALUE | HANDLER),
    spec(b"preg_replace", 3, 5, Direct, General, HANDLER),
    spec(b"preg_split", 2, 4, Direct, General, VALUE | HANDLER),
    spec(b"quotemeta", 1, 1, Direct, General, VALUE | HANDLER),
    spec(b"rawurldecode", 1, 1, Fast(Rawurldecode), General, VALUE | HANDLER | PURE),
    spec(b"rawurlencode", 1, 1, Fast(Rawurlencode), General, VALUE | HANDLER | PURE),
    spec(b"round", 1, 3, Direct, General, VALUE | HANDLER | SCALAR),
    spec(b"rtrim", 1, 2, Fast(Rtrim), General, VALUE | PURE),
    spec(b"sha1", 1, 2, Direct, General, VALUE | HANDLER),
    spec(b"sizeof", 1, 2, Fast(Sizeof), General, VALUE | PURE | NO_ALLOC | INT),
    spec(b"spl_object_hash", 1, 1, Direct, General, VALUE | HANDLER),
    spec(b"spl_object_id", 1, 1, Direct, General, VALUE | HANDLER | INT),
    spec(b"sqrt", 1, 1, Direct, General, VALUE | HANDLER | SCALAR),
    spec(b"str_contains", 2, 2, Fast(StrContains), General, VALUE | PURE | NO_ALLOC | BOOL),
    spec(b"str_ends_with", 2, 2, Fast(StrEndsWith), General, VALUE | PURE | NO_ALLOC | BOOL),
    spec(b"str_ireplace", 3, 4, Direct, General, HANDLER),
    spec(b"str_pad", 2, 4, Direct, General, VALUE | HANDLER),
    spec(b"str_replace", 3, 4, Fast(StrReplace), General, PURE | TABLE),
    spec(b"str_starts_with", 2, 2, Fast(StrStartsWith), Shape::StartsWith, VALUE | PURE | NO_ALLOC | BOOL),
    spec(b"strcasecmp", 2, 2, Direct, General, VALUE | HANDLER | INT),
    spec(b"strcmp", 2, 2, Direct, General, VALUE | HANDLER | INT),
    spec(b"strcspn", 2, 4, Fast(Strcspn), Shape::Span { accept: false }, VALUE | HANDLER | PURE | NO_ALLOC | INT),
    spec(b"strip_tags", 1, 2, Direct, General, VALUE | HANDLER),
    spec(b"stripcslashes", 1, 1, Direct, General, VALUE | HANDLER),
    spec(b"stripslashes", 1, 1, Direct, General, VALUE | HANDLER),
    spec(b"strlen", 1, 1, Fast(Strlen), Shape::Length, VALUE | PURE | NO_ALLOC | INT),
    spec(b"strncasecmp", 3, 3, Direct, General, VALUE | HANDLER | INT),
    spec(b"strncmp", 3, 3, Direct, General, VALUE | HANDLER | INT),
    spec(b"strpbrk", 2, 2, Fast(Strpbrk), General, VALUE | PURE | TABLE),
    spec(b"strpos", 2, 3, Fast(Strpos), Shape::Position, VALUE | PURE | NO_ALLOC | SCALAR),
    spec(b"strrev", 1, 1, Direct, General, VALUE | HANDLER),
    spec(b"strrpos", 2, 3, Fast(Strrpos), General, VALUE | PURE | NO_ALLOC | SCALAR),
    spec(b"strspn", 2, 4, Fast(Strspn), Shape::Span { accept: true }, VALUE | HANDLER | PURE | NO_ALLOC | INT),
    spec(b"strtolower", 1, 1, Fast(Strtolower), Shape::Lowercase, VALUE | PURE),
    spec(b"strtoupper", 1, 1, Fast(Strtoupper), General, VALUE | PURE),
    spec(b"strtr", 2, 3, Fast(Strtr), Shape::Translate, VALUE | PURE | TABLE),
    spec(b"strval", 1, 1, Direct, General, VALUE | HANDLER),
    spec(b"substr", 2, 3, Fast(Substr), Shape::Substring, VALUE | PURE),
    spec(b"substr_compare", 3, 5, Fast(SubstrCompare), Shape::Compare, VALUE | PURE | NO_ALLOC | INT),
    spec(b"substr_count", 2, 4, Fast(SubstrCount), General, VALUE | PURE | INT),
    spec(b"substr_replace", 3, 4, Direct, General, VALUE | HANDLER),
    spec(b"time", 0, 0, Direct, General, VALUE | HANDLER | INT),
    spec(b"trim", 1, 2, Fast(Trim), General, VALUE | PURE),
    spec(b"ucfirst", 1, 1, Direct, General, VALUE | HANDLER),
    spec(b"ucwords", 1, 2, Direct, General, VALUE | HANDLER),
    spec(b"urldecode", 1, 1, Fast(Urldecode), General, VALUE | HANDLER | PURE),
    spec(b"urlencode", 1, 1, Fast(Urlencode), General, VALUE | HANDLER | PURE),
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jit::abi;
    use crate::types::mask;
    use crate::zval::Zval;
    use std::mem::MaybeUninit;

    #[test]
    fn names_and_ids_are_unique_and_complete() {
        assert!(!PregMatch.spec().has(REPLAY));
        assert!(!Microtime.spec().has(PURE));
        // Include direct-only functions, which have no numeric ID to enumerate.
        assert_eq!(SPECS.iter().filter(|s| s.has(HANDLER)).count(), 103);
        assert!(SPECS.windows(2).all(|pair| pair[0].name < pair[1].name));
        for spec in SPECS {
            assert!(!spec.name.is_empty() && spec.name.is_ascii());
            assert_eq!(spec.name, spec.name.to_ascii_lowercase());
            assert!(std::ptr::eq(
                FastBuiltinSpec::lookup(spec.name).unwrap(),
                spec
            ));
            let id = FastBuiltin::from_name(spec.name);
            assert_eq!(spec.kind, id.map_or(Direct, Fast), "{spec:?}");
            assert_eq!(
                abi::is_direct_jit_safe_builtin(spec.name),
                spec.has(HANDLER)
            );
        }
        for raw in 0..=u8::MAX {
            match FastBuiltin::from_u8(raw) {
                Some(id) => {
                    assert_eq!(id.spec().kind, Fast(id));
                    assert_eq!(FastBuiltin::from_name(id.spec().name), Some(id));
                }
                None => assert!(FastBuiltinSpec::by_id(raw).is_none()),
            }
        }
        for name in [b"".as_slice(), b"Strlen", b"strlen\0", b"user_function"] {
            assert!(FastBuiltinSpec::lookup(name).is_none());
        }
    }

    #[test]
    fn contracts_match_registered_functions() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        for spec in SPECS {
            if !cfg!(feature = "ext-mbstring") && spec.name.starts_with(b"mb_") {
                assert!(vm.find_function(spec.name).is_none());
                continue;
            }
            let func = vm
                .find_function(spec.name)
                .unwrap_or_else(|| panic!("missing {spec:?}"));
            assert_eq!(func.name.as_bytes(), spec.name, "{spec:?}");
            assert_eq!(func.required as usize, spec.min_args as usize, "{spec:?}");
            assert_eq!(func.params.len(), spec.max_args as usize, "{spec:?}");
            assert_eq!(func.is_variadic(), spec.has(VARIADIC), "{spec:?}");
            assert_eq!(
                func.params.iter().all(|p| !p.by_ref),
                spec.has(VALUE),
                "{spec:?}"
            );
            assert_eq!(
                func.fast_builtin().map_or(Direct, Fast),
                spec.kind,
                "{spec:?}"
            );
            assert!(
                std::ptr::eq(FastBuiltinSpec::resolve(&vm, &func).unwrap(), spec),
                "{spec:?}"
            );
            let ret = func.ret_type.as_ref().unwrap();
            let scalar = mask::BOOL | mask::LONG | mask::DOUBLE | mask::NULL;
            assert_eq!(
                spec.has(SCALAR),
                ret.classes.is_empty() && ret.mask & !scalar == 0,
                "{spec:?}"
            );
            assert_eq!(spec.has(INT), ret.mask == mask::LONG, "{spec:?}");
            assert_eq!(spec.has(BOOL), ret.mask == mask::BOOL, "{spec:?}");
            assert!(spec.min_args <= spec.max_args);
            for n in 0..=MAX_INPUTS + 1 {
                let accepts =
                    n >= func.required as usize && (func.is_variadic() || n <= func.params.len());
                assert_eq!(spec.accepts_arity(n), accepts, "{spec:?} / {n}");
                assert_eq!(
                    spec.accepts_inputs(n),
                    accepts && (1..=MAX_INPUTS).contains(&n),
                    "{spec:?} / {n}"
                );
            }
        }
    }

    #[test]
    fn string_bridges_use_the_planned_register_layout() {
        // Width includes omitted inputs padded with null, but not the output.
        for (id, accepted, width) in [
            (Strtolower, 1..=1, 3),
            (StrStartsWith, 2..=2, 3),
            (Strtr, 3..=3, 3),
            (Strpos, 2..=3, 3),
            (Substr, 2..=3, 3),
            (SubstrCompare, 3..=5, 5),
        ] {
            for argc in 0..=MAX_INPUTS + 1 {
                let layout = abi::string_bridge(id.spec(), argc);
                assert_eq!(
                    layout.map(|(n, _)| n),
                    accepted.contains(&argc).then_some(width),
                    "{id:?} / {argc}"
                );
            }
        }
        assert!(Strtr.spec().accepts_inputs(2));
    }

    #[test]
    fn planned_ids_match_borrowed_execution_and_preserve_misses() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        let text = Zval::str("Abc");
        let needle = Zval::str("b");
        let one = Zval::Long(1);
        let array = Zval::arr(crate::array::ZArray::from_list(vec![text.clone()]));
        let samples: &[&[&Zval]] = &[
            &[&text],
            &[&array],
            &[&one],
            &[&text, &needle],
            &[&text, &one],
            &[&one, &one],
            &[&array, &array],
            &[&text, &needle, &one],
            &[&text, &needle, &text],
            &[&text, &needle, &one, &one],
            &[&text, &needle, &one, &one, &Zval::Bool(true)],
        ];
        for spec in SPECS {
            let Fast(id) = spec.kind else { continue };
            let Some(func) = vm.find_function(spec.name) else {
                continue;
            };
            let plan = FastBuiltinSpec::resolve(&vm, &func).unwrap();
            assert!(std::ptr::eq(spec, plan));
            for &args in samples {
                if !plan.accepts_inputs(args.len()) || !func.accepts_positional_values(args.len()) {
                    continue;
                }
                let expected = vm.eval_fast_fused_builtin(id, args);
                let mut out = MaybeUninit::new(Zval::Long(-99));
                // SAFETY: the argument borrows and disjoint scratch slot stay
                // live for the call. The initialized sentinel owns no memory.
                let status = unsafe {
                    abi::jit_eval_fast_builtin(
                        &vm,
                        id as usize,
                        args.len(),
                        args.as_ptr(),
                        &mut out,
                    )
                };
                assert_eq!(
                    status,
                    usize::from(expected.is_some()),
                    "{spec:?} / {args:?}"
                );
                // SAFETY: success writes a value, a miss preserves the sentinel.
                let actual = unsafe { out.assume_init() };
                if let Some(expected) = expected {
                    assert!(
                        crate::vm::ops::is_identical(&mut vm, &actual, &expected),
                        "{spec:?} / {args:?}"
                    );
                } else {
                    assert!(matches!(actual, Zval::Long(-99)), "{spec:?} / {args:?}");
                }
            }
        }
    }

    #[test]
    fn direct_plans_commit_only_supported_argument_shapes() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        for (name, values, expected) in [
            (
                "min",
                vec![Zval::Long(-3), Zval::Long(5)],
                Some(Zval::Long(-3)),
            ),
            (
                "max",
                vec![Zval::Long(-3), Zval::Long(5)],
                Some(Zval::Long(5)),
            ),
            ("strrev", vec![Zval::str("ab")], Some(Zval::str("ba"))),
            ("strrev", vec![Zval::Long(12)], None),
        ] {
            let func = vm.find_function(name.as_bytes()).unwrap();
            let plan = FastBuiltinSpec::resolve(&vm, &func).unwrap();
            assert_eq!(plan.kind, Direct);
            assert!(plan.accepts_inputs(values.len()));
            let args: Vec<_> = values.iter().collect();
            let mut out = Zval::Undef;
            // SAFETY: arguments are live for the call, with disjoint output.
            let status = unsafe {
                abi::jit_call_builtin_direct(&mut vm, &func, args.len(), args.as_ptr(), &mut out)
            };
            assert_eq!(status, usize::from(expected.is_some()), "{name}");
            if let Some(expected) = expected {
                assert!(crate::vm::ops::is_identical(&mut vm, &out, &expected));
            } else {
                assert!(out.is_undef());
            }
        }
    }

    #[test]
    fn emitted_string_calls_and_direct_handler_match_php() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        vm.capture_output();
        // A long prefix reaches the bridge after the inline comparison.
        // The final call must replay conversion from the original arguments.
        let source = r#"
            namespace Probe;
            function checks($s, $needle, $a, $b) {
                static $n = 0;
                ++$n;
                $lower = strtolower($s);
                $prefix = str_starts_with($s, $needle);
                $translated = strtr($s, $a, $b);
                $pos = strpos($s, $needle);
                $sub = substr($s, -3);
                $cmp = substr_compare($s, $needle, 0, null, true);
                $span = strspn($s, 'Ax');
                $stop = strcspn($s, '!');
                $rev = strrev($s);
                return [$lower, $prefix, $translated, $pos, $sub, $cmp, $span, $stop, $rev];
            }
            $long = str_repeat('x', 70);
            for ($i = 0; $i < 80; ++$i) {
                $v = checks('AxB!', 'Ax', 'A', 'Z');
                $w = checks($long.'!', $long, 'x', 'y');
            }
            echo json_encode($v), '|', (int)$w[1], '|', $w[6], '|', $w[7], '|', checks(123, '12', '1', 'x')[2];
        "#;
        assert_eq!(vm.run_direct(source), 0);
        assert_eq!(
            vm.take_output(),
            br#"["axb!",true,"ZxB!",0,"xB!",1,2,3,"!BxA"]|1|70|70|x23"#
        );
        let func = vm.find_function(br"probe\checks").unwrap();
        assert!(
            func.op_array()
                .unwrap()
                .jit()
                .fast_method_entry(None)
                .is_some()
        );
    }
}
