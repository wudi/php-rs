//! PHP diagnostics for decimal operations.

use super::core::DecError;
use crate::vm::Vm;
use crate::zval::Zval;

pub(super) fn throw(vm: &mut Vm, class: &str, msg: impl AsRef<str>) -> Zval {
    vm.throw_error(class, msg);
    Zval::Null
}

pub(super) fn unsupported(vm: &mut Vm) -> Zval {
    let method = vm.current_function_name();
    throw(
        vm,
        "TypeError",
        format!("{method}() expected parameter 1 to be a decimal number, string, or integer"),
    )
}

pub(super) fn parse_error(vm: &mut Vm, err: DecError, raw: Option<&[u8]>) -> Zval {
    match err {
        DecError::Parse => {
            let s = raw
                .map(|b| String::from_utf8_lossy(b).into_owned())
                .unwrap_or_default();
            throw(
                vm,
                "DomainException",
                format!("Failed to parse string as decimal: \"{s}\""),
            )
        }
        DecError::Prec => throw(vm, "OutOfRangeException", "Decimal precision out of range"),
        DecError::DivZero => throw(vm, "DivisionByZeroError", "Division by zero"),
        DecError::Overflow => throw(vm, "OverflowException", "Integer overflow"),
        DecError::Underflow => throw(vm, "UnderflowException", "Floating point underflow"),
        DecError::SpecialToInt => throw(
            vm,
            "RuntimeException",
            "Converting NaN or Infinity to integer is undefined",
        ),
        DecError::Format => throw(
            vm,
            "RuntimeException",
            "Failed to round decimal - exponent out of range",
        ),
    }
}

pub(super) fn validate_prec(vm: &mut Vm, prec: i64) -> bool {
    if (super::core::MIN_PREC..=super::core::MAX_PREC).contains(&prec) {
        true
    } else {
        vm.throw_error("OutOfRangeException", "Decimal precision out of range");
        false
    }
}

pub(super) fn round_mode(vm: &mut Vm, mode: i64) -> Option<super::core::Round> {
    match super::core::Round::from_php(mode) {
        Some(r) => Some(r),
        None => {
            vm.throw_error("InvalidArgumentException", "Unsupported rounding mode");
            None
        }
    }
}
