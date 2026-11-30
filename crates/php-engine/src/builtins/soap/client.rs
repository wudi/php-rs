//! Non-WSDL SOAP client and its HTTP transport.

use super::codec::{Header, SoapValue, decode_message, encode_message_ex};
use super::digest::{Challenge, Origin};
use super::wsdl;
use super::{
    ClassMap, EncodeContext, Features, TypeMap, WireDecoder, arg, callable, get, new_fault, option,
    put, read_classmap, string, to_wire, version, version_number, with_version,
};
use super::{Encoding, application_string, header_to_wire, is_header, with_encoding};
use crate::args::Arguments as CallArgs;
use crate::array::{Key, ZArray};
use crate::builtins::BuiltinClass;
use crate::builtins::http::{self, SoapConnection, SoapExchange};
use crate::object::{Extra, ZObj};
use crate::vm::{Vm, ops};
use crate::zval::{ZStr, Zval};
use std::cell::RefCell;
use std::rc::Rc;

type SharedConnection = Rc<RefCell<Option<SoapConnection>>>;

const COMPRESSION_DEFLATE: i64 = 0x10;
const COMPRESSION_ACCEPT: i64 = 0x20;

#[derive(Default)]
struct ClientTransport {
    connection: Option<SharedConnection>,
    generation: u64,
    digest: Option<Challenge>,
}

crate::native_leaf!(
    ClientTransport,
    ClientTransport {
        connection: _,
        generation: _,
        digest: _
    }
);

impl ClientTransport {
    fn take(&mut self) -> (u64, Option<SharedConnection>) {
        self.generation = self.generation.wrapping_add(1);
        (self.generation, self.connection.take())
    }
}

pub(crate) fn clone_client_transport(object: &ZObj) -> Option<Extra> {
    object.native::<ClientTransport, _>(|transport| {
        Extra::Native(Box::new(ClientTransport {
            connection: transport.connection.clone(),
            generation: 0,
            digest: transport.digest.clone(),
        }))
    })
}

fn fail(vm: &mut Vm, object: &ZObj, code: &str, message: &str) -> Zval {
    let version = version(&get(object, b"_soap_version"));
    let fault = new_fault(vm, version, code, message);
    put(object, b"__soap_fault", Zval::Obj(fault.clone()));
    if !matches!(get(object, b"_exceptions"), Zval::Bool(false)) {
        vm.throw(fault);
        Zval::Null
    } else {
        Zval::Obj(fault)
    }
}

/// `convert_to_string` for typemap-mapped faultstring values (bug66049).
fn zval_to_string(value: Zval) -> String {
    match value {
        Zval::Str(text) => text.to_string_lossy(),
        Zval::Long(value) => value.to_string(),
        Zval::Double(value) => crate::vm::fmt::format_double_prec(value, 14),
        Zval::Bool(true) => "1".into(),
        Zval::Bool(false) | Zval::Null | Zval::Undef => String::new(),
        value => ops::to_long(&value).to_string(),
    }
}

fn received_fault(
    vm: &mut Vm,
    object: &ZObj,
    fault: super::codec::SoapFault,
    detail: Zval,
) -> Zval {
    let reason = if fault.raw_reason {
        ZStr::from(fault.reason)
    } else {
        application_string(vm, fault.reason)
    };
    let value = vm.new_exception(b"SoapFault", reason.as_bytes(), 0);
    super::values::set_fault(
        &value,
        version(&get(object, b"_soap_version")),
        (!fault.code.is_empty()).then(|| ZStr::from(fault.code)),
        None,
        reason,
    );
    put(&value, b"detail", detail);
    put(
        &value,
        b"faultactor",
        fault.actor.map_or(Zval::Null, |actor| {
            let actor = if fault.raw_actor {
                ZStr::from(actor)
            } else {
                application_string(vm, actor)
            };
            Zval::Str(actor)
        }),
    );
    put(&value, b"lang", Zval::from(fault.language));
    put(object, b"__soap_fault", Zval::Obj(value.clone()));
    if matches!(get(object, b"_exceptions"), Zval::Bool(false)) {
        Zval::Obj(value)
    } else {
        vm.throw(value);
        Zval::Null
    }
}

fn encoding_error(vm: &mut Vm, object: &ZObj, message: &str) -> Zval {
    if message.starts_with("SOAP-ERROR: Encoding: Attribute ")
        && matches!(get(object, b"_exceptions"), Zval::Bool(false))
    {
        let (file, line) = vm.current_location();
        vm.fatal_at(message, file, line);
        return Zval::Null;
    }
    fail(vm, object, "Client", message)
}

fn upgrade_soap_client_oom(vm: &mut Vm) -> bool {
    // gh22585: after a SoapClient call, Zend tips the next `new` as
    // page-align(CHUNK+ZEND_OVERHEAD) (2113536 on 16K pages), not bare CHUNK.
    if !vm.ext.soap_client_called {
        return false;
    }
    const CHUNK: usize = 2 * 1024 * 1024;
    let huge = (CHUNK + 25).div_ceil(crate::mem::real_page()) * crate::mem::real_page();
    if let Some(oom) = vm.delayed_oom.as_mut()
        && oom.tried == CHUNK
    {
        oom.tried = huge;
        return true;
    }
    if crate::mem::overflow_pending() {
        let _ = crate::mem::take_overflow();
        let _ = crate::mem::demand_add(huge);
        return true;
    }
    // Proactive probe when NEW has not tipped yet but headroom is below the
    // huge request Zend would make for a CHUNK-sized zend_string.
    crate::mem::demand(CHUNK + 25)
}

fn construct(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    // Nested builtins (stream_context_create) report OOM before this returns;
    // flag them so report_oom_now upgrades CHUNK → huge after a prior call.
    let guard = vm.ext.soap_client_called;
    if guard {
        vm.ext.soap_in_client_construct = true;
        if upgrade_soap_client_oom(vm) {
            vm.ext.soap_in_client_construct = false;
            return Zval::Null;
        }
    }
    let result = construct_inner(vm, args);
    if guard {
        vm.ext.soap_in_client_construct = false;
        let _ = upgrade_soap_client_oom(vm);
    }
    result
}

fn construct_inner(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let object = vm.this().unwrap();
    let options = arg(args, 1);
    let soap_version = version(&option(&options, b"soap_version"));
    put(
        &object,
        b"_soap_version",
        Zval::Long(version_number(soap_version)),
    );
    if let value @ Zval::Long(_) = option(&options, b"features") {
        put(&object, b"_features", value);
    }
    if let compression @ Zval::Long(_) = option(&options, b"compression")
        && [
            b"gzinflate".as_slice(),
            b"gzdeflate",
            b"gzuncompress",
            b"gzcompress",
            b"gzencode",
        ]
        .iter()
        .all(|name| vm.find_function(name).is_some())
    {
        put(&object, b"compression", compression);
    }
    let encoding = option(&options, b"encoding");
    if let Zval::Str(name) = &encoding {
        if Encoding::find(name).is_none() {
            fail(
                vm,
                &object,
                "Client",
                &format!(
                    "SoapClient::__construct(): Invalid 'encoding' option - '{}'",
                    name.to_string_lossy()
                ),
            );
            return Zval::Null;
        }
        put(&object, b"_encoding", encoding);
    }
    let typemap = option(&options, b"typemap");
    if matches!(typemap, Zval::Arr(_)) {
        if let Err(value) = TypeMap::parse(&typemap) {
            super::typemap::invalid_entry(vm, &value);
            return Zval::Null;
        }
        put(&object, b"typemap", typemap);
    }
    let classmap = option(&options, b"classmap");
    if let Zval::Arr(mapping) = &classmap {
        if mapping.is_packed() && !mapping.is_empty() {
            fail(
                vm,
                &object,
                "Client",
                "SoapClient::__construct(): 'classmap' option must be an associative array",
            );
            return Zval::Null;
        }
        put(&object, b"_classmap", classmap);
    }
    if matches!(option(&options, b"ssl_method"), Zval::Long(_)) {
        vm.deprecated(
            "SoapClient::__construct(): The \"ssl_method\" option is deprecated. Use \"ssl\" stream context options instead",
        );
    }
    // exceptions is consulted while WSDL parsing errors are raised.
    let exceptions = option(&options, b"exceptions");
    put(
        &object,
        b"_exceptions",
        Zval::Bool(exceptions.is_null() || ops::truthy(&exceptions)),
    );
    let description = if let Zval::Str(location) = arg(args, 0) {
        match wsdl::load(vm, &location) {
            Ok(wsdl) => Some(wsdl),
            Err(error) => {
                let message = wsdl::describe_load_error(&error);
                // exceptions=false keeps php_error(E_ERROR) instead of SoapFault.
                if matches!(get(&object, b"_exceptions"), Zval::Bool(false)) {
                    vm.error(crate::vm::E::ERROR, &message);
                } else {
                    fail(vm, &object, "WSDL", &message);
                }
                return Zval::Null;
            }
        }
    } else {
        if vm.frames.last().is_some_and(|frame| frame.num_args < 2) {
            fail(
                vm,
                &object,
                "Client",
                "SoapClient::__construct(): 'location' and 'uri' options are required in nonWSDL mode",
            );
            return Zval::Null;
        }
        None
    };
    for key in [b"uri".as_slice(), b"location"] {
        let value = option(&options, key);
        if matches!(value, Zval::Str(_)) {
            put(&object, key, value);
        } else if description.is_none() {
            let key = String::from_utf8_lossy(key);
            fail(
                vm,
                &object,
                "Client",
                &format!("SoapClient::__construct(): '{key}' option is required in nonWSDL mode"),
            );
            return Zval::Null;
        }
    }
    if let Some(description) = description {
        wsdl::install(vm, &object, description);
    }
    for name in [b"style".as_slice(), b"use"] {
        if let value @ Zval::Long(1 | 2) = option(&options, name) {
            put(&object, name, value);
        }
    }
    for (name, property) in [
        (b"login".as_slice(), b"_login".as_slice()),
        (b"password", b"_password"),
        (b"user_agent", b"_user_agent"),
        (b"proxy_host", b"_proxy_host"),
        (b"proxy_login", b"_proxy_login"),
        (b"proxy_password", b"_proxy_password"),
    ] {
        if let value @ Zval::Str(_) = option(&options, name) {
            put(&object, property, value);
        }
    }
    // soap.c: proxy_port is stored only when proxy_host is a string; the value
    // is coerced with zval_get_long (bug46760 passes the port as a string).
    if matches!(get(&object, b"_proxy_host"), Zval::Str(_)) {
        let port = option(&options, b"proxy_port");
        if !matches!(port, Zval::Null | Zval::Undef) {
            put(&object, b"_proxy_port", Zval::Long(ops::to_long(&port)));
        }
    }
    if matches!(option(&options, b"authentication"), Zval::Long(1))
        && matches!(option(&options, b"login"), Zval::Str(_))
    {
        put(&object, b"_use_digest", Zval::Bool(true));
    }
    // soap.c always installs a stream context — either the caller's resource
    // or a fresh empty context from php_stream_context_alloc() (bug46760).
    let context = option(&options, b"stream_context");
    let context = if matches!(context, Zval::Resource(_)) {
        context
    } else {
        vm.call_value(&Zval::from("stream_context_create"), vec![])
            .unwrap_or(Zval::Null)
    };
    if matches!(context, Zval::Resource(_)) {
        put(&object, b"_stream_context", context);
    }
    if let value @ Zval::Bool(_) = option(&options, b"keep_alive") {
        put(&object, b"_keep_alive", value);
    }
    let timeout = option(&options, b"connection_timeout");
    if matches!(timeout, Zval::Long(seconds) if seconds > 0) {
        put(&object, b"_connection_timeout", timeout);
    }
    put(
        &object,
        b"trace",
        Zval::Bool(ops::truthy(&option(&options, b"trace"))),
    );
    Zval::Null
}

fn transport_error(vm: &mut Vm, object: &ZObj, reason: &str) -> Zval {
    let version = version(&get(object, b"_soap_version"));
    let fault = new_fault(vm, version, "HTTP", reason);
    put(object, b"__soap_fault", Zval::Obj(fault));
    Zval::Null
}

fn do_request(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let object = vm.this().unwrap();
    let Zval::Str(location) = arg(args, 1) else {
        return transport_error(vm, &object, "Unable to parse URL");
    };
    let location_text = location.to_string_lossy();
    let parsed = match fluent_uri::UriRef::parse(location_text.as_str()) {
        Ok(uri)
            if uri
                .authority()
                .is_some_and(|authority| !authority.host().is_empty()) =>
        {
            uri
        }
        _ => return transport_error(vm, &object, "Unable to parse URL"),
    };
    if !matches!(
        parsed.scheme().map(|scheme| scheme.as_str()),
        Some("http" | "https")
    ) {
        return transport_error(
            vm,
            &object,
            "Unknown protocol. Only http and https are allowed.",
        );
    }
    let action = string(&arg(args, 2)).unwrap_or_default();
    let ver = version(&arg(args, 3));
    if action.contains(['\r', '\n', '"']) {
        return transport_error(vm, &object, "Invalid SOAP action");
    }
    let context = get(&object, b"_stream_context");
    let mut context_options = if matches!(context, Zval::Resource(_)) {
        match vm.call_value(&Zval::from("stream_context_get_options"), vec![context]) {
            Some(Zval::Arr(options)) => (*options).clone(),
            _ => ZArray::new(),
        }
    } else {
        ZArray::new()
    };
    let mut http = match context_options.get_str(b"http").as_deref() {
        Some(Zval::Arr(options)) => (**options).clone(),
        _ => ZArray::new(),
    };
    let soap12 = version_number(ver) == 2;
    let content_type = http
        .query_str(b"content_type", Zval::deref)
        .and_then(|value| match value {
            Zval::Str(mime) if !mime.is_empty() && valid_header_value(&mime) => Some(mime),
            _ => None,
        })
        .unwrap_or_else(|| {
            ZStr::from_slice(if soap12 {
                b"application/soap+xml; charset=utf-8"
            } else {
                b"text/xml; charset=utf-8"
            })
        });
    let mut request = arg(args, 0);
    let mut headers = Vec::new();
    if let Zval::Long(compression) = get(&object, b"compression") {
        let level = (compression & 0x0f).min(9);
        if compression & COMPRESSION_ACCEPT != 0 {
            headers.extend_from_slice(b"Accept-Encoding: gzip, deflate\r\n");
        }
        if level > 0 {
            let (function, encoding) = if compression & COMPRESSION_DEFLATE != 0 {
                ("gzcompress", b"deflate".as_slice())
            } else {
                ("gzencode", b"gzip".as_slice())
            };
            let Some(value @ Zval::Str(_)) =
                vm.call_value(&Zval::from(function), vec![request, Zval::Long(level)])
            else {
                return Zval::Null;
            };
            request = value;
            headers.extend_from_slice(b"Content-Encoding: ");
            headers.extend_from_slice(encoding);
            headers.extend_from_slice(b"\r\n");
        }
    }
    let request_length = match &request {
        Zval::Str(body) => body.len(),
        _ => 0,
    };
    headers.extend_from_slice(b"Content-Type: ");
    headers.extend_from_slice(&content_type);
    if soap12 {
        headers.extend_from_slice(format!("; action=\"{action}\"\r\n").as_bytes());
    } else {
        headers.extend_from_slice(format!("\r\nSOAPAction: \"{action}\"\r\n").as_bytes());
    }
    headers.extend_from_slice(format!("Content-Length: {request_length}\r\n").as_bytes());

    let login = match get(&object, b"_login") {
        Zval::Str(value) => Some(value),
        _ => None,
    };
    let password = match get(&object, b"_password") {
        Zval::Str(value) => Some(value),
        _ => None,
    };
    let password_bytes = password.as_ref().map_or(b"".as_slice(), ZStr::as_bytes);
    let origin = Origin::parse(&location);
    let digest = RefCell::new(
        object
            .native::<ClientTransport, _>(|t| t.digest.clone())
            .flatten(),
    );
    let authorization = login.as_ref().map(|login| {
        use base64::{Engine, engine::general_purpose::STANDARD};
        format!(
            "Authorization: Basic {}\r\n",
            STANDARD.encode([login.as_bytes(), b":", password_bytes].concat())
        )
    });
    let additional_headers = http.query_str(b"header", Zval::deref).unwrap_or(Zval::Null);
    let headers_for = |url: &[u8]| {
        let target = Origin::parse(url);
        let mut headers = headers.clone();
        if target == origin {
            let mut state = digest.borrow_mut();
            match state
                .as_mut()
                .filter(|challenge| Some(&challenge.origin) == target.as_ref())
            {
                Some(challenge) => {
                    if let Some(header) = login
                        .as_ref()
                        .and_then(|login| challenge.header(url, login.as_bytes(), password_bytes))
                    {
                        headers.extend_from_slice(&header);
                    }
                }
                None => {
                    if let Some(header) = &authorization {
                        headers.extend_from_slice(header.as_bytes());
                    }
                }
            }
        }
        request_headers(headers, &object, url, &additional_headers, login.is_some())
    };
    let redirect_headers = |previous: &[u8], response: &[u8], next: &[u8]| {
        store_cookies(&object, previous, response);
        headers_for(next)
    };
    let authenticate = |url: &[u8], response: &[u8]| {
        let Some(target) = Origin::parse(url) else {
            return false;
        };
        if origin.as_ref() != Some(&target)
            || login.is_none()
            || password.is_none()
            || digest
                .borrow()
                .as_ref()
                .is_some_and(|challenge| challenge.origin == target)
        {
            return false;
        }
        if let Some(challenge) = response_header(response, b"WWW-Authenticate:")
            .and_then(|value| Challenge::parse(target, value))
        {
            *digest.borrow_mut() = Some(challenge);
            return true;
        }
        false
    };
    let user_agent = match get(&object, b"_user_agent") {
        Zval::Str(name) => Some(name),
        _ => match http.query_str(b"user_agent", Zval::deref) {
            Some(Zval::Str(name)) => Some(name),
            _ => vm.ini.get(b"user_agent".as_slice()).cloned(),
        },
    }
    .unwrap_or_else(|| {
        ZStr::from(format!(
            "PHP-SOAP/{}",
            crate::builtins::constants::PHP_VERSION
        ))
    });
    let http10 =
        matches!(http.get_str(b"protocol_version").as_deref(), Some(Zval::Double(v)) if *v == 1.0);
    http.set(
        Key::from("protocol_version"),
        Zval::Double(if http10 { 1.0 } else { 1.1 }),
    );
    http.set(
        Key::from("user_agent"),
        Zval::Str(if valid_header_value(&user_agent) {
            user_agent
        } else {
            ZStr::empty()
        }),
    );
    http.set(Key::from("header"), Zval::from(headers_for(&location)));
    http.set(Key::from("method"), Zval::from("POST"));
    http.set(Key::from("content"), request);
    http.set(Key::from("ignore_errors"), Zval::Bool(true));
    http.set(Key::from("auto_decode"), Zval::Bool(true));
    if let parser @ Zval::Str(_) = arg(args, 5) {
        http.set(Key::from("uri_parser_class"), parser);
    }
    if let Zval::Long(seconds) = get(&object, b"_connection_timeout")
        && seconds > 0
    {
        http.set(Key::from("timeout"), Zval::Double(seconds as f64));
    }
    context_options.set(Key::from("http"), Zval::arr(http));
    let Some(context) = vm.call_value(
        &Zval::from("stream_context_create"),
        vec![Zval::arr(context_options)],
    ) else {
        return Zval::Null;
    };

    let trace = ops::truthy(&get(&object, b"trace"));
    let wait_one_way = matches!(get(&object, b"_features"), Zval::Long(bits) if bits & 2 != 0);
    let transport = object
        .native::<ClientTransport, _>(ClientTransport::take)
        .or_else(|| {
            object.attach_native(ClientTransport::default()).ok()?;
            object.native::<ClientTransport, _>(ClientTransport::take)
        });
    let (generation, shared) = transport.unwrap_or_default();
    let connection = shared.as_ref().and_then(|slot| slot.borrow_mut().take());
    let mut exchange = SoapExchange {
        trace,
        keep_alive: !http10 && !matches!(get(&object, b"_keep_alive"), Zval::Bool(false)),
        want_response: wait_one_way || !ops::truthy(&arg(args, 4)),
        redirect_headers: Some(&redirect_headers),
        authenticate: Some(&authenticate),
        connection,
        ..Default::default()
    };
    let response = http::soap_request(vm, &location, context, &mut exchange);
    object.native::<ClientTransport, _>(|transport| {
        // A callback that ran another request may already own a newer connection.
        if transport.generation == generation {
            transport.digest = digest.borrow().clone();
            if let Some(connection) = exchange.connection.take() {
                let slot = shared
                    .filter(|_| exchange.reused_connection)
                    .unwrap_or_default();
                *slot.borrow_mut() = Some(connection);
                transport.connection = Some(slot);
            }
        }
    });
    if exchange.want_response && !exchange.response_headers.is_empty() {
        store_cookies(&object, &exchange.response_url, &exchange.response_headers);
    }
    let encoding = exchange
        .want_response
        .then(|| response_header(&exchange.response_headers, b"Content-Encoding:"))
        .flatten()
        .map(ZStr::from_slice);
    let http_error = (exchange.want_response && exchange.status >= 400).then(|| {
        let status = exchange
            .response_headers
            .split(|&byte| byte == b'\n')
            .next()
            .unwrap_or_default();
        let reason = status
            .splitn(3, |&byte| byte == b' ')
            .nth(2)
            .unwrap_or_default()
            .trim_ascii();
        let content_type = response_header(&exchange.response_headers, b"Content-Type:")
            .and_then(|value| value.split(|&byte| byte == b';').next());
        let xml = content_type.is_some_and(|mime| {
            b"text/xml".starts_with(mime) || b"application/soap+xml".starts_with(mime)
        });
        (String::from_utf8_lossy(reason).into_owned(), xml)
    });
    let read_headers = !exchange.response_headers.is_empty();
    if trace {
        if !exchange.request_headers.is_empty() {
            put(
                &object,
                b"__last_request_headers",
                Zval::from(exchange.request_headers),
            );
        }
        if read_headers {
            put(
                &object,
                b"__last_response_headers",
                Zval::Str(ZStr::from_buffer(exchange.response_headers)),
            );
        }
    }
    if let Some(reason) = exchange.redirect_error {
        return transport_error(vm, &object, reason);
    }
    match response {
        Some(response) => {
            let value = match encoding {
                Some(encoding) => decode_http_response(vm, &object, &encoding, response),
                None => Zval::Str(response),
            };
            if let (Some((reason, xml)), Zval::Str(body)) = (http_error, &value) {
                let body = body.as_bytes();
                let start = body
                    .iter()
                    .take_while(|&&byte| byte != 0 && byte < b' ')
                    .count();
                if body.is_empty() || (!xml && !body[start..].starts_with(b"<?xml")) {
                    return transport_error(vm, &object, &reason);
                }
            }
            value
        }
        // php_http.c: fallible body/header alloc trips memory_limit; the
        // builtin interrupt reports the Fatal and must not raise an HTTP fault.
        None if crate::mem::overflow_pending() => Zval::Null,
        None if vm.exception.is_some() => Zval::Null,
        None if exchange.write_failed => {
            transport_error(vm, &object, "Failed Sending HTTP SOAP request")
        }
        None if exchange.received_headers => transport_error(
            vm,
            &object,
            "Error Fetching http body, No Content-Length, connection closed or chunked data",
        ),
        None if exchange.sent => transport_error(vm, &object, "Error Fetching http headers"),
        None => transport_error(vm, &object, "Could not connect to host"),
    }
}

fn response_header<'a>(headers: &'a [u8], name: &[u8]) -> Option<&'a [u8]> {
    headers.split(|&byte| byte == b'\n').find_map(|line| {
        let prefix = line.get(..name.len())?;
        prefix
            .eq_ignore_ascii_case(name)
            .then(|| line[name.len()..].trim_ascii())
    })
}

fn decode_http_response(vm: &mut Vm, object: &ZObj, encoding: &[u8], response: ZStr) -> Zval {
    let function = match encoding {
        b"gzip" | b"x-gzip" => "gzdecode",
        b"deflate" => "gzuncompress",
        _ => return transport_error(vm, object, "Unknown Content-Encoding"),
    };
    if vm.find_function(function.as_bytes()).is_none() {
        return transport_error(vm, object, "Unknown Content-Encoding");
    }
    match vm.call_value(&Zval::from(function), vec![Zval::Str(response)]) {
        Some(value @ Zval::Str(_)) => value,
        _ if vm.exception.is_some() => Zval::Null,
        _ => transport_error(vm, object, "Can't uncompress compressed response"),
    }
}

fn request_headers(
    mut headers: Vec<u8>,
    object: &ZObj,
    location: &[u8],
    additional: &Zval,
    authorization: bool,
) -> Vec<u8> {
    let cookies = outgoing_cookies(object, location);
    if let Some(cookies) = &cookies {
        headers.extend_from_slice(b"Cookie: ");
        headers.extend_from_slice(cookies);
        headers.extend_from_slice(b"\r\n");
    }
    let append = |headers: &mut Vec<u8>, raw: &[u8]| {
        for line in raw.split(|&byte| byte == b'\n') {
            let line = line.strip_suffix(b"\r").unwrap_or(line).trim_ascii_start();
            if let Some(colon) = line.iter().position(|&byte| byte == b':') {
                let name = &line[..colon];
                if !header_name(name) || !valid_header_value(&line[colon + 1..]) {
                    continue;
                }
                if [
                    b"host".as_slice(),
                    b"connection",
                    b"user-agent",
                    b"content-length",
                    b"content-type",
                    b"transfer-encoding",
                ]
                .iter()
                .any(|reserved| name.eq_ignore_ascii_case(reserved))
                    || (authorization && name.eq_ignore_ascii_case(b"authorization"))
                    || (cookies.is_some() && name.eq_ignore_ascii_case(b"cookie"))
                {
                    continue;
                }
                headers.extend_from_slice(line);
                headers.extend_from_slice(b"\r\n");
            }
        }
    };
    match additional {
        Zval::Str(raw) => append(&mut headers, raw),
        Zval::Arr(lines) => {
            for (_, raw) in lines.iter() {
                if let Zval::Str(raw) = &*raw {
                    append(&mut headers, raw);
                }
            }
        }
        _ => {}
    }
    headers
}

fn header_name(name: &[u8]) -> bool {
    !name.is_empty()
        && name
            .iter()
            .all(|&byte| byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^`_|~".contains(&byte))
}

fn valid_header_value(value: &[u8]) -> bool {
    value
        .iter()
        .all(|&byte| byte == b'\t' || !byte.is_ascii_control())
}

fn cookies(object: &ZObj) -> ZArray {
    match get(object, b"_cookies") {
        Zval::Arr(cookies) => (*cookies).clone(),
        _ => ZArray::new(),
    }
}

fn set_cookie(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Zval::Str(name) = arg(args, 0) else {
        return Zval::Null;
    };
    let object = vm.this().unwrap();
    let mut jar = cookies(&object);
    let key = Key::Str(name);
    if let value @ Zval::Str(_) = arg(args, 1) {
        jar.set(key, Zval::arr(ZArray::from_list(vec![value])));
    } else {
        jar.remove(&key);
    }
    put(&object, b"_cookies", Zval::arr(jar));
    Zval::Null
}

fn domain_matches(host: &[u8], domain: &[u8]) -> bool {
    if domain.starts_with(b".") {
        host.len() > domain.len() && host.ends_with(domain)
    } else {
        !domain.is_empty() && host == domain
    }
}

fn outgoing_cookies(object: &ZObj, location: &[u8]) -> Option<Vec<u8>> {
    use crate::builtins::string::url_parse;
    let url = url_parse(location)?;
    let host = url.host.as_deref().unwrap_or_default();
    let path = url.path.as_deref().unwrap_or(b"/");
    let secure = url.scheme.as_deref() == Some(b"https");
    let Zval::Arr(jar) = get(object, b"_cookies") else {
        return None;
    };
    if jar.is_empty() || jar.is_packed() {
        return None;
    }
    let mut result = Vec::new();
    for (key, value) in jar.iter() {
        let (Key::Str(name), Zval::Arr(cookie)) = (&*key, &*value) else {
            continue;
        };
        let Some(Zval::Str(value)) = cookie.get(&Key::Int(0)).as_deref().cloned() else {
            continue;
        };
        if !header_name(name)
            || !valid_header_value(&value)
            || matches!(cookie.get(&Key::Int(1)).as_deref(), Some(Zval::Str(prefix)) if !path.starts_with(prefix))
            || matches!(cookie.get(&Key::Int(2)).as_deref(), Some(Zval::Str(domain)) if !domain_matches(host, domain))
            || (!secure && cookie.get(&Key::Int(3)).is_some())
        {
            continue;
        }
        if !result.is_empty() {
            result.extend_from_slice(b"; ");
        }
        result.extend_from_slice(name);
        result.push(b'=');
        result.extend_from_slice(&value);
    }
    Some(result)
}

fn store_cookies(object: &ZObj, location: &[u8], response: &[u8]) {
    use crate::builtins::string::url_parse;
    let Some(url) = url_parse(location) else {
        return;
    };
    let host = url.host.as_deref().unwrap_or_default();
    let path = url.path.as_deref().unwrap_or(b"/");
    let default_path = path
        .iter()
        .rposition(|&byte| byte == b'/')
        .map_or(&[][..], |end| &path[..end]);
    let mut jar = None;
    for line in response.split(|&byte| byte == b'\n') {
        let Some(colon) = line.iter().position(|&byte| byte == b':') else {
            continue;
        };
        if !line[..colon].eq_ignore_ascii_case(b"Set-Cookie") {
            continue;
        }
        let mut fields = line[colon + 1..].trim_ascii().split(|&byte| byte == b';');
        let Some(pair) = fields.next() else {
            continue;
        };
        let Some(equal) = pair.iter().position(|&byte| byte == b'=') else {
            continue;
        };
        let name = &pair[..equal];
        let value = &pair[equal + 1..];
        if !header_name(name) || !valid_header_value(value) {
            continue;
        }
        let mut cookie = ZArray::from_list(vec![Zval::Str(ZStr::from_slice(value))]);
        // php_http.c stores Set-Cookie without checking domain against the
        // request host (cookie_parse_options_offset); domain is only filtered
        // when sending.
        for field in fields {
            let field = field.trim_ascii_start();
            if let Some(value) = field.strip_prefix(b"path=") {
                cookie.set(Key::Int(1), Zval::Str(ZStr::from_slice(value)));
            } else if let Some(value) = field.strip_prefix(b"domain=") {
                cookie.set(Key::Int(2), Zval::Str(ZStr::from_slice(value)));
            } else if field == b"secure" {
                cookie.set(Key::Int(3), Zval::Bool(true));
            }
        }
        if cookie.get(&Key::Int(1)).is_none() {
            cookie.set(Key::Int(1), Zval::Str(ZStr::from_slice(default_path)));
        }
        if cookie.get(&Key::Int(2)).is_none() {
            cookie.set(Key::Int(2), Zval::Str(ZStr::from_slice(host)));
        }
        jar.get_or_insert_with(|| cookies(object))
            .set(Key::from_bytes(name), Zval::arr(cookie));
    }
    if let Some(jar) = jar {
        put(object, b"_cookies", Zval::arr(jar));
    }
}

fn header_objects(vm: &mut Vm, value: Zval, index: usize) -> Option<Vec<ZObj>> {
    header_objects_mode(vm, value, index, true)
}

/// `strict`: `__setSoapHeaders` rejects non-SoapHeader entries. Reading
/// `__default_headers` during a call only keeps SoapHeader objects (bug70388 /
/// soap.c do_request: `Z_TYPE_P(tmp) == IS_OBJECT`).
fn header_objects_mode(vm: &mut Vm, value: Zval, index: usize, strict: bool) -> Option<Vec<ZObj>> {
    match value {
        Zval::Null => Some(Vec::new()),
        Zval::Obj(object) if object.ce().is_subclass_of_name(b"soapheader") => Some(vec![object]),
        Zval::Arr(headers) => {
            let values = headers
                .iter()
                .map(|(_, value)| value.deref())
                .collect::<Vec<_>>();
            if strict && !values.iter().all(is_header) {
                let function = vm.current_function_name();
                vm.error(
                    crate::vm::E::ERROR,
                    format!("{function}(): Invalid SOAP header"),
                );
                return None;
            }
            Some(
                values
                    .into_iter()
                    .filter_map(|value| {
                        if let Zval::Obj(object) = value
                            && object.ce().is_subclass_of_name(b"soapheader")
                        {
                            Some(object)
                        } else {
                            None
                        }
                    })
                    .collect(),
            )
        }
        value => {
            vm.arg_type_error(
                index,
                &format!(
                    "must be of type SoapHeader|array|null, {} given",
                    value.value_name()
                ),
            );
            None
        }
    }
}

fn set_headers(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let value = arg(args, 0);
    let Some(headers) = header_objects(vm, value, 1) else {
        return Zval::Null;
    };
    let value = if headers.is_empty() {
        Zval::Null
    } else {
        Zval::arr(ZArray::from_list(
            headers.into_iter().map(Zval::Obj).collect(),
        ))
    };
    put(&vm.this().unwrap(), b"__default_headers", value);
    Zval::Bool(true)
}

fn output_headers(
    vm: &mut Vm,
    args: &CallArgs,
    headers: Vec<Header>,
    mapping: Option<(&wsdl::Body, &ClassMap)>,
    bindings: &[wsdl::HeaderBinding],
    decoder: &mut WireDecoder,
    single_element_arrays: bool,
) -> Result<(), String> {
    if let Some(Zval::Ref(slot)) = args.get(4).as_deref() {
        let mut values = ZArray::new();
        for header in headers {
            let binding = wsdl::HeaderBinding::find(bindings, &header.namespace, &header.name);
            let value = match (mapping, binding) {
                (Some((_, classmap)), Some(binding)) => decoder.decode(
                    vm,
                    binding.decode(header.value, single_element_arrays)?,
                    classmap,
                ),
                (Some((body, classmap)), None) => decoder.decode(
                    vm,
                    body.decode_dynamic(header.value, single_element_arrays)?,
                    classmap,
                ),
                (None, _) => decoder.decode(vm, header.value, &ClassMap::default()),
            };
            values.set(Key::from_bytes(header.name.as_bytes()), value);
        }
        drop(slot.set(Zval::arr(values)));
    }
    Ok(())
}

fn soap_call(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    // gh22585: mark that a client call ran so the next SoapClient construct
    // upgrades a CHUNK soft tip to page-align(CHUNK+overhead).
    vm.ext.soap_client_called = true;
    let object = vm.this().unwrap();
    let version = version(&get(&object, b"_soap_version"));
    let encoding = match get(&object, b"_encoding") {
        Zval::Str(name) => Encoding::find(&name).map(Rc::new),
        _ => None,
    };
    with_encoding(vm, encoding, |vm| {
        with_version(vm, version, |vm| perform_call(vm, args, object, version))
    })
}

fn perform_call(vm: &mut Vm, args: &mut CallArgs, object: ZObj, ver: super::SoapVersion) -> Zval {
    let classmap = read_classmap(&get(&object, b"_classmap"));
    let Ok(typemap) = TypeMap::parse(&get(&object, b"typemap")) else {
        return Zval::Null;
    };
    let features = Features::from_option(get(&object, b"_features"));
    let single_element_arrays = features.single_element_arrays();
    let Some(mut headers) = header_objects(vm, arg(args, 3), 4) else {
        return Zval::Null;
    };
    let default_raw = get(&object, b"__default_headers");
    // soap.c do_request: a non-null default_headers HashTable still selects the
    // header serialization path even when every entry is skipped (bug70388).
    let emit_empty_header = matches!(&default_raw, Zval::Arr(_));
    let Some(default_headers) = header_objects_mode(vm, default_raw, 4, false) else {
        return Zval::Null;
    };
    headers.extend(default_headers);
    let emit_empty_header = emit_empty_header && headers.is_empty();
    if let Some(Zval::Ref(slot)) = args.get(4).as_deref() {
        drop(slot.set(Zval::arr(ZArray::new())));
    }
    let mut method = string(&arg(args, 0)).unwrap_or_default();
    let definition = wsdl::client_wsdl(&object, |description| {
        (
            description.location.clone(),
            description.operation(&method).cloned(),
        )
    });
    let operation = match &definition {
        Some((_, Some(operation))) => {
            method = operation.name.clone();
            Some(operation)
        }
        Some((_, None)) => {
            return fail(
                vm,
                &object,
                "Client",
                &format!("Function (\"{method}\") is not a valid method for this service"),
            );
        }
        None => None,
    };
    let options = arg(args, 2);
    let uri = string(&option(&options, b"uri"))
        .or_else(|| operation.map(|op| op.input.namespace.clone()))
        .or_else(|| string(&get(&object, b"uri")))
        .unwrap_or_default();
    let location = string(&option(&options, b"location"))
        .or_else(|| string(&get(&object, b"location")))
        .or_else(|| operation.map(|op| op.location.clone()))
        .or_else(|| definition.as_ref().map(|(location, _)| location.clone()))
        .unwrap_or_default();
    let action = string(&option(&options, b"soapaction"))
        .or_else(|| operation.map(|op| op.action.clone()))
        .unwrap_or_else(|| format!("{uri}#{method}"));
    let encoded = operation.map_or(!matches!(get(&object, b"use"), Zval::Long(2)), |op| {
        op.input.encoded
    });
    let one_way = operation.is_some_and(|op| op.output.is_none());
    let mut values = Vec::new();
    let mut objects = (encoded && operation.is_none_or(|op| op.rpc)).then(Default::default);
    if let Zval::Arr(array) = arg(args, 1) {
        for (index, (_, value)) in array.iter().enumerate() {
            let mut name = None;
            let mut value = value.deref();
            if let Zval::Obj(param) = &value
                && param.ce().is_subclass_of_name(b"soapparam")
            {
                name = string(&get(param, b"param_name"));
                value = get(param, b"param_data");
            }
            match to_wire(
                vm,
                &value,
                128,
                EncodeContext {
                    mapping: operation.map(|op| (&classmap, &op.input)),
                    schema: operation
                        .and_then(|op| op.input.parts.get(index))
                        .map(wsdl::Part::wire_schema),
                    typemap: &typemap,
                    literal_arrays: false,
                    guess_map: true,
                },
                &mut objects,
            ) {
                Ok(value) => {
                    if let Some(part) = operation
                        .filter(|op| op.rpc)
                        .and_then(|op| op.input.parts.get(index))
                    {
                        match part.wrap(value, encoded) {
                            Ok(value) => values.push((Some(part.name.clone()), value)),
                            Err(message) => return encoding_error(vm, &object, &message),
                        }
                    } else {
                        values.push((name, value));
                    }
                }
                Err(_) if vm.exception.is_some() => return Zval::Null,
                Err(message) => return fail(vm, &object, "Client", message),
            }
        }
    }
    let headers = match headers
        .iter()
        .map(|header| {
            let bindings = operation.map_or(&[][..], |op| op.input_headers.as_slice());
            header_to_wire(vm, header, ver, &typemap, bindings)
        })
        .collect::<Result<Vec<_>, _>>()
    {
        Ok(headers) => headers,
        Err(_) if vm.exception.is_some() || vm.exiting => return Zval::Null,
        Err(message) => return fail(vm, &object, "Client", &message),
    };
    let request = if let Some(operation) = operation.filter(|operation| !operation.rpc) {
        let value = if operation.input.parts.len() == 1 {
            values
                .into_iter()
                .next()
                .map_or(super::codec::SoapValue::Null, |(_, value)| value)
        } else {
            let mut arguments: Vec<_> = values.into_iter().map(|(_, value)| value).collect();
            arguments.resize(operation.input.parts.len(), super::codec::SoapValue::Null);
            super::codec::SoapValue::Array(arguments)
        };
        operation.input.encode_document(ver, value, &headers, false)
    } else {
        encode_message_ex(
            ver,
            &uri,
            &method,
            &values,
            encoded,
            None,
            &headers,
            features.use_xsi_array_type(),
            emit_empty_header,
        )
        .map_err(str::to_owned)
    };
    let request = match request {
        Ok(request) => Zval::Str(ZStr::new(request.into_bytes())),
        Err(message) => return encoding_error(vm, &object, &message),
    };
    if crate::mem::overflow_pending() {
        return Zval::Null;
    }
    put(&object, b"__soap_fault", Zval::Null);
    let trace = ops::truthy(&get(&object, b"trace"));
    if trace {
        put(&object, b"__last_request", request.clone());
    }
    let response = vm.call_value(
        &callable(object.clone(), "__doRequest"),
        vec![
            request,
            Zval::from(location.as_str()),
            Zval::from(action.as_str()),
            Zval::Long(version_number(ver)),
            Zval::Bool(one_way),
        ],
    );
    if vm.exception.is_some() {
        return Zval::Null;
    }
    let Some(Zval::Str(response)) = response else {
        if let Zval::Obj(fault) = get(&object, b"__soap_fault") {
            if matches!(get(&object, b"_exceptions"), Zval::Bool(false)) {
                return Zval::Obj(fault);
            }
            vm.throw(fault);
            return Zval::Null;
        }
        return fail(
            vm,
            &object,
            "Client",
            "SoapClient::__doRequest() returned non string value",
        );
    };
    if trace {
        put(&object, b"__last_response", Zval::Str(response.clone()));
    }
    if response.is_empty() || one_way {
        return Zval::Null;
    }
    let needs_binary_metadata = operation
        .and_then(|operation| operation.output.as_ref())
        .is_some_and(wsdl::Body::has_direct_binary_parts);
    let needs_anyxml = operation
        .and_then(|operation| operation.output.as_ref())
        .is_some_and(wsdl::Body::needs_xml_sources);
    match decode_message(
        &response,
        typemap.needs_xml() || needs_binary_metadata || needs_anyxml,
    ) {
        Ok(mut message) => {
            let mut decoder = WireDecoder::new(&message, typemap.clone());
            let output = operation.and_then(|op| op.output.as_ref());
            if let Err(message) = output_headers(
                vm,
                args,
                std::mem::take(&mut message.headers),
                output.map(|body| (body, &classmap)),
                operation.map_or(&[][..], |op| op.output_headers.as_slice()),
                &mut decoder,
                single_element_arrays,
            ) {
                return encoding_error(vm, &object, &message);
            }
            if vm.exception.is_some() || vm.exiting {
                return Zval::Null;
            }
            if let Some(mut fault) = message.fault.take() {
                // php_packet_soap.c: faultstring goes through master_to_zval(IS_STRING)
                // then convert_to_string, so an xsd:string typemap from_xml runs
                // (bug66049).
                if let (Some(doc), Some(node)) =
                    (message.document.as_deref(), fault.reason_node.take())
                {
                    const XSD_STRING: &str = "{http://www.w3.org/2001/XMLSchema}string";
                    if let Some(callback) = decoder
                        .typemap()
                        .find(XSD_STRING)
                        .and_then(|entry| entry.from_xml.clone())
                    {
                        let xml = super::fragments::fragment(doc, node);
                        if let Some(value) =
                            vm.call_value(&callback, vec![Zval::from(xml.as_str())])
                        {
                            if vm.exception.is_some() || vm.exiting {
                                return Zval::Null;
                            }
                            fault.reason = zval_to_string(value);
                            fault.raw_reason = true;
                        }
                    }
                }
                let detail = match fault.detail.take() {
                    Some(super::FaultDetail::Generic(value)) => {
                        decoder.decode(vm, value, &classmap)
                    }
                    _ => Zval::Null,
                };
                if vm.exception.is_some() || vm.exiting {
                    return Zval::Null;
                }
                return received_fault(vm, &object, fault, detail);
            }
            let values = if let Some((operation, output)) =
                operation.and_then(|op| Some((op, op.output.as_ref()?)))
            {
                let values = if operation.rpc {
                    output.decode_rpc(message.into_rpc_values(), single_element_arrays)
                } else {
                    let empty = message.entries.is_empty();
                    if empty {
                        return Zval::Null;
                    }
                    output
                        .decode_document(message.entries, single_element_arrays)
                        .map(|values| {
                            values
                                .into_iter()
                                .map(|(name, value)| (Some(name), value))
                                .collect()
                        })
                };
                let values = match values {
                    Ok(values) => values,
                    Err(message) => return encoding_error(vm, &object, &message),
                };
                if output.parts.len() > 1 {
                    let mut result = ZArray::new();
                    for (name, value) in values {
                        if let Some(name) = name {
                            result.set(
                                Key::from_bytes(name.as_bytes()),
                                decoder.decode(vm, value, &classmap),
                            );
                        }
                    }
                    return Zval::arr(result);
                }
                values
            } else {
                message.into_rpc_values()
            };
            let untyped = ClassMap::default();
            let classmap = if output.is_some() {
                &classmap
            } else {
                &untyped
            };
            // php_packet_soap.c: pack named params into an assoc array; unwrap
            // when param_count == 1; merge duplicate names into arrays (bug39121).
            let value = pack_rpc_return(vm, values, classmap, &mut decoder);
            // Soft OOM from decode (e.g. high-rank SOAP-ENC arrays) must surface
            // as the memory Fatal via the builtin interrupt, not a SoapFault.
            if crate::mem::overflow_pending() {
                Zval::Null
            } else {
                value
            }
        }
        Err(_) if crate::mem::overflow_pending() => Zval::Null,
        Err(error) => fail(vm, &object, "Client", &error),
    }
}

macro_rules! getter {
    ($handler:ident, $property:literal) => {
        fn $handler(vm: &mut Vm, _: &mut CallArgs) -> Zval {
            get(&vm.this().unwrap(), $property)
        }
    };
}

getter!(last_request, b"__last_request");
getter!(last_response, b"__last_response");
getter!(last_request_headers, b"__last_request_headers");
getter!(last_response_headers, b"__last_response_headers");
getter!(get_cookies, b"_cookies");

/// php_packet_soap.c non-WSDL return packing: named params become an assoc
/// array; a single param unwraps; duplicate names merge into arrays.
fn pack_rpc_return(
    vm: &mut Vm,
    values: Vec<(Option<String>, SoapValue)>,
    classmap: &ClassMap,
    decoder: &mut WireDecoder,
) -> Zval {
    if values.is_empty() {
        return Zval::Null;
    }
    if values.len() == 1 {
        return decoder.decode(vm, values.into_iter().next().unwrap().1, classmap);
    }
    let mut counts = std::collections::HashMap::<String, usize>::new();
    for (name, _) in &values {
        if let Some(name) = name {
            *counts.entry(name.clone()).or_insert(0) += 1;
        }
    }
    let mut result = ZArray::new();
    let mut array_keys = std::collections::HashSet::<String>::new();
    for (name, value) in values {
        let decoded = decoder.decode(vm, value, classmap);
        if crate::mem::overflow_pending() || vm.exception.is_some() {
            return Zval::Null;
        }
        let Some(name) = name else {
            let next = result.len() as i64;
            result.set(Key::Int(next), decoded);
            continue;
        };
        let key = Key::from_bytes(name.as_bytes());
        if counts.get(&name).copied().unwrap_or(0) > 1 {
            if array_keys.insert(name.clone()) {
                let mut items = ZArray::new();
                items.set(Key::Int(0), decoded);
                result.set(key, Zval::arr(items));
            } else if let Some(Zval::Arr(existing)) = result.remove(&key) {
                let mut items = (*existing).clone();
                let next = items.len() as i64;
                items.set(Key::Int(next), decoded);
                result.set(key, Zval::arr(items));
            } else {
                result.set(key, decoded);
            }
        } else {
            result.set(key, decoded);
        }
    }
    Zval::arr(result)
}

fn set_location(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let object = vm.this().unwrap();
    let previous = get(&object, b"location");
    put(&object, b"location", arg(args, 0));
    previous
}

fn functions(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    wsdl::client_wsdl(&vm.this().unwrap(), |wsdl| wsdl.functions()).unwrap_or(Zval::Null)
}

fn types(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    wsdl::client_wsdl(&vm.this().unwrap(), |wsdl| wsdl.types()).unwrap_or(Zval::Null)
}

pub(crate) static SOAP_CLIENT: BuiltinClass = BuiltinClass::new(
    "soapclient",
    &[
        ("__construct", construct),
        ("__call", soap_call),
        ("__soapcall", soap_call),
        ("__dorequest", do_request),
        ("__getlastrequest", last_request),
        ("__getlastresponse", last_response),
        ("__getlastrequestheaders", last_request_headers),
        ("__getlastresponseheaders", last_response_headers),
        ("__getfunctions", functions),
        ("__gettypes", types),
        ("__setlocation", set_location),
        ("__setsoapheaders", set_headers),
        ("__getcookies", get_cookies),
        ("__setcookie", set_cookie),
    ],
);
