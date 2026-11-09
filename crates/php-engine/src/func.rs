//! Functions (`zend_function`): user op arrays and builtin handlers, with
//! their arginfo.

use std::rc::Rc;

use crate::class::ClassId;
use crate::constexpr::CExpr;
use crate::opcode::OpArray;
use crate::types::TypeDecl;
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

/// `ZEND_ACC_*` flags (functions and members).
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
    /// property redeclared/changed visibility (`ZEND_ACC_CHANGED`)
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
    /// internal method: `@tentative-return-type` (ZEND_ACC_TENTATIVE_RETURN_TYPE)
    pub const TENTATIVE_RETURN_TYPE: u32 = 1 << 29;
}

/// A declared attribute (`#[Name(args)]`), arguments as constant exprs.
#[derive(Clone, Debug)]
pub struct AttrDecl {
    pub name: ZStr,
    pub args: Vec<(Option<ZStr>, CExpr)>,
    pub line: u32,
    /// `ZEND_ATTRIBUTE_STRICT_TYPES`: the attribute was written in a
    /// strict_types file, so `newInstance()` calls its constructor strictly
    pub strict_types: bool,
    /// `zend_attribute.validation_error`: an internal validator's error held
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
    /// ZEND_SEND_PREFER_REF: by reference if possible, else by value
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
pub type BuiltinFn = fn(&mut Vm, &mut [Zval]) -> Zval;

/// Cached answer to "does this Func have any ZPP path/override special arg?".
/// `Clone` deliberately discards the answer: a trait/inherited method copy can
/// get a new name or scope, which some `zpp_arg_override` arms key on, so the
/// clone must recompute rather than inherit a possibly stale result.
#[derive(Debug, Default)]
pub struct ZppCache(std::cell::Cell<Option<bool>>);

impl Clone for ZppCache {
    fn clone(&self) -> Self {
        Self::default()
    }
}

impl ZppCache {
    /// `prepare_builtin_args` used to run `zpp_path_arg` and `zpp_arg_override`
    /// (two large name/scope dispatch chains) per argument per call. Both are
    /// pure function-of-Func lookups, so cache once whether this Func has NO
    /// special argument and let the hot loop skip both. The highest special
    /// argno in either helper is 6 (`fputcsv`), so probing 1..=6 decides it:
    /// `plain == true` means no special exists at ANY argno, including a
    /// variadic argument past 6. `zpp_arg_override`'s `is_some()` is
    /// independent of `nargs` (strtr's arg #2 is special in both forms), so a
    /// single probe per position is exact; the loop re-reads the actual
    /// TypeDecl at call time for the few non-plain Funcs.
    #[inline]
    pub fn plain(&self, f: &Func) -> bool {
        if let Some(p) = self.0.get() {
            return p;
        }
        // shortcut: if a special is ever added at argno > 6, extend this bound
        // (the two helpers are the single source of truth for special argnos)
        const MAX_ZPP_SPECIAL_ARGNO: usize = 6;
        let nargs = f.params.len();
        let mut plain = true;
        for argno in 1..=MAX_ZPP_SPECIAL_ARGNO {
            if crate::builtins::zpp_path_arg(f, argno)
                || crate::builtins::zpp_arg_override(f, argno, nargs).is_some()
            {
                plain = false;
                break;
            }
        }
        self.0.set(Some(plain));
        plain
    }
}

pub enum FuncBody {
    User(Rc<OpArray>),
    Builtin(BuiltinFn),
    /// abstract/interface method
    None,
}

impl std::fmt::Debug for FuncBody {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FuncBody::User(_) => write!(f, "User"),
            FuncBody::Builtin(_) => write!(f, "Builtin"),
            FuncBody::None => write!(f, "None"),
        }
    }
}

impl Clone for FuncBody {
    fn clone(&self) -> Self {
        match self {
            FuncBody::User(o) => FuncBody::User(o.clone()),
            FuncBody::Builtin(f) => FuncBody::Builtin(*f),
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
    pub statics: Rc<std::cell::RefCell<Vec<Zval>>>,
    /// cached `prepare_builtin_args` shape (see `ZppCache`)
    pub zpp_cache: ZppCache,
}

impl Func {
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
    pub fn op_array(&self) -> Option<&Rc<OpArray>> {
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
    /// Zend's arg name for `arg_num` (1-based): the variadic parameter has no
    /// arg_info, so it never contributes a name (zend_execute_API.c:643).
    pub fn arg_name(&self, arg_num: usize) -> Option<&ZStr> {
        let i = arg_num.checked_sub(1)?;
        if i >= self.num_params() {
            return None;
        }
        self.params.get(i).map(|p| &p.name)
    }
}
