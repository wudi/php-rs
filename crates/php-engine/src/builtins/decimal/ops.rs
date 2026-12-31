//! Operator overloading and comparison.

use super::convert::{decimal_parts, value_to_dec, value_to_rat};
use super::core::*;
use super::error::parse_error;
use super::payload::{
    is_decimal, is_native_number, is_number, is_rational, new_decimal, new_rational, with_decimal,
    with_rational,
};
use crate::object::ZObj;
use crate::opcode::Opcode;
use crate::vm::Vm;
use crate::zval::Zval;

pub(super) fn decimal_compare_to_val(
    vm: &mut Vm,
    left: &Dec,
    prec: i64,
    other: &Zval,
) -> Option<i32> {
    match other.deref() {
        Zval::Null | Zval::Bool(false) => Some(1),
        Zval::Bool(true) => Some(0),
        Zval::Long(n) => cmp_f64(left, n as f64),
        Zval::Double(b) => cmp_f64(left, b),
        Zval::Str(s) => {
            if left.is_nan() {
                return None;
            }
            match parse_decimal(s.as_bytes()) {
                Ok(rhs) => cmp(left, &rhs),
                Err(_) => Some(1),
            }
        }
        Zval::Obj(o) if is_decimal(&o) => {
            let (rhs, rhs_prec) = with_decimal(&o, |d, p| (d.clone(), p)).unwrap();
            match cmp(left, &rhs) {
                Some(0) => Some(match prec.cmp(&rhs_prec) {
                    std::cmp::Ordering::Less => -1,
                    std::cmp::Ordering::Equal => 0,
                    std::cmp::Ordering::Greater => 1,
                }),
                other => other,
            }
        }
        Zval::Obj(o) if is_rational(&o) => {
            if left.is_nan() {
                return None;
            }
            let rhs = with_rational(&o, |r| r.clone()).unwrap();
            if rhs.num.is_nan() {
                return None;
            }
            let scaled = mul(left, &rhs.den, left.digits().max(1)).unwrap_or(Dec::Nan);
            cmp(&scaled, &rhs.num)
        }
        Zval::Obj(o) if is_number(&o) => {
            if left.is_nan() {
                return None;
            }
            match vm.call_method_by_name(&Zval::Obj(o), b"todecimal", vec![Zval::Long(prec)]) {
                Some(Zval::Obj(d)) if is_decimal(&d) => {
                    let rhs = with_decimal(&d, |v, _| v.clone()).unwrap();
                    cmp(left, &rhs)
                }
                _ => Some(1),
            }
        }
        _ => Some(1),
    }
}

fn cmp_f64(left: &Dec, b: f64) -> Option<i32> {
    let a = to_f64(left).unwrap_or(f64::NAN);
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

pub(super) fn decimal_compare_to(vm: &mut Vm, o: &ZObj, other: &Zval) -> Option<i32> {
    let (v, prec) = decimal_parts(o)?;
    decimal_compare_to_val(vm, &v, prec, other)
}

pub(super) fn rational_compare_to_val(vm: &mut Vm, left: &Rat, other: &Zval) -> Option<i32> {
    match other.deref() {
        Zval::Null | Zval::Bool(false) => Some(1),
        Zval::Bool(true) => Some(0),
        Zval::Long(_) | Zval::Double(_) => {
            let a = left
                .evaluate(16)
                .ok()
                .and_then(|d| to_f64(&d).ok())
                .unwrap_or(f64::NAN);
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
            if left.num.is_nan() {
                return None;
            }
            let prec = (s.as_bytes().len() as i64 + 10).min(WORK_PREC_CAP);
            let eval = left.evaluate(prec).unwrap_or(Dec::Nan);
            match parse_decimal(s.as_bytes()) {
                Ok(rhs) => cmp(&eval, &rhs),
                Err(_) => Some(1),
            }
        }
        Zval::Obj(o) if is_rational(&o) => {
            let rhs = with_rational(&o, |r| r.clone()).unwrap();
            rat_cmp(left, &rhs)
        }
        Zval::Obj(o) if is_decimal(&o) => {
            let rhs = with_decimal(&o, |d, _| d.clone()).unwrap();
            if left.num.is_nan() || rhs.is_nan() {
                return None;
            }
            let scaled = mul(&rhs, &left.den, rhs.digits().max(1)).unwrap_or(Dec::Nan);
            cmp(&left.num, &scaled)
        }
        Zval::Obj(o) if is_number(&o) => match value_to_rat(vm, &Zval::Obj(o)) {
            Some(rhs) => rat_cmp(left, &rhs),
            None => Some(1),
        },
        _ => Some(1),
    }
}

pub(super) fn rational_compare_to(vm: &mut Vm, o: &ZObj, other: &Zval) -> Option<i32> {
    with_rational(o, |r| r.clone()).and_then(|r| rational_compare_to_val(vm, &r, other))
}

fn invert(c: i32, yes: bool) -> i32 {
    if yes { -c } else { c }
}

fn compare_objects(
    vm: &mut Vm,
    a: &Zval,
    b: &Zval,
    pred: fn(&ZObj) -> bool,
    cmp: fn(&mut Vm, &ZObj, &Zval) -> Option<i32>,
) -> Option<i32> {
    let (left, right, inv) = match (a.deref(), b.deref()) {
        (Zval::Obj(o), _) if pred(&o) => (o, b.clone(), false),
        (_, Zval::Obj(o)) if pred(&o) => (o, a.clone(), true),
        _ => return None,
    };
    match cmp(vm, &left, &right) {
        Some(c) => Some(invert(c, inv)),
        None => Some(1),
    }
}

fn is_user_number(o: &ZObj) -> bool {
    is_number(o) && !is_native_number(o)
}

pub(super) fn decimal_compare(vm: &mut Vm, a: &Zval, b: &Zval) -> Option<i32> {
    compare_objects(vm, a, b, is_decimal, decimal_compare_to)
}
pub(super) fn rational_compare(vm: &mut Vm, a: &Zval, b: &Zval) -> Option<i32> {
    compare_objects(vm, a, b, is_rational, rational_compare_to)
}
pub(super) fn number_compare(vm: &mut Vm, a: &Zval, b: &Zval) -> Option<i32> {
    compare_objects(vm, a, b, is_user_number, super::number::compare_obj)
}

fn unsupported_op(vm: &mut Vm) -> Option<Zval> {
    vm.throw_error(
        "ArithmeticError",
        "Operator not supported by decimal numbers",
    );
    Some(Zval::Null)
}

fn handled_arith(code: Opcode) -> bool {
    matches!(
        code,
        Opcode::Add
            | Opcode::Sub
            | Opcode::Mul
            | Opcode::Div
            | Opcode::Mod
            | Opcode::Pow
            | Opcode::Sl
            | Opcode::Sr
    )
}

pub(super) fn decimal_operation(vm: &mut Vm, code: Opcode, a: &Zval, b: &Zval) -> Option<Zval> {
    let involved = matches!(a.deref(), Zval::Obj(o) if is_decimal(&o))
        || matches!(b.deref(), Zval::Obj(o) if is_decimal(&o));
    if !involved {
        return None;
    }
    if !handled_arith(code) {
        return unsupported_op(vm);
    }
    let prec = match (a.deref(), b.deref()) {
        (Zval::Obj(o), Zval::Obj(p)) if is_decimal(&o) && is_decimal(&p) => {
            decimal_parts(&o)?.1.min(decimal_parts(&p)?.1)
        }
        (Zval::Obj(o), _) if is_decimal(&o) => decimal_parts(&o)?.1,
        (_, Zval::Obj(o)) if is_decimal(&o) => decimal_parts(&o)?.1,
        _ => DEFAULT_PREC,
    };
    let parse_prec = (prec + 2).min(WORK_PREC_CAP);
    let Some(lv) = value_to_dec(vm, a, parse_prec) else {
        return Some(new_decimal(vm, Dec::Nan, prec));
    };
    let Some(rv) = value_to_dec(vm, b, parse_prec) else {
        return Some(new_decimal(vm, Dec::Nan, prec));
    };
    let work = prec.clamp(MIN_PREC, MAX_PREC);
    let result = match code {
        Opcode::Add => add(&lv, &rv, work),
        Opcode::Sub => sub(&lv, &rv, work),
        Opcode::Mul => mul(&lv, &rv, work),
        Opcode::Div => div(&lv, &rv, work),
        Opcode::Mod => modulo(&lv, &rv, work),
        Opcode::Pow => pow(&lv, &rv, work),
        Opcode::Sl | Opcode::Sr => {
            if !is_integer(&rv) {
                vm.warn("Decimal arithmetic operand truncated to integer");
            }
            let places = to_i64(&trunc_int(&rv)).unwrap_or(0);
            if code == Opcode::Sl {
                shift(&lv, places)
            } else {
                match places.checked_neg() {
                    Some(p) => shift(&lv, p),
                    None => Err(DecError::Format),
                }
            }
        }
        _ => return None,
    };
    match result {
        Ok(v) => Some(new_decimal(vm, v, prec)),
        Err(DecError::DivZero) => {
            vm.throw_error("DivisionByZeroError", "Division by zero");
            Some(new_decimal(vm, Dec::Nan, prec))
        }
        Err(e) => {
            parse_error(vm, e, None);
            Some(new_decimal(vm, Dec::Nan, prec))
        }
    }
}

pub(super) fn rational_operation(vm: &mut Vm, code: Opcode, a: &Zval, b: &Zval) -> Option<Zval> {
    let involved = matches!(a.deref(), Zval::Obj(o) if is_rational(&o))
        || matches!(b.deref(), Zval::Obj(o) if is_rational(&o));
    if !involved {
        return None;
    }
    if !handled_arith(code) {
        return unsupported_op(vm);
    }
    let Some(lv) = value_to_rat(vm, a) else {
        return Some(new_rational(vm, Rat::nan()));
    };
    let Some(rv) = value_to_rat(vm, b) else {
        return Some(new_rational(vm, Rat::nan()));
    };
    let result = match code {
        Opcode::Add => rat_add(&lv, &rv),
        Opcode::Sub => rat_sub(&lv, &rv),
        Opcode::Mul => rat_mul(&lv, &rv),
        Opcode::Div => rat_div(&lv, &rv),
        Opcode::Mod => rat_mod(&lv, &rv),
        Opcode::Pow => {
            if !eq_numeric(&rv.den, &Dec::one()) {
                vm.warn("Decimal arithmetic operand truncated to integer");
            }
            rat_pow(&lv, &rv)
        }
        Opcode::Sl | Opcode::Sr => {
            let places = rv.to_i64().unwrap_or(0);
            if code == Opcode::Sl {
                rat_shift(&lv, places)
            } else {
                match places.checked_neg() {
                    Some(p) => rat_shift(&lv, p),
                    None => Err(DecError::Format),
                }
            }
        }
        _ => return None,
    };
    match result {
        Ok(v) => Some(new_rational(vm, v)),
        Err(DecError::DivZero) => {
            vm.throw_error("DivisionByZeroError", "Division by zero");
            Some(new_rational(vm, Rat::nan()))
        }
        Err(e) => {
            parse_error(vm, e, None);
            Some(new_rational(vm, Rat::nan()))
        }
    }
}

fn op_name(code: Opcode) -> Option<&'static [u8]> {
    Some(match code {
        Opcode::Add => b"add",
        Opcode::Sub => b"sub",
        Opcode::Mul => b"mul",
        Opcode::Div => b"div",
        Opcode::Mod => b"mod",
        Opcode::Pow => b"pow",
        Opcode::Sl => b"shiftl",
        Opcode::Sr => b"shiftr",
        _ => return None,
    })
}

pub(super) fn number_operation(vm: &mut Vm, code: Opcode, a: &Zval, b: &Zval) -> Option<Zval> {
    let involved = matches!(a.deref(), Zval::Obj(ref o) if is_number(o) && !is_native_number(o))
        || matches!(b.deref(), Zval::Obj(ref o) if is_number(o) && !is_native_number(o));
    if !involved {
        return None;
    }
    let Some(name) = op_name(code) else {
        return unsupported_op(vm);
    };
    match a.deref() {
        Zval::Obj(o) if is_number(&o) && !is_native_number(&o) => {
            vm.call_method_by_name(&Zval::Obj(o), name, vec![b.clone()])
        }
        _ => match b.deref() {
            Zval::Obj(o) if is_number(&o) && !is_native_number(&o) => {
                let tmp =
                    vm.call_method_by_name(&Zval::Obj(o.clone()), b"valueof", vec![a.clone()])?;
                let Zval::Obj(n) = tmp.deref() else {
                    return Some(Zval::Null);
                };
                vm.call_method_by_name(&Zval::Obj(n), name, vec![b.clone()])
            }
            _ => None,
        },
    }
}
