//! Native PHP SOAP value classes, client, and server.
#![forbid(unsafe_code)]

mod arrays;
mod client;
mod codec;
mod digest;
mod fragments;
mod server;
mod soap_var;
mod typemap;
mod values;
mod wsdl;

pub(crate) use client::SOAP_CLIENT;
pub(crate) use client::clone_client_transport;
pub(crate) use server::SOAP_SERVER;

pub(crate) use values::{SOAP_FAULT, SOAP_HEADER, SOAP_PARAM, SOAP_VAR};

use crate::args::Arguments as CallArgs;
use crate::array::{Key, ZArray};
use crate::builtins::dom::encoding::Encoding;
use crate::object::ZObj;
use crate::vm::{Vm, ops};
use crate::zval::{ZStr, Zval};
use std::{collections::HashMap, rc::Rc};

use self::codec::{
    FaultDetail, Header, SOAP_STRUCT, SoapFault, SoapValue, XmlSource, apache_map, is_apache_map,
};
use self::typemap::TypeMap;

use super::arg;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum SoapVersion {
    V11,
    V12,
}

impl SoapVersion {
    fn ns(self) -> &'static str {
        match self {
            Self::V11 => "http://schemas.xmlsoap.org/soap/envelope/",
            Self::V12 => "http://www.w3.org/2003/05/soap-envelope",
        }
    }
}

#[derive(Clone, Copy)]
struct Features(i64);

impl Features {
    fn from_option(value: Zval) -> Self {
        match value {
            Zval::Long(flags) => Self(flags),
            _ => Self(0),
        }
    }

    fn single_element_arrays(self) -> bool {
        self.0 & 1 != 0
    }

    fn use_xsi_array_type(self) -> bool {
        self.0 & 4 != 0
    }
}

fn get(object: &ZObj, name: &[u8]) -> Zval {
    let Some(info) = object.ce().props.get(name) else {
        return Zval::Null;
    };
    object.props.borrow()[info.slot as usize].deref()
}

fn put(object: &ZObj, name: &[u8], value: Zval) {
    let Some(info) = object.ce().props.get(name) else {
        return;
    };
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

fn use_soap_error_handler(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let enable = !args.is_defined(0) || ops::truthy(&arg(args, 0));
    Zval::Bool(std::mem::replace(&mut vm.ext.soap_error_handler, enable))
}

pub static FUNCS: &[crate::builtins::signatures::Function] = &[
    php_function!("soap", use_soap_error_handler(php_param!(enable: bool = php_default!(true))) -> bool),
    crate::builtins::signatures::Function {
        name: "is_soap_fault",
        module: "soap",
        handler: values::is_soap_fault,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![crate::func::ParamInfo {
                name: crate::zval::ZStr::from_slice(b"object"),
                ty: Some(crate::types::TypeDecl::simple(8447)),
                by_ref: false,
                variadic: false,
                default: None,
                default_text: None,
                attrs: vec![],
                promoted: 0,
                prefer_ref: false,
            }],
            return_type: Some(crate::types::TypeDecl::simple(6)),
            flags: 4096,
            required: Some(1),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
];

fn version(value: &Zval) -> SoapVersion {
    if matches!(value, Zval::Long(2)) {
        SoapVersion::V12
    } else {
        SoapVersion::V11
    }
}

fn version_number(version: SoapVersion) -> i64 {
    match version {
        SoapVersion::V11 => 1,
        SoapVersion::V12 => 2,
    }
}

fn option(options: &Zval, name: &[u8]) -> Zval {
    match options {
        Zval::Arr(options) => options.query_str(name, Zval::deref).unwrap_or(Zval::Null),
        _ => Zval::Null,
    }
}

fn string(value: &Zval) -> Option<String> {
    match value {
        Zval::Str(value) => Some(value.to_string_lossy()),
        _ => None,
    }
}

fn callable(object: ZObj, method: &str) -> Zval {
    Zval::arr(ZArray::from_list(vec![
        Zval::Obj(object),
        Zval::from(method),
    ]))
}

fn new_fault(vm: &mut Vm, version: SoapVersion, code: &str, reason: impl AsRef<[u8]>) -> ZObj {
    let reason = reason.as_ref();
    let object = vm.new_exception(b"SoapFault", reason, 0);
    values::set_fault(
        &object,
        version,
        Some(ZStr::from(code)),
        None,
        ZStr::from_slice(reason),
    );
    object
}

fn fault_value(vm: &Vm, object: &ZObj) -> SoapFault {
    let text = |name| match get(object, name) {
        Zval::Str(value) => {
            Some(wire_string(vm, &value).unwrap_or_else(|_| value.to_string_lossy()))
        }
        _ => None,
    };
    SoapFault {
        code: string(&get(object, b"faultcode")).unwrap_or_default(),
        namespace: string(&get(object, b"faultcodens")),
        reason: text(b"faultstring").unwrap_or_default(),
        raw_reason: false,
        reason_node: None,
        language: string(&get(object, b"lang")).unwrap_or_else(|| "en".into()),
        actor: text(b"faultactor"),
        raw_actor: false,
        detail: None,
    }
}

fn with_version<T>(vm: &mut Vm, version: SoapVersion, call: impl FnOnce(&mut Vm) -> T) -> T {
    let previous = std::mem::replace(&mut vm.ext.soap_version, version_number(version));
    let result = call(vm);
    vm.ext.soap_version = previous;
    result
}

fn with_encoding<T>(
    vm: &mut Vm,
    encoding: Option<Rc<Encoding>>,
    call: impl FnOnce(&mut Vm) -> T,
) -> T {
    let previous = std::mem::replace(&mut vm.ext.soap_encoding, encoding);
    let result = call(vm);
    vm.ext.soap_encoding = previous;
    result
}

fn application_string(vm: &Vm, utf8: String) -> ZStr {
    let bytes = vm
        .ext
        .soap_encoding
        .as_ref()
        .and_then(|encoding| encoding.encode_utf8(utf8.as_bytes()))
        .unwrap_or_else(|| utf8.into_bytes());
    ZStr::new(bytes)
}

fn wire_string(vm: &Vm, value: &[u8]) -> Result<String, &'static str> {
    let converted = vm
        .ext
        .soap_encoding
        .as_ref()
        .and_then(|encoding| encoding.to_utf8(value));
    let bytes = converted.as_deref().unwrap_or(value);
    match std::str::from_utf8(bytes) {
        Ok(text) => Ok(text.to_owned()),
        Err(_) => Err(invalid_utf8_message(bytes)),
    }
}

/// php_encoding.c to_xml_string: replace the first bad byte with `\xHH...`.
pub(super) fn invalid_utf8_message(bytes: &[u8]) -> &'static str {
    let mut err = bytes.to_vec();
    err.push(0);
    let mut i = 0usize;
    let bad = loop {
        if i >= bytes.len() {
            break None;
        }
        let c = err[i];
        i += 1;
        if c & 0x80 == 0 {
            continue;
        } else if c & 0xe0 == 0xc0 {
            if i >= err.len() || err[i] & 0xc0 != 0x80 {
                break Some(c);
            }
            i += 1;
        } else if c & 0xf0 == 0xe0 {
            if i + 1 >= err.len() || err[i] & 0xc0 != 0x80 || err[i + 1] & 0xc0 != 0x80 {
                break Some(c);
            }
            i += 2;
        } else if c & 0xf8 == 0xf0 {
            if i + 2 >= err.len()
                || err[i] & 0xc0 != 0x80
                || err[i + 1] & 0xc0 != 0x80
                || err[i + 2] & 0xc0 != 0x80
            {
                break Some(c);
            }
            i += 3;
        } else {
            break Some(c);
        }
    };
    let preview = if let Some(c) = bad {
        let at = i - 1;
        err.truncate(at);
        err.push(b'\\');
        err.push(b'x');
        err.push(b"0123456789abcdef"[(c >> 4) as usize]);
        err.push(b"0123456789abcdef"[(c & 0xf) as usize]);
        err.extend_from_slice(b"...");
        String::from_utf8_lossy(&err).into_owned()
    } else {
        String::from_utf8_lossy(bytes).into_owned()
    };
    let message = format!("SOAP-ERROR: Encoding: string '{preview}' is not a valid utf-8 string");
    Box::leak(message.into_boxed_str())
}

#[derive(Clone, Copy)]
struct EncodeContext<'a> {
    mapping: Option<(&'a ClassMap, &'a wsdl::Body)>,
    schema: Option<wsdl::WireSchema<'a>>,
    typemap: &'a TypeMap,
    literal_arrays: bool,
    /// php_encoding.c guess_array_map: only the unresolved top-level part
    /// value may fall through to Apache Map. Nested fields clear this.
    guess_map: bool,
}

impl EncodeContext<'_> {
    fn field(self, name: &str) -> Self {
        let schema = self.schema.and_then(|schema| schema.field(name));
        Self {
            schema,
            guess_map: false,
            ..self
        }
    }

    fn item(self) -> Self {
        let schema = self.schema.and_then(wsdl::WireSchema::item);
        Self {
            schema,
            guess_map: false,
            ..self
        }
    }

    fn callback(
        self,
        vm: &mut Vm,
        value: &Zval,
        kind: &str,
    ) -> Result<Option<SoapValue>, &'static str> {
        let Some(callback) = self
            .typemap
            .find(kind)
            .and_then(|entry| entry.to_xml.as_ref())
        else {
            return Ok(None);
        };
        let result = vm.call_value(callback, vec![value.clone()]);
        if vm.exception.is_some() || vm.exiting {
            return Err("SOAP-ERROR: Encoding: Error calling to_xml callback");
        }
        let bytes = match &result {
            Some(Zval::Str(text)) => text.as_bytes(),
            _ => &[],
        };
        Ok(Some(SoapValue::CallbackXml(fragments::CallbackXml::parse(
            kind, bytes,
        ))))
    }
}

fn to_wire(
    vm: &mut Vm,
    value: &Zval,
    depth: usize,
    context: EncodeContext<'_>,
    objects: &mut Option<HashMap<u32, ZObj>>,
) -> Result<SoapValue, &'static str> {
    if depth == 0 {
        return Err("SOAP-ERROR: Encoding: Recursive dependency");
    }
    let value = value.deref();
    if !context.typemap.is_empty()
        && !matches!(&value, Zval::Obj(object) if object.ce().is_subclass_of_name(b"soapvar"))
        && !(context.schema.is_some_and(wsdl::WireSchema::repeated)
            && matches!(&value, Zval::Arr(items) if items.is_list()))
    {
        let declared = context.schema.and_then(wsdl::WireSchema::kind);
        if let Some(kind) = declared.as_deref()
            && let Some(mapped) = context.callback(vm, &value, kind)?
        {
            return Ok(mapped);
        }
        if declared.as_deref().is_none_or(|kind| {
            matches!(
                kind,
                "{http://www.w3.org/2001/XMLSchema}anyType"
                    | "{http://www.w3.org/2001/XMLSchema}ur-type"
            )
        }) && let Some(kind) = typemap::primitive_kind(&value)
            && let Some(mapped) = context.callback(vm, &value, &kind)?
        {
            return Ok(mapped);
        }
    }
    Ok(match value {
        Zval::Null | Zval::Undef => SoapValue::Null,
        Zval::Bool(value) => SoapValue::Bool(value),
        Zval::Long(value) => SoapValue::Int(value),
        Zval::Double(value) => SoapValue::Float(value),
        Zval::Str(value) if context.schema.is_some_and(wsdl::WireSchema::accepts_binary) => {
            SoapValue::Binary(value.as_bytes().to_vec())
        }
        Zval::Str(value) => SoapValue::String(wire_string(vm, &value)?),
        Zval::Arr(array) if array.is_list() => {
            // php_encoding.c to_xml_array: GC_TRY_PROTECT_RECURSION → ValueError
            let id = crate::array::ArrayHandle::as_ptr(&array) as usize;
            if vm.ext.soap_array_protect.contains(&id) {
                vm.value_error("Recursive array cannot be encoded");
                return Err("Recursive array cannot be encoded");
            }
            vm.ext.soap_array_protect.push(id);
            let items = array
                .iter()
                .map(|(_, value)| to_wire(vm, &value, depth - 1, context.item(), objects))
                .collect::<Result<Vec<_>, _>>();
            vm.ext.soap_array_protect.pop();
            let items = items?;
            if context.literal_arrays {
                let kind = codec::array_type(&items);
                let name = if kind.starts_with('{') {
                    kind.to_owned()
                } else {
                    format!("{{http://www.w3.org/2001/XMLSchema}}{kind}")
                };
                SoapValue::Struct(
                    items
                        .into_iter()
                        .map(|value| (name.clone(), value))
                        .collect(),
                )
            } else {
                SoapValue::Array(items)
            }
        }
        Zval::Arr(array) => {
            // php_encoding.c to_xml_map: GC_TRY_PROTECT_RECURSION → ValueError
            let id = crate::array::ArrayHandle::as_ptr(&array) as usize;
            if vm.ext.soap_array_protect.contains(&id) {
                vm.value_error("Recursive array cannot be encoded");
                return Err("Recursive array cannot be encoded");
            }
            vm.ext.soap_array_protect.push(id);
            // php_encoding.c guess_array_map: declared apache:Map, or an
            // unresolved typed part (schema055). Multi-part WSDL responses use
            // schema=None with mapping set — keep those as structs so named
            // out-params are not collapsed into a Map (GroupB / T43).
            let as_map = context.schema.is_some_and(wsdl::WireSchema::is_apache_map)
                || (context.guess_map
                    && !context.literal_arrays
                    && match context.schema {
                        None => context.mapping.is_none(),
                        Some(schema) => schema.unresolved(),
                    });
            let encoded = if as_map {
                array
                    .iter()
                    .map(|(key, value)| {
                        let key = match &*key {
                            Key::Int(value) => SoapValue::Int(*value),
                            Key::Str(value) => SoapValue::String(value.to_string_lossy()),
                        };
                        let value = to_wire(vm, &value, depth - 1, context, objects)?;
                        Ok((key, value))
                    })
                    .collect::<Result<Vec<_>, &'static str>>()
                    .map(apache_map)
            } else if context.literal_arrays {
                array
                    .iter()
                    .map(|(key, value)| {
                        let key = match &*key {
                            Key::Int(value) => SoapValue::Int(*value),
                            Key::Str(value) => SoapValue::String(value.to_string_lossy()),
                        };
                        let value = to_wire(vm, &value, depth - 1, context, objects)?;
                        Ok((
                            "item".to_owned(),
                            SoapValue::Struct(vec![
                                ("key".to_owned(), key),
                                ("value".to_owned(), value),
                            ]),
                        ))
                    })
                    .collect::<Result<_, &'static str>>()
                    .map(SoapValue::Struct)
            } else {
                array
                    .iter()
                    .map(|(key, value)| {
                        let key = match &*key {
                            Key::Str(name) => name.to_string_lossy(),
                            Key::Int(index) => index.to_string(),
                        };
                        let member = to_wire(vm, &value, depth - 1, context.field(&key), objects)?;
                        Ok((key, member))
                    })
                    .collect::<Result<_, &'static str>>()
                    .map(SoapValue::Struct)
            };
            vm.ext.soap_array_protect.pop();
            encoded?
        }
        Zval::Obj(object) if object.ce().is_subclass_of_name(b"soapvar") => {
            soap_var::encode(vm, &object, depth - 1, context, objects)?
        }
        Zval::Obj(object)
            if object.ce().is_subclass_of_name(b"datetimeinterface")
                && let Some(kind) = context.schema.and_then(wsdl::WireSchema::date_kind) =>
        {
            format_date_object(vm, &object, kind)?
        }
        // php_encoding.c get_serialization_{string,long}_from_zval: scalar
        // encoders unwrap backed enums; non-backed / wrong backing raise
        // ValueError (gh15711). anyType / complex keep the case object.
        Zval::Obj(object)
            if object.ce().is_enum()
                && let Some(target) = context.schema.and_then(wsdl::WireSchema::enum_scalar) =>
        {
            // php_encoding.c get_serialization_*_from_zval: zend_value_error
            // then returns "" / 0 so later fields can overwrite the exception
            // (gh15711 mismatched backing after non-backed props).
            let backing = match target {
                wsdl::EnumScalar::Int => {
                    if object.ce().enum_backing == 0 {
                        vm.value_error("Non-backed enums have no default serialization");
                        Zval::Long(0)
                    } else if object.ce().enum_backing != crate::types::mask::LONG {
                        vm.value_error("String-backed enum cannot be serialized as int");
                        Zval::Long(0)
                    } else {
                        crate::builtins::enums::case_value(&object)
                    }
                }
                wsdl::EnumScalar::String => {
                    if object.ce().enum_backing == 0 {
                        vm.value_error("Non-backed enums have no default serialization");
                        Zval::Str(ZStr::empty())
                    } else {
                        crate::builtins::enums::case_value(&object)
                    }
                }
            };
            return to_wire(vm, &backing, depth, context, objects);
        }
        Zval::Obj(object) => {
            let identity = if let Some(objects) = objects {
                let handle = object.handle();
                if objects.contains_key(&handle) {
                    return Ok(SoapValue::Reference(handle.to_string()));
                }
                objects.insert(handle, object.clone());
                Some(handle.to_string())
            } else {
                None
            };
            let wrap = |value| match identity {
                Some(key) => SoapValue::Shared(key, Rc::new(value)),
                None => value,
            };
            // php_encoding.c to_xml_array: Traversable is expanded when the
            // target encode is SOAP_ENC_ARRAY / a WSDL array type. Keys go
            // through array_set_zval_key (gh22895 illegal keys → TypeError).
            if context.schema.is_some_and(wsdl::WireSchema::is_soap_array)
                && object.ce().is_subclass_of_name(b"traversable")
            {
                let Some(array) = expand_traversable_array(vm, &object) else {
                    return Err("SOAP-ERROR: Encoding: Error iterating Traversable");
                };
                return to_wire(vm, &Zval::arr(array), depth, context, objects).map(wrap);
            }
            if let Some((classmap, body)) = context.mapping
                && let Some((kind, fields)) = classmap.mapped_type(&object, body)
            {
                let class = object.ce();
                let mut values = Vec::new();
                for field in fields {
                    let name = ZStr::from(field);
                    if !class.props.contains_key(name.as_bytes())
                        && class.magic.get.is_none()
                        && !object
                            .dyn_props
                            .borrow()
                            .as_ref()
                            .is_some_and(|props| props.query_str(name.as_bytes(), |_| ()).is_some())
                    {
                        continue;
                    }
                    let value = vm.read_property(&object, &name, Some(class), true);
                    if vm.exception.is_some() {
                        return Err("SOAP-ERROR: Encoding: unable to read an object field");
                    }
                    if !value.is_undef() {
                        values.push((
                            field.to_owned(),
                            to_wire(vm, &value, depth - 1, context.field(field), objects)?,
                        ));
                    }
                }
                return Ok(wrap(SoapValue::Typed(
                    kind.to_owned(),
                    Box::new(SoapValue::Struct(values)),
                )));
            }
            // php_encoding.c to_xml_object: ZEND_HASH_FOREACH_STR_KEY_VAL_IND over
            // object properties, then zend_unmangle_property_name — private and
            // protected members are encoded under their declared local names.
            let mut fields = Vec::new();
            for (name, property) in &object.ce().props {
                if property.is_static() {
                    continue;
                }
                let value = get(&object, name);
                if !matches!(value, Zval::Undef) {
                    let name = name.to_string_lossy();
                    let member = to_wire(vm, &value, depth - 1, context.field(&name), objects)?;
                    fields.push((name, member));
                }
            }
            let dynamic = object.dyn_props.borrow().as_ref().map(|properties| {
                properties
                    .iter()
                    .filter_map(|(key, value)| {
                        if let Key::Str(name) = &*key {
                            Some((name.to_string_lossy(), value.deref()))
                        } else {
                            None
                        }
                    })
                    .collect::<Vec<_>>()
            });
            for (name, value) in dynamic.into_iter().flatten() {
                let member = to_wire(vm, &value, depth - 1, context.field(&name), objects)?;
                fields.push((name, member));
            }
            wrap(SoapValue::Struct(fields))
        }
        _ => return Err("SOAP-ERROR: Encoding: Unsupported value"),
    })
}

#[derive(Clone, Default)]
struct ClassMap(Vec<(String, ZStr)>);

fn read_classmap(value: &Zval) -> ClassMap {
    let Zval::Arr(array) = value else {
        return ClassMap::default();
    };
    ClassMap(
        array
            .iter()
            .filter_map(|(key, value)| {
                let (Key::Str(name), Zval::Str(class)) = (&*key, value.deref()) else {
                    return None;
                };
                Some((name.to_string_lossy(), class))
            })
            .collect(),
    )
}

impl ClassMap {
    fn class(&self, kind: &str) -> Option<&ZStr> {
        let local = codec::expanded_name(kind).map_or(kind, |(_, name)| name);
        self.0
            .iter()
            .find(|(name, _)| name == kind)
            .or_else(|| self.0.iter().find(|(name, _)| name == local))
            .map(|(_, class)| class)
    }

    fn mapped_type<'a>(
        &self,
        object: &ZObj,
        body: &'a wsdl::Body,
    ) -> Option<(&'a str, Vec<&'a str>)> {
        let (name, _) = self.0.iter().find(|(_, class)| {
            class
                .as_bytes()
                .eq_ignore_ascii_case(object.ce().name.as_bytes())
        })?;
        body.mapped_type(name)
    }
}

#[derive(Default)]
struct WireDecoder {
    definitions: HashMap<String, Rc<SoapValue>>,
    decoded: HashMap<String, Zval>,
    document: Option<Rc<xmloxide::Document>>,
    typemap: TypeMap,
}

impl WireDecoder {
    fn typemap(&self) -> &TypeMap {
        &self.typemap
    }

    fn new(envelope: &codec::SoapEnvelope, typemap: TypeMap) -> Self {
        let mut decoder = Self {
            document: envelope.document.clone(),
            typemap,
            ..Self::default()
        };
        for value in envelope
            .entries
            .iter()
            .map(|entry| &entry.value)
            .chain(envelope.headers.iter().map(|header| &header.value))
        {
            decoder.index(value);
        }
        if let Some(FaultDetail::Generic(detail)) = envelope
            .fault
            .as_ref()
            .and_then(|fault| fault.detail.as_ref())
        {
            decoder.index(detail);
        }
        decoder
    }

    fn index(&mut self, value: &SoapValue) {
        match value {
            SoapValue::Shared(key, value) => {
                self.definitions.insert(key.clone(), Rc::clone(value));
                self.index(value);
            }
            SoapValue::Typed(_, value)
            | SoapValue::Source(_, value)
            | SoapValue::Attributed { value, .. } => self.index(value),
            SoapValue::Var(var) => self.index(&var.value),
            SoapValue::Struct(fields) => {
                for (_, value) in fields {
                    self.index(value);
                }
            }
            SoapValue::Array(items) => {
                for item in items {
                    self.index(item);
                }
            }
            SoapValue::SparseArray(items) => {
                for (_, item) in items {
                    self.index(item);
                }
            }
            SoapValue::EncodedArray { items, .. } => {
                for item in items.iter().flatten() {
                    self.index(item);
                }
            }
            SoapValue::AnyXml(items) => {
                for (_, item) in items {
                    self.index(item);
                }
            }
            _ => {}
        }
    }

    fn decode_source(&self, vm: &mut Vm, source: &XmlSource) -> Option<Zval> {
        if vm.exception.is_some() || vm.exiting {
            return Some(Zval::Null);
        }
        let callback = [source.explicit.as_deref(), source.declared.as_deref()]
            .into_iter()
            .flatten()
            .find_map(|kind| self.typemap.find(kind)?.from_xml.as_ref())?;
        let xml = fragments::fragment(self.document.as_deref()?, source.node);
        let result = vm.call_value(callback, vec![Zval::from(xml.as_str())]);
        Some(result.unwrap_or(Zval::Null))
    }

    fn decode(&mut self, vm: &mut Vm, value: SoapValue, classmap: &ClassMap) -> Zval {
        match value {
            SoapValue::Null
            | SoapValue::LiteralNil
            | SoapValue::CallbackXml(_)
            | SoapValue::RawXml(_) => Zval::Null,
            SoapValue::AnyXml(items) => {
                // model_to_zval_any: unnamed Source dumps concatenate into one
                // string (bug30106); typed/named children are assoc keys. When
                // both appear, the dump is index 0 beside assoc entries
                // (bug73237).
                let mut result = ZArray::new();
                let mut text = String::new();
                let mut has_named = false;
                let flush_text = |vm: &mut Vm, text: &mut String, result: &mut ZArray| {
                    if text.is_empty() {
                        return;
                    }
                    let next = result.len() as i64;
                    result.set(
                        Key::Int(next),
                        Zval::Str(application_string(vm, std::mem::take(text))),
                    );
                };
                for (name, item) in items {
                    if !name.is_empty() {
                        flush_text(vm, &mut text, &mut result);
                        has_named = true;
                        let decoded = self.decode(vm, item, classmap);
                        result.set(Key::from_bytes(name.as_bytes()), decoded);
                        continue;
                    }
                    match item {
                        SoapValue::Source(source, _)
                            if source.declared.as_deref() == Some("<anyXML>") =>
                        {
                            if let Some(doc) = self.document.as_deref() {
                                text.push_str(&fragments::node_dump(doc, source.node));
                                continue;
                            }
                        }
                        other => {
                            flush_text(vm, &mut text, &mut result);
                            let decoded = self.decode(vm, other, classmap);
                            if !matches!(decoded, Zval::Null | Zval::Undef) {
                                has_named = true;
                                let next = result.len() as i64;
                                result.set(Key::Int(next), decoded);
                            }
                        }
                    }
                }
                if has_named {
                    flush_text(vm, &mut text, &mut result);
                    Zval::arr(result)
                } else {
                    Zval::Str(application_string(vm, text))
                }
            }
            SoapValue::Source(source, value) => {
                if source.declared.as_deref() == Some("<anyXML>")
                    && let Some(doc) = self.document.as_deref()
                {
                    return Zval::Str(application_string(
                        vm,
                        fragments::node_dump(doc, source.node),
                    ));
                }
                self.decode_source(vm, &source).unwrap_or_else(|| {
                    if source.raw_text {
                        with_encoding(vm, None, |vm| self.decode(vm, *value, classmap))
                    } else {
                        self.decode(vm, *value, classmap)
                    }
                })
            }
            SoapValue::Shared(key, value) => self.decode_shared(vm, key, value, classmap),
            SoapValue::Reference(key) => {
                if let Some(value) = self.decoded.get(&key) {
                    return value.clone();
                }
                let Some(value) = self.definitions.get(&key).cloned() else {
                    return Zval::Null;
                };
                // A definition reached outside its WSDL part has no inferred type.
                self.decode_shared(vm, key, value, &ClassMap::default())
            }
            SoapValue::Typed(kind, value) if is_apache_map(&kind) => {
                self.decode_apache_map(vm, *value, classmap)
            }
            SoapValue::Typed(kind, value) => match *value {
                SoapValue::Struct(fields) => {
                    // php_encoding.c to_zval_object_ex appends into existing
                    // properties only for SOAP-ENC:Struct; WSDL/classmap types
                    // use set_zval_property (replace). Defaults on mapped
                    // classes must not become array(default, decoded).
                    let append = kind == SOAP_STRUCT;
                    self.object(vm, fields, classmap, classmap.class(&kind), None, append)
                }
                value => self.decode(vm, value, classmap),
            },
            SoapValue::Attributed { value, .. } => self.decode(vm, *value, classmap),
            SoapValue::Var(var) => self.decode_soap_var(vm, var, classmap),
            SoapValue::String(value) => Zval::Str(application_string(vm, value)),
            SoapValue::Binary(value) => Zval::Str(ZStr::new(value)),
            SoapValue::Int(value) => Zval::Long(value),
            SoapValue::Float(value) => Zval::Double(value),
            SoapValue::Bool(value) => Zval::Bool(value),
            SoapValue::Array(items) => Zval::arr(ZArray::from_list(
                items
                    .into_iter()
                    .map(|item| self.decode(vm, item, classmap))
                    .collect(),
            )),
            SoapValue::SparseArray(items) => {
                let mut array = ZArray::new();
                for (index, item) in items {
                    array.set(Key::Int(index), self.decode(vm, item, classmap));
                }
                Zval::arr(array)
            }
            SoapValue::EncodedArray {
                dimensions, items, ..
            } => {
                let Some(dimensions) = dimensions else {
                    return Zval::Null;
                };
                let flat = items
                    .into_iter()
                    .map(|item| item.unwrap_or(SoapValue::Null))
                    .collect();
                self.decode(vm, arrays::rebuild(&dimensions, flat), classmap)
            }
            SoapValue::Struct(fields) => self.object(vm, fields, classmap, None, None, true),
        }
    }

    fn decode_shared(
        &mut self,
        vm: &mut Vm,
        key: String,
        value: Rc<SoapValue>,
        classmap: &ClassMap,
    ) -> Zval {
        if let Some(value) = self.decoded.get(&key) {
            return value.clone();
        }
        let (value, raw_text) = match Rc::unwrap_or_clone(value) {
            SoapValue::Source(source, value) => {
                if let Some(mapped) = self.decode_source(vm, &source) {
                    self.decoded.insert(key, mapped.clone());
                    return mapped;
                }
                (*value, source.raw_text)
            }
            value => (value, false),
        };
        let (class, payload, append) = match value {
            SoapValue::Typed(kind, value) if is_apache_map(&kind) => {
                let decoded = self.decode_apache_map(vm, *value, classmap);
                self.decoded.insert(key, decoded.clone());
                return decoded;
            }
            SoapValue::Typed(kind, value) => {
                let append = kind == SOAP_STRUCT;
                (classmap.class(&kind), *value, append)
            }
            value => (None, value, true),
        };
        let payload = match payload {
            SoapValue::Attributed { value, .. } => *value,
            value => value,
        };
        if let SoapValue::Struct(fields) = payload {
            return self.object(vm, fields, classmap, class, Some(key), append);
        }
        self.decoded.insert(key.clone(), Zval::Null);
        let decode = |vm: &mut Vm| self.decode(vm, payload, classmap);
        let value = if raw_text {
            with_encoding(vm, None, decode)
        } else {
            decode(vm)
        };
        self.decoded.insert(key, value.clone());
        value
    }

    fn decode_soap_var(&mut self, vm: &mut Vm, var: codec::WireVar, classmap: &ClassMap) -> Zval {
        // php_encoding.c guess_zval_convert: master_to_zval_int builds enc_value
        // first, then object_init_ex(SoapVar) wraps it (bug73237 object ids).
        let value = self.decode(vm, *var.value, classmap);
        let Some(class) = vm.find_class(b"SoapVar") else {
            return value;
        };
        let Some(object) = vm.instantiate(&class) else {
            return Zval::Null;
        };
        // SDL-typed SoapVars use UNKNOWN (0); see php_encoding.c soap_create_soap_var.
        put(&object, b"enc_type", Zval::Long(0));
        if !matches!(value, Zval::Null | Zval::Undef) {
            put(&object, b"enc_value", value);
        }
        if let Some(kind) = var.kind.as_deref() {
            let (ns, local) = codec::expanded_name(kind).unwrap_or(("", kind));
            put(&object, b"enc_stype", Zval::from(local));
            let ns = var.namespace.as_deref().unwrap_or(ns);
            if !ns.is_empty() {
                put(&object, b"enc_ns", Zval::from(ns));
            }
        } else if let Some(ns) = var.namespace.as_deref().filter(|ns| !ns.is_empty()) {
            put(&object, b"enc_ns", Zval::from(ns));
        }
        if let Some(name) = var.name.as_deref().filter(|name| !name.is_empty()) {
            put(&object, b"enc_name", Zval::from(name));
        }
        Zval::Obj(object)
    }

    fn decode_apache_map(&mut self, vm: &mut Vm, value: SoapValue, classmap: &ClassMap) -> Zval {
        let SoapValue::Struct(fields) = value else {
            return Zval::Null;
        };
        let mut array = ZArray::new();
        for (name, item) in fields {
            if name != "item" {
                continue;
            }
            let SoapValue::Struct(parts) = item else {
                continue;
            };
            let mut key = None;
            let mut value = None;
            for (part, part_value) in parts {
                match part.as_str() {
                    "key" => key = Some(part_value),
                    "value" => value = Some(part_value),
                    _ => {}
                }
            }
            let (Some(key), Some(value)) = (key, value) else {
                continue;
            };
            let key = match key {
                SoapValue::String(text) => Key::from_bytes(text.as_bytes()),
                SoapValue::Int(index) => Key::Int(index),
                _ => continue,
            };
            array.set(key, self.decode(vm, value, classmap));
        }
        Zval::arr(array)
    }

    fn object(
        &mut self,
        vm: &mut Vm,
        fields: Vec<(String, SoapValue)>,
        classmap: &ClassMap,
        class: Option<&ZStr>,
        identity: Option<String>,
        append_existing: bool,
    ) -> Zval {
        let class = class.and_then(|name| vm.find_class(name.as_bytes()));
        if vm.exception.is_some() {
            return Zval::Null;
        }
        let Some(class) = class.or_else(|| vm.find_class(b"stdClass")) else {
            return Zval::Null;
        };
        let Some(object) = vm.instantiate(&class) else {
            return Zval::Null;
        };
        if let Some(key) = identity {
            self.decoded.insert(key, Zval::Obj(object.clone()));
        }
        for (name, value) in fields {
            let value = self.decode(vm, value, classmap);
            if vm.exception.is_some() {
                return Zval::Null;
            }
            let name = ZStr::from(name);
            let value = if append_existing {
                // php_encoding.c to_zval_object_ex (SOAP-ENC:Struct): an existing
                // property becomes / stays an array and the value is appended
                // (segfault_assertion_props classmap defaults).
                let existing = vm.read_property(&object, &name, Some(&class), true);
                // Uninitialized / missing props read as Undef or Null — treat as
                // absent (get_zval_property → NULL).
                match existing {
                    Zval::Undef | Zval::Null => value,
                    Zval::Arr(mut items) => {
                        crate::array::ArrayHandle::make_mut(&mut items).push(value);
                        Zval::Arr(items)
                    }
                    prior => {
                        let mut items = ZArray::new();
                        items.push(prior);
                        items.push(value);
                        Zval::arr(items)
                    }
                }
            } else {
                // model_to_zval_object / set_zval_property: replace defaults.
                value
            };
            if vm
                .write_property_scoped(&object, &name, value, Some(&class), false)
                .is_none()
            {
                return Zval::Null;
            }
        }
        Zval::Obj(object)
    }
}

/// php_encoding.c to_xml_array Traversable branch: build an array via
/// `array_set_zval_key` so illegal keys raise TypeError/deprecations.
pub(super) fn expand_traversable_array(vm: &mut Vm, object: &ZObj) -> Option<ZArray> {
    let mut array = ZArray::new();
    let mut failed = false;
    vm.iterate_object(object, &mut |vm, key, value| {
        if vm.exception.is_some() {
            failed = true;
            return false;
        }
        let Some(offset) = vm.dim_to_key(&key, crate::vm::execute::DimCtx::Write) else {
            failed = true;
            return false;
        };
        array.set(offset, value);
        true
    });
    if failed || vm.exception.is_some() {
        None
    } else {
        Some(array)
    }
}

fn is_header(value: &Zval) -> bool {
    matches!(value, Zval::Obj(object) if object.ce().is_subclass_of_name(b"soapheader"))
}

/// `to_xml_datetime_ex` DateTimeInterface branch via `php_format_date_obj`.
fn format_date_object(vm: &mut Vm, object: &ZObj, kind: &str) -> Result<SoapValue, &'static str> {
    let fmt = match kind {
        "dateTime" => r"Y-m-d\TH:i:s.up",
        "time" => r"H:i:s.up",
        "date" => "Y-m-dp",
        "gYearMonth" => "Y-mp",
        "gYear" => "Yp",
        "gMonthDay" => "--m-dp",
        "gDay" => "---dp",
        "gMonth" => "--m--p",
        _ => return Err("SOAP-ERROR: Encoding: Invalid DateTimeInterface"),
    };
    let result = vm.call_method_by_name(
        &Zval::Obj(object.clone()),
        b"format",
        vec![Zval::Str(ZStr::new(fmt.as_bytes().to_vec()))],
    );
    if vm.exception.is_some() {
        return Err("SOAP-ERROR: Encoding: Invalid DateTimeInterface");
    }
    match result {
        Some(Zval::Str(text)) => Ok(SoapValue::String(text.to_string_lossy())),
        _ => Err("SOAP-ERROR: Encoding: Invalid DateTimeInterface"),
    }
}

fn header_to_wire(
    vm: &mut Vm,
    object: &ZObj,
    version: SoapVersion,
    typemap: &TypeMap,
    bindings: &[wsdl::HeaderBinding],
) -> Result<Header, String> {
    let name = string(&get(object, b"name")).ok_or("Uninitialized SoapHeader name")?;
    let namespace =
        string(&get(object, b"namespace")).ok_or("Uninitialized SoapHeader namespace")?;
    let role = match get(object, b"actor") {
        Zval::Str(role) => Some(role.to_string_lossy()),
        Zval::Long(1) if version == SoapVersion::V11 => {
            Some("http://schemas.xmlsoap.org/soap/actor/next".into())
        }
        Zval::Long(1..=3) if version == SoapVersion::V12 => {
            let role = match get(object, b"actor") {
                Zval::Long(1) => "next",
                Zval::Long(2) => "none",
                _ => "ultimateReceiver",
            };
            Some(format!("{}/role/{role}", version.ns()))
        }
        _ => None,
    };
    let binding = wsdl::HeaderBinding::find(bindings, &namespace, &name);
    let data = get(object, b"data");
    let mut value = to_wire(
        vm,
        &data,
        128,
        EncodeContext {
            mapping: None,
            schema: binding.map(|binding| binding.part.wire_schema()),
            typemap,
            literal_arrays: binding.is_none(),
            guess_map: true,
        },
        &mut None,
    )?;
    if let Some(binding) = binding
        && !data.is_null()
        && !data.is_undef()
    {
        value = if binding.encoded {
            binding.part.wrap(value, true)?
        } else {
            binding.part.to_document(value)?
        };
    }
    Ok(Header {
        name,
        namespace,
        role,
        must_understand: ops::truthy(&get(object, b"mustUnderstand")),
        encoded: binding
            .is_some_and(|binding| binding.encoded && !data.is_null() && !data.is_undef()),
        rpc_operation: false,
        value,
    })
}

fn read_stream(vm: &mut Vm, path: &[u8], context: Option<Zval>) -> Option<ZStr> {
    use crate::builtins::{fs, streams};
    let function = vm.current_function_name();
    let content = match streams::open_read_wrapped_ex(vm, path, &function, &context, false)? {
        streams::OpenedRead::Plain(mut stream) => fs::read_body(vm, &mut stream, 0, None),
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
