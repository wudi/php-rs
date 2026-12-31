//! Frameless fast paths for cheap Decimal and Rational predicates.

use crate::builtins::classes::DirectMethod;
use crate::object::ZObj;
use crate::zval::Zval;

use super::core::{is_even, is_integer, is_odd};
use super::payload::{DecimalData, RationalData};

const fn method(name: &'static str, call: fn(&ZObj, &[&Zval]) -> Option<Zval>) -> DirectMethod {
    DirectMethod {
        name: name.as_bytes(),
        call,
    }
}

fn decimal_pred(o: &ZObj, args: &[&Zval], f: impl FnOnce(&DecimalData) -> bool) -> Option<Zval> {
    if !args.is_empty() {
        return None;
    }
    o.native(|d: &mut DecimalData| Zval::Bool(f(d)))
}

pub(super) static DECIMAL: &[DirectMethod] = &[
    method("isNaN", |o, args| {
        decimal_pred(o, args, |d| d.value.is_nan())
    }),
    method("isInf", |o, args| {
        decimal_pred(o, args, |d| d.value.is_inf())
    }),
    method("isZero", |o, args| {
        decimal_pred(o, args, |d| d.value.is_zero())
    }),
    method("isInteger", |o, args| {
        decimal_pred(o, args, |d| is_integer(&d.value))
    }),
    method("isOdd", |o, args| {
        decimal_pred(o, args, |d| is_odd(&d.value))
    }),
    method("isEven", |o, args| {
        decimal_pred(o, args, |d| is_even(&d.value))
    }),
    method("isPositive", |o, args| {
        decimal_pred(o, args, |d| {
            !d.value.is_nan() && !d.value.is_zero() && !d.value.is_neg()
        })
    }),
    method("isNegative", |o, args| {
        decimal_pred(o, args, |d| {
            !d.value.is_nan() && !d.value.is_zero() && d.value.is_neg()
        })
    }),
    method("precision", |o, args| {
        if !args.is_empty() {
            return None;
        }
        o.native(|d: &mut DecimalData| Zval::Long(d.prec))
    }),
];

fn rational_pred(o: &ZObj, args: &[&Zval], f: impl FnOnce(&RationalData) -> bool) -> Option<Zval> {
    if !args.is_empty() {
        return None;
    }
    o.native(|d: &mut RationalData| Zval::Bool(f(d)))
}

pub(super) static RATIONAL: &[DirectMethod] = &[
    method("isNaN", |o, args| {
        rational_pred(o, args, |d| d.value.num.is_nan())
    }),
    method("isInf", |o, args| {
        rational_pred(o, args, |d| d.value.num.is_inf())
    }),
    method("isZero", |o, args| {
        rational_pred(o, args, |d| d.value.num.is_zero())
    }),
];
