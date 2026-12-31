//! PECL decimal 2.0.1: `Decimal\Number`, `Decimal\Decimal` and `Decimal\Rational`.

#![forbid(unsafe_code)]

mod convert;
mod core;
mod decimal_class;
mod decl;
mod direct;
mod error;
mod handlers;
mod number;
mod ops;
mod payload;
mod rational;

use crate::builtins::ext_kit::{self, info_rows};
use crate::extension::ExtensionDefinition;
use crate::vm::Vm;

pub(super) fn passed(vm: &Vm, i: usize) -> bool {
    vm.frames.last().is_some_and(|f| (f.num_args as usize) > i)
}

pub(super) const DEFINITION: ExtensionDefinition = ExtensionDefinition::new("decimal")
    .with_info(|_, _| {
        info_rows(&[
            ("decimal support", "enabled"),
            ("decimal version", "2.0.1"),
            ("libmpdec version", "2.5.1"),
        ])
    })
    .with_version(|| "2.0.1")
    .with_dependencies(&[ext_kit::required("json")])
    .with_classes(decl::CLASSES)
    .with_object_handlers(decl::OBJECT_HANDLERS);
