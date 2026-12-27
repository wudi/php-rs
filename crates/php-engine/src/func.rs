//! Functions: user op arrays and builtin handlers, with
//! their arginfo.

#![forbid(unsafe_code)]

use std::cell::Cell;
use std::rc::Rc;

use crate::args::Arguments as CallArgs;

use crate::class::ClassId;
use crate::constexpr::CExpr;
use crate::heap_allocation::{FixedHeader, legacy_rc_request};
use crate::opcode::OpArrayRef;
use crate::types::TypeDecl;
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

/// `ACC_*` flags (functions and members).
pub mod acc {
    pub const PUBLIC: u32 = 1 << 0;
    pub const PROTECTED: u32 = 1 << 1;
    pub const PRIVATE: u32 = 1 << 2;
    pub const PPP_MASK: u32 = PUBLIC | PROTECTED | PRIVATE;
    pub const STATIC: u32 = 1 << 3;
    pub const FINAL: u32 = 1 << 4;
    pub const ABSTRACT: u32 = 1 << 5;
    pub const READONLY: u32 = 1 << 6;
    pub const RETURN_REFERENCE: u32 = 1 << 7;
    pub const VARIADIC: u32 = 1 << 8;
    pub const GENERATOR: u32 = 1 << 9;
    pub const CLOSURE: u32 = 1 << 10;
    pub const DEPRECATED: u32 = 1 << 11;
    pub const HAS_RETURN_TYPE: u32 = 1 << 12;
    pub const NODISCARD: u32 = 1 << 13;
    pub const CTOR: u32 = 1 << 14;
    /// property: virtual (hooked without backing store)
    pub const VIRTUAL: u32 = 1 << 15;
    /// asymmetric visibility (set side)
    pub const PUBLIC_SET: u32 = 1 << 16;
    pub const PROTECTED_SET: u32 = 1 << 17;
    pub const PRIVATE_SET: u32 = 1 << 18;
    pub const PPP_SET_MASK: u32 = PUBLIC_SET | PROTECTED_SET | PRIVATE_SET;
    pub const PROMOTED: u32 = 1 << 19;
    /// arrow function / closure declared static
    pub const STATIC_CLOSURE: u32 = 1 << 20;
    /// method copied in from a trait
    pub const TRAIT_CLONE: u32 = 1 << 21;
    /// property redeclared/changed visibility (`ACC_CHANGED`)
    pub const CHANGED: u32 = 1 << 22;
    /// builtin: may be called with a variable number of args beyond arginfo
    pub const USER_ARG_INFO: u32 = 1 << 23;
    /// enum case constant
    pub const CASE: u32 = 1 << 24;
    /// property has hooks
    pub const HAS_HOOKS: u32 = 1 << 25;
    /// `#[\Override]`
    pub const OVERRIDE: u32 = 1 << 26;
    /// returns by reference is implicit/"fake" closures from callables
    pub const FAKE_CLOSURE: u32 = 1 << 27;
    /// abstract via interface (methods only)
    pub const IMPLICIT_ABSTRACT: u32 = 1 << 28;
    /// internal method: `@tentative-return-type` (ACC_TENTATIVE_RETURN_TYPE)
    pub const TENTATIVE_RETURN_TYPE: u32 = 1 << 29;
    /// Bundled string query that can run on exact arguments without a frame.
    pub(crate) const FAST_STRING_QUERY: u32 = 1 << 30;
    /// The owning extension supplies parameter checks for this builtin.
    pub(crate) const CUSTOM_ARGUMENT_CHECK: u32 = 1 << 31;
}

/// A declared attribute (`#[Name(args)]`), arguments as constant exprs.
#[derive(Clone, Debug)]
pub struct AttrDecl {
    pub name: ZStr,
    pub args: Vec<(Option<ZStr>, CExpr)>,
    pub line: u32,
    /// `ATTRIBUTE_STRICT_TYPES`: the attribute was written in a
    /// strict_types file, so `newInstance()` calls its constructor strictly
    pub strict_types: bool,
    /// `attribute.validation_error`: an internal validator's error held
    /// back by `#[\DelayedTargetValidation]`, thrown by `newInstance()`
    pub validation_error: Option<ZStr>,
}

#[derive(Clone, Debug)]
pub struct ParamInfo {
    pub name: ZStr,
    pub ty: Option<TypeDecl>,
    pub by_ref: bool,
    pub variadic: bool,
    /// default value expression (None = required)
    pub default: Option<CExpr>,
    /// source text of the default, for reflection/`__toString`
    pub default_text: Option<String>,
    pub attrs: Vec<AttrDecl>,
    /// constructor promotion flags (acc::PUBLIC... | PROMOTED), 0 if not promoted
    pub promoted: u32,
    /// SEND_PREFER_REF: by reference if possible, else by value
    pub prefer_ref: bool,
}

impl ParamInfo {
    pub fn new(name: &str) -> ParamInfo {
        ParamInfo {
            name: name.into(),
            ty: None,
            by_ref: false,
            variadic: false,
            default: None,
            default_text: None,
            attrs: Vec::new(),
            promoted: 0,
            prefer_ref: false,
        }
    }
}

/// Builtin handler: receives the coerced arguments; `this`/scope come from
/// the current (internal) frame. Errors are raised through the VM.
pub type BuiltinFn = fn(&mut Vm, &mut CallArgs) -> Zval;

pub enum FuncBody {
    User(OpArrayRef),
    Builtin(BuiltinFn),
    Native(&'static crate::extension::native::NativeBinding),
    /// abstract/interface method
    None,
}

impl std::fmt::Debug for FuncBody {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FuncBody::User(_) => write!(f, "User"),
            FuncBody::Builtin(_) => write!(f, "Builtin"),
            FuncBody::Native(_) => write!(f, "Native"),
            FuncBody::None => write!(f, "None"),
        }
    }
}

impl Clone for FuncBody {
    fn clone(&self) -> Self {
        match self {
            FuncBody::User(o) => FuncBody::User(o.clone()),
            FuncBody::Builtin(f) => FuncBody::Builtin(*f),
            FuncBody::Native(binding) => FuncBody::Native(binding),
            FuncBody::None => FuncBody::None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Func {
    /// declared name (original case)
    pub name: ZStr,
    /// declaring class for methods
    pub scope: Option<ClassId>,
    pub flags: u32,
    pub params: Vec<ParamInfo>,
    pub required: u32,
    pub ret_type: Option<TypeDecl>,
    pub body: FuncBody,
    pub attrs: Vec<AttrDecl>,
    pub doc: Option<ZStr>,
    pub line_start: u32,
    pub line_end: u32,
    /// for trait methods: the trait that provided the body
    pub trait_scope: Option<ClassId>,
    /// property hook owner: (property name, is_set)
    pub hook: Option<(ZStr, bool)>,
    /// static variable storage (shared by inherited copies, fresh for trait copies)
    pub statics: crate::vm::closure::Statics,
}

const FUNC_REQUEST: usize = legacy_rc_request(std::alloc::Layout::new::<Func>());

/// The operation identified by a resolved global builtin. This caches only
/// name classification. Argument checks and VM policy still apply at each call.
macro_rules! fast_builtins {
    ($($variant:ident => $name:literal),+ $(,)?) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        #[repr(u8)]
        pub(crate) enum FastBuiltin { $($variant),+ }

        impl FastBuiltin {
            pub(crate) fn from_name(name: &[u8]) -> Option<Self> {
                match name {
                    $($name => Some(Self::$variant),)+
                    _ => None,
                }
            }

            #[cfg(all(
                not(target_os = "wasi"),
                any(target_arch = "aarch64", target_arch = "x86_64")
            ))]
            pub(crate) fn from_u8(v: u8) -> Option<Self> {
                const ALL: &[FastBuiltin] = &[$(FastBuiltin::$variant),+];
                ALL.get(v as usize).copied()
            }
        }
    };
}

fast_builtins! {
    PregMatch => b"preg_match",
    NumberFormat => b"number_format",
    Strlen => b"strlen",
    StrContains => b"str_contains",
    StrStartsWith => b"str_starts_with",
    StrEndsWith => b"str_ends_with",
    Strpos => b"strpos",
    Strpbrk => b"strpbrk",
    Strspn => b"strspn",
    Strcspn => b"strcspn",
    SubstrCompare => b"substr_compare",
    SubstrCount => b"substr_count",
    Ord => b"ord",
    Strrpos => b"strrpos",
    Substr => b"substr",
    Strtolower => b"strtolower",
    Strtoupper => b"strtoupper",
    HtmlSpecialChars => b"htmlspecialchars",
    Trim => b"trim",
    Ltrim => b"ltrim",
    Rtrim => b"rtrim",
    Count => b"count",
    Sizeof => b"sizeof",
    ArrayKeyExists => b"array_key_exists",
    KeyExists => b"key_exists",
    ArrayValues => b"array_values",
    ArrayKeys => b"array_keys",
    ArrayMerge => b"array_merge",
    ArrayKeyFirst => b"array_key_first",
    ArrayKeyLast => b"array_key_last",
    InArray => b"in_array",
    Explode => b"explode",
    Implode => b"implode",
    Join => b"join",
    StrReplace => b"str_replace",
    FunctionExists => b"function_exists",
    IsCallable => b"is_callable",
    GetClass => b"get_class",
    ClassExists => b"class_exists",
    Microtime => b"microtime",
    InterfaceExists => b"interface_exists",
    MethodExists => b"method_exists",
    Rawurlencode => b"rawurlencode",
    Urlencode => b"urlencode",
    Rawurldecode => b"rawurldecode",
    Urldecode => b"urldecode",
    ArraySearch => b"array_search",
    ArrayFirst => b"array_first",
    ArrayLast => b"array_last",
    IsA => b"is_a",
    IsSubclassOf => b"is_subclass_of",
    Strtr => b"strtr",
    Intdiv => b"intdiv",
    MbStrlen => b"mb_strlen",
    MbCheckEncoding => b"mb_check_encoding",
    MbStrtolower => b"mb_strtolower",
    MbStrtoupper => b"mb_strtoupper",
    ArrayPad => b"array_pad",
    IsScalar => b"is_scalar",
    IsNumeric => b"is_numeric",
    IsString => b"is_string",
    IsArray => b"is_array",
    IsNull => b"is_null",
    IsInt => b"is_int",
    IsInteger => b"is_integer",
    IsLong => b"is_long",
    IsBool => b"is_bool",
    IsObject => b"is_object",
    IsFloat => b"is_float",
    IsDouble => b"is_double",
}

impl FastBuiltin {
    /// Shared by direct compile-time predicates and resolved namespace fallbacks.
    pub(crate) fn typecheck_mask(self) -> Option<u32> {
        use crate::types::mask;
        Some(match self {
            Self::IsNull => mask::NULL,
            Self::IsBool => mask::BOOL,
            Self::IsInt | Self::IsInteger | Self::IsLong => mask::LONG,
            Self::IsFloat | Self::IsDouble => mask::DOUBLE,
            Self::IsString => mask::STRING,
            Self::IsArray => mask::ARRAY,
            Self::IsObject => mask::OBJECT,
            Self::IsScalar => mask::BOOL | mask::LONG | mask::DOUBLE | mask::STRING,
            _ => return None,
        })
    }
}

struct PositionalParams {
    by_value: u32,
    untyped_receives: u32,
}

pub(crate) struct ReferencePlan {
    pub mask: u8,
    pub entry: u32,
}

/// User calls need reference positions, while bundled functions need
/// parameter parser rules. Only one applies to a given declaration.
#[derive(Clone, Copy)]
enum ParameterPlan {
    Unknown,
    UserReferences(u8),
    Builtin { count: u8, plain: bool },
}

struct SharedFunc {
    positional_values: std::cell::OnceCell<PositionalParams>,
    parameter_plan: Cell<ParameterPlan>,
    fast_builtin: std::cell::OnceCell<Option<FastBuiltin>>,
    plain_binary_leaf: Cell<u8>,
    func: Func,
    _allocation: FixedHeader<FUNC_REQUEST>,
}

/// Shared function metadata with a request charge attached to its owner.
#[derive(Clone)]
#[repr(transparent)]
pub struct FuncRef(Rc<SharedFunc>);

impl FuncRef {
    pub fn new(func: Func) -> Self {
        let allocation = FixedHeader::new();
        let _physical = allocation.physical_scope();
        Self(Rc::new(SharedFunc {
            positional_values: std::cell::OnceCell::new(),
            parameter_plan: Cell::new(ParameterPlan::Unknown),
            fast_builtin: std::cell::OnceCell::new(),
            plain_binary_leaf: Cell::new(0),
            func,
            _allocation: allocation,
        }))
    }

    pub(crate) fn make_mut(this: &mut Self) -> &mut Func {
        if Rc::get_mut(&mut this.0).is_none() {
            *this = Self::new((**this).clone());
        }
        let shared = Rc::get_mut(&mut this.0).expect("unique function after copying");
        shared.fast_builtin.take();
        shared.positional_values.take();
        shared.parameter_plan.set(ParameterPlan::Unknown);
        shared.plain_binary_leaf.set(0);
        &mut shared.func
    }

    /// Adjacent sends are numbered consecutively from one. A single bound
    /// therefore covers every argument, including a variadic reference.
    #[inline]
    pub(crate) fn accepts_positional_values(&self, count: usize) -> bool {
        count <= self.positional_params().by_value as usize
    }

    /// Only inspect individual parameters when an adjacent call actually
    /// supplies a reference. Omitted defaults must still run in the callee.
    #[inline]
    pub(crate) fn adjacent_references(&self, count: usize) -> Option<ReferencePlan> {
        let params = self.positional_params();
        if count <= params.by_value as usize {
            return None;
        }
        let mask = if let ParameterPlan::UserReferences(mask) = self.0.parameter_plan.get() {
            mask
        } else {
            use crate::opcode::MAX_ADJACENT_ARGS;
            const { assert!(MAX_ADJACENT_ARGS <= u8::BITS) };
            let mut mask = 0;
            for (i, param) in self
                .params
                .iter()
                .take(MAX_ADJACENT_ARGS as usize)
                .enumerate()
            {
                mask |= u8::from(param.by_ref) << i;
            }
            self.0
                .parameter_plan
                .set(ParameterPlan::UserReferences(mask));
            mask
        };
        Some(ReferencePlan {
            mask,
            entry: params.untyped_receives.min(count as u32),
        })
    }

    #[inline]
    fn positional_params(&self) -> &PositionalParams {
        self.0.positional_values.get_or_init(|| {
            use crate::opcode::{Opcode, Operand};
            let by_value = self
                .params
                .iter()
                .position(|param| param.by_ref)
                .and_then(|n| u32::try_from(n).ok())
                .unwrap_or(u32::MAX);
            // SEND has already bound any references. A supplied, defined
            // slot needs no RECV work until the first type check, variadic
            // parameter or non-parameter instruction.
            let untyped_receives = match &self.body {
                FuncBody::User(oa) => self
                    .params
                    .iter()
                    .zip(&oa.ops)
                    .enumerate()
                    .take_while(|(i, (param, op))| {
                        param.ty.is_none()
                            && matches!(op.code, Opcode::Recv | Opcode::RecvInit)
                            && op.result == Operand::Cv(*i as u32)
                    })
                    .count() as u32,
                _ => 0,
            };
            PositionalParams {
                by_value,
                untyped_receives,
            }
        })
    }

    /// The direct caller has already validated and copied the positional
    /// arguments. Missing defaults must still run in the callee.
    #[inline]
    pub(crate) fn positional_entry(&self, supplied: u32) -> u32 {
        supplied.min(self.positional_params().untyped_receives)
    }

    /// Prepared argument slots can contain holes. Stop at the first one
    /// so the callee still checks missing arguments and evaluates defaults.
    #[inline]
    pub(crate) fn prepared_entry(&self, supplied: u32, slots: &[Zval]) -> u32 {
        let end = self.positional_entry(supplied) as usize;
        slots[..end].iter().position(Zval::is_undef).unwrap_or(end) as u32
    }

    #[inline]
    pub(crate) fn fast_builtin(&self) -> Option<FastBuiltin> {
        *self.0.fast_builtin.get_or_init(|| {
            if self.scope.is_none() && matches!(self.body, FuncBody::Builtin(_)) {
                FastBuiltin::from_name(self.name.as_bytes())
            } else {
                None
            }
        })
    }

    /// Cache only declaration facts for the last argument count. Some
    /// internal functions change their parameter parser with the arity.
    /// The caller verifies bundled identity and the actual values each time.
    #[inline]
    pub(crate) fn plain_builtin_arity(&self, count: usize) -> bool {
        let Ok(n) = u8::try_from(count) else {
            return false;
        };
        if let ParameterPlan::Builtin {
            count: cached,
            plain,
        } = self.0.parameter_plan.get()
            && cached == n
        {
            return plain;
        }
        let plain = self.has_plain_builtin_params(count);
        self.0
            .parameter_plan
            .set(ParameterPlan::Builtin { count: n, plain });
        plain
    }

    #[inline(never)]
    fn has_plain_builtin_params(&self, count: usize) -> bool {
        use crate::builtins::{zpp_arg_override, zpp_arity, zpp_path_arg, zpp_skipped};
        // A variadic declaration with no supplied tail uses just its fixed
        // parameters. The variadic descriptor is never a default argument.
        let fixed = self.num_params();
        self.scope.is_none()
            && self.flags & (acc::CUSTOM_ARGUMENT_CHECK | acc::USER_ARG_INFO) == 0
            && (self.required as usize..=fixed).contains(&count)
            && !zpp_skipped(self)
            && zpp_arity(self, count).is_none()
            && (1..=count)
                .all(|i| !zpp_path_arg(self, i) && zpp_arg_override(self, i, count).is_none())
            && self.params[count..fixed].iter().all(|p| {
                matches!(
                    p.default,
                    Some(CExpr::Lit(
                        Zval::Null | Zval::Bool(_) | Zval::Long(_) | Zval::Double(_) | Zval::Str(_)
                    ))
                )
            })
    }

    #[inline]
    pub(crate) fn accepts_plain_binary_leaf(&self) -> bool {
        match self.0.plain_binary_leaf.get() {
            1 => true,
            2 => false,
            _ => {
                let eligible = self.params.len() == 2
                    && self.params.iter().all(|param| {
                        !param.by_ref
                            && param.ty.is_none()
                            && param.default.is_none()
                            && !param.variadic
                    })
                    && self.ret_type.is_none();
                self.0.plain_binary_leaf.set(if eligible { 1 } else { 2 });
                eligible
            }
        }
    }

    pub(crate) fn as_ptr(&self) -> *const Func {
        std::ptr::from_ref(&self.0.func)
    }

    pub(crate) fn ptr_eq(left: &Self, right: &Self) -> bool {
        Rc::ptr_eq(&left.0, &right.0)
    }

    pub(crate) fn downgrade(&self) -> WeakFuncRef {
        WeakFuncRef(Rc::downgrade(&self.0))
    }
}

impl std::ops::Deref for FuncRef {
    type Target = Func;

    fn deref(&self) -> &Func {
        &self.0.func
    }
}

impl AsRef<Func> for FuncRef {
    fn as_ref(&self) -> &Func {
        self
    }
}

impl std::fmt::Debug for FuncRef {
    fn fmt(&self, fmt: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Debug::fmt(self.as_ref(), fmt)
    }
}

/// Non-owning resolution of a function held by the request's function table.
#[derive(Clone, Debug)]
pub struct WeakFuncRef(std::rc::Weak<SharedFunc>);

impl WeakFuncRef {
    pub(crate) fn upgrade(&self) -> Option<FuncRef> {
        self.0.upgrade().map(FuncRef)
    }
}

#[cfg(all(test, feature = "heap-accounting-shadow"))]
mod ownership_tests {
    use super::*;
    use crate::mem;

    #[test]
    fn editing_a_shared_function_keeps_the_existing_owner_alive() {
        mem::reset_request();
        mem::calibrate();
        let empty = mem::usage_now();
        let func = Func {
            name: ZStr::from_slice(b"example"),
            scope: None,
            flags: 0,
            params: Vec::new(),
            required: 0,
            ret_type: None,
            body: FuncBody::None,
            attrs: Vec::new(),
            doc: None,
            line_start: 0,
            line_end: 0,
            trait_scope: None,
            hook: None,
            statics: Default::default(),
        };
        let before = mem::usage_now();
        let mut edited = FuncRef::new(func);
        let charge = mem::usage_now() - before;
        assert!(charge > 0);
        let original = edited.clone();
        assert!(FuncRef::ptr_eq(&original, &edited));
        FuncRef::make_mut(&mut edited).flags = acc::STATIC;
        assert!(!FuncRef::ptr_eq(&original, &edited));
        assert_eq!(original.flags, 0);
        assert_eq!(edited.flags, acc::STATIC);
        assert_eq!(mem::usage_now() - before, 2 * charge);
        drop(edited);
        assert_eq!(mem::usage_now() - before, charge);
        drop(original);
        assert_eq!(mem::usage_now(), empty);
        let (owned, observed) = mem::accounting_comparison();
        assert_eq!(owned, observed);
    }
}

impl Func {
    pub(crate) fn builtin_handler(&self) -> Option<BuiltinFn> {
        match self.body {
            FuncBody::Builtin(handler) => Some(handler),
            FuncBody::Native(_) => Some(crate::extension::native::dispatch),
            _ => None,
        }
    }
    /// Follow trait copies and aliases back to the declaration that owns a
    /// native handler. The executing/declaring PHP scope stays unchanged.
    pub(crate) fn declaration_origin(&self) -> Option<(ClassId, ZStr)> {
        let mut scope = self.scope?;
        let mut name = self.name.clone();
        let mut origin = self.trait_scope;
        let mut visited = smallvec::SmallVec::<[ClassId; 8]>::new();
        while let Some(trait_id) = origin {
            if visited.contains(&trait_id) {
                return None;
            }
            visited.push(trait_id);
            let declaring = crate::class::class_by_id(scope);
            if let Some((_, target)) = declaring
                .trait_aliases
                .iter()
                .find(|(alias, _)| alias.as_bytes().eq_ignore_ascii_case(name.as_bytes()))
                && let Some(at) = target.as_bytes().windows(2).rposition(|part| part == b"::")
            {
                name = ZStr::from_slice(&target.as_bytes()[at + 2..]);
            }
            scope = trait_id;
            let entry = crate::class::class_by_id(trait_id);
            let Some(method) = entry.methods.get(&name.to_ascii_lowercase()) else {
                break;
            };
            name = method.name.clone();
            origin = method.trait_scope;
        }
        Some((scope, name))
    }

    pub fn is_static(&self) -> bool {
        self.flags & acc::STATIC != 0
    }
    pub fn is_abstract(&self) -> bool {
        self.flags & acc::ABSTRACT != 0
    }
    pub fn is_variadic(&self) -> bool {
        self.flags & acc::VARIADIC != 0
    }
    pub fn returns_ref(&self) -> bool {
        self.flags & acc::RETURN_REFERENCE != 0
    }
    pub fn visibility(&self) -> u32 {
        self.flags & acc::PPP_MASK
    }
    pub fn op_array(&self) -> Option<&OpArrayRef> {
        match &self.body {
            FuncBody::User(o) => Some(o),
            _ => None,
        }
    }
    pub fn is_user(&self) -> bool {
        matches!(self.body, FuncBody::User(_))
    }
    pub fn is_tentative_return(&self) -> bool {
        self.flags & acc::TENTATIVE_RETURN_TYPE != 0
    }
    pub fn is_closure(&self) -> bool {
        self.flags & acc::CLOSURE != 0
    }
    /// Does argument `n` (0-based) go by reference?
    pub fn arg_prefer_ref(&self, n: usize) -> bool {
        match self.params.get(n) {
            Some(p) => p.prefer_ref,
            None => self
                .params
                .last()
                .is_some_and(|p| p.variadic && p.prefer_ref),
        }
    }
    pub fn arg_by_ref(&self, n: usize) -> bool {
        match self.params.get(n) {
            Some(p) => p.by_ref,
            None => match self.params.last() {
                Some(p) if p.variadic => p.by_ref,
                _ => false,
            },
        }
    }
    pub fn num_params(&self) -> usize {
        if self.is_variadic() {
            self.params.len() - 1
        } else {
            self.params.len()
        }
    }
    /// PHP's arg name for `arg_num` (1-based): the variadic parameter has no
    /// arg_info, so it never contributes a name (execute_API.c:643).
    pub fn arg_name(&self, arg_num: usize) -> Option<&ZStr> {
        let i = arg_num.checked_sub(1)?;
        if i >= self.num_params() {
            return None;
        }
        self.params.get(i).map(|p| &p.name)
    }
}
