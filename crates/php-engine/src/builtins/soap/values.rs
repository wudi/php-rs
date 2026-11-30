//! User-visible SOAP parameter, header, encoding and fault objects.

use super::{SoapVersion, arg, get, put};
use crate::args::Arguments as CallArgs;
use crate::builtins::BuiltinClass;
use crate::object::ZObj;
use crate::vm::Vm;
use crate::vm::errors::{
    EX_FILE, EX_LINE, EX_MESSAGE, EX_TRACE, ex_prop, set_ex_prop, trace_to_bytes,
};
use crate::zval::{ZStr, Zval};

fn soap_param(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let name = arg(args, 1);
    if matches!(&name, Zval::Str(s) if s.is_empty()) {
        vm.arg_value_error(2, "must not be empty");
        return Zval::Null;
    }
    let object = vm.this().unwrap();
    put(&object, b"param_name", name);
    put(&object, b"param_data", arg(args, 0));
    Zval::Null
}

fn soap_header(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let namespace = arg(args, 0);
    let name = arg(args, 1);
    for (index, value) in [(1, &namespace), (2, &name)] {
        if matches!(value, Zval::Str(s) if s.is_empty()) {
            vm.arg_value_error(index, "must not be empty");
            return Zval::Null;
        }
    }
    let object = vm.this().unwrap();
    put(&object, b"namespace", namespace);
    put(&object, b"name", name);
    if args.is_defined(2) {
        put(&object, b"data", arg(args, 2));
    }
    put(&object, b"mustUnderstand", arg(args, 3));
    let actor = arg(args, 4);
    match &actor {
        Zval::Str(value) if value.len() <= 2 => {
            vm.arg_value_error(5, "must be longer than 2 characters");
        }
        Zval::Long(value) if !(1..=3).contains(value) => {
            vm.arg_value_error(
                5,
                "must be one of SOAP_ACTOR_NEXT, SOAP_ACTOR_NONE, or SOAP_ACTOR_UNLIMATERECEIVER",
            );
        }
        value if !value.is_null() => put(&object, b"actor", actor),
        _ => {}
    }
    Zval::Null
}

fn soap_var(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let encoding = match arg(args, 1) {
        Zval::Null => 999998,
        // The identifiers present in php_encoding.c's defaultEncoding table.
        Zval::Long(value @ (1..=8 | 101..=147 | 200 | 300 | 301 | 401 | 999998)) => value,
        _ => {
            vm.arg_value_error(2, "is not a valid encoding");
            return Zval::Null;
        }
    };
    let object = vm.this().unwrap();
    put(&object, b"enc_type", Zval::Long(encoding));
    let value = arg(args, 0);
    if !value.is_null() {
        put(&object, b"enc_value", value);
    }
    let names: &[&[u8]] = &[b"enc_stype", b"enc_ns", b"enc_name", b"enc_namens"];
    for (index, name) in names.iter().enumerate() {
        if let Zval::Str(value) = arg(args, index + 2)
            && !value.is_empty()
        {
            put(&object, name, Zval::Str(value));
        }
    }
    Zval::Null
}

fn c_string(value: ZStr) -> ZStr {
    match value.iter().position(|byte| *byte == 0) {
        Some(end) => ZStr::from_slice(&value[..end]),
        None => value,
    }
}

pub(super) fn set_fault(
    object: &ZObj,
    version: SoapVersion,
    code: Option<ZStr>,
    namespace: Option<ZStr>,
    reason: ZStr,
) {
    let (code, namespace) = if let Some(code) = code {
        let code = c_string(code);
        let (renamed, builtin) = match (version, code.as_bytes()) {
            (SoapVersion::V12, b"Client") => (Some("Sender"), true),
            (SoapVersion::V12, b"Server") => (Some("Receiver"), true),
            (SoapVersion::V12, b"DataEncodingUnknown") => (None, true),
            (_, b"VersionMismatch" | b"MustUnderstand" | b"Client" | b"Server") => (None, true),
            _ => (None, false),
        };
        let builtin = builtin.then(|| ZStr::from(version.ns()));
        if let Some(namespace) = namespace {
            (Zval::Str(code), Zval::Str(c_string(namespace)))
        } else {
            (
                Zval::Str(renamed.map_or(code, ZStr::from)),
                builtin.map_or(Zval::Null, Zval::Str),
            )
        }
    } else {
        (Zval::Null, Zval::Null)
    };
    let reason = Zval::Str(c_string(reason));
    set_ex_prop(object, EX_MESSAGE, reason.clone());
    put(object, b"faultstring", reason);
    put(object, b"faultcode", code);
    put(object, b"faultcodens", namespace);
    put(object, b"lang", Zval::from("en"));
}

fn soap_fault(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    if matches!(arg(args, 6), Zval::Str(value) if value.contains(&0)) {
        vm.arg_value_error(7, "must not contain any null bytes");
        return Zval::Null;
    }
    let (code, namespace) = match arg(args, 0) {
        Zval::Null => (None, None),
        Zval::Str(code) if !code.is_empty() => (Some(code), None),
        Zval::Arr(array) if array.len() == 2 => {
            match (
                array.get_int(0).as_deref().cloned(),
                array.get_int(1).as_deref().cloned(),
            ) {
                (Some(Zval::Str(ns)), Some(Zval::Str(code))) if !code.is_empty() => {
                    (Some(code), Some(ns))
                }
                _ => {
                    vm.arg_value_error(1, "is not a valid fault code");
                    return Zval::Null;
                }
            }
        }
        _ => {
            vm.arg_value_error(1, "is not a valid fault code");
            return Zval::Null;
        }
    };
    let object = vm.this().unwrap();
    let Zval::Str(reason) = arg(args, 1) else {
        return Zval::Null;
    };
    set_fault(
        &object,
        super::version(&Zval::Long(vm.ext.soap_version)),
        code,
        namespace,
        reason,
    );
    let actor = arg(args, 2);
    put(
        &object,
        b"faultactor",
        match actor {
            Zval::Str(text) => Zval::Str(c_string(text)),
            _ => Zval::Null,
        },
    );
    put(&object, b"detail", arg(args, 3));
    let name = arg(args, 4);
    put(
        &object,
        b"_name",
        match name {
            Zval::Str(text) if !text.is_empty() => Zval::Str(text),
            _ => Zval::Null,
        },
    );
    put(&object, b"headerfault", arg(args, 5));
    Zval::Null
}

fn soap_fault_string(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    let object = vm.this().unwrap();
    let mut bytes = b"SoapFault exception: [".to_vec();
    let code = get(&object, b"faultcode");
    let reason = get(&object, b"faultstring");
    let file = ex_prop(&object, EX_FILE);
    for (value, suffix) in [(code, b"] ".as_slice()), (reason, b" in "), (file, b":")] {
        if let Some(value) = vm.to_zstr(&value) {
            bytes.extend_from_slice(c_string(value).as_bytes());
        }
        bytes.extend_from_slice(suffix);
    }
    let line = crate::vm::ops::to_long(&ex_prop(&object, EX_LINE));
    bytes.extend_from_slice(line.to_string().as_bytes());
    bytes.extend_from_slice(b"\nStack trace:\n");
    let trace = match ex_prop(&object, EX_TRACE) {
        Zval::Arr(trace) => trace_to_bytes(vm, &trace),
        _ => Vec::new(),
    };
    bytes.extend_from_slice(if trace.is_empty() {
        b"#0 {main}\n"
    } else {
        &trace
    });
    Zval::Str(ZStr::new(bytes))
}

pub(super) fn is_fault(value: &Zval) -> bool {
    matches!(value, Zval::Obj(object) if object.ce().is_subclass_of_name(b"soapfault"))
}

pub(super) fn is_soap_fault(_: &mut Vm, args: &mut CallArgs) -> Zval {
    Zval::Bool(is_fault(&arg(args, 0)))
}

pub(crate) static SOAP_PARAM: BuiltinClass =
    BuiltinClass::new("soapparam", &[("__construct", soap_param)]);
pub(crate) static SOAP_HEADER: BuiltinClass =
    BuiltinClass::new("soapheader", &[("__construct", soap_header)]);
pub(crate) static SOAP_VAR: BuiltinClass =
    BuiltinClass::new("soapvar", &[("__construct", soap_var)]);
pub(crate) static SOAP_FAULT: BuiltinClass = BuiltinClass::new(
    "soapfault",
    &[
        ("__construct", soap_fault),
        ("__tostring", soap_fault_string),
    ],
);
