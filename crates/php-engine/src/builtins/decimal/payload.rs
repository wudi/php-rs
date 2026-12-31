//! Native object payloads and constructors.

use std::rc::Rc;

use super::core::{DEFAULT_PREC, Dec, Rat};
use crate::class::ClassEntry;
use crate::object::{Extra, NativeData, ZObj};
use crate::vm::Vm;
use crate::zval::Zval;

#[derive(Clone)]
pub(super) struct DecimalData {
    pub value: Dec,
    pub prec: i64,
    pub initialized: bool,
}

#[derive(Clone)]
pub(super) struct RationalData {
    pub value: Rat,
    pub initialized: bool,
}

impl NativeData for DecimalData {
    fn trace(&self, _visit: &mut dyn FnMut(&Zval)) {}
}
impl NativeData for RationalData {
    fn trace(&self, _visit: &mut dyn FnMut(&Zval)) {}
}

pub(super) fn create_decimal(_vm: &mut Vm, _ce: &Rc<ClassEntry>) -> Extra {
    Extra::Native(Box::new(DecimalData {
        value: Dec::zero(false, 0),
        prec: DEFAULT_PREC,
        initialized: false,
    }))
}
pub(super) fn create_rational(_vm: &mut Vm, _ce: &Rc<ClassEntry>) -> Extra {
    Extra::Native(Box::new(RationalData {
        value: Rat::nan(),
        initialized: false,
    }))
}

pub(super) fn clone_decimal(_vm: &mut Vm, o: &ZObj) -> Option<Extra> {
    o.native(|d: &mut DecimalData| Extra::Native(Box::new(d.clone())))
}
pub(super) fn clone_rational(_vm: &mut Vm, o: &ZObj) -> Option<Extra> {
    o.native(|d: &mut RationalData| Extra::Native(Box::new(d.clone())))
}

pub(super) fn is_decimal(o: &ZObj) -> bool {
    o.native(|_: &mut DecimalData| ()).is_some()
}
pub(super) fn is_rational(o: &ZObj) -> bool {
    o.native(|_: &mut RationalData| ()).is_some()
}
pub(super) fn is_number(o: &ZObj) -> bool {
    o.ce().is_subclass_of_name(b"decimal\\number") || o.ce().lcname.as_bytes() == b"decimal\\number"
}
pub(super) fn is_native_number(o: &ZObj) -> bool {
    is_decimal(o) || is_rational(o)
}

pub(super) fn decimal_data(o: &ZObj) -> Option<DecimalData> {
    o.native(|d: &mut DecimalData| d.clone())
}
pub(super) fn rational_data(o: &ZObj) -> Option<RationalData> {
    o.native(|d: &mut RationalData| d.clone())
}

pub(super) fn with_decimal<R>(o: &ZObj, f: impl FnOnce(&Dec, i64) -> R) -> Option<R> {
    o.native(|d: &mut DecimalData| f(&d.value, d.prec))
}
pub(super) fn with_rational<R>(o: &ZObj, f: impl FnOnce(&Rat) -> R) -> Option<R> {
    o.native(|d: &mut RationalData| f(&d.value))
}

pub(super) fn new_decimal(vm: &mut Vm, value: Dec, prec: i64) -> Zval {
    let Some(ce) = vm.find_class_noload(b"Decimal\\Decimal") else {
        return Zval::Null;
    };
    let obj = vm.instantiate_raw(&ce);
    obj.native(|d: &mut DecimalData| {
        d.value = value;
        d.prec = prec;
        d.initialized = true;
    });
    Zval::Obj(obj)
}
pub(super) fn new_rational(vm: &mut Vm, value: Rat) -> Zval {
    let Some(ce) = vm.find_class_noload(b"Decimal\\Rational") else {
        return Zval::Null;
    };
    let obj = vm.instantiate_raw(&ce);
    obj.native(|d: &mut RationalData| {
        d.value = value;
        d.initialized = true;
    });
    Zval::Obj(obj)
}

pub(super) fn zstr(bytes: Vec<u8>) -> Zval {
    Zval::Str(crate::zval::ZStr::new(bytes))
}
