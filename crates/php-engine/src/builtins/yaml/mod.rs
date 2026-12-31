//! PHP's PECL YAML 2.3 API over the Rust port of LibYAML.
mod codec;
mod emit;
mod parse;
mod scalar;

use super::extensions::{Dependency, DependencyKind, ExtensionDefinition};
use super::{CallArgs, arg, has_arg, streams};
use crate::array::{ArrayHandle, Key};
use crate::extension::{
    ConstantDefinition, ConstantValue, FunctionDefinition, IniAccess, IniDefinition, IniStage,
};
use crate::types::{TypeDecl, mask};
use crate::vm::{Vm, fflags};
use crate::zval::{ZStr, Zval};

const FAILURE: Zval = Zval::Bool(false);

macro_rules! constants {
    ($($name:ident = $value:expr),* $(,)?) => {
        &[$(ConstantDefinition { name: stringify!($name), value: $value }),*]
    };
}

macro_rules! tags {
    ($($name:ident = $value:literal),* $(,)?) => {
        $(const $name: &[u8] = $value;)*
    };
}

tags! {
    YAML_NULL_TAG = b"tag:yaml.org,2002:null",
    YAML_BOOL_TAG = b"tag:yaml.org,2002:bool",
    YAML_STR_TAG = b"tag:yaml.org,2002:str",
    YAML_INT_TAG = b"tag:yaml.org,2002:int",
    YAML_FLOAT_TAG = b"tag:yaml.org,2002:float",
    YAML_TIMESTAMP_TAG = b"tag:yaml.org,2002:timestamp",
    YAML_SEQ_TAG = b"tag:yaml.org,2002:seq",
    YAML_MAP_TAG = b"tag:yaml.org,2002:map",
    YAML_PHP_TAG = b"!php/object",
    YAML_MERGE_TAG = b"tag:yaml.org,2002:merge",
    YAML_BINARY_TAG = b"tag:yaml.org,2002:binary",
}

use ConstantValue::{Bytes, Integer};

const CONSTANTS: &[ConstantDefinition] = constants! {
    YAML_ANY_SCALAR_STYLE = Integer(0),
    YAML_PLAIN_SCALAR_STYLE = Integer(1),
    YAML_SINGLE_QUOTED_SCALAR_STYLE = Integer(2),
    YAML_DOUBLE_QUOTED_SCALAR_STYLE = Integer(3),
    YAML_LITERAL_SCALAR_STYLE = Integer(4),
    YAML_FOLDED_SCALAR_STYLE = Integer(5),
    YAML_NULL_TAG = Bytes(YAML_NULL_TAG),
    YAML_BOOL_TAG = Bytes(YAML_BOOL_TAG),
    YAML_STR_TAG = Bytes(YAML_STR_TAG),
    YAML_INT_TAG = Bytes(YAML_INT_TAG),
    YAML_FLOAT_TAG = Bytes(YAML_FLOAT_TAG),
    YAML_TIMESTAMP_TAG = Bytes(YAML_TIMESTAMP_TAG),
    YAML_SEQ_TAG = Bytes(YAML_SEQ_TAG),
    YAML_MAP_TAG = Bytes(YAML_MAP_TAG),
    YAML_PHP_TAG = Bytes(YAML_PHP_TAG),
    YAML_MERGE_TAG = Bytes(YAML_MERGE_TAG),
    YAML_BINARY_TAG = Bytes(YAML_BINARY_TAG),
    YAML_ANY_ENCODING = Integer(0),
    YAML_UTF8_ENCODING = Integer(1),
    YAML_UTF16LE_ENCODING = Integer(2),
    YAML_UTF16BE_ENCODING = Integer(3),
    YAML_ANY_BREAK = Integer(0),
    YAML_CR_BREAK = Integer(1),
    YAML_LN_BREAK = Integer(2),
    YAML_CRLN_BREAK = Integer(3),
};

const fn ini(name: &'static str, default: &'static [u8]) -> IniDefinition {
    IniDefinition {
        name,
        default: Some(default),
        access: IniAccess::ALL,
        on_modify: None,
    }
}

const fn quantity_ini(name: &'static str, default: &'static [u8]) -> IniDefinition {
    IniDefinition {
        on_modify: Some(check_quantity),
        ..ini(name, default)
    }
}

fn check_quantity(vm: &mut Vm, name: &'static str, value: Option<&[u8]>, _: IniStage) -> bool {
    if let Some(value) = value
        && let (_, Some(error)) = super::errfuncs::parse_quantity(value)
    {
        vm.warn(format!("Invalid \"{name}\" setting. {error}"));
    }
    true
}

const INI: &[IniDefinition] = &[
    ini("yaml.decode_binary", b"0"),
    quantity_ini("yaml.decode_timestamp", b"0"),
    ini("yaml.decode_php", b"0"),
    ini("yaml.output_canonical", b"0"),
    quantity_ini("yaml.output_indent", b"2"),
    quantity_ini("yaml.output_width", b"80"),
];

macro_rules! functions {
    ($($name:ident($params:literal)),* $(,)?) => {
        &[$(FunctionDefinition {
            name: stringify!($name),
            declaration: concat!("function ", stringify!($name), "(", $params, ") {}"),
            handler: $name,
        }),*]
    };
}

pub(super) const DEFINITION: ExtensionDefinition = ExtensionDefinition::new("yaml").with_info(|_, m| crate::builtins::ext_kit::info_rows(&[("LibYAML Support", "enabled"), ("Module Version", m.version()), ("LibYAML Version", "0.2.5")]))
    .with_version(|| "2.3.0")
    .with_dependencies(&[Dependency {
        name: "date",
        kind: DependencyKind::Optional,
    }])
    .with_constants(CONSTANTS)
    .with_ini(INI)
    .with_functions(functions![
        yaml_parse(r"$input, $pos = \UNKNOWN, &$ndocs = \UNKNOWN, array $callbacks = \UNKNOWN"),
        yaml_parse_file(r"$filename, $pos = \UNKNOWN, &$ndocs = \UNKNOWN, array $callbacks = \UNKNOWN"),
        yaml_parse_url(r"$url, $pos = \UNKNOWN, &$ndocs = \UNKNOWN, array $callbacks = \UNKNOWN"),
        yaml_emit(r"$data, $encoding = \UNKNOWN, $linebreak = \UNKNOWN, array $callbacks = \UNKNOWN"),
        yaml_emit_file(
            r"$filename, $data, $encoding = \UNKNOWN, $linebreak = \UNKNOWN, array $callbacks = \UNKNOWN"
        ),
    ]);

fn warn(vm: &mut Vm, msg: impl AsRef<[u8]>) {
    vm.docref_warning(&vm.current_function_name(), msg.as_ref());
}

fn notice(vm: &mut Vm, msg: &str) {
    vm.docref_message(8, &vm.current_function_name(), msg.as_bytes());
}

fn ini_long(vm: &Vm, name: &[u8], default: i64) -> i64 {
    vm.ini.get(name).map_or(default, |value| {
        super::errfuncs::parse_quantity(value.as_bytes()).0
    })
}

fn ini_bool(vm: &Vm, name: &[u8]) -> bool {
    vm.ini.get(name).is_some_and(|value| {
        super::errfuncs::ini_atoi(value.as_bytes()) as i32 != 0
            || [b"on".as_slice(), b"yes", b"true"]
                .iter()
                .any(|word| value.as_bytes().eq_ignore_ascii_case(word))
    })
}

fn callbacks(vm: &mut Vm, args: &CallArgs, index: usize) -> Result<Option<ArrayHandle>, ()> {
    if !has_arg(args, index) {
        return Ok(None);
    }
    let Zval::Arr(callbacks) = arg(args, index) else {
        return Err(());
    };
    for (key, value) in callbacks.iter() {
        let Key::Str(key) = &*key else {
            notice(vm, "Callback key should be a string");
            continue;
        };
        let mut name = ZStr::default();
        if !vm.is_callable(&value, Some(&mut name)) {
            warn(
                vm,
                format!(
                    "Callback for tag '{}', '{}' is not valid",
                    key.c_str(),
                    name.c_str()
                ),
            );
            return Err(());
        }
    }
    Ok(Some(callbacks))
}

#[derive(Copy, Clone)]
enum Input {
    String,
    File,
    Url,
}

fn parse_input(vm: &mut Vm, args: &mut CallArgs, source: Input) -> Option<Zval> {
    let Zval::Str(input) = coerce(vm, args, 0, mask::STRING)? else {
        return None;
    };
    let pos = int_arg(vm, args, 1)?;
    let callbacks = callbacks(vm, args, 3).ok()?;
    let callbacks = callbacks.as_ref();
    let (value, ndocs) = match source {
        Input::String => parse::parse(vm, codec::Parser::new(input.as_bytes()), pos, callbacks),
        Input::File => {
            let path = c_string_prefix(input.as_bytes());
            let fname = vm.current_function_name();
            let mut file = streams::yaml_open_file(vm, path, b"rb", &fname)?;
            parse::parse(vm, codec::Parser::from_file(&mut file), pos, callbacks)
        }
        Input::Url => {
            let path = c_string_prefix(input.as_bytes());
            let fname = vm.current_function_name();
            let bytes = streams::yaml_read_url(vm, path, &fname)?;
            parse::parse(vm, codec::Parser::new(&bytes), pos, callbacks)
        }
    };
    set_document_count(args, ndocs);
    value
}

fn set_document_count(args: &CallArgs, count: i64) {
    if let Some(Zval::Ref(output)) = args.get(2).as_deref() {
        output.set(Zval::Long(count));
    }
}

fn c_string_prefix(bytes: &[u8]) -> &[u8] {
    bytes.split(|&byte| byte == 0).next().unwrap_or_default()
}

fn yaml_parse(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    parse_input(vm, args, Input::String).unwrap_or(FAILURE)
}

fn yaml_parse_file(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    parse_input(vm, args, Input::File).unwrap_or(FAILURE)
}

fn yaml_parse_url(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    parse_input(vm, args, Input::Url).unwrap_or(FAILURE)
}

fn coerce(vm: &mut Vm, args: &CallArgs, index: usize, kind: u32) -> Option<Zval> {
    let frame = vm.frames.last()?;
    let function = frame.func.clone();
    let strict = frame.flags & fflags::STRICT_CALLER != 0;
    vm.coerce_arg(
        &arg(args, index),
        &TypeDecl::simple(kind),
        strict,
        true,
        &function,
        index + 1,
        None,
    )
}

fn int_arg(vm: &mut Vm, args: &CallArgs, index: usize) -> Option<i64> {
    if !has_arg(args, index) {
        return Some(0);
    }
    let Zval::Long(value) = coerce(vm, args, index, mask::LONG)? else {
        return None;
    };
    Some(value)
}

fn yaml_emit(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(encoding) = int_arg(vm, args, 1) else {
        return FAILURE;
    };
    let Some(linebreak) = int_arg(vm, args, 2) else {
        return FAILURE;
    };
    let Ok(callbacks) = callbacks(vm, args, 3) else {
        return FAILURE;
    };
    let (bytes, ok) = emit::emit(vm, arg(args, 0), encoding, linebreak, callbacks.as_ref());
    if ok { Zval::str(bytes) } else { FAILURE }
}

fn yaml_emit_file(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(Zval::Str(path)) = coerce(vm, args, 0, mask::STRING) else {
        return FAILURE;
    };
    let Some(encoding) = int_arg(vm, args, 2) else {
        return FAILURE;
    };
    let Some(linebreak) = int_arg(vm, args, 3) else {
        return FAILURE;
    };
    let Ok(callbacks) = callbacks(vm, args, 4) else {
        return FAILURE;
    };
    let path = c_string_prefix(path.as_bytes());
    let fname = vm.current_function_name();
    let Some(mut file) = streams::yaml_open_file(vm, path, b"wb", &fname) else {
        return FAILURE;
    };
    let (bytes, ok) = emit::emit(vm, arg(args, 1), encoding, linebreak, callbacks.as_ref());
    let written = std::io::Write::write_all(&mut file, &bytes).is_ok();
    if !written {
        warn(vm, "Writer error: write error");
    }
    Zval::Bool(ok && written)
}
