//! `Decimal\Decimal` methods.

use super::convert::value_to_dec;
use super::core::*;
use super::error::{parse_error, round_mode, throw, validate_prec};
use super::payload::{DecimalData, new_decimal, new_rational, zstr};
use crate::args::Arguments as CallArgs;
use crate::array::{Key, ZArray};
use crate::builtins::ext_kit::{bool_arg, int_arg};
use crate::builtins::{arg, this_obj};
use crate::vm::Vm;
use crate::zval::Zval;

fn this_parts(vm: &Vm) -> Option<(crate::object::ZObj, Dec, i64)> {
    let o = this_obj(vm)?;
    let (v, p) = super::convert::decimal_parts(&o)?;
    Some((o, v, p))
}

fn arith_prec(prec: i64) -> i64 {
    prec.clamp(MIN_PREC, MAX_PREC)
}

pub(super) fn decimal_construct(_vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    Zval::Null
}

pub(super) fn decimal_value_of(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let value = arg(args, 0);
    let given = super::passed(vm, 1);
    let prec = if given {
        match arg(args, 1) {
            Zval::Null => {
                vm.throw_error("OutOfRangeException", "Decimal precision out of range");
                return Zval::Null;
            }
            Zval::Long(n) => n,
            other => crate::vm::ops::to_long(&other),
        }
    } else {
        DEFAULT_PREC
    };
    if given && !validate_prec(vm, prec) {
        return Zval::Null;
    }
    match value.deref() {
        Zval::Obj(o) if super::payload::is_decimal(&o) => {
            let (v, src_prec) = super::convert::decimal_parts(&o).unwrap();
            new_decimal(vm, v, if given { prec } else { src_prec })
        }
        Zval::Obj(o) if super::payload::is_rational(&o) => {
            let r = super::payload::rational_data(&o).unwrap();
            match r.value.evaluate(arith_prec(prec)) {
                Ok(d) => new_decimal(vm, d, prec),
                Err(e) => parse_error(vm, e, None),
            }
        }
        Zval::Obj(o) if super::payload::is_number(&o) => vm
            .call_method_by_name(&Zval::Obj(o), b"todecimal", vec![Zval::Long(prec)])
            .unwrap_or(Zval::Null),
        other => match super::convert::scalar_to_dec(vm, &other) {
            Some(d) => new_decimal(vm, d, if given { prec } else { DEFAULT_PREC }),
            None => Zval::Null,
        },
    }
}

fn binop(vm: &mut Vm, args: &CallArgs, op: fn(&Dec, &Dec, i64) -> Result<Dec, DecError>) -> Zval {
    let Some((_, left, prec)) = this_parts(vm) else {
        return Zval::Null;
    };
    let parse_prec = (prec + 2).min(WORK_PREC_CAP);
    let Some(rhs) = value_to_dec(vm, &arg(args, 0), parse_prec) else {
        return Zval::Null;
    };
    match op(&left, &rhs, arith_prec(prec)) {
        Ok(v) => new_decimal(vm, v, prec),
        Err(e) => parse_error(vm, e, None),
    }
}

fn unary(vm: &mut Vm, op: fn(&Dec, i64) -> Result<Dec, DecError>) -> Zval {
    let Some((_, left, prec)) = this_parts(vm) else {
        return Zval::Null;
    };
    match op(&left, arith_prec(prec)) {
        Ok(v) => new_decimal(vm, v, prec),
        Err(e) => parse_error(vm, e, None),
    }
}

macro_rules! bin {
    ($name:ident, $op:path) => {
        pub(super) fn $name(vm: &mut Vm, args: &mut CallArgs) -> Zval {
            binop(vm, args, $op)
        }
    };
}
macro_rules! un {
    ($name:ident, $op:path) => {
        pub(super) fn $name(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
            unary(vm, $op)
        }
    };
}
bin!(decimal_add, add);
bin!(decimal_sub, sub);
bin!(decimal_mul, mul);
bin!(decimal_div, div);
bin!(decimal_mod, modulo);
bin!(decimal_rem, rem);
bin!(decimal_pow, pow);
un!(decimal_ln, ln);
un!(decimal_exp, exp);
un!(decimal_log10, log10);
un!(decimal_sqrt, sqrt);
un!(decimal_trim, reduce);

fn shift_places(vm: &mut Vm, v: &Zval) -> Option<i64> {
    let d = value_to_dec(vm, v, DEFAULT_PREC)?;
    if is_integer(&d) {
        to_i64(&d).ok()
    } else {
        vm.warn("Decimal arithmetic operand truncated to integer");
        to_i64(&trunc_int(&d)).ok()
    }
}

pub(super) fn decimal_shiftl(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_, left, prec)) = this_parts(vm) else {
        return Zval::Null;
    };
    let Some(places) = shift_places(vm, &arg(args, 0)) else {
        return Zval::Null;
    };
    match shift(&left, places) {
        Ok(v) => new_decimal(vm, v, prec),
        Err(e) => parse_error(vm, e, None),
    }
}
pub(super) fn decimal_shiftr(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_, left, prec)) = this_parts(vm) else {
        return Zval::Null;
    };
    let Some(places) = shift_places(vm, &arg(args, 0)) else {
        return Zval::Null;
    };
    match places
        .checked_neg()
        .ok_or(DecError::Format)
        .and_then(|p| shift(&left, p))
    {
        Ok(v) => new_decimal(vm, v, prec),
        Err(e) => parse_error(vm, e, None),
    }
}

macro_rules! map_dec {
    ($name:ident, $f:expr) => {
        pub(super) fn $name(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
            let Some((_, v, prec)) = this_parts(vm) else {
                return Zval::Null;
            };
            new_decimal(vm, $f(&v), prec)
        }
    };
}
map_dec!(decimal_floor, floor);
map_dec!(decimal_ceil, ceil);
map_dec!(decimal_trunc, trunc_int);
map_dec!(decimal_abs, Dec::abs);
map_dec!(decimal_negate, Dec::negate);

pub(super) fn decimal_round(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_, v, prec)) = this_parts(vm) else {
        return Zval::Null;
    };
    let places = int_arg(args, 0, 0);
    let Some(round) = round_mode(vm, int_arg(args, 1, DEFAULT_ROUNDING)) else {
        return Zval::Null;
    };
    match places
        .checked_neg()
        .ok_or(DecError::Format)
        .and_then(|exp| rescale(&v, exp, round))
    {
        Ok(r) => new_decimal(vm, r, prec),
        Err(e) => parse_error(vm, e, None),
    }
}
pub(super) fn decimal_reduce(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some((_, v, prec)) = this_parts(vm) else {
        return Zval::Null;
    };
    match round_to_prec(&v, arith_prec(prec), Round::HalfEven) {
        Ok(r) => new_decimal(vm, r, prec),
        Err(e) => parse_error(vm, e, None),
    }
}
pub(super) fn decimal_precision(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    this_parts(vm)
        .map(|(_, _, p)| Zval::Long(p))
        .unwrap_or(Zval::Null)
}

macro_rules! pred {
    ($name:ident, $f:expr) => {
        pub(super) fn $name(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
            this_parts(vm)
                .map(|(_, v, _)| Zval::Bool($f(&v)))
                .unwrap_or(Zval::Null)
        }
    };
}
pred!(decimal_is_nan, Dec::is_nan);
pred!(decimal_is_inf, Dec::is_inf);
pred!(decimal_is_zero, Dec::is_zero);
pred!(decimal_is_integer, is_integer);
pred!(decimal_is_odd, is_odd);
pred!(decimal_is_even, is_even);
pred!(decimal_is_positive, |d: &Dec| !d.is_nan()
    && !d.is_zero()
    && !d.is_neg());
pred!(decimal_is_negative, |d: &Dec| !d.is_nan()
    && !d.is_zero()
    && d.is_neg());

pub(super) fn decimal_to_string(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some((_, v, _)) = this_parts(vm) else {
        return Zval::Null;
    };
    match format_fixed(&v) {
        Ok(s) => zstr(s),
        Err(e) => parse_error(vm, e, None),
    }
}
pub(super) fn decimal_to_scientific(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some((_, v, _)) = this_parts(vm) else {
        return Zval::Null;
    };
    match format_sci(&v) {
        Ok(s) => zstr(s),
        Err(e) => parse_error(vm, e, None),
    }
}
pub(super) fn decimal_to_fixed(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_, v, _)) = this_parts(vm) else {
        return Zval::Null;
    };
    let places = int_arg(args, 0, 0);
    let commas = bool_arg(vm, args, 1, false);
    let Some(round) = round_mode(vm, int_arg(args, 2, DEFAULT_ROUNDING)) else {
        return Zval::Null;
    };
    match format_places(&v, places, commas, round) {
        Ok(s) => zstr(s),
        Err(e) => parse_error(vm, e, None),
    }
}
pub(super) fn decimal_to_int(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some((_, v, _)) = this_parts(vm) else {
        return Zval::Null;
    };
    match to_i64(&v) {
        Ok(n) => Zval::Long(n),
        Err(e) => parse_error(vm, e, None),
    }
}
pub(super) fn decimal_to_float(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some((_, v, _)) = this_parts(vm) else {
        return Zval::Null;
    };
    match to_f64(&v) {
        Ok(n) => Zval::Double(n),
        Err(DecError::Overflow) => throw(vm, "OverflowException", "Floating point overflow"),
        Err(e) => parse_error(vm, e, None),
    }
}
pub(super) fn decimal_to_decimal(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_, v, _)) = this_parts(vm) else {
        return Zval::Null;
    };
    let prec = int_arg(args, 0, DEFAULT_PREC);
    if !validate_prec(vm, prec) {
        return Zval::Null;
    }
    new_decimal(vm, v, prec)
}
pub(super) fn decimal_to_rational(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some((_, v, _)) = this_parts(vm) else {
        return Zval::Null;
    };
    match Rat::from_dec(&v) {
        Ok(r) => new_rational(vm, r),
        Err(e) => parse_error(vm, e, None),
    }
}

pub(super) fn decimal_compare_method(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((o, _, _)) = this_parts(vm) else {
        return Zval::Null;
    };
    Zval::Long(super::ops::decimal_compare_to(vm, &o, &arg(args, 0)).unwrap_or(1) as i64)
}
pub(super) fn decimal_between(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((o, _, _)) = this_parts(vm) else {
        return Zval::Null;
    };
    let a = super::ops::decimal_compare_to(vm, &o, &arg(args, 0));
    let b = super::ops::decimal_compare_to(vm, &o, &arg(args, 1));
    Zval::Bool(super::number::between_cmp(
        a,
        b,
        bool_arg(vm, args, 2, true),
    ))
}
pub(super) fn decimal_equals(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((o, _, _)) = this_parts(vm) else {
        return Zval::Null;
    };
    Zval::Bool(super::ops::decimal_compare_to(vm, &o, &arg(args, 0)) == Some(0))
}

pub(super) fn decimal_serialize(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some((_, v, prec)) = this_parts(vm) else {
        return Zval::Null;
    };
    let mut a = ZArray::new();
    a.set(
        Key::from("value"),
        zstr(format_sci(&v).unwrap_or_else(|_| b"NAN".to_vec())),
    );
    a.set(Key::from("precision"), Zval::Long(prec));
    Zval::arr(a)
}
pub(super) fn decimal_unserialize(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(this) = this_obj(vm) else {
        return Zval::Null;
    };
    let data = arg(args, 0);
    let Zval::Arr(arr) = data.deref() else {
        return throw(
            vm,
            "RuntimeException",
            "Failed to unserialize decimal number string",
        );
    };
    let value = arr.get(&Key::from("value")).map(|v| v.deref());
    let prec = arr.get(&Key::from("precision")).map(|v| v.deref());
    let (Some(Zval::Str(s)), Some(Zval::Long(p))) = (value, prec) else {
        return throw(
            vm,
            "RuntimeException",
            "Failed to unserialize decimal number string",
        );
    };
    if !validate_prec(vm, p) {
        return Zval::Null;
    }
    match parse_decimal(s.as_bytes()) {
        Ok(v) => {
            this.native(|d: &mut DecimalData| {
                d.value = v;
                d.prec = p;
                d.initialized = true;
            });
            Zval::Null
        }
        Err(_) => throw(
            vm,
            "RuntimeException",
            "Failed to unserialize decimal number string",
        ),
    }
}
