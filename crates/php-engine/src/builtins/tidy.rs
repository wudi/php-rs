//! PHP's tidy document API, backed by libtidy.
mod native;

use std::cell::RefCell;
use std::os::unix::ffi::OsStrExt;
use std::rc::Rc;

use crate::args::Arguments as CallArgs;
use crate::array::{Key, ZArray};
use crate::class::ClassEntry;
use crate::object::{Extra, ZObj};
use crate::vm::{Vm, ops};
use crate::zval::{ZStr, Zval};

use self::native::{Document, Node, NodeId, OptionKind, Section};
use super::{BuiltinClass, arg, fs, streams};

struct State {
    doc: Document,
    initialized: bool,
    generation: u64,
}

#[derive(Clone)]
struct SharedState(Rc<RefCell<State>>);

crate::native_leaf!(SharedState, SharedState(_));

fn document(object: &ZObj) -> Option<SharedState> {
    object.native::<SharedState, _>(|state| state.clone())
}

fn with_state<T>(object: &ZObj, operation: impl FnOnce(&mut State) -> T) -> Option<T> {
    let state = document(object)?;
    let result = operation(&mut state.0.borrow_mut());
    Some(result)
}

fn string(bytes: Vec<u8>) -> Zval {
    Zval::Str(ZStr::new(bytes))
}

fn text(value: Zval) -> ZStr {
    match value {
        Zval::Str(s) => s,
        _ => ZStr::default(),
    }
}

fn config_file(vm: &Vm, path: &[u8]) -> (Vec<u8>, String) {
    let path = path.split(|b| *b == 0).next().unwrap_or_default();
    let shown = String::from_utf8_lossy(path).into_owned();
    let resolved = if path.is_empty() {
        Vec::new()
    } else {
        fs::abs_path(vm, path)
    };
    (resolved, shown)
}

fn report_config(vm: &mut Vm, status: i32, shown: &str) {
    let name = vm.current_function_name();
    if status < 0 {
        vm.warn(format!(
            "{name}(): Could not load the Tidy configuration file \"{shown}\""
        ));
    } else if status > 0 {
        vm.notice(format!(
            "{name}(): There were errors while parsing the Tidy configuration file \"{shown}\""
        ));
    }
}

fn new_state(vm: &mut Vm) -> Option<State> {
    let Some(mut doc) = Document::new() else {
        vm.plain_error("Could not set Tidy error buffer");
        return None;
    };
    if let Some(path) = vm.ini.get(b"tidy.default_config".as_slice()).cloned()
        && !path.is_empty()
    {
        let (path, shown) = config_file(vm, &path);
        if crate::sandbox::check_fs(vm, &path, false) {
            report_config(vm, doc.load_config(&path), &shown);
        }
    }
    Some(State {
        doc,
        initialized: false,
        generation: 0,
    })
}

fn create(vm: &mut Vm, _: &Rc<ClassEntry>) -> Extra {
    new_state(vm).map_or(Extra::None, |state| {
        Extra::Native(Box::new(SharedState(Rc::new(RefCell::new(state)))))
    })
}

fn object_arg(vm: &Vm, args: &CallArgs) -> Option<(ZObj, usize)> {
    if let Some(object) = vm.this() {
        return Some((object, 0));
    }
    match arg(args, 0) {
        Zval::Obj(object) => Some((object, 1)),
        _ => None,
    }
}

fn tidy_object(vm: &mut Vm) -> Option<ZObj> {
    let class = vm.find_class(b"tidy")?;
    Some(vm.instantiate_raw(&class))
}

fn set_property(object: &ZObj, name: &[u8], value: Zval) {
    if let Some(info) = object.ce().props.get(name) {
        let old = {
            let mut properties = object.props.borrow_mut();
            let slot = &mut properties[info.slot as usize];
            match slot {
                Zval::Ref(reference) => reference.set(value),
                _ => std::mem::replace(slot, value),
            }
        };
        drop(old);
    }
}

fn refresh_properties(object: &ZObj) {
    let Some((value, errors)) = with_state(object, |state| {
        (
            state.doc.output(),
            state.doc.error_bytes().map(<[u8]>::to_vec),
        )
    }) else {
        return;
    };
    if !value.is_empty() {
        set_property(object, b"value", string(value));
    }
    if let Some(errors) = errors {
        set_property(object, b"errorBuffer", string(errors));
    }
}

fn warn_encoding(vm: &mut Vm, encoding: &[u8]) {
    let name = vm.current_function_name();
    let encoding = String::from_utf8_lossy(encoding);
    vm.warn(format!("{name}(): Could not set encoding \"{encoding}\""));
}

fn configure(
    vm: &mut Vm,
    config: Zval,
    mut with_doc: impl FnMut(&mut dyn FnMut(&mut Document)),
) -> bool {
    match config {
        Zval::Str(path) => {
            if fs::check_open_basedir(vm, &path) {
                return false;
            }
            let (path, shown) = config_file(vm, &path);
            if !crate::sandbox::check_fs(vm, &path, false) {
                return false;
            }
            let mut status = 0;
            with_doc(&mut |doc| status = doc.load_config(&path));
            report_config(vm, status, &shown);
            vm.exception.is_none()
        }
        Zval::Arr(options) => {
            if !options.is_empty() && options.is_packed() {
                vm.arg_type_error(2, "must be of type array with keys as string");
                return false;
            }
            for (key, value) in options.iter() {
                let Key::Str(name) = &*key else {
                    vm.arg_type_error(2, "must be of type array with keys as string");
                    return false;
                };
                let mut kind = None;
                let mut read_only = false;
                with_doc(&mut |doc| {
                    let meta = doc.option(name);
                    kind = meta.kind();
                    read_only = meta.is_read_only();
                });
                let shown = String::from_utf8_lossy(name);
                let Some(kind) = kind else {
                    vm.arg_value_error(
                        2,
                        &format!("Unknown Tidy configuration option \"{shown}\""),
                    );
                    return false;
                };
                if read_only {
                    vm.arg_value_error(
                        2,
                        &format!("Attempting to set read-only option \"{shown}\""),
                    );
                    return false;
                }
                // Conversions can call PHP. Complete them before borrowing the
                // native object again, so __toString may re-enter tidy.
                let value = value.deref();
                let mut valid = true;
                match kind {
                    OptionKind::String => {
                        let Some(bytes) = vm.to_zstr(&value) else {
                            return false;
                        };
                        with_doc(&mut |doc| valid = doc.option(name).set_value(&bytes));
                        if !valid {
                            invalid_option_value(vm, &shown, &bytes);
                        }
                    }
                    OptionKind::Integer if matches!(value, Zval::Str(_) | Zval::Obj(_)) => {
                        let Some(bytes) = vm.to_zstr(&value) else {
                            return false;
                        };
                        if ops::is_numeric_str(&bytes, false).is_some() {
                            let number = vm.to_long_cast(&Zval::Str(bytes));
                            with_doc(&mut |doc| valid = doc.option(name).set_int(number as u64));
                        } else {
                            with_doc(&mut |doc| valid = doc.option(name).set_value(&bytes));
                            if !valid {
                                invalid_option_value(vm, &shown, &bytes);
                            }
                        }
                    }
                    OptionKind::Integer => {
                        let number = vm.to_long_cast(&value);
                        with_doc(&mut |doc| valid = doc.option(name).set_int(number as u64));
                    }
                    OptionKind::Boolean => {
                        let enabled = vm.to_long_cast(&value) != 0;
                        with_doc(&mut |doc| valid = doc.option(name).set_bool(enabled));
                    }
                }
                if !valid || vm.exception.is_some() {
                    return false;
                }
            }
            true
        }
        _ => true,
    }
}

fn invalid_option_value(vm: &mut Vm, name: &str, value: &[u8]) {
    let value = String::from_utf8_lossy(value);
    vm.arg_type_error(
        2,
        &format!("option \"{name}\" does not accept \"{value}\" as a value"),
    );
}

fn file_too_large(vm: &mut Vm, repair: bool) {
    if repair {
        vm.arg_value_error(1, "File content is too long");
    } else {
        vm.throw_error("ValueError", "File content is too long");
    }
}

fn file_contents(
    vm: &mut Vm,
    filename: &[u8],
    use_include_path: bool,
    repair: bool,
) -> Option<ZStr> {
    // streams.c:2300 — empty path is a ValueError before USE_PATH resolve.
    // Pre-resolving "" via include_path yields cwd and skips that check.
    if filename.is_empty() {
        vm.value_error("Path must not be empty");
        return None;
    }
    if filename.contains(&0) {
        vm.arg_value_error(1, "must not contain any null bytes");
        return None;
    }
    let resolved = if use_include_path {
        vm.resolve_include_path(vm.caller_frame_idx(), filename)
    } else {
        None
    };
    let path = resolved
        .as_ref()
        .map_or(filename, |path| path.as_os_str().as_bytes());
    let name = vm.current_function_name();
    let content = match streams::open_read_wrapped_ex(vm, path, &name, &None, false)? {
        streams::OpenedRead::Plain(mut stream) => {
            // LibTidy accepts a 32-bit length. An unfiltered regular file's
            // size can be checked without buffering bytes we cannot parse.
            if stream.read_filters.is_empty()
                && let crate::resource::StreamData::File(file) = &stream.data
                && file.metadata().is_ok_and(|metadata| {
                    metadata.is_file() && metadata.len() > u64::from(u32::MAX)
                })
            {
                file_too_large(vm, repair);
                return None;
            }
            fs::read_body(vm, &mut stream, 0, None)
        }
        streams::OpenedRead::WithResource(resource) => {
            let content = {
                let mut stream = crate::resource::stream_of_resource(vm, &resource)?;
                fs::read_body(vm, &mut stream, 0, None)
            };
            streams::close_stream(vm, &resource, false);
            content
        }
    };
    content.ok().map(ZStr::from_buffer)
}

fn document_input(vm: &mut Vm, args: &CallArgs, file: bool, constructor: bool) -> Option<ZStr> {
    let input = text(arg(args, 0));
    if !file {
        return Some(input);
    }
    let include = ops::truthy(&arg(args, 3));
    let contents = file_contents(vm, &input, include, false);
    if contents.is_none() && vm.exception.is_none() {
        let filename = String::from_utf8_lossy(&input);
        let suffix = if include { " (using include path)" } else { "" };
        let message = format!("Cannot load \"{filename}\" into memory{suffix}");
        if constructor {
            vm.throw_error("Exception", message);
        } else {
            let name = vm.current_function_name();
            vm.warn(format!("{name}(): {message}"));
        }
    }
    contents
}

fn parse(vm: &mut Vm, args: &CallArgs, object: &ZObj, file: bool, constructor: bool) -> bool {
    let Some(input) = document_input(vm, args, file, constructor) else {
        return false;
    };
    if u32::try_from(input.len()).is_err() {
        if file {
            file_too_large(vm, false);
        } else {
            vm.arg_value_error(1, "is too long");
        }
        return false;
    }
    let original_error_handling = vm.error_throw;
    if constructor {
        vm.error_throw = Some(b"Exception");
    }
    let configured = configure(vm, arg(args, 1), |callback| {
        with_state(object, |state| callback(&mut state.doc));
    });
    vm.error_throw = original_error_handling;
    if !configured {
        return false;
    }
    if let Zval::Str(encoding) = arg(args, 2)
        && with_state(object, |state| state.doc.set_encoding(&encoding) < 0) == Some(true)
    {
        warn_encoding(vm, &encoding);
        return false;
    }
    let Some((status, errors)) = with_state(object, |state| {
        state.initialized = true;
        state.generation += 1;
        let status = state.doc.parse(&input);
        let errors = (status < 0).then(|| state.doc.error_bytes().unwrap_or_default().to_vec());
        (status, errors)
    }) else {
        return false;
    };
    if let Some(errors) = errors {
        let name = vm.current_function_name();
        vm.warn(format!("{name}(): {}", String::from_utf8_lossy(&errors)));
        return false;
    }
    debug_assert!(status >= 0);
    refresh_properties(object);
    true
}

fn parse_string(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    parse_new(vm, args, false)
}

fn parse_file(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    parse_new(vm, args, true)
}

fn parse_new(vm: &mut Vm, args: &CallArgs, file: bool) -> Zval {
    let Some(object) = tidy_object(vm) else {
        return Zval::Bool(false);
    };
    if parse(vm, args, &object, file, false) {
        Zval::Obj(object)
    } else {
        Zval::Bool(false)
    }
}

fn construct(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    if !arg(args, 0).is_null()
        && let Some(object) = vm.this()
    {
        parse(vm, args, &object, true, true);
    }
    Zval::Null
}

fn method_parse_string(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    Zval::Bool(
        vm.this()
            .is_some_and(|object| parse(vm, args, &object, false, false)),
    )
}

fn method_parse_file(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    Zval::Bool(
        vm.this()
            .is_some_and(|object| parse(vm, args, &object, true, false)),
    )
}

fn repair_string(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    repair(vm, args, false)
}

fn repair_file(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    repair(vm, args, true)
}

fn repair(vm: &mut Vm, args: &CallArgs, file: bool) -> Zval {
    let input = if file {
        let filename = text(arg(args, 0));
        file_contents(vm, &filename, ops::truthy(&arg(args, 3)), true)
    } else {
        Some(text(arg(args, 0)))
    };
    let Some(input) = input else {
        return Zval::Bool(false);
    };
    if u32::try_from(input.len()).is_err() {
        vm.arg_value_error(
            1,
            if file {
                "File content is too long"
            } else {
                "is too long"
            },
        );
        return Zval::Bool(false);
    }
    let Some(mut state) = new_state(vm) else {
        return Zval::Bool(false);
    };
    if !configure(vm, arg(args, 1), |callback| callback(&mut state.doc)) {
        return Zval::Bool(false);
    }
    if let Zval::Str(encoding) = arg(args, 2)
        && !encoding.is_empty()
        && state.doc.set_encoding(&encoding) < 0
    {
        warn_encoding(vm, &encoding);
    }
    if state.doc.parse(&input) < 0 || state.doc.clean_repair() < 0 {
        return Zval::Bool(false);
    }
    string(state.doc.output())
}

fn mutate(vm: &mut Vm, args: &CallArgs, operation: impl FnOnce(&mut State) -> bool) -> Zval {
    let Some((object, _)) = object_arg(vm, args) else {
        return Zval::Bool(false);
    };
    let changed = with_state(&object, operation).unwrap_or(false);
    if changed {
        refresh_properties(&object);
    }
    Zval::Bool(changed)
}

fn clean_repair(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    mutate(vm, args, |state| state.doc.clean_repair() >= 0)
}

fn diagnose(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    mutate(vm, args, |state| {
        state.initialized && state.doc.diagnose() >= 0
    })
}

fn inspect(
    vm: &mut Vm,
    args: &CallArgs,
    initialized: bool,
    operation: impl FnOnce(&mut Document) -> Zval,
) -> Zval {
    let Some((object, _)) = object_arg(vm, args) else {
        return Zval::Null;
    };
    match with_state(&object, |state| {
        (!initialized || state.initialized).then(|| operation(&mut state.doc))
    }) {
        Some(Some(value)) => value,
        _ => {
            vm.plain_error("tidy object is not initialized");
            Zval::Null
        }
    }
}

macro_rules! document_getter {
    ($name:ident, $initialized:literal, $operation:expr) => {
        fn $name(vm: &mut Vm, args: &mut CallArgs) -> Zval {
            inspect(vm, args, $initialized, $operation)
        }
    };
}

document_getter!(status, false, |doc| Zval::Long(doc.status().into()));
document_getter!(errors, false, |doc| Zval::Long(doc.errors().into()));
document_getter!(warnings, false, |doc| Zval::Long(doc.warnings().into()));
document_getter!(access, false, |doc| Zval::Long(
    doc.access_warnings().into()
));
document_getter!(config_errors, false, |doc| Zval::Long(
    doc.config_errors().into()
));
document_getter!(output, false, |doc| string(doc.output()));
document_getter!(error_buffer, false, |doc| doc
    .error_bytes()
    .map_or(Zval::Bool(false), |bytes| string(bytes.to_vec())));
document_getter!(html_version, true, |doc| Zval::Long(
    doc.html_version().into()
));
document_getter!(is_xhtml, true, |doc| Zval::Bool(doc.is_xhtml()));
document_getter!(is_xml, true, |doc| Zval::Bool(doc.is_xml()));

fn release_date(_: &mut Vm, _: &mut CallArgs) -> Zval {
    string(Document::release_date())
}

pub(crate) fn library_version() -> Vec<u8> {
    Document::library_version()
}

pub(crate) fn release_date_bytes() -> Vec<u8> {
    Document::release_date()
}

fn option_value(option: &native::OptionMeta<'_>, kind: OptionKind) -> Zval {
    match kind {
        OptionKind::String => string(option.value().unwrap_or_default()),
        OptionKind::Integer => Zval::Long(option.int() as i64),
        OptionKind::Boolean => Zval::Bool(option.bool()),
    }
}

fn option(vm: &mut Vm, args: &CallArgs, documentation: bool) -> Zval {
    let Some((object, offset)) = object_arg(vm, args) else {
        return Zval::Null;
    };
    let name = text(arg(args, offset));
    let result = with_state(&object, |state| {
        let option = state.doc.option(&name);
        let kind = option.kind()?;
        Some(if documentation {
            option.doc().map_or(Zval::Bool(false), string)
        } else {
            option_value(&option, kind)
        })
    })
    .flatten();
    result.unwrap_or_else(|| {
        let shown = String::from_utf8_lossy(&name);
        vm.arg_value_error(
            offset + 1,
            &format!("is an invalid configuration option, \"{shown}\" given"),
        );
        Zval::Null
    })
}

fn getopt(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    option(vm, args, false)
}

fn get_opt_doc(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    option(vm, args, true)
}

fn get_config(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    inspect(vm, args, false, |doc| {
        let mut config = ZArray::new();
        for name in doc.options() {
            let option = doc.option(&name);
            if let Some(kind) = option.kind() {
                config.set(Key::Str(ZStr::new(name)), option_value(&option, kind));
            }
        }
        Zval::arr(config)
    })
}

pub(crate) fn cast_string(vm: &mut Vm, object: &ZObj) -> Option<ZStr> {
    if let Some(output) = with_state(object, |state| ZStr::new(state.doc.output())) {
        return Some(output);
    }
    if object.ce().lcname.as_bytes() == b"tidynode" {
        return Some(read_node(vm, object, |node| ZStr::new(node.value())).unwrap_or_default());
    }
    None
}

pub(crate) fn is_document(object: &ZObj) -> bool {
    object.ce().is_subclass_of_name(b"tidy") || object.ce().lcname.as_bytes() == b"tidynode"
}

pub static FUNCS: &[crate::builtins::signatures::Function] = &[
    php_function!("tidy", "tidy_parse_string" => parse_string(
        php_param!(string: string),
        php_param!(config: (null|string|array) = php_default!(null)),
        php_param!(encoding: (null|string) = php_default!(null))
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"tidy"))] }]),
    php_function!("tidy", "tidy_parse_file" => parse_file(
        php_param!(filename: string),
        php_param!(config: (null|string|array) = php_default!(null)),
        php_param!(encoding: (null|string) = php_default!(null)),
        php_param!(useIncludePath: bool = php_default!(false))
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"tidy"))] }]),
    php_function!("tidy", "tidy_repair_string" => repair_string(
        php_param!(string: string),
        php_param!(config: (null|string|array) = php_default!(null)),
        php_param!(encoding: (null|string) = php_default!(null))
    ) -> (false|string)),
    php_function!("tidy", "tidy_repair_file" => repair_file(
        php_param!(filename: string),
        php_param!(config: (null|string|array) = php_default!(null)),
        php_param!(encoding: (null|string) = php_default!(null)),
        php_param!(useIncludePath: bool = php_default!(false))
    ) -> (false|string)),
    php_function!("tidy", "tidy_clean_repair" => clean_repair(
        php_param!(tidy: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"tidy"))] }])
    ) -> bool),
    php_function!("tidy", "tidy_diagnose" => diagnose(
        php_param!(tidy: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"tidy"))] }])
    ) -> bool),
    php_function!("tidy", "tidy_get_output" => output(
        php_param!(tidy: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"tidy"))] }])
    ) -> string),
    php_function!("tidy", "tidy_get_error_buffer" => error_buffer(
        php_param!(tidy: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"tidy"))] }])
    ) -> (false|string)),
    php_function!("tidy", "tidy_get_release" => release_date() -> string),
    php_function!("tidy", "tidy_get_opt_doc" => get_opt_doc(
        php_param!(tidy: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"tidy"))] }]),
        php_param!(option: string)
    ) -> (false|string)),
    php_function!("tidy", "tidy_get_config" => get_config(
        php_param!(tidy: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"tidy"))] }])
    ) -> array),
    php_function!("tidy", "tidy_get_status" => status(
        php_param!(tidy: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"tidy"))] }])
    ) -> int),
    php_function!("tidy", "tidy_get_html_ver" => html_version(
        php_param!(tidy: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"tidy"))] }])
    ) -> int),
    php_function!("tidy", "tidy_is_xhtml" => is_xhtml(
        php_param!(tidy: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"tidy"))] }])
    ) -> bool),
    php_function!("tidy", "tidy_is_xml" => is_xml(
        php_param!(tidy: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"tidy"))] }])
    ) -> bool),
    php_function!("tidy", "tidy_error_count" => errors(
        php_param!(tidy: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"tidy"))] }])
    ) -> int),
    php_function!("tidy", "tidy_warning_count" => warnings(
        php_param!(tidy: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"tidy"))] }])
    ) -> int),
    php_function!("tidy", "tidy_access_count" => access(
        php_param!(tidy: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"tidy"))] }])
    ) -> int),
    php_function!("tidy", "tidy_config_count" => config_errors(
        php_param!(tidy: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"tidy"))] }])
    ) -> int),
    php_function!("tidy", "tidy_getopt" => getopt(
        php_param!(tidy: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"tidy"))] }]),
        php_param!(option: string)
    ) -> (bool|int|string)),
    php_function!("tidy", "tidy_get_root" => root(
        php_param!(tidy: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"tidy"))] }])
    ) -> [crate::types::TypeDecl { mask: 1, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"tidyNode"))] }]),
    php_function!("tidy", "tidy_get_html" => html(
        php_param!(tidy: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"tidy"))] }])
    ) -> [crate::types::TypeDecl { mask: 1, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"tidyNode"))] }]),
    php_function!("tidy", "tidy_get_head" => head(
        php_param!(tidy: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"tidy"))] }])
    ) -> [crate::types::TypeDecl { mask: 1, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"tidyNode"))] }]),
    php_function!("tidy", "tidy_get_body" => body(
        php_param!(tidy: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"tidy"))] }])
    ) -> [crate::types::TypeDecl { mask: 1, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"tidyNode"))] }]),
];

pub static TIDY: BuiltinClass = BuiltinClass {
    create: Some(create),
    no_clone: true,
    ..BuiltinClass::new(
        "tidy",
        &[
            ("__construct", construct),
            ("getopt", getopt),
            ("cleanrepair", clean_repair),
            ("parsefile", method_parse_file),
            ("parsestring", method_parse_string),
            ("repairstring", repair_string),
            ("repairfile", repair_file),
            ("diagnose", diagnose),
            ("getrelease", release_date),
            ("getconfig", get_config),
            ("getstatus", status),
            ("gethtmlver", html_version),
            ("getoptdoc", get_opt_doc),
            ("isxhtml", is_xhtml),
            ("isxml", is_xml),
            ("root", root),
            ("html", html),
            ("head", head),
            ("body", body),
        ],
    )
};

#[derive(Clone)]
struct NodeState {
    doc: SharedState,
    id: NodeId,
    generation: u64,
}

crate::native_leaf!(
    NodeState,
    NodeState {
        doc: _,
        id: _,
        generation: _
    }
);

fn read_node<R>(vm: &mut Vm, object: &ZObj, operation: impl FnOnce(Node<'_>) -> R) -> Option<R> {
    let Some(node) = object.native::<NodeState, _>(|node| node.clone()) else {
        vm.plain_error("tidyNode object is not initialized");
        return None;
    };
    let document = node.doc.0.borrow();
    let result = if document.generation == node.generation {
        document.doc.node(node.id).map(operation)
    } else {
        None
    };
    if result.is_none() {
        let reparsed = document.generation != node.generation;
        drop(document);
        let message = if reparsed {
            "tidyNode object is no longer valid after its document was reparsed"
        } else {
            "tidyNode object is no longer part of its document"
        };
        vm.plain_error(message);
    }
    result
}

fn node_object(vm: &mut Vm, doc: &SharedState, node: Node<'_>, generation: u64) -> Zval {
    let Some(class) = vm.find_class(b"tidyNode") else {
        return Zval::Null;
    };
    let object = vm.instantiate_raw(&class);
    *object.extra.borrow_mut() = Extra::Native(Box::new(NodeState {
        doc: doc.clone(),
        id: node.id(),
        generation,
    }));
    set_property(&object, b"value", string(node.value()));
    set_property(&object, b"name", string(node.name()));
    set_property(&object, b"type", Zval::Long(node.kind().into()));
    set_property(&object, b"line", Zval::Long(node.line().into()));
    set_property(&object, b"column", Zval::Long(node.column().into()));
    set_property(&object, b"proprietary", Zval::Bool(node.proprietary()));
    set_property(
        &object,
        b"id",
        node.tag().map_or(Zval::Null, |tag| Zval::Long(tag.into())),
    );
    let attributes = node.attributes();
    if !attributes.is_empty() {
        let mut values = ZArray::new();
        for (name, value) in attributes {
            values.set(Key::Str(ZStr::new(name)), string(value));
        }
        set_property(&object, b"attribute", Zval::arr(values));
    } else {
        set_property(&object, b"attribute", Zval::Null);
    }
    let mut child = node.child();
    if child.is_some() {
        let mut children = ZArray::new();
        let mut index = 0;
        while let Some(value) = child {
            children.set(Key::Int(index), node_object(vm, doc, value, generation));
            index += 1;
            child = value.next();
        }
        set_property(&object, b"child", Zval::arr(children));
    } else {
        set_property(&object, b"child", Zval::Null);
    }
    Zval::Obj(object)
}

fn section(vm: &mut Vm, args: &CallArgs, section: Section) -> Zval {
    let Some((object, _)) = object_arg(vm, args) else {
        return Zval::Null;
    };
    let Some(doc) = document(&object) else {
        return Zval::Null;
    };
    let state = doc.0.borrow();
    state.doc.section(section).map_or(Zval::Null, |node| {
        node_object(vm, &doc, node, state.generation)
    })
}

fn root(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    section(vm, args, Section::Root)
}
fn html(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    section(vm, args, Section::Html)
}
fn head(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    section(vm, args, Section::Head)
}
fn body(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    section(vm, args, Section::Body)
}

macro_rules! node_predicate {
    ($name:ident, $predicate:expr) => {
        fn $name(vm: &mut Vm, _: &mut CallArgs) -> Zval {
            vm.this()
                .and_then(|object| read_node(vm, &object, $predicate))
                .map_or(Zval::Null, Zval::Bool)
        }
    };
}

node_predicate!(has_children, |node| node.child().is_some());
node_predicate!(has_siblings, |node| node.next().is_some());
node_predicate!(is_comment, |node| node.kind() == 2);
node_predicate!(is_html, |node| matches!(node.kind(), 5..=7));
node_predicate!(is_text, |node| node.kind() == 4);
node_predicate!(is_jste, |node| node.kind() == 11);
node_predicate!(is_asp, |node| node.kind() == 10);
node_predicate!(is_php, |node| node.kind() == 12);

fn related(vm: &mut Vm, relation: impl for<'a> FnOnce(Node<'a>) -> Option<Node<'a>>) -> Zval {
    let Some(object) = vm.this() else {
        return Zval::Null;
    };
    let Some(id) = read_node(vm, &object, |node| relation(node).map(Node::id)).flatten() else {
        return Zval::Null;
    };
    let node = object.native::<NodeState, _>(|node| node.clone()).unwrap();
    let state = node.doc.0.borrow();
    state.doc.node(id).map_or(Zval::Null, |related| {
        node_object(vm, &node.doc, related, node.generation)
    })
}

fn parent(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    related(vm, |node| node.parent())
}
fn previous(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    related(vm, |node| node.previous())
}
fn next(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    related(vm, |node| node.next())
}

fn construct_node(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    vm.plain_error("You should not create a tidyNode manually");
    Zval::Null
}

pub static NODE: BuiltinClass = BuiltinClass {
    no_clone: true,
    ..BuiltinClass::new(
        "tidynode",
        &[
            ("__construct", construct_node),
            ("haschildren", has_children),
            ("hassiblings", has_siblings),
            ("iscomment", is_comment),
            ("ishtml", is_html),
            ("istext", is_text),
            ("isjste", is_jste),
            ("isasp", is_asp),
            ("isphp", is_php),
            ("getparent", parent),
            ("getprevioussibling", previous),
            ("getnextsibling", next),
        ],
    )
};

pub(crate) fn clean_output_setting(vm: &mut Vm, value: &[u8], runtime: bool) -> bool {
    let enabled = value.eq_ignore_ascii_case(b"on")
        || value.eq_ignore_ascii_case(b"yes")
        || value.eq_ignore_ascii_case(b"true")
        || super::ini::atoi(value) != 0;
    if runtime && enabled && (vm.headers_sent || vm.ob.iter().any(|buffer| !buffer.data.is_empty()))
    {
        vm.warn("ini_set(): Cannot enable tidy.clean_output - there has already been output");
        return false;
    }
    if runtime && vm.headers_sent {
        vm.warn("ini_set(): Cannot change tidy.clean_output - headers already sent");
        return false;
    }
    vm.ext.tidy_clean_output = enabled;
    if runtime && enabled && !vm.ob.iter().any(|b| b.name.as_bytes() == b"ob_tidyhandler") {
        start_output(vm, 112);
    }
    true
}

pub(crate) fn start_output(vm: &mut Vm, flags: i64) {
    vm.ext.tidy_clean_output = true;
    vm.ob_start(None, 0, flags & !0xf00f, ZStr::from("ob_tidyhandler"));
}

pub(crate) fn output_handler(vm: &mut Vm, bytes: &[u8]) -> Option<Vec<u8>> {
    let mut state = new_state(vm)?;
    if state.doc.parse(bytes) < 0 || state.doc.clean_repair() < 0 {
        return None;
    }
    Some(state.doc.output())
}
