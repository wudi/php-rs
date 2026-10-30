//! ext/xmlreader: `xmlTextReader`, a pull parser over libxml2.

use super::{BuiltinClass, BuiltinFn};
use crate::vm::Vm;

pub static XML_READER: BuiltinClass = BuiltinClass::new("xmlreader", &[]);

/// ext/xmlreader declares no functions.
pub const FUNCS: &[(&str, BuiltinFn)] = &[];

pub fn register(_vm: &mut Vm) {}
