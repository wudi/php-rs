//! Internal declaration lookup and native function materialization.

use super::class_declarations::{CLASSES, ClassDeclaration};
use super::registration_metadata::{
    CLASS_ALIASES, CLASS_ORDER, CONST_MODULES, DEPRECATED_CONSTS, MODULES, NOT_SERIALIZABLE,
    STRICT_PROPERTIES, VIRTUAL_PROPS,
};
use crate::func::{BuiltinFn, Func, FuncBody, FuncRef, acc};
use crate::vm::Vm;
use crate::zval::ZStr;

const CLASS_PREFIXES: [u64; 256] = {
    let mut prefixes = [0; 256];
    let mut i = 0;
    while i < CLASSES.len() {
        if let [first, second, ..] = CLASSES[i].name.as_bytes() {
            prefixes[*first as usize] |= prefix_bit(*second);
        }
        i += 1;
    }
    i = 0;
    while i < CLASS_ALIASES.len() {
        if let [first, second, ..] = CLASS_ALIASES[i].0.as_bytes() {
            prefixes[*first as usize] |= prefix_bit(*second);
        }
        i += 1;
    }
    prefixes
};

const fn prefix_bit(second: u8) -> u64 {
    1 << (second & 63)
}

/// A missing prefix rules out both generated tables. A hit still needs an
/// exact lookup because prefixes can match several names.
pub(super) fn has_class_prefix(lcname: &[u8]) -> bool {
    match lcname {
        [first, second, ..] => CLASS_PREFIXES[*first as usize] & prefix_bit(*second) != 0,
        _ => true,
    }
}

pub(super) fn class_declaration(lcname: &[u8]) -> Option<&'static ClassDeclaration> {
    let index = CLASSES
        .binary_search_by(|class| class.name.as_bytes().cmp(lcname))
        .ok()?;
    Some(&CLASSES[index])
}

pub(crate) fn builtin_class_kind(lcname: &[u8]) -> Option<php_ast::ClassKind> {
    class_declaration(lcname).map(|class| class.kind)
}

/// The class an alias refers to (`Dom\DOMException`).
pub fn class_alias(lcname: &[u8]) -> Option<&'static str> {
    let i = CLASS_ALIASES
        .binary_search_by(|(name, _)| name.as_bytes().cmp(lcname))
        .ok()?;
    Some(CLASS_ALIASES[i].1)
}

/// Extension name a builtin class/function belongs to (`Core`, `standard`,
/// `Reflection`, ...), as `module_entry.name` reports it.
pub fn module_name(lcname: &[u8]) -> Option<&'static str> {
    let k = std::str::from_utf8(lcname).ok()?;
    let i = MODULES.binary_search_by(|(n, _)| (*n).cmp(k)).ok()?;
    Some(MODULES[i].1)
}

/// Extension an internal global constant belongs to.
pub fn const_module(name: &[u8]) -> Option<&'static str> {
    // CONST_MODULES keeps declaration order (ReflectionExtension listing), so
    // it is not sorted by name: scan it
    let k = std::str::from_utf8(name).ok()?;
    CONST_MODULES.iter().find(|(n, _)| *n == k).map(|(_, m)| *m)
}

/// Builtin classes in reference declaration order (the order `ReflectionExtension`
/// lists them in).
pub fn class_order() -> &'static [&'static str] {
    CLASS_ORDER
}

/// Builtin constants in reference declaration order.
pub fn const_order() -> &'static [(&'static str, &'static str)] {
    CONST_MODULES
}

/// Classes that prohibit serialization.
pub fn is_not_serializable(lcname: &[u8]) -> bool {
    std::str::from_utf8(lcname).is_ok_and(|k| NOT_SERIALIZABLE.binary_search(&k).is_ok())
}

/// `(since, message)` of an internal global constant's `#[\Deprecated]`.
pub fn deprecated_const(name: &[u8]) -> Option<(&'static str, &'static str)> {
    let k = std::str::from_utf8(name).ok()?;
    let i = DEPRECATED_CONSTS
        .binary_search_by(|(n, _, _)| (*n).cmp(k))
        .ok()?;
    Some((DEPRECATED_CONSTS[i].1, DEPRECATED_CONSTS[i].2))
}

/// Classes that prohibit dynamic properties.
pub fn is_strict_properties(lcname: &[u8]) -> bool {
    std::str::from_utf8(lcname).is_ok_and(|k| STRICT_PROPERTIES.binary_search(&k).is_ok())
}

/// Does `prop` of class `lcname` have a virtual property declaration?
/// Virtual properties have no backing slot.
pub fn is_virtual_prop(lcname: &[u8], prop: &[u8]) -> bool {
    let prop = prop.to_ascii_lowercase();
    std::str::from_utf8(lcname).is_ok_and(|k| {
        VIRTUAL_PROPS
            .binary_search_by(|(c, p)| (c.as_bytes(), p.as_bytes()).cmp(&(k.as_bytes(), &prop)))
            .is_ok()
    })
}

/// PHP arginfo represents `iterable` as `Traversable|array`. Normalize an
/// internal declaration to that same type.
pub(crate) fn expand_internal_type(t: &mut crate::types::TypeDecl) {
    use crate::types::{TypeClass, mask};
    if t.mask & mask::ITERABLE == 0 || !t.classes.is_empty() {
        return;
    }
    t.mask &= !mask::ITERABLE;
    t.mask |= mask::ARRAY;
    t.classes
        .push(TypeClass::Name(crate::zval::ZStr::from_slice(
            b"Traversable",
        )));
}

pub fn make_builtin_func(vm: &mut Vm, lcname: &[u8], handler: BuiltinFn) -> FuncRef {
    if let Some(function) = vm.extension_registry().materialize_rust_function(lcname) {
        return function;
    }
    if let Some(definition) = vm.extension_registry().function_declaration(lcname) {
        let mut function = crate::extension::declarations::compile_function(definition)
            .expect("validated native signature");
        if vm
            .extension_registry()
            .custom_argument_check(lcname)
            .is_some_and(|check| function.params.iter().any(check))
        {
            FuncRef::make_mut(&mut function).flags |= acc::CUSTOM_ARGUMENT_CHECK;
        }
        if let Some(module) = vm
            .extension_registry()
            .function_owner(lcname)
            .and_then(|owner| vm.extension_registry().find(owner.as_bytes()))
            .and_then(|definition| definition.native)
            && let Some(binding) = module.binding(None, definition.name)
        {
            FuncRef::make_mut(&mut function).body = FuncBody::Native(binding);
        }
        return function;
    }

    // Untyped native registration: the handler validates its arguments.
    FuncRef::new(Func {
        name: ZStr::from_slice(lcname),
        scope: None,
        flags: acc::USER_ARG_INFO | acc::VARIADIC,
        params: vec![crate::func::ParamInfo {
            variadic: true,
            ..crate::func::ParamInfo::new("args")
        }],
        required: 0,
        ret_type: None,
        body: FuncBody::Builtin(handler),
        attrs: Vec::new(),
        doc: None,
        line_start: 0,
        line_end: 0,
        trait_scope: None,
        hook: None,
        statics: Default::default(),
    })
}
