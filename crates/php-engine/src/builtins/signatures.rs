//! Rust declarations for native PHP signatures.

use crate::func::{AttrDecl, BuiltinFn, Func, FuncBody, FuncRef, ParamInfo, acc};
use crate::types::TypeDecl;
use crate::zval::{ZStr, Zval};

pub(super) fn empty_array_default() -> Zval {
    use crate::array::{ArrayHandle, ZArray};

    let array = ArrayHandle::new(ZArray::with_capacity(0));
    crate::vm::gc::register_immutable(&array);
    Zval::Arr(array)
}

#[derive(Default)]
pub struct Signature {
    pub params: Vec<ParamInfo>,
    pub return_type: Option<TypeDecl>,
    pub flags: u32,
    pub required: Option<u32>,
    pub attrs: Vec<AttrDecl>,
    pub doc: Option<ZStr>,
    pub line_start: u32,
    pub line_end: u32,
}

pub struct Function {
    pub module: &'static str,
    pub name: &'static str,
    pub handler: BuiltinFn,
    pub signature: Option<fn() -> Signature>,
}

impl Signature {
    pub(super) fn materialize(mut self, name: &[u8], handler: BuiltinFn) -> FuncRef {
        if super::string::is_fast_string_query(name, handler) {
            self.flags |= acc::FAST_STRING_QUERY;
        }
        FuncRef::new(self.into_function(name, FuncBody::Builtin(handler)))
    }

    pub(super) fn materialize_method(self, name: &[u8], concrete: bool) -> FuncRef {
        let body = if concrete {
            FuncBody::Builtin(super::classes::not_implemented)
        } else {
            FuncBody::None
        };
        FuncRef::new(self.into_function(name, body))
    }

    fn into_function(self, name: &[u8], body: FuncBody) -> Func {
        let mut flags = self.flags;
        if self.return_type.is_some() {
            flags |= acc::HAS_RETURN_TYPE;
        }
        if self.params.last().is_some_and(|param| param.variadic) {
            flags |= acc::VARIADIC;
        }
        let required = self.required.unwrap_or_else(|| {
            self.params
                .iter()
                .rposition(|param| param.default.is_none() && !param.variadic)
                .map_or(0, |index| index as u32 + 1)
        });
        Func {
            name: ZStr::from_slice(name),
            scope: None,
            flags,
            params: self.params,
            required,
            ret_type: self.return_type,
            body,
            attrs: self.attrs,
            doc: self.doc,
            line_start: self.line_start,
            line_end: self.line_end,
            trait_scope: None,
            hook: None,
            statics: Default::default(),
        }
    }
}

macro_rules! php_type {
    (none) => { None };
    ([$ty:expr]) => { Some($ty) };
    (($($ty:ident)|+)) => {
        Some($crate::types::TypeDecl::simple($(php_type!(@mask $ty))|+))
    };
    ($ty:ident) => { Some($crate::types::TypeDecl::simple(php_type!(@mask $ty))) };
    (@mask array) => { $crate::types::mask::ARRAY };
    (@mask bool) => { $crate::types::mask::BOOL };
    (@mask callable) => { $crate::types::mask::CALLABLE };
    (@mask false) => { $crate::types::mask::FALSE };
    (@mask float) => { $crate::types::mask::DOUBLE };
    (@mask int) => { $crate::types::mask::LONG };
    (@mask mixed) => { ($crate::types::mask::MIXED | $crate::types::mask::ANY) };
    (@mask never) => { $crate::types::mask::NEVER };
    (@mask null) => { $crate::types::mask::NULL };
    (@mask object) => { $crate::types::mask::OBJECT };
    (@mask static) => { $crate::types::mask::STATIC };
    (@mask string) => { $crate::types::mask::STRING };
    (@mask true) => { $crate::types::mask::TRUE };
    (@mask void) => { $crate::types::mask::VOID };
}

macro_rules! php_param {
    (prefer & $($param:tt)+) => { php_param!(@param true, true, false; $($param)+) };
    (& ... $($param:tt)+) => { php_param!(@param true, true, true; $($param)+) };
    (& $($param:tt)+) => { php_param!(@param true, false, false; $($param)+) };
    (... $($param:tt)+) => { php_param!(@param false, false, true; $($param)+) };
    (@default) => { (None, None) };
    (@default $default:expr) => {{
        let (text, value) = $default;
        (Some(str::to_owned(text)), Some(value))
    }};
    (@name $name:ident) => { stringify!($name) };
    (@name $name:literal) => { $name };
    (@param $by_ref:literal, $prefer_ref:literal, $variadic:literal;
        $name:tt : $ty:tt $(= $default:expr)?
    ) => {{
        let (default_text, default) = php_param!(@default $($default)?);
        $crate::func::ParamInfo {
            ty: php_type!($ty),
            by_ref: $by_ref,
            prefer_ref: $prefer_ref,
            variadic: $variadic,
            default,
            default_text,
            ..$crate::func::ParamInfo::new(php_param!(@name $name))
        }
    }};
    ($($param:tt)+) => { php_param!(@param false, false, false; $($param)+) };
}

macro_rules! php_constant_default {
    ($name:ident) => {
        (
            stringify!($name),
            $crate::constexpr::CExpr::Const {
                name: $crate::zval::ZStr::from_slice(stringify!($name).as_bytes()),
                fallback: None,
                line: 1,
            },
        )
    };
}

macro_rules! php_default {
    (null) => {
        (
            "null",
            $crate::constexpr::CExpr::Lit($crate::zval::Zval::Null),
        )
    };
    (true) => {
        (
            "true",
            $crate::constexpr::CExpr::Lit($crate::zval::Zval::Bool(true)),
        )
    };
    (false) => {
        (
            "false",
            $crate::constexpr::CExpr::Lit($crate::zval::Zval::Bool(false)),
        )
    };
    ($value:literal) => {
        (
            stringify!($value),
            $crate::constexpr::CExpr::Lit($crate::zval::Zval::Long($value)),
        )
    };
}

macro_rules! php_function {
    ($module:literal, $name:ident ($($param:expr),* $(,)?) -> $return_type:tt $(; $($field:ident : $value:expr),+)?) => {
        php_function!($module, stringify!($name) => $name ($($param),*) -> $return_type $(; $($field: $value),+)?)
    };
    ($module:literal, $name:expr => $handler:ident ($($param:expr),* $(,)?) -> $return_type:tt $(; $($field:ident : $value:expr),+)?) => {
        $crate::builtins::signatures::Function {
            module: $module,
            name: $name,
            handler: $handler,
            signature: Some(|| $crate::builtins::signatures::Signature {
                params: vec![$($param),*],
                return_type: php_type!($return_type),
                $($($field: $value,)+)?
                ..$crate::builtins::signatures::Signature { line_start: 1, line_end: 1, ..Default::default() }
            }),
        }
    };
}

macro_rules! php_method {
    ($name:literal, ($($param:expr),* $(,)?) -> $return_type:tt $(; $($field:ident : $value:expr),+)?) => {
        ($crate::builtins::signatures::Signature {
            params: vec![$($param),*],
            return_type: php_type!($return_type),
            $($($field: $value,)+)?
            ..$crate::builtins::signatures::Signature { line_start: 1, line_end: 1, ..Default::default() }
        }).materialize_method($name, true)
    };
}
