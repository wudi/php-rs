//! Shared argument, result and bounded-allocation helpers for the optional
//! compression extensions.
#![allow(
    dead_code,
    reason = "each codec feature uses a subset of these helpers"
)]

use crate::args::Arguments as CallArgs;
use crate::object::ZObj;
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

use super::super::{arg, has_arg};

pub(super) const FALSE: Zval = Zval::Bool(false);

pub(super) fn zs(bytes: Vec<u8>) -> Zval {
    // Codecs allocate for the worst case and a moved buffer keeps that
    // capacity, so copy results that would retain a large unused tail.
    let spare = bytes.capacity() - bytes.len();
    if spare > 64 && spare > bytes.len() / 4 {
        return Zval::Str(ZStr::from_slice_fast(&bytes));
    }
    Zval::Str(ZStr::new(bytes))
}

pub(super) fn or_false(value: Option<Vec<u8>>) -> Zval {
    value.map_or(FALSE, zs)
}

/// Coerce argument `i` to a PHP string the way a typed `string` parameter does.
pub(super) fn string_arg(vm: &mut Vm, args: &CallArgs, i: usize) -> Option<ZStr> {
    match arg(args, i) {
        Zval::Str(s) => Some(s),
        other => vm.to_zstr(&other),
    }
}

pub(super) fn opt_string_arg(vm: &mut Vm, args: &CallArgs, i: usize) -> Option<Option<ZStr>> {
    if !has_arg(args, i) {
        return Some(None);
    }
    match arg(args, i) {
        Zval::Null | Zval::Undef => Some(None),
        Zval::Str(s) => Some(Some(s)),
        other => vm.to_zstr(&other).map(Some),
    }
}

pub(super) fn long_arg(args: &CallArgs, i: usize, default: i64) -> i64 {
    if has_arg(args, i) {
        crate::vm::ops::to_long(&arg(args, i))
    } else {
        default
    }
}

pub(super) fn bool_arg(args: &CallArgs, i: usize, default: bool) -> bool {
    if has_arg(args, i) {
        crate::vm::ops::truthy(&arg(args, i))
    } else {
        default
    }
}

/// Remaining bytes `memory_limit` still allows, or `usize::MAX` when unlimited.
pub(super) fn remaining_memory() -> usize {
    let limit = crate::mem::limit();
    if limit == 0 || limit == usize::MAX {
        usize::MAX
    } else {
        limit.saturating_sub(crate::mem::usage_now())
    }
}

/// Preflight a decompression buffer against `memory_limit`.
pub(super) fn allow_bytes(len: usize) -> bool {
    if len > remaining_memory() {
        return false;
    }
    !crate::mem::demand(len) && !crate::mem::demand_string_bytes(len)
}

pub(super) fn grow_to(buf: &mut Vec<u8>, needed: usize) -> bool {
    if needed <= buf.len() {
        return true;
    }
    if !allow_bytes(needed) {
        return false;
    }
    buf.resize(needed, 0);
    true
}

pub(super) fn context_object(vm: &mut Vm, class: &[u8]) -> Option<ZObj> {
    let ce = vm.find_class(class)?;
    Some(vm.instantiate_raw(&ce))
}

pub(super) fn obj_of_class(vm: &mut Vm, args: &CallArgs, i: usize, class: &str) -> Option<ZObj> {
    match arg(args, i).deref() {
        Zval::Obj(o)
            if o.class_name()
                .as_bytes()
                .eq_ignore_ascii_case(class.as_bytes()) =>
        {
            Some(o)
        }
        other => {
            vm.arg_type_error(
                i + 1,
                &format!("must be of type {class}, {} given", other.value_name()),
            );
            None
        }
    }
}

pub(super) fn accept_encoding(vm: &mut Vm, token: &[u8]) -> bool {
    let enc = vm.var_update(0, b"_SERVER", |slot| {
        let Zval::Arr(a) = slot else {
            return None;
        };
        a.query_str(b"HTTP_ACCEPT_ENCODING", Zval::clone)
    });
    enc.is_some_and(|enc| {
        vm.zval_to_bytes_silent(&enc)
            .windows(token.len())
            .any(|w| w.eq_ignore_ascii_case(token))
    })
}

/// Attach a codec's APCu serializer and report its state in `phpinfo()`.
#[cfg(all(feature = "ext-apcu", feature = "apcu-codec"))]
pub(super) fn register_apcu_codec(
    name: &'static str,
    encode: fn(&mut Vm, &[u8]) -> Option<Vec<u8>>,
    decode: fn(&[u8]) -> Option<Vec<u8>>,
) {
    crate::builtins::apcu::register_codec(crate::builtins::apcu::Codec {
        name,
        encode,
        decode,
    });
}

/// `phpinfo()` rows with the placeholder APCu row resolved for this build.
pub(super) fn info_rows(vm: &Vm, name: &str, rows: &[(&'static str, &str)]) -> crate::extension::InfoRows {
    #[cfg_attr(not(feature = "ext-apcu"), allow(unused_mut))]
    let mut rows = crate::builtins::ext_kit::info_rows(rows);
    #[cfg(feature = "ext-apcu")]
    if let Some(at) = rows.iter().position(|(key, _)| *key == "APCu serializer support") {
        let state = if !vm.extension_registry().in_tree_enabled(b"apcu") {
            "APCu extension not loaded".to_owned()
        } else if crate::builtins::ext_kit::ini_str(vm, "apc.serializer")
            .is_some_and(|active| active.as_bytes() == name.as_bytes())
        {
            format!("{name} active")
        } else {
            format!("{name} inactive")
        };
        rows[at] = ("APCu serializer", state);
        rows.insert(at + 1, ("APCu serializer interface version", "0".to_owned()));
    }
    #[cfg(not(feature = "ext-apcu"))]
    let _ = (vm, name);
    rows
}
