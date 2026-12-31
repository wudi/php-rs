//! PECL uuid 1.3.0 implemented in pure Rust against libuuid parse and format rules.
#![forbid(unsafe_code)]

mod core;

use crate::args::Arguments as CallArgs;
use crate::builtins::ext_kit::{self, int_arg, str_arg};
use crate::extension::{ConstantDeprecation, ExtensionDefinition};
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

use self::core::*;

const CONSTANTS: &[crate::extension::ConstantDefinition] = ext_int_constants! {
    UUID_VARIANT_NCS = 0,
    UUID_VARIANT_DCE = 1,
    UUID_VARIANT_MICROSOFT = 2,
    UUID_VARIANT_OTHER = 3,
    UUID_TYPE_DEFAULT = 0,
    UUID_TYPE_DCE = 4,
    UUID_TYPE_NAME = 1,
    UUID_TYPE_TIME = 1,
    UUID_TYPE_TIME_V6 = 6,
    UUID_TYPE_TIME_V7 = 7,
    UUID_TYPE_VENDOR = 8,
    UUID_TYPE_SECURITY = 2,
    UUID_TYPE_MD5 = 3,
    UUID_TYPE_RANDOM = 4,
    UUID_TYPE_SHA1 = 5,
    UUID_TYPE_NULL = -1,
    UUID_TYPE_INVALID = -42,
};

const DEPRECATED: &[ConstantDeprecation] = &[
    ConstantDeprecation {
        name: "UUID_TYPE_DCE",
        since: "",
        message: "",
    },
    ConstantDeprecation {
        name: "UUID_TYPE_NAME",
        since: "",
        message: "",
    },
];

const FUNCTIONS: &[crate::extension::FunctionDefinition] = ext_functions! {
    uuid_create "(int $uuid_type = UUID_TYPE_DEFAULT): string",
    uuid_is_valid "(string $uuid): bool",
    uuid_compare "(string $uuid1, string $uuid2): int",
    uuid_is_null "(string $uuid): bool",
    uuid_generate_md5 "(string $uuid_ns, string $name): string",
    uuid_generate_sha1 "(string $uuid_ns, string $name): string",
    uuid_type "(string $uuid): int" => uuid_type_fn,
    uuid_variant "(string $uuid): int" => uuid_variant_fn,
    uuid_time "(string $uuid): int" => uuid_time_fn,
    uuid_mac "(string $uuid): string",
    uuid_parse "(string $uuid): string" => uuid_parse_fn,
    uuid_unparse "(string $uuid): string" => uuid_unparse_fn,
};

pub(super) const DEFINITION: ExtensionDefinition = ExtensionDefinition::new("uuid")
    .with_info(|_, _| {
        ext_kit::info_rows(&[
            ("UUID extension", "enabled"),
            ("Version", "1.3.0 (stable)"),
            ("Released", "2025-05-12"),
            ("Authors", "Hartmut Holzgraefe, Remi Collet"),
        ])
    })
    .with_version(|| "1.3.0")
    .with_constants(CONSTANTS)
    .with_deprecated_constants(DEPRECATED)
    .with_functions(FUNCTIONS);

fn uuid_bytes(s: &ZStr) -> Option<[u8; 16]> {
    parse(s.as_bytes())
}

fn formatted(u: &[u8; 16]) -> Zval {
    Zval::Str(ZStr::from_slice(&unparse(u)))
}

fn parsed_or_error(vm: &mut Vm, args: &CallArgs, message: &str) -> Option<[u8; 16]> {
    match uuid_bytes(&str_arg(args, 0)) {
        Some(u) => Some(u),
        None => {
            vm.arg_value_error(1, message);
            None
        }
    }
}

fn uuid_create(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let uuid_type = if ext_kit::has_arg(args, 0) {
        int_arg(args, 0, 0)
    } else {
        0
    };
    let generated = match uuid_type {
        1 => generate_time(),
        6 => generate_time_v6(),
        7 => generate_time_v7(),
        4 => generate_random(),
        0 => generate_default(),
        other => {
            vm.arg_value_error(1, &format!("Unknown/invalid UUID type '{other}'"));
            return Zval::Null;
        }
    };
    formatted(&generated)
}

fn uuid_is_valid(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    Zval::Bool(uuid_bytes(&str_arg(args, 0)).is_some())
}

fn uuid_compare(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(a) = uuid_bytes(&str_arg(args, 0)) else {
        vm.arg_value_error(1, "UUID expected");
        return Zval::Null;
    };
    let Some(b) = uuid_bytes(&str_arg(args, 1)) else {
        vm.arg_value_error(2, "UUID expected");
        return Zval::Null;
    };
    Zval::Long(i64::from(compare(&a, &b)))
}

fn uuid_is_null(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(u) = parsed_or_error(vm, args, "UUID expected") else {
        return Zval::Null;
    };
    Zval::Bool(is_null(&u))
}

fn uuid_generate_md5(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(ns) = uuid_bytes(&str_arg(args, 0)) else {
        vm.arg_value_error(1, "UUID expected");
        return Zval::Null;
    };
    formatted(&generate_md5(&ns, str_arg(args, 1).as_bytes()))
}

fn uuid_generate_sha1(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(ns) = uuid_bytes(&str_arg(args, 0)) else {
        vm.arg_value_error(1, "UUID expected");
        return Zval::Null;
    };
    formatted(&generate_sha1(&ns, str_arg(args, 1).as_bytes()))
}

fn uuid_type_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(u) = parsed_or_error(vm, args, "UUID expected") else {
        return Zval::Null;
    };
    Zval::Long(if is_null(&u) { -1 } else { uuid_type(&u) })
}

fn uuid_variant_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(u) = parsed_or_error(vm, args, "UUID expected") else {
        return Zval::Null;
    };
    Zval::Long(if is_null(&u) { -1 } else { uuid_variant(&u) })
}

fn dce_time_uuid(vm: &mut Vm, args: &CallArgs) -> Option<[u8; 16]> {
    let u = parsed_or_error(vm, args, "UUID DCE TIME expected")?;
    if uuid_variant(&u) != UUID_VARIANT_DCE || uuid_type(&u) != UUID_TYPE_DCE_TIME {
        vm.arg_value_error(1, "UUID DCE TIME expected");
        return None;
    }
    Some(u)
}

fn uuid_time_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(u) = dce_time_uuid(vm, args) else {
        return Zval::Null;
    };
    Zval::Long(uuid_time_v1(&u))
}

fn uuid_mac(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(u) = dce_time_uuid(vm, args) else {
        return Zval::Null;
    };
    Zval::Str(ZStr::from_slice(&unparse(&u)[24..]))
}

fn uuid_parse_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(u) = parsed_or_error(vm, args, "UUID expected") else {
        return Zval::Null;
    };
    Zval::Str(ZStr::from_slice(&u))
}

fn uuid_unparse_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let bytes = str_arg(args, 0);
    if bytes.as_bytes().len() != 16 {
        vm.arg_value_error(1, "UUID expected");
        return Zval::Null;
    }
    let mut u = [0u8; 16];
    u.copy_from_slice(bytes.as_bytes());
    formatted(&u)
}
