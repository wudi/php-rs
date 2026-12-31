//! Shared authoring helpers for the optional extensions in `builtins/mod.rs`.
//!
//! Declaration macros build `FunctionDefinition`, `ConstantDefinition` and
//! `ClassDefinition` tables. The functions below cover argument access,
//! diagnostics, INI lookup and request state that every module needs.
//!
//! Each optional feature enables only part of this module, so unused helpers
//! are expected in partial builds.
#![allow(
    dead_code,
    unused_macros,
    unused_imports,
    reason = "each optional extension uses a subset of these helpers"
)]
#![forbid(unsafe_code)]

use std::any::Any;
use std::rc::Rc;

pub(crate) use super::{arg, has_arg};
pub(crate) use crate::args::Arguments as CallArgs;
use crate::array::{ArrayHandle, Key, ZArray};
use crate::extension::{Dependency, DependencyKind, InfoRows, IniAccess, IniDefinition};
use crate::object::{Extra, NativeData, ZObj};
use crate::types::{TypeDecl, mask};
use crate::vm::{Vm, fflags, ops};
use crate::zval::{ZStr, Zval};

// ---------------------------------------------------------------------------
// Declarations
// ---------------------------------------------------------------------------

/// Function table: `name "(int $a): bool" => handler`. The handler may be
/// omitted when it has the same name as the PHP function. A leading string
/// literal supplies attributes, as in `"#[\\Deprecated]" name "(): void"`.
/// `Ns::name "(...)" => handler` declares a namespaced function.
macro_rules! ext_functions {
    (@one $ns:ident :: $name:ident $sig:literal => $handler:path) => {
        $crate::extension::FunctionDefinition {
            name: concat!(stringify!($ns), "\\", stringify!($name)),
            declaration: concat!(
                "namespace ",
                stringify!($ns),
                "; function ",
                stringify!($name),
                $sig,
                " {}"
            ),
            handler: $handler,
        }
    };
    (@one $($attr:literal)? $name:ident $sig:literal) => {
        ext_functions!(@one $($attr)? $name $sig => $name)
    };
    (@one $($attr:literal)? $name:ident $sig:literal => $handler:path) => {
        $crate::extension::FunctionDefinition {
            name: stringify!($name),
            declaration: concat!($($attr, "\n",)? "function ", stringify!($name), $sig, " {}"),
            handler: $handler,
        }
    };
    ($($($attr:literal)? $name:ident $(:: $member:ident)? $sig:literal $(=> $handler:path)?),* $(,)?) => {
        &[$(ext_functions!(@one $($attr)? $name $(:: $member)? $sig $(=> $handler)?)),*]
    };
}

/// Integer constants. `NAME` exports the Rust constant of that name and
/// `NAME = value` exports an explicit value.
macro_rules! ext_int_constants {
    (@value $name:ident) => { $name };
    (@value $name:ident $value:expr) => { $value };
    ($($name:ident $(= $value:expr)?),* $(,)?) => {
        &[$($crate::extension::ConstantDefinition {
            name: stringify!($name),
            value: $crate::extension::ConstantValue::Integer(
                ext_int_constants!(@value $name $($value)?),
            ),
        }),*]
    };
}

/// One class definition. Method names are lowercase. Optional fields follow
/// the method list in any order: `create`, `clone`, `no_new`, `no_clone`.
macro_rules! ext_class {
    (@handlers $h:ident;) => {};
    (@handlers $h:ident; clone: $v:expr $(, $($rest:tt)*)?) => {
        ext_class!(@handlers $h; $($($rest)*)?);
    };
    (@handlers $h:ident; $field:ident: $v:expr $(, $($rest:tt)*)?) => {
        $h.$field = $v;
        ext_class!(@handlers $h; $($($rest)*)?);
    };
    (@clone $c:ident;) => {};
    (@clone $c:ident; clone: $v:expr $(, $($rest:tt)*)?) => { $c = $v; };
    (@clone $c:ident; $field:ident: $v:expr $(, $($rest:tt)*)?) => {
        ext_class!(@clone $c; $($($rest)*)?);
    };
    ($name:expr, $lowercase:expr, $decl:expr, [$($method:literal => $handler:expr),* $(,)?] $(, $($rest:tt)*)?) => {{
        static HANDLERS: $crate::builtins::BuiltinClass = {
            #[allow(unused_mut)]
            let mut handlers = $crate::builtins::BuiltinClass::new(
                $lowercase,
                &[$(($method, $handler as $crate::func::BuiltinFn)),*],
            );
            ext_class!(@handlers handlers; $($($rest)*)?);
            handlers
        };
        #[allow(unused_mut)]
        let mut clone = None;
        ext_class!(@clone clone; $($($rest)*)?);
        $crate::extension::ClassDefinition {
            name: $name,
            declaration: $decl,
            handlers: &HANDLERS,
            clone,
        }
    }};
}

pub(crate) const fn ini(
    name: &'static str,
    default: &'static str,
    access: IniAccess,
) -> IniDefinition {
    IniDefinition {
        name,
        default: Some(default.as_bytes()),
        access,
        on_modify: None,
    }
}

pub(crate) const fn required(name: &'static str) -> Dependency {
    Dependency {
        name,
        kind: DependencyKind::Required,
    }
}

pub(crate) const fn optional(name: &'static str) -> Dependency {
    Dependency {
        name,
        kind: DependencyKind::Optional,
    }
}

pub(crate) fn info_rows(rows: &[(&'static str, &str)]) -> InfoRows {
    rows.iter()
        .map(|&(key, value)| (key, value.to_owned()))
        .collect()
}

// ---------------------------------------------------------------------------
// Arguments already validated by the declared signature
// ---------------------------------------------------------------------------

#[inline]
pub(crate) fn str_arg(args: &CallArgs, i: usize) -> ZStr {
    opt_str_arg(args, i).unwrap_or_default()
}

#[inline]
pub(crate) fn opt_str_arg(args: &CallArgs, i: usize) -> Option<ZStr> {
    args.string_value(i).or_else(|| match arg(args, i) {
        Zval::Str(s) => Some(s),
        _ => None,
    })
}

#[inline]
pub(crate) fn int_arg(args: &CallArgs, i: usize, default: i64) -> i64 {
    opt_int_arg(args, i).unwrap_or(default)
}

#[inline]
pub(crate) fn opt_int_arg(args: &CallArgs, i: usize) -> Option<i64> {
    match arg(args, i) {
        Zval::Long(n) => Some(n),
        Zval::Null | Zval::Undef => None,
        other => Some(ops::to_long(&other)),
    }
}

#[inline]
pub(crate) fn float_arg(args: &CallArgs, i: usize, default: f64) -> f64 {
    match arg(args, i) {
        Zval::Null | Zval::Undef => default,
        other => ops::to_double(&other),
    }
}

#[inline]
pub(crate) fn bool_arg(vm: &mut Vm, args: &CallArgs, i: usize, default: bool) -> bool {
    match arg(args, i) {
        Zval::Bool(b) => b,
        Zval::Null | Zval::Undef => default,
        other => vm.is_true(&other),
    }
}

#[inline]
pub(crate) fn array_arg(args: &CallArgs, i: usize) -> Option<ArrayHandle> {
    match arg(args, i) {
        Zval::Arr(a) => Some(a),
        _ => None,
    }
}

#[inline]
pub(crate) fn obj_arg(args: &CallArgs, i: usize) -> Option<ZObj> {
    match arg(args, i) {
        Zval::Obj(o) => Some(o),
        _ => None,
    }
}

/// Store into a by-reference argument, enforcing the types bound to it.
/// Returns false when the argument is absent or the assignment threw.
pub(crate) fn assign_ref_arg(vm: &mut Vm, args: &CallArgs, i: usize, value: Zval) -> bool {
    let Some(Zval::Ref(target)) = args.get(i).map(|slot| (*slot).clone()) else {
        return false;
    };
    vm.assign_to_typed_ref_strict(&target, value, false);
    vm.exception.is_none()
}

// ---------------------------------------------------------------------------
// Manual parameter parsing for untyped or handler-checked parameters
// ---------------------------------------------------------------------------

/// Apply the engine's internal-function coercion for `kind` (`types::mask`).
/// Raises the standard TypeError and returns `None` on failure.
pub(crate) fn coerce_arg(vm: &mut Vm, args: &CallArgs, i: usize, kind: u32) -> Option<Zval> {
    let frame = vm.frames.last()?;
    let function = frame.func.clone();
    let strict = frame.flags & fflags::STRICT_CALLER != 0;
    vm.coerce_arg(
        &arg(args, i),
        &TypeDecl::simple(kind),
        strict,
        true,
        &function,
        i + 1,
        None,
    )
}

pub(crate) fn parse_str(vm: &mut Vm, args: &CallArgs, i: usize) -> Option<ZStr> {
    match coerce_arg(vm, args, i, mask::STRING)? {
        Zval::Str(s) => Some(s),
        _ => None,
    }
}

pub(crate) fn parse_int(vm: &mut Vm, args: &CallArgs, i: usize) -> Option<i64> {
    match coerce_arg(vm, args, i, mask::LONG)? {
        Zval::Long(n) => Some(n),
        _ => None,
    }
}

/// `Z_PARAM_PATH` check for an already coerced string. `i` is zero-based.
pub(crate) fn check_path(vm: &mut Vm, i: usize, path: &[u8]) -> bool {
    if path.contains(&0) {
        vm.arg_value_error(i + 1, "must not contain any null bytes");
        return false;
    }
    true
}

// ---------------------------------------------------------------------------
// Diagnostics and results
// ---------------------------------------------------------------------------

/// `php_error_docref` warning prefixed with the current function name.
pub(crate) fn warn(vm: &mut Vm, msg: impl AsRef<[u8]>) {
    let name = vm.current_function_name();
    vm.docref_warning(&name, msg.as_ref());
}

pub(crate) fn notice(vm: &mut Vm, msg: impl AsRef<[u8]>) {
    let name = vm.current_function_name();
    vm.docref_message(8, &name, msg.as_ref());
}

pub(crate) fn deprecate(vm: &mut Vm, msg: impl AsRef<[u8]>) {
    let name = vm.current_function_name();
    vm.docref_message(8192, &name, msg.as_ref());
}

/// Throw `class` and return `Null` so handlers can `return throw(...)`.
pub(crate) fn throw(vm: &mut Vm, class: &str, msg: impl AsRef<str>) -> Zval {
    vm.throw_error(class, msg);
    Zval::Null
}

/// Convert an optional result to a PHP value, using `false` for `None`.
pub(crate) fn or_false<T: Into<Zval>>(value: Option<T>) -> Zval {
    value.map_or(Zval::Bool(false), Into::into)
}

/// Adapt a handler that signals an already raised error with `None`.
#[inline]
pub(crate) fn or_null(value: Option<Zval>) -> Zval {
    value.unwrap_or(Zval::Null)
}

pub(crate) fn put(array: &mut ZArray, key: &str, value: impl Into<Zval>) {
    array.set(Key::from_bytes(key.as_bytes()), value.into());
}

pub(crate) fn list<T: Into<Zval>>(items: impl IntoIterator<Item = T>) -> Zval {
    let mut array = ZArray::new();
    for item in items {
        array.push(item.into());
    }
    Zval::arr(array)
}

// ---------------------------------------------------------------------------
// INI, state and payloads
// ---------------------------------------------------------------------------

pub(crate) fn ini_str(vm: &Vm, name: &str) -> Option<ZStr> {
    vm.ini.get(name.as_bytes()).cloned()
}

/// `ini_parse_bool` semantics.
pub(crate) fn parse_ini_bool(value: &[u8]) -> bool {
    [b"true".as_slice(), b"yes", b"on"]
        .iter()
        .any(|word| value.eq_ignore_ascii_case(word))
        || super::ini_config::ini_atoi(value) as i32 != 0
}

pub(crate) fn ini_bool(vm: &Vm, name: &str) -> bool {
    vm.ini
        .get(name.as_bytes())
        .is_some_and(|value| parse_ini_bool(value.as_bytes()))
}

pub(crate) fn ini_int(vm: &Vm, name: &str) -> i64 {
    vm.ini.get(name.as_bytes()).map_or(0, |value| {
        super::ini_config::parse_quantity(value.as_bytes()).0
    })
}

/// Fetch this request's native data for `module`, creating it on first use.
/// `T` must not hold PHP values; keep those in `RequestState` roots.
pub(crate) fn request_data<T: Any + Default>(vm: &mut Vm, module: &str) -> Rc<T> {
    let Ok(state) = vm.extension_state(module.as_bytes()) else {
        return Rc::default();
    };
    match state.data::<T>() {
        Ok(Some(data)) => data,
        _ => state.initialize(T::default()).unwrap_or_default(),
    }
}

pub(crate) fn payload(data: impl NativeData) -> Extra {
    Extra::Native(Box::new(data))
}

/// Borrow the payload of `$this`. Do not run PHP inside `f`.
pub(crate) fn with_this<T: 'static, R>(vm: &Vm, f: impl FnOnce(&mut T) -> R) -> Option<R> {
    vm.this()?.native(f)
}
