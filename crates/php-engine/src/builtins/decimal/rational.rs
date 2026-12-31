//! `Decimal\Rational` methods.

use super::convert::value_to_rat;
use super::core::*;
use super::error::{parse_error, round_mode, throw, validate_prec};
use super::payload::{RationalData, new_decimal, new_rational, with_rational, zstr};
use crate::args::Arguments as CallArgs;
use crate::array::{Key, ZArray};
use crate::builtins::ext_kit::{bool_arg, int_arg};
use crate::builtins::{arg, this_obj};
use crate::vm::Vm;
use crate::zval::Zval;

fn this_rat(vm: &Vm) -> Option<(crate::object::ZObj, Rat)> {
    let o = this_obj(vm)?;
    let r = with_rational(&o, |r| r.clone())?;
    Some((o, r))
}

pub(super) fn rational_construct(_vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    Zval::Null
}
pub(super) fn rational_value_of(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    match value_to_rat(vm, &arg(args, 0)) {
        Some(r) => new_rational(vm, r),
        None => Zval::Null,
    }
}

fn binop(vm: &mut Vm, args: &CallArgs, op: fn(&Rat, &Rat) -> Result<Rat, DecError>) -> Zval {
    let Some((_, left)) = this_rat(vm) else {
        return Zval::Null;
    };
    let Some(rhs) = value_to_rat(vm, &arg(args, 0)) else {
        return Zval::Null;
    };
    match op(&left, &rhs) {
        Ok(v) => new_rational(vm, v),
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
bin!(rational_add, rat_add);
bin!(rational_sub, rat_sub);
bin!(rational_mul, rat_mul);
bin!(rational_div, rat_div);
bin!(rational_mod, rat_mod);
bin!(rational_rem, rat_rem);

pub(super) fn rational_pow(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_, left)) = this_rat(vm) else {
        return Zval::Null;
    };
    let Some(rhs) = value_to_rat(vm, &arg(args, 0)) else {
        return Zval::Null;
    };
    if !eq_numeric(&rhs.den, &Dec::one()) {
        vm.warn("Decimal arithmetic operand truncated to integer");
    }
    match rat_pow(&left, &rhs) {
        Ok(v) => new_rational(vm, v),
        Err(e) => parse_error(vm, e, None),
    }
}

fn shift_by(vm: &mut Vm, args: &CallArgs, left: bool) -> Zval {
    let Some((_, r)) = this_rat(vm) else {
        return Zval::Null;
    };
    let Some(places_r) = value_to_rat(vm, &arg(args, 0)) else {
        return Zval::Null;
    };
    let places = places_r.to_i64().unwrap_or(0);
    let signed = if left {
        places
    } else {
        match places.checked_neg() {
            Some(v) => v,
            None => return parse_error(vm, DecError::Format, None),
        }
    };
    match rat_shift(&r, signed) {
        Ok(v) => new_rational(vm, v),
        Err(e) => parse_error(vm, e, None),
    }
}
pub(super) fn rational_shiftl(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    shift_by(vm, args, true)
}
pub(super) fn rational_shiftr(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    shift_by(vm, args, false)
}

macro_rules! map_rat {
    ($name:ident, $f:path) => {
        pub(super) fn $name(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
            let Some((_, r)) = this_rat(vm) else {
                return Zval::Null;
            };
            match $f(&r) {
                Ok(v) => new_rational(vm, v),
                Err(e) => parse_error(vm, e, None),
            }
        }
    };
}
map_rat!(rational_floor, rat_floor);
map_rat!(rational_ceil, rat_ceil);
map_rat!(rational_trunc, rat_trunc);

pub(super) fn rational_round(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_, r)) = this_rat(vm) else {
        return Zval::Null;
    };
    let places = int_arg(args, 0, 0);
    let Some(round) = round_mode(vm, int_arg(args, 1, DEFAULT_ROUNDING)) else {
        return Zval::Null;
    };
    let prec = r
        .num
        .digits()
        .saturating_add(places)
        .saturating_add(1)
        .clamp(1, WORK_PREC_CAP);
    match r
        .evaluate(prec)
        .and_then(|d| rescale(&d, places.checked_neg().ok_or(DecError::Format)?, round))
        .and_then(|d| Rat::from_dec(&d))
    {
        Ok(v) => new_rational(vm, v),
        Err(e) => parse_error(vm, e, None),
    }
}
pub(super) fn rational_abs(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some((_, r)) = this_rat(vm) else {
        return Zval::Null;
    };
    new_rational(
        vm,
        Rat {
            num: r.num.abs(),
            den: r.den,
        },
    )
}
pub(super) fn rational_negate(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some((_, r)) = this_rat(vm) else {
        return Zval::Null;
    };
    new_rational(
        vm,
        Rat {
            num: r.num.negate(),
            den: r.den,
        },
    )
}

macro_rules! pred {
    ($name:ident, $f:expr) => {
        pub(super) fn $name(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
            this_rat(vm)
                .map(|(_, r)| Zval::Bool($f(&r)))
                .unwrap_or(Zval::Null)
        }
    };
}
pred!(rational_is_nan, |r: &Rat| r.num.is_nan());
pred!(rational_is_inf, |r: &Rat| r.num.is_inf());
pred!(rational_is_zero, |r: &Rat| r.num.is_zero());
pred!(rational_is_integer, |r: &Rat| !r.num.is_special()
    && eq_numeric(&r.den, &Dec::one()));
pred!(rational_is_even, |r: &Rat| !r.num.is_special()
    && eq_numeric(&r.den, &Dec::one())
    && !is_odd(&r.num));
pred!(rational_is_odd, |r: &Rat| !r.num.is_special()
    && eq_numeric(&r.den, &Dec::one())
    && is_odd(&r.num));
pred!(rational_is_positive, |r: &Rat| !r.num.is_nan()
    && !r.num.is_zero()
    && !r.num.is_neg());
pred!(rational_is_negative, |r: &Rat| !r.num.is_nan()
    && !r.num.is_zero()
    && r.num.is_neg());

pub(super) fn rational_to_string(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some((_, r)) = this_rat(vm) else {
        return Zval::Null;
    };
    match r.to_string() {
        Ok(s) => zstr(s),
        Err(e) => parse_error(vm, e, None),
    }
}
pub(super) fn rational_to_scientific(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_, r)) = this_rat(vm) else {
        return Zval::Null;
    };
    let prec = if super::passed(vm, 0) {
        int_arg(args, 0, DEFAULT_PREC)
    } else {
        DEFAULT_PREC
    };
    if super::passed(vm, 0) && !validate_prec(vm, prec) {
        return Zval::Null;
    }
    match r
        .evaluate(prec.clamp(1, WORK_PREC_CAP))
        .and_then(|d| format_sci(&d))
    {
        Ok(s) => zstr(s),
        Err(e) => parse_error(vm, e, None),
    }
}
pub(super) fn rational_to_fixed(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_, r)) = this_rat(vm) else {
        return Zval::Null;
    };
    let places = int_arg(args, 0, 0);
    let commas = bool_arg(vm, args, 1, false);
    let Some(round) = round_mode(vm, int_arg(args, 2, DEFAULT_ROUNDING)) else {
        return Zval::Null;
    };
    let prec = r
        .num
        .digits()
        .saturating_add(places)
        .saturating_add(1)
        .clamp(1, WORK_PREC_CAP);
    match r
        .evaluate(prec)
        .and_then(|d| format_places(&d, places, commas, round))
    {
        Ok(s) => zstr(s),
        Err(e) => parse_error(vm, e, None),
    }
}
pub(super) fn rational_to_int(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some((_, r)) = this_rat(vm) else {
        return Zval::Null;
    };
    if r.num.is_special() {
        return parse_error(vm, DecError::SpecialToInt, None);
    }
    match rat_trunc(&r).and_then(|t| to_i64(&t.num)) {
        Ok(n) => Zval::Long(n),
        Err(e) => parse_error(vm, e, None),
    }
}
pub(super) fn rational_to_float(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some((_, r)) = this_rat(vm) else {
        return Zval::Null;
    };
    match r.evaluate(16).and_then(|d| to_f64(&d)) {
        Ok(n) => Zval::Double(n),
        Err(DecError::Overflow) => throw(vm, "OverflowException", "Floating point overflow"),
        Err(e) => parse_error(vm, e, None),
    }
}
pub(super) fn rational_to_decimal(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_, r)) = this_rat(vm) else {
        return Zval::Null;
    };
    let prec = int_arg(args, 0, DEFAULT_PREC);
    if !validate_prec(vm, prec) {
        return Zval::Null;
    }
    match r.evaluate(prec.clamp(1, WORK_PREC_CAP)) {
        Ok(d) => new_decimal(vm, d, prec),
        Err(e) => parse_error(vm, e, None),
    }
}
pub(super) fn rational_to_rational(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    this_obj(vm).map(Zval::Obj).unwrap_or(Zval::Null)
}
pub(super) fn rational_compare_method(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((o, _)) = this_rat(vm) else {
        return Zval::Null;
    };
    Zval::Long(super::ops::rational_compare_to(vm, &o, &arg(args, 0)).unwrap_or(1) as i64)
}
pub(super) fn rational_between(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((o, _)) = this_rat(vm) else {
        return Zval::Null;
    };
    let a = super::ops::rational_compare_to(vm, &o, &arg(args, 0));
    let b = super::ops::rational_compare_to(vm, &o, &arg(args, 1));
    Zval::Bool(super::number::between_cmp(
        a,
        b,
        bool_arg(vm, args, 2, true),
    ))
}
pub(super) fn rational_equals(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((o, _)) = this_rat(vm) else {
        return Zval::Null;
    };
    Zval::Bool(super::ops::rational_compare_to(vm, &o, &arg(args, 0)) == Some(0))
}
pub(super) fn rational_serialize(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some((_, r)) = this_rat(vm) else {
        return Zval::Null;
    };
    let mut a = ZArray::new();
    a.set(
        Key::from("num"),
        zstr(format_sci(&r.num).unwrap_or_else(|_| b"NAN".to_vec())),
    );
    a.set(
        Key::from("den"),
        zstr(format_sci(&r.den).unwrap_or_else(|_| b"1E+0".to_vec())),
    );
    Zval::arr(a)
}
pub(super) fn rational_unserialize(vm: &mut Vm, args: &mut CallArgs) -> Zval {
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
    let num = arr.get(&Key::from("num")).map(|v| v.deref());
    let den = arr.get(&Key::from("den")).map(|v| v.deref());
    let (Some(Zval::Str(n)), Some(Zval::Str(d))) = (num, den) else {
        return throw(
            vm,
            "RuntimeException",
            "Failed to unserialize decimal number string",
        );
    };
    match (parse_decimal(n.as_bytes()), parse_decimal(d.as_bytes())) {
        (Ok(num), Ok(den)) => {
            this.native(|r: &mut RationalData| {
                r.value = Rat { num, den };
                r.initialized = true;
            });
            Zval::Null
        }
        _ => throw(
            vm,
            "RuntimeException",
            "Failed to unserialize decimal number string",
        ),
    }
}
