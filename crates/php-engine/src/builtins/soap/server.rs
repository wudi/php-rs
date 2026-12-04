//! Non-WSDL SOAP request dispatch.

use super::codec::{
    FaultDetail, Header, SoapValue, decode_request, encode_fault, encode_fault_with_headers,
    encode_message,
};
use super::header_to_wire;
use super::wsdl;
use super::{
    ClassMap, EncodeContext, Encoding, Features, SoapVersion, TypeMap, WireDecoder, arg, callable,
    fault_value, new_fault, option, put, read_classmap, string, to_wire, version, with_encoding,
    with_version,
};
use crate::args::Arguments as CallArgs;
use crate::array::{Key, ZArray};
use crate::builtins::BuiltinClass;
use crate::object::{Extra, NativeData, ZObj};
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};
use std::cell::RefCell;
use std::rc::Rc;

#[derive(Clone)]
enum Handler {
    Functions,
    Object(Zval),
    Class(ZStr, Vec<Zval>),
}

struct Server {
    uri: String,
    actor: Option<String>,
    version: SoapVersion,
    encoding: Option<Rc<Encoding>>,
    names: Vec<ZStr>,
    /// `service->soap_functions.functions_all` — every PHP function is callable.
    functions_all: bool,
    handler: Handler,
    /// `SOAP_PERSISTENCE_{REQUEST,SESSION}` when `handler` is class mode.
    persistence: i64,
    active: Option<SoapVersion>,
    last_response: Zval,
    trace: bool,
    description: Option<wsdl::Wsdl>,
    response_headers: Vec<Header>,
    header_bindings: Vec<wsdl::HeaderBinding>,
    stop_after_fault: bool,
    send_errors: bool,
    classmap: ClassMap,
    features: Features,
    typemap: TypeMap,
}

impl NativeData for Server {
    fn trace(&self, visit: &mut dyn FnMut(&Zval)) {
        match &self.handler {
            Handler::Functions => {}
            Handler::Object(object) => visit(object),
            Handler::Class(_, args) => args.iter().for_each(&mut *visit),
        }
        visit(&self.last_response);
        self.typemap.visit_values(visit);
    }
}

fn server_error(vm: &mut Vm, method: &str, reason: &str) {
    let fault = new_fault(
        vm,
        SoapVersion::V11,
        "Server",
        format!("SoapServer::{method}(): {reason}"),
    );
    let response = encode_fault(SoapVersion::V11, &fault_value(vm, &fault));
    vm.output_write(response.as_bytes());
    vm.exit_status = 255;
    vm.exiting = true;
}

fn construct(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let object = vm.this().unwrap();
    let options = arg(args, 1);
    let version_value = option(&options, b"soap_version");
    if !version_value.is_null() && !matches!(version_value, Zval::Long(1 | 2)) {
        server_error(
            vm,
            "__construct",
            "'soap_version' option must be SOAP_1_1 or SOAP_1_2",
        );
        return Zval::Null;
    }
    let wsdl = arg(args, 0);
    let uri = string(&option(&options, b"uri"));
    if uri.is_none() && !matches!(wsdl, Zval::Str(_)) {
        server_error(
            vm,
            "__construct",
            "'uri' option is required in nonWSDL mode",
        );
        return Zval::Null;
    }
    let uri = uri.unwrap_or_default();
    let encoding = if let Zval::Str(label) = option(&options, b"encoding") {
        let Some(encoding) = Encoding::find(&label) else {
            server_error(
                vm,
                "__construct",
                &format!("Invalid 'encoding' option - '{}'", label.to_string_lossy()),
            );
            return Zval::Null;
        };
        Some(Rc::new(encoding))
    } else {
        None
    };
    // soap.c SoapServer::__construct validates classmap before get_sdl().
    let classmap = option(&options, b"classmap");
    if matches!(&classmap, Zval::Arr(mapping) if mapping.is_packed() && !mapping.is_empty()) {
        server_error(
            vm,
            "__construct",
            "'classmap' option must be an associative array",
        );
        return Zval::Null;
    }
    let description = if let Zval::Str(location) = wsdl {
        match wsdl::load(vm, &location) {
            Ok(wsdl) => Some(wsdl),
            Err(error) => {
                server_error(vm, "__construct", &wsdl::describe_load_error(&error));
                return Zval::Null;
            }
        }
    } else {
        None
    };
    let typemap = match TypeMap::parse(&option(&options, b"typemap")) {
        Ok(typemap) => typemap,
        Err(value) => {
            super::typemap::invalid_entry(vm, &value);
            return Zval::Null;
        }
    };
    let state = Server {
        uri,
        actor: string(&option(&options, b"actor")),
        version: version(&version_value),
        encoding,
        names: Vec::new(),
        functions_all: false,
        handler: Handler::Functions,
        persistence: 2, // SOAP_PERSISTENCE_REQUEST
        active: None,
        last_response: Zval::Null,
        trace: crate::vm::ops::truthy(&option(&options, b"trace")),
        description,
        response_headers: Vec::new(),
        header_bindings: Vec::new(),
        stop_after_fault: false,
        send_errors: !matches!(
            option(&options, b"send_errors"),
            Zval::Bool(false) | Zval::Long(0)
        ),
        classmap: read_classmap(&classmap),
        features: Features::from_option(option(&options, b"features")),
        typemap,
    };
    let previous = std::mem::replace(
        &mut *object.extra.borrow_mut(),
        Extra::Native(Box::new(state)),
    );
    drop(previous);
    Zval::Null
}

fn state<T>(vm: &mut Vm, object: &ZObj, operation: impl FnOnce(&mut Server) -> T) -> Option<T> {
    let result = object.native(operation);
    if result.is_none() {
        vm.plain_error("SoapServer object has not been initialized");
    }
    result
}

fn add_function(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let object = vm.this().unwrap();
    // soap.c PHP_METHOD(SoapServer, addFunction): array | string | long(SOAP_FUNCTIONS_ALL)
    if let Zval::Long(value) = arg(args, 0) {
        if value == 999 {
            // SOAP_FUNCTIONS_ALL
            vm.deprecated(
                "SoapServer::addFunction(): Enabling all functions via SOAP_FUNCTIONS_ALL is deprecated since 8.4, due to possible security concerns. If all PHP functions should be enabled, the flattened return value of get_defined_functions() can be used",
            );
            if vm.exception.is_some() {
                return Zval::Null;
            }
            state(vm, &object, |state| {
                state.names.clear();
                state.functions_all = true;
            });
        } else {
            vm.arg_value_error(1, "must be SOAP_FUNCTIONS_ALL when an integer is passed");
        }
        return Zval::Null;
    }
    let names = match arg(args, 0) {
        Zval::Str(name) => vec![Zval::Str(name)],
        Zval::Arr(names) => names.iter().map(|(_, value)| value.deref()).collect(),
        _ => {
            vm.arg_type_error(1, "must be of type array|string|int");
            return Zval::Null;
        }
    };
    let singular = matches!(arg(args, 0), Zval::Str(_));
    for name in names {
        let Zval::Str(name) = name else {
            vm.arg_type_error(1, "must contain only strings");
            return Zval::Null;
        };
        let Some(function) = vm.find_function(&name) else {
            let name = name.to_string_lossy();
            if singular {
                vm.arg_type_error(
                    1,
                    &format!("must be a valid function name, function \"{name}\" not found"),
                );
            } else {
                vm.type_error(format!(
                    "SoapServer::addFunction(): Function \"{name}\" not found"
                ));
            }
            return Zval::Null;
        };
        if state(vm, &object, |state| {
            state.functions_all = false;
            if !state
                .names
                .iter()
                .any(|name| name.eq_ignore_ascii_case(&function.name))
            {
                state.names.push(function.name.clone());
            }
        })
        .is_none()
        {
            break;
        }
    }
    Zval::Null
}

fn set_object(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let object = vm.this().unwrap();
    if let Some(old) = state(vm, &object, |state| {
        std::mem::replace(&mut state.handler, Handler::Object(arg(args, 0)))
    }) {
        drop(old);
    }
    Zval::Null
}

fn set_class(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let object = vm.this().unwrap();
    let Zval::Str(class) = arg(args, 0) else {
        return Zval::Null;
    };
    if vm.find_class(&class).is_none() {
        vm.arg_type_error(1, "must be a valid class name");
        return Zval::Null;
    }
    let constructor_args = (1..args.len()).map(|index| arg(args, index)).collect();
    if let Some(old) = state(vm, &object, |state| {
        state.persistence = 2; // SOAP_PERSISTENCE_REQUEST
        std::mem::replace(&mut state.handler, Handler::Class(class, constructor_args))
    }) {
        drop(old);
    }
    Zval::Null
}

fn set_persistence(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let object = vm.this().unwrap();
    let Zval::Long(value) = arg(args, 0) else {
        return Zval::Null;
    };
    let Some(handler) = state(vm, &object, |state| state.handler.clone()) else {
        return Zval::Null;
    };
    if !matches!(handler, Handler::Class(_, _)) {
        vm.plain_error(
            "SoapServer::setPersistence(): Persistence cannot be set when the SOAP server is used in function mode",
        );
        return Zval::Null;
    }
    if value == 1 || value == 2 {
        // SOAP_PERSISTENCE_SESSION | SOAP_PERSISTENCE_REQUEST
        // Session is always a built-in module in php-rs (zend module_registry check).
        state(vm, &object, |state| state.persistence = value);
    } else {
        vm.arg_value_error(
            1,
            "must be either SOAP_PERSISTENCE_SESSION or SOAP_PERSISTENCE_REQUEST when the SOAP server is used in class mode",
        );
    }
    Zval::Null
}

fn functions(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    let object = vm.this().unwrap();
    let Some((handler, names, functions_all)) = state(vm, &object, |state| {
        (
            state.handler.clone(),
            state.names.clone(),
            state.functions_all,
        )
    }) else {
        return Zval::Null;
    };
    match handler {
        Handler::Functions if functions_all => {
            // soap.c getFunctions with functions_all: walk EG(function_table)
            let mut internal: Vec<&[u8]> = vm.builtin_fns.keys().map(|n| n.as_ref()).collect();
            internal.sort();
            let mut list: Vec<Zval> = internal
                .into_iter()
                .map(|n| Zval::Str(ZStr::from_slice(n)))
                .collect();
            for name in &vm.user_function_order {
                list.push(Zval::Str(name.clone()));
            }
            Zval::arr(ZArray::from_list(list))
        }
        Handler::Functions => Zval::arr(ZArray::from_list(
            names.into_iter().map(Zval::Str).collect(),
        )),
        Handler::Object(value) => vm
            .call_value(&Zval::from("get_class_methods"), vec![value])
            .unwrap_or(Zval::Null),
        Handler::Class(class, _) => vm
            .call_value(&Zval::from("get_class_methods"), vec![Zval::Str(class)])
            .unwrap_or(Zval::Null),
    }
}

const SESSION_SOAP_KEY: &[u8] = b"_bogus_session_name";

fn service_object(
    vm: &mut Vm,
    handler: Handler,
    persistence: i64,
    version: SoapVersion,
) -> Option<Handler> {
    let Handler::Class(name, constructor_args) = handler else {
        return Some(handler);
    };
    let class = vm.find_class(&name)?;
    // soap.c: SOAP_PERSISTENCE_SESSION reuses $_SESSION["_bogus_session_name"]
    if persistence == 1 {
        use crate::builtins::session::Status;
        if !matches!(vm.ext.session.status, Status::Active | Status::Disabled) {
            let _ = vm.call_value(&Zval::from("session_start"), vec![]);
            if vm.exception.is_some() || vm.exiting {
                return None;
            }
        }
        if let Some(existing) = crate::builtins::session::get_session_var(vm, SESSION_SOAP_KEY) {
            match existing {
                Zval::Obj(object) if object.ce().name.eq_ignore_ascii_case(&class.name) => {
                    return Some(Handler::Object(Zval::Obj(object)));
                }
                Zval::Obj(object)
                    if crate::builtins::serialize::is_incomplete_obj(&object)
                        || object.ce().name.as_bytes() == b"__PHP_Incomplete_Class" =>
                {
                    // soap.c soap_server_fault_en: raise SoapFault and abort.
                    // Do not write through output here — handle_request has an
                    // active output buffer that would discard it, then the
                    // None path would replace the message with "Function … is
                    // not a valid method" (bug51561). Use the request's SOAP
                    // version so SOAP 1.2 maps Server → env:Receiver.
                    let fault = new_fault(
                        vm,
                        version,
                        "Server",
                        "SoapServer class was deserialized from the session prior to loading the class passed to SoapServer::setClass(). Start the session after loading all classes to resolve this issue.",
                    );
                    vm.exception = Some(fault);
                    return None;
                }
                _ => {}
            }
        }
    }
    let object = vm.instantiate(&class)?;
    let construct = callable(object.clone(), "__construct");
    if vm.is_callable(&construct, None) {
        vm.call_value(&construct, constructor_args);
        if vm.exception.is_some() || vm.exiting {
            return None;
        }
    }
    if persistence == 1 {
        crate::builtins::session::set_session_var(vm, SESSION_SOAP_KEY, Zval::Obj(object.clone()));
    }
    Some(Handler::Object(Zval::Obj(object)))
}

fn target(
    vm: &mut Vm,
    handler: &Handler,
    names: &[ZStr],
    functions_all: bool,
    method: &str,
) -> Option<Zval> {
    let target = match handler {
        Handler::Functions if functions_all => {
            let function = vm.find_function(method.as_bytes())?;
            Zval::Str(function.name.clone())
        }
        Handler::Functions => Zval::Str(
            names
                .iter()
                .find(|name| name.eq_ignore_ascii_case(method.as_bytes()))?
                .clone(),
        ),
        Handler::Object(Zval::Obj(object)) => callable(object.clone(), method),
        _ => return None,
    };
    vm.is_callable(&target, None).then_some(target)
}

fn response_header(
    vm: &mut Vm,
    version: SoapVersion,
    name: String,
    value: Zval,
    typemap: &TypeMap,
    input_binding: Option<&wsdl::HeaderBinding>,
    output_bindings: &[wsdl::HeaderBinding],
) -> Result<Option<Header>, String> {
    if value.is_null() {
        return Ok(None);
    }
    if let Zval::Obj(object) = &value
        && super::is_header(&value)
    {
        return header_to_wire(vm, object, version, typemap, output_bindings).map(Some);
    }
    let value = to_wire(
        vm,
        &value,
        128,
        EncodeContext {
            mapping: None,
            schema: None,
            typemap,
            literal_arrays: true,
            guess_map: false,
        },
        &mut None,
    )?;
    let namespace = input_binding.map_or_else(String::new, |binding| binding.namespace.clone());
    Ok(Some(Header::response(name, namespace, value)))
}

fn operation_headers(
    vm: &mut Vm,
    operation: &wsdl::Operation,
    value: Zval,
    classmap: &ClassMap,
    typemap: &TypeMap,
) -> Result<Vec<Header>, String> {
    let Some(body) = operation.output.as_ref() else {
        return Ok(Vec::new());
    };
    if value.is_null() {
        return Ok(Vec::new());
    }
    let data = match &value {
        Zval::Obj(object) if super::is_header(&value) => super::get(object, b"data"),
        _ => value,
    };
    let wire = to_wire(
        vm,
        &data,
        128,
        EncodeContext {
            mapping: Some((classmap, body)),
            schema: match body.parts.as_slice() {
                [part] => Some(part.wire_schema()),
                _ => None,
            },
            typemap,
            literal_arrays: false,
            guess_map: true,
        },
        &mut None,
    )?;
    if operation.rpc {
        let fields = body
            .rpc_response(wire)?
            .into_iter()
            .map(|(name, value)| (name.unwrap_or_else(|| "return".into()), value))
            .collect();
        let mut header = Header::response(
            format!("{}Response", operation.name),
            body.namespace.clone(),
            SoapValue::Struct(fields),
        );
        header.encoded = body.encoded;
        header.rpc_operation = true;
        return Ok(vec![header]);
    }
    body.document_parts(wire).map(|parts| {
        parts
            .into_iter()
            .map(|(namespace, name, value)| {
                Header::response(
                    name.to_owned(),
                    namespace.unwrap_or_default().to_owned(),
                    value,
                )
            })
            .collect()
    })
}

fn send(vm: &mut Vm, object: &ZObj, version: SoapVersion, response: String, fault: bool) {
    let media = match version {
        SoapVersion::V11 => "Content-Type: text/xml; charset=utf-8",
        SoapVersion::V12 => "Content-Type: application/soap+xml; charset=utf-8",
    };
    if !vm.headers_sent {
        if response.is_empty() && !fault {
            vm.header_op(b"HTTP/1.1 202 Accepted");
        } else if !fault {
            vm.header_op(media.as_bytes());
        }
        if vm.ini_on(b"zlib.output_compression") && !response.is_empty() {
            vm.header_op(b"Connection: close");
        } else {
            vm.header_op(format!("Content-Length: {}", response.len()).as_bytes());
        }
        if fault {
            vm.header_op(media.as_bytes());
        }
    }
    if vm.exception.is_some() {
        return;
    }
    state(vm, object, |state| {
        if state.trace {
            state.last_response = Zval::from(response.as_str());
        }
    });
    vm.output_write(response.as_bytes());
}

fn send_fault(vm: &mut Vm, object: &ZObj, version: SoapVersion, response: String) {
    if !vm.headers_sent
        && !vm.server_request.as_ref().is_some_and(|request| {
            request.headers.iter().any(|(key, value)| {
                key.eq_ignore_ascii_case(b"user-agent") && value == b"Shockwave Flash"
            })
        })
    {
        vm.header_op(b"HTTP/1.1 500 Internal Server Error");
    }
    send(vm, object, version, response, true);
}

/// `soap_real_error_handler` for SoapServer + `ZEND_HAS_OOM`: turn the soft
/// trip into a SOAP Fault (no displayed Fatal) and consume the overflow so the
/// FCALL interrupt does not report it again.
fn send_oom_fault(vm: &mut Vm, object: &ZObj, version: SoapVersion, send_errors: bool) -> Zval {
    let tried = crate::mem::take_overflow().unwrap_or(0);
    let message = format!(
        "Allowed memory size of {} bytes exhausted (tried to allocate {tried} bytes)",
        crate::mem::limit()
    );
    let reason = if send_errors {
        message
    } else {
        "Internal Error".into()
    };
    let fault = new_fault(vm, version, "Server", &reason);
    send_fault(
        vm,
        object,
        version,
        encode_fault(version, &fault_value(vm, &fault)),
    );
    vm.exit_status = 255;
    vm.exiting = true;
    Zval::Null
}

fn serialize_fault(
    vm: &mut Vm,
    version: SoapVersion,
    object: &ZObj,
    operation: Option<&wsdl::Operation>,
    typemap: &TypeMap,
    headers: &[Header],
) -> String {
    let mut fault = fault_value(vm, object);
    let name = string(&super::get(object, b"_name"));
    let binding = operation.and_then(|operation| operation.fault(name.as_deref()));
    let detail = super::get(object, b"detail");
    if let Some(binding) = binding {
        fault.namespace = fault.namespace.or_else(|| binding.namespace.clone());
        if let [part] = binding.parts.as_slice() {
            if fault.namespace.is_none() {
                fault.namespace = part.element_namespace.clone();
            }
            let context = EncodeContext {
                mapping: None,
                schema: Some(part.wire_schema()),
                typemap,
                literal_arrays: false,
                guess_map: true,
            };
            let wire = to_wire(vm, &detail, 128, context, &mut None)
                .map_err(str::to_owned)
                .and_then(|wire| {
                    let wire = match (part.element.as_deref(), &detail, wire) {
                        (Some(element), Zval::Obj(_), SoapValue::Struct(mut fields))
                            if fields.len() == 1 && fields[0].0 == element =>
                        {
                            fields.pop().unwrap().1
                        }
                        (_, _, wire) => wire,
                    };
                    if binding.encoded {
                        part.wrap(wire, true)
                    } else {
                        part.to_document(wire)
                    }
                });
            if let Ok(value) = wire {
                fault.detail = Some(FaultDetail::Bound {
                    name: part.element.clone().unwrap_or_else(|| part.name.clone()),
                    namespace: part.element_namespace.clone().or_else(|| {
                        operation
                            .filter(|operation| operation.rpc && part.element.is_none())
                            .and(binding.namespace.clone())
                    }),
                    encoded: binding.encoded,
                    value,
                });
            }
            return encode_fault_with_headers(version, &fault, headers);
        }
    }
    if !detail.is_null() {
        let context = EncodeContext {
            mapping: None,
            schema: None,
            typemap,
            literal_arrays: true,
            guess_map: false,
        };
        if let Ok(value) = to_wire(vm, &detail, 128, context, &mut None) {
            fault.detail = Some(FaultDetail::Generic(value));
        }
    }
    encode_fault_with_headers(version, &fault, headers)
}

fn response_fault(
    vm: &mut Vm,
    version: SoapVersion,
    error: ZObj,
    send_errors: bool,
) -> Option<ZObj> {
    if error.ce().is_subclass_of_name(b"soapfault") {
        return Some(error);
    }
    if error.ce().is_subclass_of_name(b"error") {
        let reason = if send_errors {
            let message = crate::vm::errors::ex_prop(&error, crate::vm::errors::EX_MESSAGE);
            string(&message).unwrap_or_default()
        } else {
            "Internal Error".to_owned()
        };
        return Some(new_fault(vm, version, "Server", &reason));
    }
    vm.exception = Some(error);
    None
}

fn handle(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let object = vm.this().unwrap();
    let Some(encoding) = state(vm, &object, |state| state.encoding.clone()) else {
        return Zval::Null;
    };
    with_encoding(vm, encoding, |vm| handle_request(vm, args, object))
}

fn handle_request(vm: &mut Vm, args: &mut CallArgs, object: ZObj) -> Zval {
    let Some((
        uri,
        actor,
        default_version,
        names,
        functions_all,
        handler,
        persistence,
        classmap,
        features,
        typemap,
        send_errors,
        needs_binary_metadata,
        needs_anyxml,
    )) = state(vm, &object, |state| {
        (
            state.uri.clone(),
            state.actor.clone(),
            state.version,
            state.names.clone(),
            state.functions_all,
            state.handler.clone(),
            state.persistence,
            state.classmap.clone(),
            state.features,
            state.typemap.clone(),
            state.send_errors,
            state
                .description
                .as_ref()
                .is_some_and(wsdl::Wsdl::has_direct_binary_input),
            state
                .description
                .as_ref()
                .is_some_and(wsdl::Wsdl::has_anyxml_input),
        )
    })
    else {
        return Zval::Null;
    };
    let (request, action) = match arg(args, 0) {
        Zval::Str(value) if !value.is_empty() => (value, None),
        Zval::Str(_) => return Zval::Null,
        _ => {
            let Some(request) = http_request_body(vm) else {
                return Zval::Null;
            };
            request
        }
    };
    let mut envelope = match decode_request(
        &request,
        typemap.needs_xml() || needs_binary_metadata || needs_anyxml,
        default_version,
        actor.as_deref(),
    ) {
        Ok(envelope) => envelope,
        Err(error) => {
            if crate::mem::overflow_pending() {
                return send_oom_fault(vm, &object, error.version, send_errors);
            }
            let fault = new_fault(vm, error.version, error.code, &error.reason);
            send_fault(
                vm,
                &object,
                error.version,
                encode_fault(error.version, &fault_value(vm, &fault)),
            );
            if let Some(status) = error.exit_status {
                vm.exit_status = status;
                vm.exiting = true;
            }
            return Zval::Null;
        }
    };
    if crate::mem::overflow_pending() {
        return send_oom_fault(vm, &object, envelope.version, send_errors);
    }
    let version = envelope.version;
    with_version(vm, version, |vm| {
        let (has_wsdl, operation) = state(vm, &object, |state| {
            (
                state.description.is_some(),
                state
                    .description
                    .as_ref()
                    .filter(|_| envelope.fault.is_none())
                    .and_then(|description| {
                        description.request_operation(&envelope.entries, action.as_deref())
                    })
                    .cloned(),
            )
        })
        .unwrap_or_default();
        let entry = envelope.entries.first();
        if operation.is_none() && entry.is_none() && envelope.fault.is_none() {
            let fault = new_fault(
                vm,
                version,
                "Client",
                "looks like we got \"Body\" without function call",
            );
            send_fault(
                vm,
                &object,
                version,
                encode_fault(version, &fault_value(vm, &fault)),
            );
            return Zval::Null;
        }
        let name = entry.map_or(
            if envelope.fault.is_some() {
                "Fault"
            } else {
                ""
            },
            |entry| entry.name.as_str(),
        );
        if has_wsdl && operation.is_none() {
            let (code, message, status) = match (version, entry.is_some()) {
                (SoapVersion::V12, true) => (
                    "rpc:ProcedureNotPresent",
                    "Procedure not present".to_owned(),
                    Some(0),
                ),
                (SoapVersion::V11, true) => (
                    "Server",
                    if send_errors {
                        format!("Procedure '{name}' not present")
                    } else {
                        "Internal Error".to_owned()
                    },
                    Some(255),
                ),
                (_, false) => (
                    "Server",
                    format!("Function (\"{name}\") is not a valid method for this service"),
                    None,
                ),
            };
            let fault = new_fault(vm, version, code, &message);
            send_fault(
                vm,
                &object,
                version,
                encode_fault(version, &fault_value(vm, &fault)),
            );
            if let Some(status) = status {
                vm.exit_status = status;
                vm.exiting = true;
            }
            return Zval::Null;
        }
        let method = operation
            .as_ref()
            .map_or_else(|| name.to_owned(), |op| op.name.clone());
        let uri = if uri.is_empty() {
            entry
                .and_then(|entry| entry.namespace.clone())
                .unwrap_or_default()
        } else {
            uri
        };
        let mut decoder = WireDecoder::new(&envelope, typemap.clone());
        let incoming = std::mem::take(&mut envelope.headers)
            .into_iter()
            .map(|header| {
                let operation = state(vm, &object, |state| {
                    let description = state.description.as_ref()?;
                    let entry = super::codec::BodyElement {
                        name: header.name.clone(),
                        namespace: (!header.namespace.is_empty()).then(|| header.namespace.clone()),
                        value: SoapValue::Null,
                    };
                    description
                        .request_operation(std::slice::from_ref(&entry), None)
                        .cloned()
                })
                .flatten();
                (header, operation)
            })
            .collect::<Vec<_>>();
        let arguments =
            if let Some(operation) = operation.as_ref().filter(|operation| !operation.rpc) {
                operation
                    .input
                    .decode_document_request(envelope.entries, features.single_element_arrays())
            } else {
                let values = envelope.into_rpc_values();
                if let Some(operation) = &operation {
                    operation
                        .input
                        .decode_rpc_request(values, features.single_element_arrays())
                } else {
                    Ok(values.into_iter().map(|(_, value)| value).collect())
                }
            };
        let arguments = match arguments {
            Ok(values) => {
                let untyped = ClassMap::default();
                let classmap = if operation.is_some() {
                    &classmap
                } else {
                    &untyped
                };
                values
                    .into_iter()
                    .map(|value| decoder.decode(vm, value, classmap))
                    .collect()
            }
            Err(message) => {
                let missing = message == wsdl::MISSING_RPC_PARAMETER;
                let fault = new_fault(
                    vm,
                    version,
                    if missing { "Client" } else { "Server" },
                    &message,
                );
                send_fault(
                    vm,
                    &object,
                    version,
                    encode_fault(version, &fault_value(vm, &fault)),
                );
                vm.exit_status = if missing { 0 } else { 255 };
                vm.exiting = true;
                return Zval::Null;
            }
        };
        if crate::mem::overflow_pending() {
            return send_oom_fault(vm, &object, version, send_errors);
        }
        if vm.is_exiting() {
            return Zval::Null;
        }
        if let Some(error) = vm.exception.take() {
            if let Some(fault) = response_fault(vm, version, error, send_errors) {
                let response =
                    serialize_fault(vm, version, &fault, operation.as_ref(), &typemap, &[]);
                send_fault(vm, &object, version, response);
            }
            return Zval::Null;
        }
        let Some((previous, previous_headers, previous_bindings, previous_stop)) =
            state(vm, &object, |state| {
                (
                    state.active.replace(version),
                    std::mem::take(&mut state.response_headers),
                    std::mem::replace(
                        &mut state.header_bindings,
                        operation
                            .as_ref()
                            .map_or_else(Vec::new, |op| op.output_headers.clone()),
                    ),
                    std::mem::replace(&mut state.stop_after_fault, false),
                )
            })
        else {
            return Zval::Null;
        };
        vm.ob_start(None, 0, 112, ZStr::from("default output handler"));
        let mut callback_headers = Vec::new();
        let mut fault_headers = Vec::new();
        let mut missing_method = false;
        let result = service_object(vm, handler, persistence, version).and_then(|handler| {
            for (header, header_operation) in incoming {
                let name = header_operation
                    .as_ref()
                    .map_or(header.name.as_str(), |op| &op.name);
                let Some(callback) = target(vm, &handler, &names, functions_all, name) else {
                    if header.must_understand {
                        let fault =
                            new_fault(vm, version, "MustUnderstand", "Header not understood");
                        state(vm, &object, |state| state.stop_after_fault = true);
                        return Some(Zval::Obj(fault));
                    }
                    continue;
                };
                let binding = operation
                    .as_ref()
                    .filter(|_| header_operation.is_none())
                    .and_then(|op| {
                        wsdl::HeaderBinding::find(
                            &op.input_headers,
                            &header.namespace,
                            &header.name,
                        )
                    });
                let single = features.single_element_arrays();
                let values = if let Some(op) = &header_operation {
                    if op.rpc {
                        op.input
                            .decode_rpc_request(header.value.into_rpc_parameters(), single)
                    } else {
                        op.input.decode_document_request(
                            vec![super::codec::BodyElement {
                                name: header.name.clone(),
                                namespace: (!header.namespace.is_empty())
                                    .then(|| header.namespace.clone()),
                                value: header.value,
                            }],
                            single,
                        )
                    }
                } else if let Some(binding) = binding {
                    binding
                        .decode(header.value, single)
                        .map(|value| vec![value])
                } else {
                    Ok(vec![header.value])
                };
                let values = match values {
                    Ok(values) => values
                        .into_iter()
                        .map(|value| decoder.decode(vm, value, &classmap))
                        .collect(),
                    Err(message) => {
                        let missing = message == wsdl::MISSING_RPC_PARAMETER;
                        if missing {
                            state(vm, &object, |state| state.stop_after_fault = true);
                        }
                        return Some(Zval::Obj(new_fault(
                            vm,
                            version,
                            if missing { "Client" } else { "Server" },
                            &message,
                        )));
                    }
                };
                if vm.exception.is_some() || vm.exiting {
                    return None;
                }
                let result = vm.call_value(&callback, values);
                if vm.exception.is_some() || vm.exiting {
                    return None;
                }
                if let Some(result) = result {
                    if let Zval::Obj(fault) = &result
                        && fault.ce().is_subclass_of_name(b"soapfault")
                    {
                        let value = super::get(fault, b"headerfault");
                        let encoded = if let Some(op) = &header_operation {
                            operation_headers(vm, op, value, &classmap, &typemap)
                        } else {
                            let bindings =
                                binding.map_or(&[][..], |binding| binding.faults.as_slice());
                            response_header(
                                vm,
                                version,
                                header.name,
                                value,
                                &typemap,
                                binding,
                                bindings,
                            )
                            .map(|value| value.into_iter().collect())
                        };
                        if let Ok(mut encoded) = encoded {
                            for header in &mut encoded {
                                header.must_understand = false;
                                header.role = None;
                            }
                            fault_headers = encoded;
                        }
                        return Some(result);
                    }
                    let headers = if let Some(op) = &header_operation {
                        operation_headers(vm, op, result, &classmap, &typemap)
                    } else {
                        let output_bindings = operation
                            .as_ref()
                            .map_or(&[][..], |op| op.output_headers.as_slice());
                        response_header(
                            vm,
                            version,
                            header.name,
                            result,
                            &typemap,
                            binding,
                            output_bindings,
                        )
                        .map(|header| header.into_iter().collect())
                    };
                    match headers {
                        Ok(encoded) => callback_headers.extend(encoded),
                        Err(message) => {
                            return Some(Zval::Obj(new_fault(vm, version, "Server", &message)));
                        }
                    }
                }
            }
            let Some(callback) = target(vm, &handler, &names, functions_all, &method) else {
                missing_method = true;
                return None;
            };
            vm.call_value(&callback, arguments)
        });
        if !vm.is_exiting() {
            vm.ob_end(false);
        }
        let (headers, stop) = state(vm, &object, |state| {
            state.active = previous;
            state.header_bindings = previous_bindings;
            (
                std::mem::replace(&mut state.response_headers, previous_headers),
                std::mem::replace(&mut state.stop_after_fault, previous_stop),
            )
        })
        .unwrap_or_default();
        callback_headers.extend(headers);
        let headers = callback_headers;
        if vm.is_exiting() {
            return Zval::Null;
        }
        if crate::mem::overflow_pending() {
            return send_oom_fault(vm, &object, version, send_errors);
        }
        if missing_method {
            let reason = if send_errors {
                format!("Function '{method}' doesn't exist")
            } else {
                "Internal Error".to_owned()
            };
            let fault = new_fault(vm, version, "Server", &reason);
            send_fault(
                vm,
                &object,
                version,
                encode_fault(version, &fault_value(vm, &fault)),
            );
            vm.exit_status = 255;
            vm.exiting = true;
            return Zval::Null;
        }
        let result = if let Some(error) = vm.exception.take() {
            let Some(fault) = response_fault(vm, version, error, send_errors) else {
                return Zval::Null;
            };
            Some(Zval::Obj(fault))
        } else {
            result
        };
        let mut is_fault = false;
        let response = match result {
            Some(Zval::Obj(fault)) if fault.ce().is_subclass_of_name(b"soapfault") => {
                is_fault = true;
                let operation = operation.as_ref().filter(|_| !stop);
                serialize_fault(vm, version, &fault, operation, &typemap, &fault_headers)
            }
            Some(value) => match to_wire(
                vm,
                &value,
                128,
                EncodeContext {
                    mapping: operation
                        .as_ref()
                        .and_then(|op| op.output.as_ref())
                        .map(|body| (&classmap, body)),
                    schema: operation
                        .as_ref()
                        .and_then(|op| op.output.as_ref())
                        .and_then(|body| match body.parts.as_slice() {
                            [part] => Some(part.wire_schema()),
                            _ => None,
                        }),
                    typemap: &typemap,
                    literal_arrays: false,
                    guess_map: true,
                },
                &mut operation
                    .as_ref()
                    .is_none_or(|op| op.rpc && op.output.as_ref().is_some_and(|body| body.encoded))
                    .then(Default::default),
            )
            .map_err(str::to_owned)
            .and_then(|value| {
                if let Some(operation) = &operation {
                    if let Some(body) = &operation.output {
                        if !operation.rpc {
                            return body.encode_document(version, value, &headers, true);
                        }
                        let values = body.rpc_response(value)?;
                        Ok(encode_message(
                            version,
                            &body.namespace,
                            &method,
                            &values,
                            body.encoded,
                            Some(body.parts.len()),
                            &headers,
                            features.use_xsi_array_type(),
                        )?)
                    } else {
                        Ok(String::new())
                    }
                } else {
                    Ok(encode_message(
                        version,
                        &uri,
                        &method,
                        &[(None, value)],
                        true,
                        Some(1),
                        &headers,
                        features.use_xsi_array_type(),
                    )?)
                }
            }) {
                Ok(response) => response,
                Err(message) => {
                    if vm.is_exiting() {
                        return Zval::Null;
                    }
                    let fault = if let Some(error) = vm.exception.take() {
                        let Some(fault) = response_fault(vm, version, error, send_errors) else {
                            return Zval::Null;
                        };
                        fault
                    } else {
                        // soap_error(E_ERROR) during encode → soap fault + exit 255
                        // (bug42488 utf-8 / bug39832 encoding rules).
                        vm.exit_status = 255;
                        new_fault(vm, version, "Server", &message)
                    };
                    is_fault = true;
                    serialize_fault(vm, version, &fault, operation.as_ref(), &typemap, &[])
                }
            },
            None => {
                if crate::mem::overflow_pending() {
                    return send_oom_fault(vm, &object, version, send_errors);
                }
                let fault = new_fault(
                    vm,
                    version,
                    "Server",
                    format!("Function (\"{method}\") is not a valid method for this service"),
                );
                is_fault = true;
                encode_fault(version, &fault_value(vm, &fault))
            }
        };
        if crate::mem::overflow_pending() {
            return send_oom_fault(vm, &object, version, send_errors);
        }
        if is_fault {
            send_fault(vm, &object, version, response);
        } else {
            send(vm, &object, version, response, false);
        }
        if stop {
            vm.exiting = true;
        }
        Zval::Null
    })
}

fn http_request_body(vm: &mut Vm) -> Option<(ZStr, Option<String>)> {
    let raw = &vm.server_request.as_ref()?.body;
    if raw.is_empty() {
        return None;
    }
    let body = ZStr::from_slice(raw);
    vm.activate_auto_global(b"_SERVER");
    vm.create_jit_globals();
    let server = vm.var_get(0, b"_SERVER").map(|value| value.deref());
    let header = |key| match &server {
        Some(Zval::Arr(vars)) => vars.query_str(key, Zval::deref).and_then(|value| {
            if let Zval::Str(value) = value {
                Some(value)
            } else {
                None
            }
        }),
        _ => None,
    };
    let action = header(b"HTTP_SOAPACTION").map(|value| value.to_string_lossy());
    let Some(encoding) = header(b"HTTP_CONTENT_ENCODING") else {
        return Some((body, action));
    };
    if !matches!(encoding.as_bytes(), b"gzip" | b"x-gzip" | b"deflate") {
        vm.warn(format!(
            "SoapServer::handle(): Request is compressed with unknown compression '{}'",
            encoding.to_string_lossy()
        ));
        return None;
    }

    use crate::builtins::filters::{self, Chain};
    let mut parameters = ZArray::new();
    // zlib's auto-detect window accepts either gzip or zlib stream framing.
    parameters.set(Key::from("window"), Zval::Long(0x2f));
    let filter = filters::match_factory(vm, "zlib.inflate").and_then(|factory| {
        filters::create(
            vm,
            "zlib.inflate",
            &factory,
            &Zval::arr(parameters),
            Chain::Read,
        )
    });
    let Some(filter) = filter else {
        vm.warn("SoapServer::handle(): Can't uncompress compressed request");
        return None;
    };
    let decoded = filters::run_chain(vm, &[Rc::new(RefCell::new(filter))], body.to_vec(), true);
    Some((ZStr::new(decoded), action))
}

fn add_header(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let object = vm.this().unwrap();
    let Some((version, typemap, bindings)) = state(vm, &object, |state| {
        (
            state.active,
            state.typemap.clone(),
            state.header_bindings.clone(),
        )
    }) else {
        return Zval::Null;
    };
    let Some(version) = version else {
        vm.plain_error(
            "SoapServer::addSoapHeader() may be called only during SOAP request processing",
        );
        return Zval::Null;
    };
    if let Zval::Obj(header) = arg(args, 0) {
        match header_to_wire(vm, &header, version, &typemap, &bindings) {
            Ok(header) => {
                state(vm, &object, |state| state.response_headers.push(header));
            }
            Err(message) => vm.plain_error(message),
        }
    }
    Zval::Null
}

fn last_response(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    let object = vm.this().unwrap();
    state(vm, &object, |state| state.last_response.clone()).unwrap_or(Zval::Null)
}

fn fault(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let object = vm.this().unwrap();
    let Some((version, active, encoding)) = state(vm, &object, |state| {
        (
            state.active.unwrap_or(state.version),
            state.active.is_some(),
            state.encoding.clone(),
        )
    }) else {
        return Zval::Null;
    };
    let code = string(&arg(args, 0)).unwrap_or_default();
    let message = match arg(args, 1) {
        Zval::Str(message) => message,
        _ => ZStr::empty(),
    };
    let fault = new_fault(vm, version, &code, message.as_bytes());
    let supplied = vm.frames.last().map_or(0, |frame| frame.num_args as usize);
    for (name, index) in [(b"faultactor".as_slice(), 2), (b"detail", 3), (b"_name", 4)] {
        if index < supplied {
            put(&fault, name, arg(args, index));
        }
    }
    let lang = arg(args, 5);
    put(
        &fault,
        b"lang",
        Zval::from(string(&lang).unwrap_or_default()),
    );
    if active {
        state(vm, &object, |state| state.stop_after_fault = true);
        vm.throw(fault);
    } else {
        let response = with_encoding(vm, encoding, |vm| {
            serialize_fault(vm, version, &fault, None, &TypeMap::default(), &[])
        });
        send_fault(vm, &object, version, response);
        vm.exiting = true;
    }
    Zval::Null
}

pub(crate) static SOAP_SERVER: BuiltinClass = BuiltinClass {
    name: "soapserver",
    methods: &[
        ("__construct", construct),
        ("addfunction", add_function),
        ("setclass", set_class),
        ("setobject", set_object),
        ("setpersistence", set_persistence),
        ("getfunctions", functions),
        ("handle", handle),
        ("addsoapheader", add_header),
        ("__getlastresponse", last_response),
        ("fault", fault),
    ],
    create: None,
    no_new: false,
    // soap.c soap_server_object_handlers.clone_obj = NULL (gh16237)
    no_clone: true,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};
