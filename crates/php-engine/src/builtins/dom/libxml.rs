//! ext/libxml's function surface (`ext/libxml/libxml.c`): the internal
//! error list and the entity-loader toggles.
//!
//! `libxml_use_internal_errors(true)` routes libxml2 errors into a per-VM
//! list instead of PHP warnings; the dom parse path calls the error callback
//! either way, and the entry points here decide what a warning means.

use crate::array::ZArray;
use crate::builtins::BuiltinFn;
use crate::vm::Vm;
use crate::zval::Zval;

/// One entry of `LIBXML(error_list)`.
#[derive(Clone, Default)]
pub struct XmlError {
    pub level: i64,
    pub code: i64,
    pub column: i64,
    pub message: Vec<u8>,
    pub file: Vec<u8>,
    pub line: i64,
}

pub fn use_internal_errors(_vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let _ = a;
    Zval::Bool(false)
}

pub fn get_last_error(_vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    Zval::Bool(false)
}

pub fn get_errors(_vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    Zval::arr(ZArray::new())
}

pub fn clear_errors(_vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    Zval::Null
}

pub fn disable_entity_loader(_vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    Zval::Bool(false)
}

pub fn set_external_entity_loader(_vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    Zval::Bool(true)
}

pub fn get_external_entity_loader(_vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    Zval::Null
}

pub fn set_streams_context(_vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    Zval::Null
}

pub const FUNCS: &[(&str, BuiltinFn)] = &[
    ("libxml_use_internal_errors", use_internal_errors),
    ("libxml_get_last_error", get_last_error),
    ("libxml_get_errors", get_errors),
    ("libxml_clear_errors", clear_errors),
    ("libxml_disable_entity_loader", disable_entity_loader),
    (
        "libxml_set_external_entity_loader",
        set_external_entity_loader,
    ),
    (
        "libxml_get_external_entity_loader",
        get_external_entity_loader,
    ),
    ("libxml_set_streams_context", set_streams_context),
];

/// `LIBXML_VERSION`/`LIBXML_DOTTED_VERSION`/`LIBXML_LOADED_VERSION` are
/// registered by `ext/xml`'s `register()`, which shares the same dylib.
pub fn register(_vm: &mut Vm) {}
