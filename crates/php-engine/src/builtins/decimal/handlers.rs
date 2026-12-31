//! Object handlers for Decimal, Rational and Number subclasses.

use super::core::*;
use super::error::{parse_error, throw};
use super::payload::{
    is_decimal, is_native_number, is_number, is_rational, with_decimal, with_rational,
};
use crate::array::{Key, ZArray};
use crate::builtins::classes::NumWant;
use crate::object::ZObj;
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

pub(super) fn cast_bool(_o: &ZObj) -> bool {
    true
}
pub(super) fn decimal_cast_string(o: &ZObj) -> ZStr {
    with_decimal(o, |d, _| ZStr::new(format_cast(d))).unwrap_or_else(|| ZStr::new(b"NAN".to_vec()))
}
pub(super) fn rational_cast_string(o: &ZObj) -> ZStr {
    with_rational(o, |r| {
        ZStr::new(r.to_string().unwrap_or_else(|_| format_cast(&r.num)))
    })
    .unwrap_or_else(|| ZStr::new(b"NAN".to_vec()))
}

pub(super) fn debug_info(vm: &mut Vm, o: &ZObj) -> ZArray {
    object_properties(vm, o, true).unwrap_or_default()
}

pub(super) fn object_properties(_vm: &mut Vm, o: &ZObj, _for_debug: bool) -> Option<ZArray> {
    if is_decimal(o) {
        return o.native(|data: &mut super::payload::DecimalData| {
            let mut a = ZArray::new();
            if !data.initialized {
                return a;
            }
            a.set(
                Key::from("value"),
                Zval::Str(ZStr::new(format_cast(&data.value))),
            );
            a.set(Key::from("precision"), Zval::Long(data.prec));
            a
        });
    }
    if is_rational(o) {
        return o.native(|data: &mut super::payload::RationalData| {
            let mut a = ZArray::new();
            if !data.initialized {
                return a;
            }
            a.set(
                Key::from("num"),
                Zval::Str(ZStr::new(format_cast(&data.value.num))),
            );
            a.set(
                Key::from("den"),
                Zval::Str(ZStr::new(format_cast(&data.value.den))),
            );
            a
        });
    }
    None
}

fn blocked(vm: &mut Vm) {
    vm.notice("Object properties are not supported");
}

pub(super) fn read_property(vm: &mut Vm, o: &ZObj, _name: &ZStr, _is: bool) -> Option<Zval> {
    if is_native_number(o) {
        blocked(vm);
        return Some(Zval::Null);
    }
    None
}
pub(super) fn write_property(
    vm: &mut Vm,
    o: &ZObj,
    _name: &ZStr,
    _v: &Zval,
) -> Option<Option<Zval>> {
    if is_native_number(o) {
        blocked(vm);
        return Some(None);
    }
    None
}
pub(super) fn unset_property(vm: &mut Vm, o: &ZObj, _name: &ZStr) -> bool {
    if is_native_number(o) {
        blocked(vm);
        return true;
    }
    false
}
pub(super) fn isset_property(vm: &mut Vm, o: &ZObj, _name: &ZStr, _empty: bool) -> Option<bool> {
    if is_native_number(o) {
        blocked(vm);
        return Some(false);
    }
    None
}

pub(super) fn cast_number(vm: &mut Vm, o: &ZObj, want: NumWant) -> Option<Zval> {
    if is_decimal(o) {
        return with_decimal(o, |d, _| match want {
            NumWant::Bool => Zval::Bool(true),
            NumWant::Long | NumWant::Number => match to_i64(d) {
                Ok(n) => Zval::Long(n),
                Err(e) => {
                    parse_error(vm, e, None);
                    Zval::Long(0)
                }
            },
            NumWant::Double => match to_f64(d) {
                Ok(n) => Zval::Double(n),
                Err(DecError::Overflow) => {
                    throw(vm, "OverflowException", "Floating point overflow");
                    Zval::Double(0.0)
                }
                Err(e) => {
                    parse_error(vm, e, None);
                    Zval::Double(0.0)
                }
            },
        });
    }
    if is_rational(o) {
        return with_rational(o, |r| match want {
            NumWant::Bool => Zval::Bool(true),
            NumWant::Long | NumWant::Number => {
                if r.num.is_special() {
                    parse_error(vm, DecError::SpecialToInt, None);
                    Zval::Long(0)
                } else {
                    match rat_trunc(r).and_then(|t| to_i64(&t.num)) {
                        Ok(n) => Zval::Long(n),
                        Err(e) => {
                            parse_error(vm, e, None);
                            Zval::Long(0)
                        }
                    }
                }
            }
            NumWant::Double => match r.evaluate(16).and_then(|d| to_f64(&d)) {
                Ok(n) => Zval::Double(n),
                Err(DecError::Overflow) => {
                    throw(vm, "OverflowException", "Floating point overflow");
                    Zval::Double(0.0)
                }
                Err(e) => {
                    parse_error(vm, e, None);
                    Zval::Double(0.0)
                }
            },
        });
    }
    if is_number(o) {
        return Some(match want {
            NumWant::Bool => Zval::Bool(true),
            NumWant::Long | NumWant::Number => {
                let ret = vm.call_method_by_name(&Zval::Obj(o.clone()), b"toint", vec![])?;
                Zval::Long(crate::vm::ops::to_long(&ret))
            }
            NumWant::Double => {
                let ret = vm.call_method_by_name(&Zval::Obj(o.clone()), b"tofloat", vec![])?;
                Zval::Double(crate::vm::ops::to_double(&ret))
            }
        });
    }
    None
}
