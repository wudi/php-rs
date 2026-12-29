//! Calls: INIT_*/SEND_*/DO_FCALL, RECV, RETURN, callables, and calling
//! user code from builtins.

#![forbid(unsafe_code)]

mod builtin_args;
mod callable;
mod callback;
mod dispatch;
mod frame;
mod init;
mod invoke;
mod send;
mod types;

#[cfg(test)]
mod adjacent_call_tests;

use crate::func::Func;
use crate::zval::Zval;

pub use callable::{callable_name, find_double_colon};
pub(crate) use callback::{CallbackInvoker, FixedCallback};
pub(crate) use types::{accepts_plain_object, accepts_plain_value_cached, reference_matches_mask};

/// Maximum frame depth before "Maximum call stack size" (approximation of
/// the configured stack limit).
pub(super) const MAX_FRAMES: usize = 50_000;

#[inline]
pub(super) fn accepts_received_value(
    ty: &crate::types::TypeDecl,
    value: &Zval,
    cache: Option<&std::cell::Cell<u32>>,
) -> bool {
    match value {
        Zval::Ref(_) => reference_matches_mask(value, ty.mask),
        _ => accepts_plain_value_cached(ty, value, cache),
    }
}

/// " ($name)" for an argument error, empty when the arg has no arg_info
/// (never for the variadic tail, execute_API.c:643).
fn param_suffix(func: &Func, arg_num: usize) -> String {
    match func.arg_name(arg_num) {
        Some(p) => format!(" (${})", p.to_string_lossy()),
        None => String::new(),
    }
}
