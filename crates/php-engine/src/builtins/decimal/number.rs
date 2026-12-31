//! `Decimal\Number` methods, including helpers used by user subclasses.

use super::core::*;
use super::error::{parse_error, validate_prec};
use super::payload::{
    decimal_data, is_decimal, is_number, is_rational, new_decimal, new_rational, rational_data,
};
use crate::args::Arguments as CallArgs;
use crate::builtins::{arg, this_obj};
use crate::object::ZObj;
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

pub(super) fn number_value_of(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    vm.notice("Number implementations must implement 'valueOf'");
    Zval::Null
}

fn call(vm: &mut Vm, name: &[u8], args: Vec<Zval>) -> Zval {
    let Some(this) = this_obj(vm) else {
        return Zval::Null;
    };
    vm.call_method_by_name(&Zval::Obj(this), name, args)
        .unwrap_or(Zval::Null)
}

pub(super) fn number_floor(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    call(vm, b"round", vec![Zval::Long(0), Zval::Long(ROUND_FLOOR)])
}
pub(super) fn number_ceil(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    call(vm, b"round", vec![Zval::Long(0), Zval::Long(ROUND_CEILING)])
}
pub(super) fn number_trunc(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    call(
        vm,
        b"round",
        vec![Zval::Long(0), Zval::Long(ROUND_TRUNCATE)],
    )
}
pub(super) fn number_negate(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    call(vm, b"mul", vec![Zval::Long(-1)])
}
pub(super) fn number_abs(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(this) = this_obj(vm) else {
        return Zval::Null;
    };
    if is_negative_obj(vm, &this) {
        call(vm, b"negate", vec![])
    } else {
        Zval::Obj(this)
    }
}

pub(super) fn to_string_obj(vm: &mut Vm, o: &ZObj) -> Option<ZStr> {
    if is_decimal(o) {
        return decimal_data(o).and_then(|d| format_fixed(&d.value).ok().map(ZStr::new));
    }
    if is_rational(o) {
        return rational_data(o).and_then(|d| d.value.to_string().ok().map(ZStr::new));
    }
    let ret = vm.call_method_by_name(&Zval::Obj(o.clone()), b"tostring", vec![])?;
    match ret.deref() {
        Zval::Str(s) => Some(s),
        _ => None,
    }
}

pub(super) fn to_float_obj(vm: &mut Vm, o: &ZObj) -> Option<f64> {
    if is_decimal(o) {
        return decimal_data(o).and_then(|d| to_f64(&d.value).ok());
    }
    if is_rational(o) {
        let r = rational_data(o)?;
        return r.value.evaluate(16).ok().and_then(|d| to_f64(&d).ok());
    }
    let ret = vm.call_method_by_name(&Zval::Obj(o.clone()), b"tofloat", vec![])?;
    Some(crate::vm::ops::to_double(&ret))
}

fn is_nan_obj(vm: &mut Vm, o: &ZObj) -> bool {
    to_float_obj(vm, o).is_some_and(f64::is_nan)
}
fn is_inf_obj(vm: &mut Vm, o: &ZObj) -> bool {
    to_float_obj(vm, o).is_some_and(f64::is_infinite)
}
fn is_zero_obj(vm: &mut Vm, o: &ZObj) -> bool {
    compare_obj(vm, o, &Zval::Long(0)) == Some(0)
}
fn is_integer_obj(vm: &mut Vm, o: &ZObj) -> bool {
    if is_nan_obj(vm, o) || is_inf_obj(vm, o) {
        return false;
    }
    let Some(trunc) = vm.call_method_by_name(&Zval::Obj(o.clone()), b"trunc", vec![]) else {
        return false;
    };
    compare_obj(vm, o, &trunc) == Some(0)
}
fn is_negative_obj(vm: &mut Vm, o: &ZObj) -> bool {
    let Some(s) = to_string_obj(vm, o) else {
        return false;
    };
    s.as_bytes().first() == Some(&b'-') && !is_zero_obj(vm, o)
}

fn smart_strcmp(a: &[u8], b: &[u8]) -> i32 {
    let sa = std::str::from_utf8(a)
        .ok()
        .and_then(|s| s.parse::<f64>().ok());
    let sb = std::str::from_utf8(b)
        .ok()
        .and_then(|s| s.parse::<f64>().ok());
    if let (Some(x), Some(y)) = (sa, sb) {
        if x.is_nan() || y.is_nan() {
            return 1;
        }
        return if x == y {
            0
        } else if x < y {
            -1
        } else {
            1
        };
    }
    match a.cmp(b) {
        std::cmp::Ordering::Less => -1,
        std::cmp::Ordering::Equal => 0,
        std::cmp::Ordering::Greater => 1,
    }
}

pub(super) fn compare_obj(vm: &mut Vm, o: &ZObj, other: &Zval) -> Option<i32> {
    if is_decimal(o) {
        return super::ops::decimal_compare_to(vm, o, other);
    }
    if is_rational(o) {
        return super::ops::rational_compare_to(vm, o, other);
    }
    match other.deref() {
        Zval::Null | Zval::Bool(false) => Some(1),
        Zval::Bool(true) => Some(0),
        Zval::Long(_) | Zval::Double(_) => {
            let a = to_float_obj(vm, o)?;
            let b = crate::vm::ops::to_double(&other.deref());
            if a.is_nan() || b.is_nan() {
                None
            } else if a == b {
                Some(0)
            } else if a < b {
                Some(-1)
            } else {
                Some(1)
            }
        }
        Zval::Str(s) => {
            if is_nan_obj(vm, o) {
                return None;
            }
            let left = to_string_obj(vm, o)?;
            Some(smart_strcmp(left.as_bytes(), s.as_bytes()))
        }
        Zval::Obj(other_o) if is_number(&other_o) => {
            if is_nan_obj(vm, o) || is_nan_obj(vm, &other_o) {
                return None;
            }
            let ret = vm.call_method_by_name(
                &Zval::Obj(o.clone()),
                b"compareto",
                vec![Zval::Obj(other_o)],
            )?;
            Some(crate::vm::ops::to_long(&ret) as i32)
        }
        _ => Some(1),
    }
}

macro_rules! pred {
    ($name:ident, $f:expr) => {
        pub(super) fn $name(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
            let Some(o) = this_obj(vm) else {
                return Zval::Null;
            };
            Zval::Bool($f(vm, &o))
        }
    };
}
pred!(number_is_nan, is_nan_obj);
pred!(number_is_inf, is_inf_obj);
pred!(number_is_zero, is_zero_obj);
pred!(number_is_integer, is_integer_obj);
pred!(number_is_negative, is_negative_obj);

pub(super) fn number_is_positive(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    Zval::Bool(!is_negative_obj(vm, &o) && !is_nan_obj(vm, &o) && !is_zero_obj(vm, &o))
}
pub(super) fn number_is_even(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    if !is_integer_obj(vm, &o) {
        return Zval::Bool(false);
    }
    let m = call(vm, b"mod", vec![Zval::Long(2)]);
    let Zval::Obj(obj) = m else {
        return Zval::Bool(false);
    };
    let _ = args;
    Zval::Bool(is_zero_obj(vm, &obj))
}
pub(super) fn number_is_odd(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    if !is_integer_obj(vm, &o) {
        return Zval::Bool(false);
    }
    let m = call(vm, b"mod", vec![Zval::Long(2)]);
    let Zval::Obj(obj) = m else {
        return Zval::Bool(false);
    };
    Zval::Bool(!is_zero_obj(vm, &obj))
}

pub(super) fn number_to_decimal(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let prec = crate::builtins::ext_kit::int_arg(args, 0, DEFAULT_PREC);
    if !validate_prec(vm, prec) {
        return Zval::Null;
    }
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let Some(s) = to_string_obj(vm, &o) else {
        return Zval::Null;
    };
    match parse_decimal(s.as_bytes()) {
        Ok(d) => new_decimal(vm, d, prec),
        Err(e) => parse_error(vm, e, Some(s.as_bytes())),
    }
}
pub(super) fn number_to_rational(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let Some(s) = to_string_obj(vm, &o) else {
        return Zval::Null;
    };
    match parse_decimal(s.as_bytes()).and_then(|d| Rat::from_dec(&d)) {
        Ok(r) => new_rational(vm, r),
        Err(e) => parse_error(vm, e, Some(s.as_bytes())),
    }
}

pub(super) fn between_cmp(a: Option<i32>, b: Option<i32>, inclusive: bool) -> bool {
    let (Some(a), Some(b)) = (a, b) else {
        return false;
    };
    if inclusive {
        (a >= 0 && b <= 0) || (a <= 0 && b >= 0)
    } else {
        (a > 0 && b < 0) || (a < 0 && b > 0)
    }
}

pub(super) fn number_between(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let a = compare_obj(vm, &o, &arg(args, 0));
    let b = compare_obj(vm, &o, &arg(args, 1));
    Zval::Bool(between_cmp(
        a,
        b,
        crate::builtins::ext_kit::bool_arg(vm, args, 2, true),
    ))
}
pub(super) fn number_equals(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    Zval::Bool(compare_obj(vm, &o, &arg(args, 0)) == Some(0))
}
pub(super) fn number_tostring(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    match to_string_obj(vm, &o) {
        Some(s) => Zval::Str(s),
        None => Zval::Null,
    }
}
