//! Shared PHP helpers: exceptions, flags and declared-property access.

use crate::array::{ArrayHandle, Key, ZArray};
use crate::object::ZObj;
use crate::vm::{Vm, ops};
use crate::zval::{ZStr, Zval};

use super::proto::{AmqpError, ErrorKind};

pub(super) use crate::builtins::ext_kit::throw;

pub(super) const MAX_IDENTIFIER: usize = 512;
pub(super) const MAX_CREDENTIALS: usize = 1024;

pub(super) const AMQP_EX: &str = "AMQPException";
pub(super) const CONNECTION_EX: &str = "AMQPConnectionException";
pub(super) const CHANNEL_EX: &str = "AMQPChannelException";
pub(super) const EXCHANGE_EX: &str = "AMQPExchangeException";
pub(super) const QUEUE_EX: &str = "AMQPQueueException";
pub(super) const VALUE_EX: &str = "AMQPValueException";

pub(super) mod flags {
    pub const JUST_CONSUME: i64 = 1;
    pub const DURABLE: i64 = 2;
    pub const PASSIVE: i64 = 4;
    pub const EXCLUSIVE: i64 = 8;
    pub const AUTODELETE: i64 = 16;
    pub const INTERNAL: i64 = 32;
    pub const NOLOCAL: i64 = 64;
    pub const AUTOACK: i64 = 128;
    pub const IFEMPTY: i64 = 256;
    pub const IFUNUSED: i64 = 512;
    pub const MANDATORY: i64 = 1024;
    pub const IMMEDIATE: i64 = 2048;
    pub const MULTIPLE: i64 = 4096;
    pub const REQUEUE: i64 = 16384;
    pub const NB_CONSUME: i64 = 32768;
}

/// Define a handler whose body returns `None` after raising an error.
macro_rules! handler {
    ($(#[$doc:meta])* fn $name:ident($vm:ident, $args:ident) $body:block) => {
        $(#[$doc])*
        pub(super) fn $name(
            $vm: &mut $crate::vm::Vm,
            $args: &mut $crate::args::Arguments,
        ) -> $crate::zval::Zval {
            (|| -> Option<$crate::zval::Zval> { $body })().unwrap_or($crate::zval::Zval::Null)
        }
    };
}
pub(super) use handler;

/// Define void handlers that forward to a shared implementation.
macro_rules! forward {
    ($($name:ident => |$vm:ident, $args:ident| $body:expr;)*) => {
        $(pub(super) fn $name(
            $vm: &mut $crate::vm::Vm,
            $args: &mut $crate::args::Arguments,
        ) -> $crate::zval::Zval {
            $body;
            $crate::zval::Zval::Null
        })*
    };
}
pub(super) use forward;

/// Throw and return `None`, for use inside [`handler!`].
pub(super) fn fail<T>(vm: &mut Vm, class: &str, msg: impl AsRef<str>) -> Option<T> {
    throw(vm, class, msg);
    None
}

/// `None` when an exception is pending.
pub(super) fn alive(vm: &Vm) -> Option<()> {
    (vm.exception.is_none() && !vm.bailout).then_some(())
}

/// Throw the exception that matches `err`. Only a channel closed by the
/// broker uses the caller's `class`.
pub(super) fn throw_amqp(vm: &mut Vm, class: &str, err: AmqpError) -> Zval {
    let class = match err.kind {
        ErrorKind::ChannelClosed => class,
        ErrorKind::ConnectionClosed | ErrorKind::Io => CONNECTION_EX,
        ErrorKind::Invalid | ErrorKind::Timeout | ErrorKind::Protocol => AMQP_EX,
    };
    throw_exact(vm, class, err)
}

pub(super) fn throw_exact(vm: &mut Vm, class: &str, err: AmqpError) -> Zval {
    let o = vm.new_exception(
        class.as_bytes(),
        err.message.as_bytes(),
        i64::from(err.reply_code),
    );
    vm.throw(o);
    Zval::Null
}

/// Whether a callback asked to continue.
pub(super) fn call(vm: &mut Vm, callback: &Zval, args: Vec<Zval>) -> bool {
    let result = vm.call_value(callback, args);
    vm.exception.is_none()
        && !vm.bailout
        && !result.is_some_and(|v| matches!(v.deref(), Zval::Bool(false)))
}

pub(super) fn opt_callback(args: &crate::args::Arguments, i: usize) -> Option<Zval> {
    args.deref_value(i).filter(|v| !v.is_null())
}

// ---------------------------------------------------------------------------
// Declared properties. These classes keep their state in private properties,
// found by declaration order so subclass properties cannot shadow them.
// ---------------------------------------------------------------------------

fn prop_slot(o: &ZObj, name: &[u8]) -> Option<usize> {
    o.ce()
        .slots
        .iter()
        .find(|p| p.name.as_bytes() == name)
        .map(|p| p.slot as usize)
}

fn with_prop<R>(o: &ZObj, name: &[u8], f: impl FnOnce(&Zval) -> R) -> R {
    let props = o.props.borrow();
    match prop_slot(o, name).and_then(|slot| props.get(slot)) {
        Some(Zval::Ref(r)) => f(&r.get()),
        Some(v) => f(v),
        None => f(&Zval::Undef),
    }
}

pub(super) fn get_prop(o: &ZObj, name: &[u8]) -> Zval {
    with_prop(o, name, Zval::clone)
}

/// Replace a property and return the previous value.
pub(super) fn swap_prop(o: &ZObj, name: &[u8], value: Zval) -> Zval {
    let Some(slot) = prop_slot(o, name) else {
        return Zval::Undef;
    };
    match o.props.borrow_mut().get_mut(slot) {
        Some(cell) => std::mem::replace(cell, value),
        None => Zval::Undef,
    }
}

pub(super) fn set_prop(o: &ZObj, name: &[u8], value: impl Into<Zval>) {
    drop(swap_prop(o, name, value.into()));
}

pub(super) fn this_prop(vm: &Vm, name: &[u8]) -> Zval {
    vm.this().map_or(Zval::Null, |o| get_prop(&o, name))
}

pub(super) fn set_this_prop(vm: &Vm, name: &[u8], value: impl Into<Zval>) -> Zval {
    if let Some(o) = vm.this() {
        set_prop(&o, name, value);
    }
    Zval::Null
}

/// A non-capturing handler that returns one property of `$this`.
macro_rules! getter {
    ($prop:literal) => {
        |vm: &mut $crate::vm::Vm, _: &mut $crate::args::Arguments| {
            $crate::builtins::amqp::helpers::this_prop(vm, $prop.as_bytes())
        }
    };
}
pub(super) use getter;

/// A non-capturing handler that stores its first argument in a property.
macro_rules! setter {
    ($prop:literal) => {
        |vm: &mut $crate::vm::Vm, args: &mut $crate::args::Arguments| {
            $crate::builtins::amqp::helpers::set_this_prop(
                vm,
                $prop.as_bytes(),
                $crate::builtins::ext_kit::arg(args, 0),
            )
        }
    };
}
pub(super) use setter;

pub(super) fn prop_str(o: &ZObj, name: &[u8]) -> ZStr {
    prop_opt_str(o, name).unwrap_or_default()
}

pub(super) fn prop_opt_str(o: &ZObj, name: &[u8]) -> Option<ZStr> {
    with_prop(o, name, |v| match v {
        Zval::Str(s) => Some(s.clone()),
        _ => None,
    })
}

pub(super) fn prop_long(o: &ZObj, name: &[u8]) -> i64 {
    with_prop(o, name, ops::to_long)
}

pub(super) fn prop_double(o: &ZObj, name: &[u8]) -> f64 {
    with_prop(o, name, ops::to_double)
}

pub(super) fn prop_bool(o: &ZObj, name: &[u8]) -> bool {
    with_prop(o, name, ops::truthy)
}

pub(super) fn prop_obj(o: &ZObj, name: &[u8]) -> Option<ZObj> {
    with_prop(o, name, |v| match v {
        Zval::Obj(obj) => Some(obj.clone()),
        _ => None,
    })
}

pub(super) fn prop_array(o: &ZObj, name: &[u8]) -> Option<ArrayHandle> {
    match get_prop(o, name) {
        Zval::Arr(a) => Some(a),
        _ => None,
    }
}

/// Mutate an array property in place, creating it when absent.
pub(super) fn update_array<R>(o: &ZObj, name: &[u8], f: impl FnOnce(&mut ZArray) -> R) -> R {
    let mut array = match swap_prop(o, name, Zval::Null) {
        Zval::Arr(a) => a,
        _ => ArrayHandle::new(ZArray::new()),
    };
    let result = f(ArrayHandle::make_mut(&mut array));
    set_prop(o, name, Zval::Arr(array));
    result
}

/// Keys stored verbatim, as `zend_hash_str_*` does.
pub(super) fn raw_key(bytes: &[u8]) -> Key {
    Key::Str(ZStr::from_slice(bytes))
}

/// Look up `name` verbatim in an array property.
pub(super) fn lookup(o: &ZObj, prop: &[u8], name: &[u8]) -> Option<Zval> {
    with_prop(o, prop, |v| match v {
        Zval::Arr(a) => a.query_str(name, Zval::deref),
        _ => None,
    })
}

pub(super) fn ini_double(vm: &Vm, name: &str) -> f64 {
    vm.ini
        .get(name.as_bytes())
        .map_or(0.0, |v| ops::strtod_prefix(v.as_bytes()).0)
}

pub(super) fn ini_text(vm: &Vm, name: &str) -> ZStr {
    crate::builtins::ext_kit::ini_str(vm, name).unwrap_or_default()
}

/// An integer written as a numeric string.
pub(super) fn parse_int(text: &[u8]) -> Option<i64> {
    match ops::is_numeric_str(text, false)?.num {
        ops::Num::Long(n) => Some(n),
        ops::Num::Double(_) => None,
    }
}

pub(super) fn valid_timeout(v: f64) -> bool {
    (0.0..=f64::from(i32::MAX)).contains(&v)
}

pub(super) fn parse_verify(text: &[u8]) -> Option<bool> {
    match text.to_ascii_lowercase().as_slice() {
        b"true" | b"on" | b"yes" | b"1" => Some(true),
        b"false" | b"off" | b"no" | b"0" | b"" => Some(false),
        _ => None,
    }
}

pub(super) fn array_get(arr: &ArrayHandle, key: &str) -> Option<Zval> {
    arr.query_str(key.as_bytes(), Zval::deref)
}

pub(super) fn to_str(vm: &mut Vm, v: &Zval) -> Option<ZStr> {
    match v {
        Zval::Str(s) => Some(s.clone()),
        other => vm.to_zstr(other),
    }
}

pub(super) fn class_is(o: &ZObj, name: &[u8]) -> bool {
    o.ce().is_subclass_of_name(name)
}

pub(super) fn new_instance(vm: &mut Vm, class: &[u8]) -> Option<ZObj> {
    let ce = vm.find_class(class)?;
    Some(vm.instantiate_raw(&ce))
}

/// Fill the leading slots of a freshly created object.
pub(super) fn fill_slots<const N: usize>(o: &ZObj, offset: usize, values: [Zval; N]) {
    let mut props = o.props.borrow_mut();
    for (i, value) in values.into_iter().enumerate() {
        props[offset + i] = value;
    }
}
