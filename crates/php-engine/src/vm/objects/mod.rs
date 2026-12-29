//! Object handlers (`object_handlers.c`): properties, methods,
//! instantiation, cloning, casts, ArrayAccess.

#![forbid(unsafe_code)]

mod array_access;
mod cache;
mod cast;
mod hooks;
mod lifecycle;
mod lookup;
mod props;
mod refs;

#[cfg(test)]
mod tests;

use crate::class::{ClassId, PropInfoRef};
use crate::func::FuncRef;
use crate::object::oflags;

pub(crate) use cache::defined_property;
pub(super) use cache::{
    accepts_cached_write, cached_write_target, overwrite_dynamic_property, path_property_slot,
    property_receiver, read_dynamic_property, strict_property_identity, update_integer_property,
};
pub(crate) use cast::declared_properties_array;
pub(crate) use lookup::prop_prototype_of;
pub use lookup::{check_protected, mangle_prop_name, unmangle, visibility_str};
pub(crate) use props::plain_stdclass;

pub(crate) const PROPERTY_CACHE_BLOCKED_FLAGS: u32 =
    oflags::LAZY_GHOST | oflags::LAZY_PROXY | oflags::LAZY_UNINIT | oflags::PROPS_FROZEN;

/// Result of `get_property_offset`.
pub(crate) enum PropLookup {
    Slot(usize, PropInfoRef),
    Dynamic,
    Hooked(PropInfoRef),
    /// visibility violation (info for the message); None is a name starting
    /// with "\0" (`bad_property_name`)
    Wrong(Option<PropInfoRef>),
}

/// Which `PROP_PURPOSE_*` consumer reads the hooked property table;
/// they differ in whether the get hook runs and how a mangled key is named.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum HookedProps {
    /// `PROP_PURPOSE_JSON`: read_property, mangled names skipped
    Json,
    /// `PROP_PURPOSE_VAR_EXPORT`: read_property, unmangled names
    VarExport,
    /// `PROP_PURPOSE_GET_OBJECT_VARS`: read_property, unmangled names
    ObjectVars(Option<ClassId>),
}

pub(crate) enum MethodLookup {
    Found(FuncRef),
    /// `__call` trampoline
    Magic(FuncRef),
    NotFound,
    Inaccessible(FuncRef),
    Abstract(FuncRef),
}
