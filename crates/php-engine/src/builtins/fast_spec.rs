//! Contracts for guarded builtin calls. The VM owns the numeric FastBuiltin
//! IDs. Direct handlers without a fused evaluator have no numeric ID.
//! All paths still require bundled identity and the call site's value guards.

#![forbid(unsafe_code)]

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

/// Select one evaluator before staging arguments. A query needs no VM state.
/// This is narrower than PURE for transforms and also includes strict searches,
/// which may read through a reference in the array.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum VmDispatch {
    Direct,
    Captures,
    Query(Query),
    Short(Short),
    Other(Other),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Query {
    Length,
    Count,
    KeyExists,
    StrictSearch { return_key: bool },
    Position { reverse: bool },
    Contains,
    StartsWith,
    EndsWith,
    Predicate,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Short {
    Utf8 { check: bool },
    GetClass,
    Lowercase,
    Uppercase,
    Trim { left: bool, right: bool },
    Replace,
    ArrayKeys,
    ArrayValues,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Other {
    NumberFormat,
    Microtime,
    Span { accept: bool },
    SubstrCount,
    SubstrCompare,
    Ord,
    Substr,
    HtmlSpecialChars,
    ArrayMerge,
    ArrayKeyFirst,
    ArrayKeyLast,
    Explode,
    Implode,
    FunctionExists,
    IsCallable,
    ClassExists { interface: bool },
    MethodExists,
    UrlDecode { plus: bool },
    UrlEncode { raw: bool },
    ArrayFirst,
    ArrayLast,
    InstanceOf { allow_same: bool },
    Intdiv,
    Strtr,
    Strpbrk,
    MbCase { upper: bool },
    ArrayPad,
    IsNumeric,
}

#[derive(Debug)]
pub(crate) struct FastBuiltinSpec {
    pub(crate) name: &'static [u8],
    pub(crate) min_args: u8,
    /// Declared parameter count, including the descriptor for a variadic tail.
    pub(crate) max_args: u8,
    pub(crate) kind: FastBuiltinKind,
    pub(crate) shape: Shape,
    pub(crate) dispatch: VmDispatch,
    // A guarded VM evaluation can implement a subset of the PHP signature.
    fused_min: u8,
    fused_max: u8,
    flags: u16,
}

/// Borrowed arguments staged by the VM or passed to a method bridge.
pub(crate) const MAX_INPUTS: usize = 5;

/// Size the contiguous string-handler scratch buffer at compile time.
pub(crate) const MAX_STRING_INPUTS: usize = {
    let mut max = 0;
    let mut i = 0;
    while i < SPECS.len() {
        let row = &SPECS[i];
        if row.has(STRING) && row.max_args > max {
            max = row.max_args;
        }
        i += 1;
    }
    max as usize
};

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

    pub(crate) const STRING_QUERY: u16 = 1 << 10;

    /// Capture the narrower argument range in the row, including cases such
    /// as array_merge whose PHP signature is variadic.
    const fn fused(mut self, min: u8, max: u8) -> Self {
        assert!(min >= self.min_args && min <= max);
        assert!(max <= self.max_args || self.has(Self::VARIADIC));
        self.fused_min = min;
        self.fused_max = max;
        self
    }

    #[inline(always)]
    pub(crate) const fn accepts_fused(&self, argc: usize) -> bool {
        argc >= self.fused_min as usize && argc <= self.fused_max as usize
    }

    #[inline]
    pub(crate) fn accepts_captures(&self, argc: usize) -> bool {
        self.shape == Shape::Captures && argc > self.min_args as usize && self.accepts_arity(argc)
    }

    #[inline]
    pub(crate) fn has_string_handler(func: &FuncRef) -> bool {
        func.flags & acc::FAST_STRING_QUERY != 0
    }

    /// The encoder reserves three bytes per input byte before truncation.
    /// Only these exact, pure unary operations may borrow a scalar bucket.
    #[inline]
    pub(crate) const fn unary_scalar_bound(&self, len: usize) -> Option<usize> {
        match self.dispatch {
            VmDispatch::Query(Query::Length | Query::Predicate) => Some(0),
            VmDispatch::Short(Short::Lowercase | Short::Uppercase | Short::Trim { .. })
            | VmDispatch::Other(Other::UrlDecode { .. }) => Some(len),
            VmDispatch::Other(Other::UrlEncode { .. }) => Some(len.saturating_mul(3)),
            _ => None,
        }
    }

    pub(crate) const fn split_consumer(&self) -> bool {
        matches!(
            self.dispatch,
            VmDispatch::Query(Query::Length) | VmDispatch::Other(Other::UrlDecode { .. })
        )
    }

    /// Registration checks the actual string handler. Keep that identity
    /// guard even for names with a cached numeric ID.
    #[inline]
    pub(crate) fn string_query(
        func: &FuncRef,
        id: Option<FastBuiltin>,
        argc: usize,
    ) -> Option<&'static Self> {
        if !Self::has_string_handler(func) {
            return None;
        }
        let spec = match id {
            Some(id) => id.spec(),
            None => direct_string_query(func.name.as_bytes())?,
        };
        (spec.has(Self::STRING_QUERY) && spec.accepts_arity(argc)).then_some(spec)
    }

    /// A clean PCRE miss can skip the callback, but never treat the general
    /// handler as frameless or replayable.
    #[inline]
    pub(crate) fn can_probe_replacement(func: &FuncRef, argc: usize) -> bool {
        REPLACE_CALLBACK.accepts_arity(argc)
            && func.builtin_handler().is_some_and(|handler| {
                std::ptr::fn_addr_eq(
                    handler,
                    crate::builtins::pcre::preg_replace_callback as crate::func::BuiltinFn,
                )
            })
    }

    #[inline]
    pub(crate) fn checked_id(vm: &Vm<'_>, func: &FuncRef, argc: usize) -> Option<FastBuiltin> {
        let id = func.fast_builtin()?;
        (Self::eligible(func)
            && vm.bundled_function_semantics(func)
            && id.spec().accepts_fused(argc)
            && func.accepts_positional_values(argc))
        .then_some(id)
    }

    #[inline]
    pub(crate) fn eligible(func: &FuncRef) -> bool {
        func.flags & (acc::DEPRECATED | acc::NODISCARD | acc::ABSTRACT) == 0
    }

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
        if func.scope.is_some() || !Self::eligible(func) || !vm.bundled_function_semantics(func) {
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
            assert!(!matches!(SPECS[i].dispatch, VmDispatch::Direct));
            assert!(SPECS[i].fused_max as usize <= MAX_INPUTS);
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
const STRING: u16 = FastBuiltinSpec::STRING_QUERY;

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
        dispatch: VmDispatch::Direct,
        // Direct handlers have no fused argument range.
        fused_min: 1,
        fused_max: 0,
        flags,
    }
}

const fn fast(
    name: &'static [u8],
    min: u8,
    max: u8,
    id: FastBuiltin,
    dispatch: VmDispatch,
    flags: u16,
) -> FastBuiltinSpec {
    // Derive the specialized ABI layout from the operation, including the
    // polarity of a span. The reverse position query uses the general ABI.
    let shape = match dispatch {
        VmDispatch::Captures => Shape::Captures,
        VmDispatch::Query(Query::Length) => Shape::Length,
        VmDispatch::Query(Query::KeyExists) => Shape::KeyExists,
        VmDispatch::Query(Query::StartsWith) => Shape::StartsWith,
        VmDispatch::Query(Query::Position { reverse: false }) => Shape::Position,
        VmDispatch::Short(Short::Utf8 { check: true }) => Shape::Encoding,
        VmDispatch::Short(Short::Lowercase) => Shape::Lowercase,
        VmDispatch::Other(Other::Span { accept }) => Shape::Span { accept },
        VmDispatch::Other(Other::Substr) => Shape::Substring,
        VmDispatch::Other(Other::SubstrCompare) => Shape::Compare,
        VmDispatch::Other(Other::Strtr) => Shape::Translate,
        _ => General,
    };
    FastBuiltinSpec {
        dispatch,
        fused_min: min,
        fused_max: max,
        ..spec(name, min, max, Fast(id), shape, flags)
    }
}

// These registered string handlers have no numeric ID. Generate a fixed
// byte-pattern match from their rows so no VM call searches the registry.
macro_rules! direct_strings {
    ($($row:ident => ($name:literal, $min:literal, $max:literal, $flags:expr)),+ $(,)?) => {
        $(const $row: FastBuiltinSpec = spec($name, $min, $max, Direct, General, $flags | STRING);)+
        fn direct_string_query(name: &[u8]) -> Option<&'static FastBuiltinSpec> {
            match name {
                $($name => Some(&$row),)+
                _ => None,
            }
        }
    };
}

direct_strings! {
    PARSE_URL => (b"parse_url", 1, 2, VALUE | HANDLER),
    STR_REPEAT => (b"str_repeat", 2, 2, VALUE),
    STRIPOS => (b"stripos", 2, 3, VALUE | SCALAR),
    STRRIPOS => (b"strripos", 2, 3, VALUE | SCALAR),
    SUBSTR_REPLACE => (b"substr_replace", 3, 4, VALUE | HANDLER),
}
const REPLACE_CALLBACK: FastBuiltinSpec = spec(b"preg_replace_callback", 3, 6, Direct, General, 0);

use VmDispatch::{Other as Eval, Query as Borrowed, Short as Exact};

// Keep aliases separate: they have their own cached function and ABI identity.
#[rustfmt::skip]
static SPECS: &[FastBuiltinSpec] = &[
    spec(b"abs", 1, 1, Direct, General, VALUE | HANDLER | SCALAR),
    spec(b"addcslashes", 2, 2, Direct, General, VALUE | HANDLER),
    spec(b"addslashes", 1, 1, Direct, General, VALUE | HANDLER),
    spec(b"array_change_key_case", 1, 2, Direct, General, VALUE | HANDLER),
    spec(b"array_count_values", 1, 1, Direct, General, VALUE | HANDLER),
    spec(b"array_diff_key", 1, 2, Direct, General, VALUE | VARIADIC | HANDLER),
    fast(b"array_first", 1, 1, ArrayFirst, Eval(Other::ArrayFirst), VALUE | REPLAY),
    spec(b"array_flip", 1, 1, Direct, General, VALUE | HANDLER),
    spec(b"array_intersect_key", 1, 2, Direct, General, VALUE | VARIADIC | HANDLER),
    spec(b"array_is_list", 1, 1, Direct, General, VALUE | HANDLER | BOOL),
    fast(b"array_key_exists", 2, 2, ArrayKeyExists, Borrowed(Query::KeyExists), VALUE | PURE | BOOL),
    fast(b"array_key_first", 1, 1, ArrayKeyFirst, Eval(Other::ArrayKeyFirst), VALUE | PURE),
    fast(b"array_key_last", 1, 1, ArrayKeyLast, Eval(Other::ArrayKeyLast), VALUE | PURE),
    fast(b"array_keys", 1, 3, ArrayKeys, Exact(Short::ArrayKeys), VALUE | PURE).fused(1, 1),
    fast(b"array_last", 1, 1, ArrayLast, Eval(Other::ArrayLast), VALUE | REPLAY),
    fast(b"array_merge", 0, 1, ArrayMerge, Eval(Other::ArrayMerge), VALUE | VARIADIC | REPLAY).fused(2, 2),
    spec(b"array_merge_recursive", 0, 1, Direct, General, VALUE | VARIADIC | HANDLER),
    fast(b"array_pad", 3, 3, ArrayPad, Eval(Other::ArrayPad), VALUE | REPLAY),
    spec(b"array_product", 1, 1, Direct, General, VALUE | HANDLER | SCALAR),
    spec(b"array_replace", 1, 2, Direct, General, VALUE | VARIADIC | HANDLER),
    spec(b"array_replace_recursive", 1, 2, Direct, General, VALUE | VARIADIC | HANDLER),
    spec(b"array_reverse", 1, 2, Direct, General, VALUE | HANDLER),
    fast(b"array_search", 2, 3, ArraySearch, Borrowed(Query::StrictSearch { return_key: true }), VALUE | REPLAY).fused(3, 3),
    spec(b"array_slice", 2, 4, Direct, General, VALUE | HANDLER),
    spec(b"array_sum", 1, 1, Direct, General, VALUE | HANDLER | SCALAR),
    fast(b"array_values", 1, 1, ArrayValues, Exact(Short::ArrayValues), VALUE | PURE),
    spec(b"base64_decode", 1, 2, Direct, General, VALUE | HANDLER),
    spec(b"base64_encode", 1, 1, Direct, General, VALUE | HANDLER),
    spec(b"basename", 1, 2, Direct, General, VALUE | HANDLER),
    spec(b"bin2hex", 1, 1, Direct, General, VALUE | HANDLER),
    spec(b"bindec", 1, 1, Direct, General, VALUE | HANDLER | SCALAR),
    spec(b"boolval", 1, 1, Direct, General, VALUE | HANDLER | BOOL),
    spec(b"ceil", 1, 1, Direct, General, VALUE | HANDLER | SCALAR),
    spec(b"chr", 1, 1, Direct, General, VALUE | HANDLER),
    fast(b"class_exists", 1, 2, ClassExists, Eval(Other::ClassExists { interface: false }), VALUE | BOOL | REPLAY),
    fast(b"count", 1, 2, Count, Borrowed(Query::Count), VALUE | PURE | NO_ALLOC | INT).fused(1, 1),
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
    fast(b"explode", 2, 3, Explode, Eval(Other::Explode), VALUE | PURE),
    spec(b"floatval", 1, 1, Direct, General, VALUE | HANDLER | SCALAR),
    spec(b"floor", 1, 1, Direct, General, VALUE | HANDLER | SCALAR),
    fast(b"function_exists", 1, 1, FunctionExists, Eval(Other::FunctionExists), VALUE | BOOL | REPLAY),
    fast(b"get_class", 0, 1, GetClass, Exact(Short::GetClass), VALUE | REPLAY).fused(1, 1),
    spec(b"get_debug_type", 1, 1, Direct, General, VALUE | HANDLER),
    spec(b"gettype", 1, 1, Direct, General, VALUE | HANDLER),
    spec(b"hex2bin", 1, 1, Direct, General, VALUE | HANDLER),
    spec(b"hexdec", 1, 1, Direct, General, VALUE | HANDLER | SCALAR),
    spec(b"html_entity_decode", 1, 3, Direct, General, VALUE | HANDLER),
    spec(b"htmlentities", 1, 4, Direct, General, VALUE | HANDLER),
    fast(b"htmlspecialchars", 1, 4, HtmlSpecialChars, Eval(Other::HtmlSpecialChars), VALUE | HANDLER | REPLAY),
    spec(b"http_build_query", 1, 4, Direct, General, VALUE | HANDLER),
    fast(b"implode", 1, 2, Implode, Eval(Other::Implode), VALUE | PURE).fused(2, 2),
    fast(b"in_array", 2, 3, InArray, Borrowed(Query::StrictSearch { return_key: false }), VALUE | BOOL | REPLAY).fused(3, 3),
    fast(b"intdiv", 2, 2, Intdiv, Eval(Other::Intdiv), VALUE | PURE | NO_ALLOC | INT),
    fast(b"interface_exists", 1, 2, InterfaceExists, Eval(Other::ClassExists { interface: true }), VALUE | BOOL | REPLAY),
    spec(b"intval", 1, 2, Direct, General, VALUE | HANDLER | INT),
    fast(b"is_a", 2, 3, IsA, Eval(Other::InstanceOf { allow_same: true }), VALUE | BOOL | REPLAY),
    fast(b"is_array", 1, 1, IsArray, Borrowed(Query::Predicate), VALUE | PURE | NO_ALLOC | BOOL),
    fast(b"is_bool", 1, 1, IsBool, Borrowed(Query::Predicate), VALUE | PURE | NO_ALLOC | BOOL),
    fast(b"is_callable", 1, 3, IsCallable, Eval(Other::IsCallable), BOOL | REPLAY).fused(1, 1),
    fast(b"is_double", 1, 1, IsDouble, Borrowed(Query::Predicate), VALUE | PURE | NO_ALLOC | BOOL),
    fast(b"is_float", 1, 1, IsFloat, Borrowed(Query::Predicate), VALUE | PURE | NO_ALLOC | BOOL),
    fast(b"is_int", 1, 1, IsInt, Borrowed(Query::Predicate), VALUE | PURE | NO_ALLOC | BOOL),
    fast(b"is_integer", 1, 1, IsInteger, Borrowed(Query::Predicate), VALUE | PURE | NO_ALLOC | BOOL),
    fast(b"is_long", 1, 1, IsLong, Borrowed(Query::Predicate), VALUE | PURE | NO_ALLOC | BOOL),
    fast(b"is_null", 1, 1, IsNull, Borrowed(Query::Predicate), VALUE | PURE | NO_ALLOC | BOOL),
    fast(b"is_numeric", 1, 1, IsNumeric, Eval(Other::IsNumeric), VALUE | PURE | BOOL),
    fast(b"is_object", 1, 1, IsObject, Borrowed(Query::Predicate), VALUE | PURE | NO_ALLOC | BOOL),
    fast(b"is_scalar", 1, 1, IsScalar, Borrowed(Query::Predicate), VALUE | PURE | NO_ALLOC | BOOL),
    fast(b"is_string", 1, 1, IsString, Borrowed(Query::Predicate), VALUE | PURE | NO_ALLOC | BOOL),
    fast(b"is_subclass_of", 2, 3, IsSubclassOf, Eval(Other::InstanceOf { allow_same: false }), VALUE | BOOL | REPLAY),
    fast(b"join", 1, 2, Join, Eval(Other::Implode), VALUE | PURE).fused(2, 2),
    spec(b"json_decode", 1, 4, Direct, General, VALUE | HANDLER),
    spec(b"json_encode", 1, 3, Direct, General, VALUE | HANDLER),
    fast(b"key_exists", 2, 2, KeyExists, Borrowed(Query::KeyExists), VALUE | PURE | BOOL),
    spec(b"lcfirst", 1, 1, Direct, General, VALUE | HANDLER),
    fast(b"ltrim", 1, 2, Ltrim, Exact(Short::Trim { left: true, right: false }), VALUE | PURE),
    spec(FastBuiltinSpec::MAX_NAME, 1, 2, Direct, General, VALUE | VARIADIC | HANDLER),
    fast(b"mb_check_encoding", 0, 2, MbCheckEncoding, Exact(Short::Utf8 { check: true }), VALUE | BOOL | REPLAY).fused(1, 2),
    spec(b"mb_stripos", 2, 4, Direct, General, VALUE | HANDLER | SCALAR),
    fast(b"mb_strlen", 1, 2, MbStrlen, Exact(Short::Utf8 { check: false }), VALUE | HANDLER | INT | REPLAY),
    spec(b"mb_strpos", 2, 4, Direct, General, VALUE | HANDLER | SCALAR),
    spec(b"mb_strripos", 2, 4, Direct, General, VALUE | HANDLER | SCALAR),
    spec(b"mb_strrpos", 2, 4, Direct, General, VALUE | HANDLER | SCALAR),
    fast(b"mb_strtolower", 1, 2, MbStrtolower, Eval(Other::MbCase { upper: false }), VALUE | HANDLER | REPLAY),
    fast(b"mb_strtoupper", 1, 2, MbStrtoupper, Eval(Other::MbCase { upper: true }), VALUE | HANDLER | REPLAY),
    spec(b"mb_substr", 2, 4, Direct, General, VALUE | HANDLER),
    spec(b"md5", 1, 2, Direct, General, VALUE | HANDLER),
    fast(b"method_exists", 2, 2, MethodExists, Eval(Other::MethodExists), VALUE | BOOL | REPLAY),
    fast(b"microtime", 0, 1, Microtime, Eval(Other::Microtime), VALUE | HANDLER | REPLAY).fused(1, 1),
    spec(FastBuiltinSpec::MIN_NAME, 1, 2, Direct, General, VALUE | VARIADIC | HANDLER),
    spec(b"nl2br", 1, 2, Direct, General, VALUE | HANDLER),
    fast(b"number_format", 1, 4, NumberFormat, Eval(Other::NumberFormat), VALUE | PURE),
    spec(b"octdec", 1, 1, Direct, General, VALUE | HANDLER | SCALAR),
    fast(b"ord", 1, 1, Ord, Eval(Other::Ord), VALUE | PURE | NO_ALLOC | INT),
    PARSE_URL,
    spec(b"pathinfo", 1, 2, Direct, General, VALUE | HANDLER),
    spec(b"pow", 2, 2, Direct, General, VALUE | HANDLER),
    spec(b"preg_last_error", 0, 0, Direct, General, VALUE | HANDLER | INT),
    spec(b"preg_last_error_msg", 0, 0, Direct, General, VALUE | HANDLER),
    fast(b"preg_match", 2, 5, PregMatch, VmDispatch::Captures, SCALAR).fused(2, 2),
    spec(b"preg_quote", 1, 2, Direct, General, VALUE | HANDLER),
    spec(b"preg_replace", 3, 5, Direct, General, HANDLER),
    REPLACE_CALLBACK,
    spec(b"preg_split", 2, 4, Direct, General, VALUE | HANDLER),
    spec(b"quotemeta", 1, 1, Direct, General, VALUE | HANDLER),
    fast(b"rawurldecode", 1, 1, Rawurldecode, Eval(Other::UrlDecode { plus: false }), VALUE | HANDLER | PURE),
    fast(b"rawurlencode", 1, 1, Rawurlencode, Eval(Other::UrlEncode { raw: true }), VALUE | HANDLER | PURE),
    spec(b"round", 1, 3, Direct, General, VALUE | HANDLER | SCALAR),
    fast(b"rtrim", 1, 2, Rtrim, Exact(Short::Trim { left: false, right: true }), VALUE | PURE),
    spec(b"sha1", 1, 2, Direct, General, VALUE | HANDLER),
    fast(b"sizeof", 1, 2, Sizeof, Borrowed(Query::Count), VALUE | PURE | NO_ALLOC | INT).fused(1, 1),
    spec(b"spl_object_hash", 1, 1, Direct, General, VALUE | HANDLER),
    spec(b"spl_object_id", 1, 1, Direct, General, VALUE | HANDLER | INT),
    spec(b"sqrt", 1, 1, Direct, General, VALUE | HANDLER | SCALAR),
    fast(b"str_contains", 2, 2, StrContains, Borrowed(Query::Contains), VALUE | PURE | NO_ALLOC | BOOL | STRING),
    fast(b"str_ends_with", 2, 2, StrEndsWith, Borrowed(Query::EndsWith), VALUE | PURE | NO_ALLOC | BOOL | STRING),
    spec(b"str_ireplace", 3, 4, Direct, General, HANDLER),
    spec(b"str_pad", 2, 4, Direct, General, VALUE | HANDLER),
    STR_REPEAT,
    fast(b"str_replace", 3, 4, StrReplace, Exact(Short::Replace), PURE | TABLE).fused(3, 3),
    fast(b"str_starts_with", 2, 2, StrStartsWith, Borrowed(Query::StartsWith), VALUE | PURE | NO_ALLOC | BOOL | STRING),
    spec(b"strcasecmp", 2, 2, Direct, General, VALUE | HANDLER | INT),
    spec(b"strcmp", 2, 2, Direct, General, VALUE | HANDLER | INT),
    fast(b"strcspn", 2, 4, Strcspn, Eval(Other::Span { accept: false }), VALUE | HANDLER | PURE | NO_ALLOC | INT | STRING),
    spec(b"strip_tags", 1, 2, Direct, General, VALUE | HANDLER),
    spec(b"stripcslashes", 1, 1, Direct, General, VALUE | HANDLER),
    STRIPOS,
    spec(b"stripslashes", 1, 1, Direct, General, VALUE | HANDLER),
    fast(b"strlen", 1, 1, Strlen, Borrowed(Query::Length), VALUE | PURE | NO_ALLOC | INT),
    spec(b"strncasecmp", 3, 3, Direct, General, VALUE | HANDLER | INT),
    spec(b"strncmp", 3, 3, Direct, General, VALUE | HANDLER | INT),
    fast(b"strpbrk", 2, 2, Strpbrk, Eval(Other::Strpbrk), VALUE | PURE | TABLE),
    fast(b"strpos", 2, 3, Strpos, Borrowed(Query::Position { reverse: false }), VALUE | PURE | NO_ALLOC | SCALAR | STRING),
    spec(b"strrev", 1, 1, Direct, General, VALUE | HANDLER),
    STRRIPOS,
    fast(b"strrpos", 2, 3, Strrpos, Borrowed(Query::Position { reverse: true }), VALUE | PURE | NO_ALLOC | SCALAR | STRING),
    fast(b"strspn", 2, 4, Strspn, Eval(Other::Span { accept: true }), VALUE | HANDLER | PURE | NO_ALLOC | INT | STRING),
    fast(b"strtolower", 1, 1, Strtolower, Exact(Short::Lowercase), VALUE | PURE),
    fast(b"strtoupper", 1, 1, Strtoupper, Exact(Short::Uppercase), VALUE | PURE),
    fast(b"strtr", 2, 3, Strtr, Eval(Other::Strtr), VALUE | PURE | TABLE),
    spec(b"strval", 1, 1, Direct, General, VALUE | HANDLER),
    fast(b"substr", 2, 3, Substr, Eval(Other::Substr), VALUE | PURE),
    fast(b"substr_compare", 3, 5, SubstrCompare, Eval(Other::SubstrCompare), VALUE | PURE | NO_ALLOC | INT),
    fast(b"substr_count", 2, 4, SubstrCount, Eval(Other::SubstrCount), VALUE | PURE | INT),
    SUBSTR_REPLACE,
    spec(b"time", 0, 0, Direct, General, VALUE | HANDLER | INT),
    fast(b"trim", 1, 2, Trim, Exact(Short::Trim { left: true, right: true }), VALUE | PURE),
    spec(b"ucfirst", 1, 1, Direct, General, VALUE | HANDLER),
    spec(b"ucwords", 1, 2, Direct, General, VALUE | HANDLER),
    fast(b"urldecode", 1, 1, Urldecode, Eval(Other::UrlDecode { plus: true }), VALUE | HANDLER | PURE),
    fast(b"urlencode", 1, 1, Urlencode, Eval(Other::UrlEncode { raw: false }), VALUE | HANDLER | PURE),
];

#[cfg(all(
    test,
    not(target_os = "wasi"),
    any(target_arch = "aarch64", target_arch = "x86_64")
))]
mod tests {
    use super::*;
    use crate::jit::abi;
    use crate::types::mask;
    use crate::vm::calls_fast;
    use crate::zval::Zval;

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
            let plan = FastBuiltinSpec::resolve(&vm, &func);
            if spec.kind == Direct && !spec.has(HANDLER) {
                assert!(plan.is_none(), "{spec:?}");
            } else {
                assert!(std::ptr::eq(plan.unwrap(), spec), "{spec:?}");
            }
            assert_eq!(
                func.flags & acc::FAST_STRING_QUERY != 0,
                spec.has(STRING),
                "{spec:?}"
            );
            assert_eq!(
                FastBuiltinSpec::can_probe_replacement(&func, 3),
                spec.name == REPLACE_CALLBACK.name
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
    fn planned_ids_match_adjacent_and_prepared_queries() {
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
            &[&text, &array],
            &[&text, &array, &Zval::Bool(true)],
            &[&text, &array, &Zval::Bool(false)],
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
                let values: Vec<_> = args.iter().map(|v| (*v).clone()).collect();
                let (adjacent, prepared) = calls_fast::probe_queries(&vm, &func, &values);
                let query = matches!(plan.dispatch, Borrowed(_));
                assert_eq!(
                    adjacent.is_some(),
                    query && expected.is_some(),
                    "{spec:?} / {args:?}"
                );
                assert_eq!(
                    prepared.is_some(),
                    expected.is_some(),
                    "{spec:?} / {args:?}"
                );
                if let Some(expected) = expected {
                    assert!(plan.accepts_fused(args.len()));
                    for actual in adjacent.iter().chain(prepared.iter()) {
                        assert!(
                            crate::vm::ops::is_identical(&mut vm, actual, &expected),
                            "{spec:?} / {args:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn vm_eligibility_preserves_narrower_shapes_and_bounds() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        for spec in SPECS {
            let Fast(id) = spec.kind else {
                assert!(!(0..=MAX_INPUTS).any(|n| spec.accepts_fused(n)));
                continue;
            };
            assert_eq!(
                matches!(spec.dispatch, Borrowed(Query::Predicate)),
                id.typecheck_mask().is_some()
            );
            if matches!(spec.dispatch, Borrowed(_)) {
                assert!(spec.has(VALUE | REPLAY));
            }
            if calls_fast::unary_scalar_bound(id, 17).is_some() {
                assert!(spec.has(PURE | VALUE) && spec.accepts_fused(1));
                assert!(
                    vm.eval_unary_scalar(id, &Zval::str("a")).is_some(),
                    "{spec:?}"
                );
            }
            for n in 0..=MAX_INPUTS + 1 {
                if spec.accepts_fused(n) {
                    assert!(spec.accepts_inputs(n));
                } else {
                    let args = vec![&Zval::Null; n];
                    assert!(vm.eval_fast_fused_builtin(id, &args).is_none());
                }
            }
        }
        assert_eq!(
            calls_fast::unary_scalar_bound(Urlencode, usize::MAX),
            Some(usize::MAX)
        );
        assert_eq!(calls_fast::unary_scalar_bound(Rawurlencode, 3), Some(9));
        assert_eq!(calls_fast::unary_scalar_bound(Trim, 3), Some(3));
        assert_eq!(calls_fast::unary_scalar_bound(Strlen, 3), Some(0));
        assert_eq!(calls_fast::unary_scalar_bound(IsNumeric, 3), None);
        for (id, arity) in [
            (PregMatch, 2),
            (Count, 1),
            (ArrayMerge, 2),
            (ArraySearch, 3),
            (StrReplace, 3),
        ] {
            for n in 0..=MAX_INPUTS + 1 {
                assert_eq!(id.spec().accepts_fused(n), n == arity, "{id:?} / {n}");
            }
        }
        for n in 0..=MAX_INPUTS + 1 {
            assert_eq!(PregMatch.spec().accepts_captures(n), (3..=5).contains(&n));
        }
        let callback = vm.find_function(REPLACE_CALLBACK.name).unwrap();
        for n in 0..=7 {
            assert_eq!(
                FastBuiltinSpec::can_probe_replacement(&callback, n),
                (3..=6).contains(&n)
            );
        }
    }

    #[test]
    fn string_query_rows_match_live_handlers_and_reject_bad_inputs() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        for spec in SPECS.iter().filter(|s| s.has(STRING)) {
            let func = vm.find_function(spec.name).unwrap();
            let args = match spec.name {
                b"parse_url" => vec![Zval::str("https://example.org/")],
                b"str_repeat" => vec![Zval::str("ab"), Zval::Long(2)],
                b"substr_replace" => vec![Zval::str("abc"), Zval::str("x"), Zval::Long(1)],
                _ => vec![Zval::str("abc"), Zval::str("b")],
            };
            let result = calls_fast::borrowed_string_query(&func, args.iter()).unwrap();
            let (_, prepared) = calls_fast::probe_queries(&vm, &func, &args);
            assert!(
                crate::vm::ops::is_identical(&mut vm, &result, &prepared.unwrap()),
                "{spec:?}"
            );
            assert!(calls_fast::borrowed_string_query(&func, [].iter()).is_none());
            let bad = vec![Zval::Undef; args.len()];
            assert!(calls_fast::borrowed_string_query(&func, bad.iter()).is_none());
            assert!(matches!(
                calls_fast::probe_queries(&vm, &func, &bad),
                (None, None)
            ));
        }
    }

    #[test]
    fn direct_plans_commit_only_supported_argument_shapes() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        for (name, n) in [("min", 2), ("max", 2), ("strrev", 1)] {
            let func = vm.find_function(name.as_bytes()).unwrap();
            let plan = FastBuiltinSpec::resolve(&vm, &func).unwrap();
            assert_eq!(plan.kind, Direct);
            assert!(plan.accepts_inputs(n));
        }
        // Exercise emitted direct bridges through a safe VM entry point,
        // including a type miss that must replay the original conversion.
        vm.capture_output();
        let source = r#"
            function directCalls($a, $b, $s) {
                return [min($a, $b), max($a, $b), strrev($s)];
            }
            for ($i = 0; $i < 80; ++$i) $r = directCalls(-3, 5, "ab");
            echo json_encode($r), "|", directCalls(-3, 5, 12)[2];
        "#;
        assert_eq!(vm.run_direct(source), 0);
        assert_eq!(vm.take_output(), br#"[-3,5,"ba"]|21"#);
        let func = vm.find_function(b"directcalls").unwrap();
        assert!(
            func.op_array()
                .unwrap()
                .jit()
                .fast_method_entry(None)
                .is_some()
        );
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
