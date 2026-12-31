//! PHP ext-mongodb 2.1.x extension backed by libmongoc and libbson.

mod bson_codec;
mod bson_types;
mod declarations;
mod driver;
mod exceptions;
mod ffi;
mod options;
mod session_monitoring;

use std::sync::Once;

use crate::extension::{
    ConstantDefinition, ConstantValue, Dependency, DependencyKind, ExtensionDefinition, IniAccess,
    IniDefinition,
};
use crate::object::{Extra, NativeData, ZObj};
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

use super::{arg, has_arg};

static MONGOC_INIT: Once = Once::new();

fn ensure_mongoc_init() {
    MONGOC_INIT.call_once(|| {
        unsafe { ffi::phprs_mongoc_init() };
    });
}

fn on_request_start(_vm: &mut Vm) {
    ensure_mongoc_init();
}

fn on_request_shutdown(_vm: &mut Vm) {
    session_monitoring::clear_request_subscribers();
}

const CONSTANTS: &[ConstantDefinition] = &[
    ConstantDefinition {
        name: "MONGODB_VERSION",
        value: ConstantValue::Bytes(b"2.1.0"),
    },
    ConstantDefinition {
        name: "MONGODB_STABILITY",
        value: ConstantValue::Bytes(b"stable"),
    },
];

const INI: &[IniDefinition] = &[IniDefinition {
    name: "mongodb.debug",
    default: Some(b""),
    access: IniAccess::ALL,
    on_modify: None,
}];

pub(super) const DEFINITION: ExtensionDefinition = ExtensionDefinition::new("mongodb")
    .with_info(|_, _| phpinfo_rows())
    .with_version(|| "2.1.0")
    .with_dependencies(&[
        Dependency {
            name: "date",
            kind: DependencyKind::Required,
        },
        Dependency {
            name: "json",
            kind: DependencyKind::Required,
        },
        Dependency {
            name: "spl",
            kind: DependencyKind::Required,
        },
        Dependency {
            name: "standard",
            kind: DependencyKind::Required,
        },
    ])
    .with_constants(CONSTANTS)
    .with_ini(INI)
    .with_functions(declarations::FUNCTIONS)
    .with_classes(declarations::CLASSES)
    .with_request_hooks(Some(on_request_start), Some(on_request_shutdown));

pub(crate) fn compare_objects(a: &ZObj, b: &ZObj) -> Option<i32> {
    bson_types::compare_objects(a, b)
}

pub(crate) fn phpinfo_rows() -> Vec<(&'static str, String)> {
    ensure_mongoc_init();
    let mut rows = vec![
        ("MongoDB support", "enabled".to_string()),
        ("MongoDB extension version", "2.1.0".to_string()),
        ("MongoDB extension stability", "stable".to_string()),
        (
            "libbson bundled version",
            ffi::libbson_version().to_string(),
        ),
        (
            "libmongoc bundled version",
            ffi::libmongoc_version().to_string(),
        ),
        ("libmongoc SSL", "enabled".to_string()),
        (
            "libmongoc SSL library",
            ffi::libmongoc_ssl_lib().to_string(),
        ),
        (
            "libmongoc SASL",
            if unsafe { ffi::phprs_mongoc_has_sasl() != 0 } {
                "enabled"
            } else {
                "disabled"
            }
            .to_string(),
        ),
    ];
    let mut compressors = Vec::new();
    if unsafe { ffi::phprs_mongoc_has_snappy() != 0 } {
        compressors.push("snappy");
    }
    if unsafe { ffi::phprs_mongoc_has_zlib() != 0 } {
        compressors.push("zlib");
    }
    if unsafe { ffi::phprs_mongoc_has_zstd() != 0 } {
        compressors.push("zstd");
    }
    rows.push((
        "libmongoc compression",
        if compressors.is_empty() {
            "disabled".to_string()
        } else {
            compressors.join(", ")
        },
    ));
    rows
}

pub(super) fn new_native_obj<T: NativeData + 'static>(
    vm: &mut Vm,
    class_name: &str,
    data: T,
) -> Zval {
    let Some(ce) = vm.find_class(class_name.as_bytes()) else {
        return Zval::Null;
    };
    let obj = vm.instantiate_raw(&ce);
    *obj.extra.borrow_mut() = Extra::Native(Box::new(data));
    Zval::Obj(obj)
}

pub(super) fn zstr_arg(vm: &mut Vm, val: &Zval) -> ZStr {
    vm.to_zstr(val).unwrap_or_default()
}

pub(super) fn zstr_val(s: impl AsRef<[u8]>) -> Zval {
    Zval::str(ZStr::from_slice(s.as_ref()))
}
