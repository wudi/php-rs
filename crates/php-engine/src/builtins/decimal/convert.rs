//! Convert PHP values to decimal and rational payloads.

use super::core::*;
use super::error::{parse_error, unsupported};
use super::payload::{is_decimal, is_number, is_rational, with_decimal, with_rational};
use crate::vm::Vm;
use crate::zval::Zval;

const MAX_CONVERT_DEPTH: u32 = 32;

thread_local! {
    static CONVERT_DEPTH: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

struct DepthGuard;

impl DepthGuard {
    fn enter(vm: &mut Vm) -> Option<Self> {
        CONVERT_DEPTH.with(|d| {
            let n = d.get();
            if n >= MAX_CONVERT_DEPTH {
                vm.throw_error(
                    "RuntimeException",
                    "Decimal conversion exceeded the maximum recursion depth",
                );
                None
            } else {
                d.set(n + 1);
                Some(Self)
            }
        })
    }
}

impl Drop for DepthGuard {
    fn drop(&mut self) {
        CONVERT_DEPTH.with(|d| d.set(d.get().saturating_sub(1)));
    }
}

pub(super) fn scalar_to_dec(vm: &mut Vm, v: &Zval) -> Option<Dec> {
    match v.deref() {
        Zval::Long(n) => Some(Dec::from_i64(n)),
        Zval::Str(s) => match parse_decimal(s.as_bytes()) {
            Ok(d) => Some(d),
            Err(e) => {
                parse_error(vm, e, Some(s.as_bytes()));
                None
            }
        },
        Zval::Double(d) if d.is_nan() => Some(Dec::Nan),
        Zval::Double(d) if d.is_infinite() => Some(Dec::inf(d.is_sign_negative())),
        _ => {
            unsupported(vm);
            None
        }
    }
}

pub(super) fn value_to_dec(vm: &mut Vm, v: &Zval, prec: i64) -> Option<Dec> {
    let v = v.deref();
    match &v {
        Zval::Obj(o) if is_decimal(o) => with_decimal(o, |d, _| d.clone()),
        Zval::Obj(o) if is_rational(o) => {
            let evaluated = with_rational(o, |r| r.evaluate(prec))?;
            match evaluated {
                Ok(d) => Some(d),
                Err(e) => {
                    parse_error(vm, e, None);
                    None
                }
            }
        }
        Zval::Obj(o) if is_number(o) => {
            let _guard = DepthGuard::enter(vm)?;
            let ret = vm.call_method_by_name(
                &Zval::Obj(o.clone()),
                b"todecimal",
                vec![Zval::Long(prec)],
            )?;
            value_to_dec(vm, &ret, prec)
        }
        other => scalar_to_dec(vm, other),
    }
}

pub(super) fn value_to_rat(vm: &mut Vm, v: &Zval) -> Option<Rat> {
    let v = v.deref();
    match &v {
        Zval::Obj(o) if is_rational(o) => with_rational(o, |r| r.clone()),
        Zval::Obj(o) if is_decimal(o) => {
            let d = with_decimal(o, |d, _| d.clone())?;
            match Rat::from_dec(&d) {
                Ok(r) => Some(r),
                Err(e) => {
                    parse_error(vm, e, None);
                    None
                }
            }
        }
        Zval::Obj(o) if is_number(o) => {
            let _guard = DepthGuard::enter(vm)?;
            let ret = vm.call_method_by_name(&Zval::Obj(o.clone()), b"torational", vec![])?;
            value_to_rat(vm, &ret)
        }
        other => {
            let d = scalar_to_dec(vm, other)?;
            match Rat::from_dec(&d) {
                Ok(r) => Some(r),
                Err(e) => {
                    parse_error(vm, e, None);
                    None
                }
            }
        }
    }
}

pub(super) fn decimal_parts(o: &crate::object::ZObj) -> Option<(Dec, i64)> {
    with_decimal(o, |d, p| (d.clone(), p))
}
