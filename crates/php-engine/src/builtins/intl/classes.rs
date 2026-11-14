//! ext/intl's builtin classes. The stubs give each class its shape (methods,
//! constants, signatures); this registers the native bodies and the object
//! state each one carries.

use crate::builtins::BuiltinClass;

pub static LOCALE: BuiltinClass = BuiltinClass {
    name: "locale",
    methods: super::locale::LOCALE_METHODS,
    create: None,
    no_new: true,
    no_clone: true,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

/// Every ext/intl class with a native body. Classes the stubs declare but no
/// slice implements yet still load from their stub (the generic path), so this
/// only lists what has real behaviour.
pub static CLASSES: &[&BuiltinClass] = &[
    &LOCALE,
    &super::uconverter::CONVERTER,
    &super::collator::COLLATOR,
    &super::normalizer::NORMALIZER,
    &super::uchar::INTL_CHAR,
    &super::formatter::NUMBER_FORMATTER,
    &super::dateformat::DATE_FORMATTER,
    &super::datepatterngenerator::DATE_PATTERN_GENERATOR,
    &super::timezone::TIMEZONE,
    &super::spoofchecker::SPOOFCHECKER,
    &super::listformatter::LIST_FORMATTER,
    &super::msgformat::MESSAGE_FORMATTER,
    &super::transliterator::TRANSLITERATOR,
    &super::calendar::CALENDAR,
    &super::calendar::GREGORIAN_CALENDAR,
    &super::iterator::INT_ITER,
    &super::iterator::PARTS_ITER,
    &super::breakiter::BREAK_ITERATOR,
    &super::breakiter::RULE_BASED,
    &super::breakiter::CODE_POINT,
    &super::resourcebundle::RESOURCE_BUNDLE,
];

/// Add the intl classes to the engine registry. `classes::REGISTRY` is a
/// static slice in the engine, so the intl entries live here and are looked up
/// through `find`.
pub fn register(vm: &mut crate::vm::Vm) {
    let _ = vm;
}

pub fn find(lc: &[u8]) -> Option<&'static BuiltinClass> {
    CLASSES.iter().copied().find(|b| b.name.as_bytes() == lc)
}

/// `UConverter`'s `clone_obj` handler (converter.c:941).
pub fn clone_data(vm: &mut crate::vm::Vm, o: &crate::object::ZObj) -> Option<crate::object::Extra> {
    super::uconverter::clone_data(vm, o)
}
