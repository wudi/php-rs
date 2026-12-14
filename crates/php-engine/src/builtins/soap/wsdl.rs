//! WSDL 1.1 service bindings and explicitly imported definitions.

use super::{
    SoapVersion,
    arrays::{self, ArraySize},
    codec,
};
use crate::array::ZArray;
use crate::object::{Extra, ZObj};
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};
use codec::SoapValue;
use fluent_uri::{Iri, IriRef};
use std::collections::{HashMap, HashSet};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::{rc::Rc, sync::Arc};
use xmloxide::{
    Document,
    tree::{NodeId, NodeKind},
};

#[path = "wsdl_attributes.rs"]
mod attributes;
use attributes::Profile;
#[path = "wsdl_particles.rs"]
mod particles;
use particles::{Declaration, Model, ModelKind, ParticleCatalog};

#[path = "wsdl_simple.rs"]
mod simple;
use simple::{SimpleType, SimpleTypeCatalog};

const WSDL: &str = "http://schemas.xmlsoap.org/wsdl/";
const SOAP11: &str = "http://schemas.xmlsoap.org/wsdl/soap/";
const SOAP12: &str = "http://schemas.xmlsoap.org/wsdl/soap12/";
const HTTP_TRANSPORT: &str = "http://schemas.xmlsoap.org/soap/http";
const HTTP11: &str = "http://schemas.xmlsoap.org/wsdl/http/";
const HTTP12: &str = "http://www.w3.org/2003/05/soap/bindings/HTTP/";
const XSD: &str = "http://www.w3.org/2001/XMLSchema";

#[derive(Clone)]
pub(super) struct Part {
    pub name: String,
    pub kind: Option<String>,
    /// Local name of the referenced global document element.
    pub element: Option<String>,
    pub element_namespace: Option<String>,
    /// Fields of a wrapped complex element (in schema sequence order).
    pub fields: Vec<SchemaField>,
    schema: bool,
    rpc_type: Option<String>,
    rpc_types: Arc<RpcTypes>,
}

#[derive(Clone, Copy)]
pub(super) struct WireSchema<'a> {
    types: &'a RpcTypes,
    kind: Option<&'a str>,
    fields: &'a [SchemaField],
    repeated: bool,
}

impl<'a> WireSchema<'a> {
    pub(super) fn accepts_binary(self) -> bool {
        self.kind.is_some_and(is_binary_kind)
            || matches!(
                self.kind.and_then(|kind| self.types.simple.get(kind)),
                Some(SimpleType::Primitive(kind)) if matches!(kind.as_str(), "base64Binary" | "hexBinary")
            )
    }

    pub(super) fn kind(self) -> Option<String> {
        self.kind
            .map(|kind| typemap_kind(self.types.wire_name(kind)))
    }

    pub(super) fn repeated(self) -> bool {
        self.repeated
    }

    pub(super) fn field(self, name: &str) -> Option<Self> {
        let field = self.fields.iter().find(|field| field.name == name)?;
        let kind = field.wire_type.as_deref();
        let fields = kind
            .and_then(|kind| self.types.fields.get(kind))
            .map_or(&[][..], Vec::as_slice);
        Some(Self {
            types: self.types,
            kind,
            fields,
            repeated: field.repeated(),
        })
    }

    pub(super) fn is_apache_map(self) -> bool {
        self.kind.is_some_and(|kind| {
            codec::is_apache_map(kind) || codec::is_apache_map(self.types.wire_name(kind))
        })
    }

    pub(super) fn is_soap_array(self) -> bool {
        self.kind
            .is_some_and(|kind| self.types.arrays.contains_key(kind))
    }

    pub(super) fn unresolved(self) -> bool {
        self.kind.is_none()
    }

    pub(super) fn date_kind(self) -> Option<&'a str> {
        let kind = self.kind?;
        let local = codec::expanded_name(kind)
            .map(|(_, name)| name)
            .unwrap_or(kind);
        matches!(
            local,
            "dateTime" | "time" | "date" | "gYearMonth" | "gYear" | "gMonthDay" | "gDay" | "gMonth"
        )
        .then_some(local)
    }

    /// Target for enum serialization (gh15711 / php_encoding.c
    /// get_serialization_{string,long}_from_zval). Complex / anyType keep the
    /// case object; integer kinds use the long path; other primitives use string.
    pub(super) fn enum_scalar(self) -> Option<EnumScalar> {
        if !self.fields.is_empty() || self.is_soap_array() {
            return None;
        }
        let kind = self.kind?;
        if self.types.fields.contains_key(kind) || self.types.arrays.contains_key(kind) {
            return None;
        }
        let local = self
            .types
            .simple
            .get(kind)
            .and_then(SimpleType::primitive_name)
            .unwrap_or_else(|| {
                codec::expanded_name(kind)
                    .map(|(_, name)| name)
                    .unwrap_or(kind)
            });
        if matches!(local, "anyType" | "ur-type" | "any") {
            return None;
        }
        Some(if simple::integer(local) {
            EnumScalar::Int
        } else {
            EnumScalar::String
        })
    }

    pub(super) fn item(self) -> Option<Self> {
        if self.repeated {
            return Some(Self {
                repeated: false,
                ..self
            });
        }
        let kind = self.types.arrays.get(self.kind?)?.item_kind.as_deref();
        let fields = kind
            .and_then(|kind| self.types.fields.get(kind))
            .map_or(&[][..], Vec::as_slice);
        Some(Self {
            types: self.types,
            kind,
            fields,
            repeated: false,
        })
    }
}

fn local_kind(kind: &str) -> &str {
    codec::expanded_name(kind)
        .map(|(_, name)| name)
        .unwrap_or(kind)
}

fn is_binary_kind(kind: &str) -> bool {
    matches!(local_kind(kind), "base64Binary" | "hexBinary")
}

/// XSD list builtins use to_xml_list, which never emits xsi:type (gh15711).
fn is_xsd_list_kind(kind: &str) -> bool {
    matches!(local_kind(kind), "NMTOKENS" | "IDREFS" | "ENTITIES")
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum EnumScalar {
    Int,
    String,
}

fn typemap_kind(kind: &str) -> String {
    if kind.starts_with('{') {
        kind.to_owned()
    } else {
        format!("{{{XSD}}}{kind}")
    }
}

#[derive(Clone)]
pub(super) struct SchemaField {
    pub name: String,
    pub kind: Option<String>,
    wire_type: Option<String>,
    pub min_occurs: usize,
    pub max_occurs: Option<usize>,
    pub nillable: bool,
    namespace: Option<String>,
}

#[derive(Clone)]
struct SchemaElement {
    kind: Option<String>,
    wire_type: Option<String>,
    primitive: bool,
    fields: Vec<SchemaField>,
}

impl Part {
    fn direct_binary_kind(&self) -> Option<&str> {
        self.kind
            .as_deref()
            .filter(|kind| self.schema && self.rpc_type.is_none() && is_binary_kind(kind))
    }

    pub(super) fn wire_schema(&self) -> WireSchema<'_> {
        WireSchema {
            types: &self.rpc_types,
            kind: self
                .rpc_type
                .as_deref()
                .or_else(|| self.schema.then_some(self.kind.as_deref()).flatten()),
            fields: &self.fields,
            repeated: false,
        }
    }

    pub fn wrap(&self, value: SoapValue, encoded: bool) -> Result<SoapValue, String> {
        let value = match value {
            SoapValue::Shared(key, value) => {
                return Ok(SoapValue::Shared(
                    key,
                    Rc::new(self.wrap(Rc::unwrap_or_clone(value), encoded)?),
                ));
            }
            SoapValue::Reference(_) => return Ok(value),
            SoapValue::CallbackXml(_) | SoapValue::RawXml(_) | SoapValue::AnyXml(_) => {
                return Ok(value);
            }
            SoapValue::Var(_) if self.rpc_type.is_none() => return Ok(value),
            SoapValue::Typed(kind, payload) if self.rpc_types.known(&kind) => {
                if !encoded && self.rpc_type.as_deref() == Some(kind.as_str()) {
                    return self.to_document(SoapValue::Typed(kind, payload));
                }
                return if encoded {
                    self.rpc_types.encode(&kind, *payload)
                } else if self.rpc_types.attributes.contains_key(&kind) {
                    self.to_document(SoapValue::Typed(kind, payload))
                } else {
                    Ok(SoapValue::Typed(kind, payload))
                };
            }
            value => value,
        };
        if encoded && let Some(kind) = &self.rpc_type {
            return self.rpc_types.encode(kind, value);
        }
        if !encoded && self.rpc_type.is_some() {
            return self.to_document(value);
        }
        if !self.schema {
            return Ok(value);
        }
        let Some(kind) = self.kind.as_deref() else {
            return Ok(value);
        };
        let value = match (kind, value) {
            (_, SoapValue::Null) => return Ok(SoapValue::Null),
            (kind, value) if kind == "boolean" || is_binary_kind(kind) => {
                simple::encode_primitive(local_kind(kind), value)?
            }
            ("double" | "float", codec::SoapValue::Int(value)) => {
                codec::SoapValue::Float(value as f64)
            }
            ("double" | "float", codec::SoapValue::String(value)) => {
                codec::SoapValue::Float(value.parse().unwrap_or_default())
            }
            ("int" | "long" | "integer" | "short" | "byte", codec::SoapValue::String(value)) => {
                codec::SoapValue::Int(value.parse().unwrap_or_default())
            }
            (_, value) => value,
        };
        Ok(SoapValue::Typed(kind.to_owned(), Box::new(value)))
    }
}

fn wire_type(namespace: &str, name: &str) -> String {
    if namespace == XSD {
        name.to_owned()
    } else {
        format!("{{{namespace}}}{name}")
    }
}

fn mark_anyxml_source(value: SoapValue) -> SoapValue {
    match value {
        SoapValue::Source(mut source, inner) => {
            source.declared = Some("<anyXML>".to_owned());
            SoapValue::Source(source, inner)
        }
        value => value,
    }
}

/// xsi:type kind under optional Source wrappers (model_to_zval_any Lead path).
fn typed_kind(value: &SoapValue) -> Option<String> {
    match value {
        SoapValue::Source(_, inner) | SoapValue::Attributed { value: inner, .. } => {
            typed_kind(inner)
        }
        SoapValue::Typed(kind, _) => Some(kind.clone()),
        SoapValue::Shared(_, inner) => typed_kind(inner),
        _ => None,
    }
}

#[derive(Default)]
struct RpcTypes {
    fields: std::collections::HashMap<String, Vec<SchemaField>>,
    arrays: std::collections::HashMap<String, RpcArray>,
    attributes: HashMap<String, Profile>,
    models: HashMap<String, Model>,
    inline_names: HashMap<String, String>,
    simple: HashMap<String, SimpleType>,
}

struct RpcArray {
    item_kind: Option<String>,
    item_name: Option<String>,
    size: ArraySize,
}

impl RpcTypes {
    fn known(&self, kind: &str) -> bool {
        self.fields.contains_key(kind)
            || self.simple.contains_key(kind)
            || self.arrays.contains_key(kind)
            || codec::is_apache_map(kind)
    }

    fn wire_name<'a>(&'a self, kind: &'a str) -> &'a str {
        self.inline_names.get(kind).map_or(kind, String::as_str)
    }

    fn has_anyxml(&self) -> bool {
        self.models.values().any(Model::has_any)
            || self
                .fields
                .values()
                .flatten()
                .any(|field| field.kind.as_deref() == Some("<anyXML>"))
    }

    fn has_named_type(&self, name: &str) -> bool {
        fn local_name(kind: &str) -> &str {
            codec::expanded_name(kind).map_or(kind, |(_, local)| local)
        }
        self.fields.keys().any(|kind| local_name(kind) == name)
            || self
                .inline_names
                .values()
                .any(|display| local_name(display) == name)
            || self.simple.keys().any(|kind| local_name(kind) == name)
            || self.arrays.keys().any(|kind| local_name(kind) == name)
    }

    fn profile(&self, kind: &str) -> Option<&Profile> {
        self.attributes
            .get(kind)
            .or_else(|| self.attributes.get(self.wire_name(kind)))
    }

    /// Decode a known SDL type through the document model (xs:any included).
    /// Used by typed any-children and as the payload under SoapVar.
    fn decode_known_type(
        &self,
        kind: &str,
        value: SoapValue,
        single_element_arrays: bool,
    ) -> Result<SoapValue, String> {
        let fields = self.fields.get(kind).map_or(&[][..], Vec::as_slice);
        self.decode_document_fields(fields, None, Some(kind), value, single_element_arrays)
    }

    fn decode_dynamic(
        &self,
        value: SoapValue,
        single_element_arrays: bool,
    ) -> Result<SoapValue, String> {
        Ok(match value {
            SoapValue::Source(source, value) => SoapValue::Source(
                source,
                Box::new(self.decode_dynamic(*value, single_element_arrays)?),
            ),
            SoapValue::Shared(key, value) => SoapValue::Shared(
                key,
                Rc::new(self.decode_dynamic(Rc::unwrap_or_clone(value), single_element_arrays)?),
            ),
            SoapValue::Typed(kind, value) if codec::is_apache_map(&kind) => {
                SoapValue::Typed(kind, value)
            }
            // php_encoding.c guess_zval_convert: xsi:type + sdl_type → SoapVar
            // (bug73237 records). Document model keeps xs:any leftovers.
            SoapValue::Typed(kind, value) if self.known(&kind) => {
                let decoded = self.decode_known_type(&kind, *value, single_element_arrays)?;
                let namespace = codec::expanded_name(&kind)
                    .map(|(ns, _)| ns.to_owned())
                    .filter(|ns| !ns.is_empty());
                return Ok(SoapValue::Var(codec::WireVar {
                    kind: Some(kind),
                    literal_type: true,
                    name: None,
                    namespace,
                    value: Box::new(match decoded {
                        SoapValue::Typed(_, inner) => *inner,
                        other => other,
                    }),
                }));
            }
            SoapValue::Typed(_, value) | SoapValue::Attributed { value, .. } => {
                return self.decode_dynamic(*value, single_element_arrays);
            }
            SoapValue::Struct(fields) => SoapValue::Struct(
                fields
                    .into_iter()
                    .map(|(name, value)| {
                        Ok((name, self.decode_dynamic(value, single_element_arrays)?))
                    })
                    .collect::<Result<_, String>>()?,
            ),
            SoapValue::Array(items) => SoapValue::Array(
                items
                    .into_iter()
                    .map(|value| self.decode_dynamic(value, single_element_arrays))
                    .collect::<Result<_, _>>()?,
            ),
            SoapValue::SparseArray(items) => SoapValue::SparseArray(
                items
                    .into_iter()
                    .map(|(index, value)| {
                        Ok((index, self.decode_dynamic(value, single_element_arrays)?))
                    })
                    .collect::<Result<_, String>>()?,
            ),
            value => value,
        })
    }

    fn encode(&self, kind: &str, value: SoapValue) -> Result<SoapValue, String> {
        let value = match value {
            SoapValue::CallbackXml(_) | SoapValue::RawXml(_) | SoapValue::AnyXml(_) => {
                return Ok(value);
            }
            SoapValue::Var(mut var) => {
                if let Some(kind) = var.kind.as_deref().filter(|kind| self.known(kind)) {
                    var.value = Box::new(self.encode(kind, var.value.into_payload())?);
                }
                return Ok(SoapValue::Var(var));
            }
            SoapValue::Shared(key, value) => {
                return Ok(SoapValue::Shared(
                    key,
                    Rc::new(self.encode(kind, Rc::unwrap_or_clone(value))?),
                ));
            }
            SoapValue::Reference(_) => return Ok(value),
            SoapValue::Typed(explicit, value) if self.known(&explicit) => {
                return self.encode(&explicit, *value);
            }
            value => value,
        };
        let wire = self.wire_name(kind);
        if codec::is_apache_map(kind) || codec::is_apache_map(wire) {
            return Ok(match value {
                SoapValue::Typed(kind, value) if codec::is_apache_map(&kind) => {
                    SoapValue::Typed(kind, value)
                }
                SoapValue::Struct(fields) if fields.iter().all(|(name, _)| name == "item") => {
                    SoapValue::Typed(
                        codec::APACHE_MAP.to_owned(),
                        Box::new(SoapValue::Struct(fields)),
                    )
                }
                SoapValue::Struct(fields) => {
                    codec::apache_map(fields.into_iter().map(|(name, value)| {
                        (
                            name.parse::<i64>()
                                .map(SoapValue::Int)
                                .unwrap_or_else(|_| SoapValue::String(name)),
                            value,
                        )
                    }))
                }
                value => SoapValue::Typed(codec::APACHE_MAP.to_owned(), Box::new(value)),
            });
        }
        if let Some(simple) = self.simple.get(kind) {
            let payload = simple.encode(value)?;
            // to_xml_list never calls set_ns_and_type (gh15711 NMTOKENS).
            if matches!(simple, SimpleType::List(_)) {
                return Ok(SoapValue::Typed(wire.to_owned(), Box::new(payload)));
            }
            let payload = if let Some(base) = simple.base_wire_type(&payload) {
                SoapValue::Typed(base.to_owned(), Box::new(payload))
            } else {
                payload
            };
            return Ok(SoapValue::Typed(wire.to_owned(), Box::new(payload)));
        }
        // Built-in XSD list types use to_xml_list (no set_ns_and_type). Keep a
        // Typed wrapper so the writer can omit xsi:type without guessing string.
        if is_xsd_list_kind(kind) {
            return Ok(SoapValue::Typed(
                wire.to_owned(),
                Box::new(literal_scalar(Some(local_kind(kind)), value)),
            ));
        }
        if value == SoapValue::Null && !self.fields.contains_key(kind) {
            return Ok(value);
        }
        let profile = self.profile(kind);
        let (attributes, reserved_types) = encode_attributes(profile, &value)?;
        if let Some(simple) = profile.and_then(|profile| profile.simple.as_deref()) {
            let payload = simple_content(simple, value);
            let after_type = payload != SoapValue::Null;
            return Ok(SoapValue::Typed(
                wire.to_owned(),
                Box::new(attributed(payload, attributes, after_type, reserved_types)),
            ));
        }
        let value = if let Some(array) = self.arrays.get(kind) {
            let items = match value {
                SoapValue::Null => {
                    return Ok(SoapValue::EncodedArray {
                        kind: wire.to_owned(),
                        item_kind: String::new(),
                        item_name: None,
                        dimensions: None,
                        items: Vec::new(),
                    });
                }
                SoapValue::Array(items) => items,
                SoapValue::Struct(items) => items.into_iter().map(|(_, value)| value).collect(),
                value => return Ok(SoapValue::Typed(wire.to_owned(), Box::new(value))),
            };
            let item_kind = array
                .item_kind
                .as_deref()
                .unwrap_or_else(|| codec::array_type(&items))
                .to_owned();
            let (dimensions, slots) = arrays::layout(items, &array.size)?;
            return Ok(SoapValue::EncodedArray {
                kind: wire.to_owned(),
                item_kind,
                item_name: array.item_name.clone(),
                dimensions: Some(dimensions),
                items: slots
                    .into_iter()
                    .map(|item| {
                        item.map(|value| {
                            if let Some(kind) = array.item_kind.as_deref() {
                                self.encode(kind, value)
                            } else {
                                Ok(value)
                            }
                        })
                        .transpose()
                    })
                    .collect::<Result<_, _>>()?,
            });
        } else if let Some(fields) = self.fields.get(kind).filter(|fields| !fields.is_empty())
            && matches!(value, SoapValue::Struct(_) | SoapValue::Array(_))
        {
            // php_encoding.c to_xml_object: a packed PHP array maps onto the
            // sequence — one unbounded particle takes the whole list (bug47049
            // software_list), otherwise values bind positionally by field order.
            let values = match value {
                SoapValue::Struct(values) => values,
                SoapValue::Array(items) if fields.len() == 1 && fields[0].repeated() => {
                    vec![(fields[0].name.clone(), SoapValue::Array(items))]
                }
                SoapValue::Array(items) => fields
                    .iter()
                    .zip(items)
                    .map(|(field, item)| (field.name.clone(), item))
                    .collect(),
                value => unreachable!("matched Struct|Array above: {value:?}"),
            };
            let mut output = Vec::new();
            let model = self
                .models
                .get(kind)
                .filter(|model| model.selects_branches());
            for (field, value) in selected_fields(fields, model, &values, false)? {
                let items = match value {
                    SoapValue::Array(items) if field.repeated() => items,
                    value => vec![value],
                };
                for item in items {
                    let item = match field.wire_type.as_deref() {
                        Some(kind) => self.encode(kind, item)?,
                        None => item,
                    };
                    output.push((field.name.clone(), item));
                }
            }
            SoapValue::Struct(output)
        } else if profile.is_some() && matches!(value, SoapValue::Struct(_)) {
            SoapValue::Struct(Vec::new())
        } else if kind == "anyType" {
            return Ok(value);
        } else {
            let local = local_kind(kind);
            if local == "boolean" || is_binary_kind(local) || simple::is_date_kind(local) {
                // Field wire_type may be a Clark name; encode_primitive matches local
                // XSD names (gh15711 base64Binary / hexBinary).
                simple::encode_primitive(local, value)?
            } else {
                literal_scalar(Some(local), value)
            }
        };
        Ok(SoapValue::Typed(
            wire.to_owned(),
            Box::new(attributed(
                value,
                attributes,
                profile.is_some_and(|p| p.derived),
                reserved_types,
            )),
        ))
    }

    fn decode(
        &self,
        kind: &str,
        value: SoapValue,
        single_element_arrays: bool,
    ) -> Result<SoapValue, String> {
        if codec::is_apache_map(kind) || codec::is_apache_map(self.wire_name(kind)) {
            return Ok(match value {
                SoapValue::Typed(explicit, inner) if codec::is_apache_map(&explicit) => {
                    match *inner {
                        SoapValue::Struct(fields) => codec::decode_apache_map_fields(fields)?,
                        inner => SoapValue::Typed(explicit, Box::new(inner)),
                    }
                }
                SoapValue::Struct(fields) => codec::decode_apache_map_fields(fields)?,
                value => SoapValue::Typed(codec::APACHE_MAP.to_owned(), Box::new(value)),
            });
        }
        let (kind, value) = match value {
            SoapValue::Source(mut source, value) => {
                source.declared = Some(typemap_kind(self.wire_name(kind)));
                return Ok(SoapValue::Source(
                    source,
                    Box::new(self.decode(kind, *value, single_element_arrays)?),
                ));
            }
            SoapValue::Shared(key, value) => {
                return Ok(SoapValue::Shared(
                    key,
                    Rc::new(self.decode(
                        kind,
                        Rc::unwrap_or_clone(value),
                        single_element_arrays,
                    )?),
                ));
            }
            SoapValue::Reference(_) => return Ok(value),
            SoapValue::Typed(explicit, value)
                if explicit != self.wire_name(kind) && self.known(&explicit) =>
            {
                return self.decode(&explicit, *value, single_element_arrays);
            }
            // SOAP-ENC:Struct/Array stay typed so classmap can resolve
            // type_str "Struct" (segfault_assertion_props) even when the WSDL
            // part declares a different complex type.
            SoapValue::Typed(explicit, value)
                if matches!(explicit.as_str(), codec::SOAP_STRUCT | codec::SOAP_ARRAY) =>
            {
                let decoded = self.decode(kind, *value, single_element_arrays)?;
                return Ok(match decoded {
                    SoapValue::Typed(_, inner) => SoapValue::Typed(explicit, inner),
                    inner => SoapValue::Typed(explicit, Box::new(inner)),
                });
            }
            SoapValue::Typed(_, value) => (kind, *value),
            value => (kind, value),
        };
        let (attributes, value) = separate_attributes(value);
        if let Some(simple) = self.simple.get(kind) {
            return simple.decode(value);
        }
        let profile = self.profile(kind);
        let wire = self.wire_name(kind);
        if value == SoapValue::Null && attributes.is_empty() {
            return Ok(value);
        }
        if let Some(profile) = profile
            && let Some(simple) = profile.simple.as_deref()
        {
            let mut fields = vec![("_".to_owned(), literal_scalar(Some(simple), value))];
            decode_attributes(profile, &mut fields, &attributes)?;
            return Ok(SoapValue::Typed(
                wire.to_owned(),
                Box::new(SoapValue::Struct(fields)),
            ));
        }
        if let Some(array) = self.arrays.get(kind) {
            match value {
                SoapValue::Array(_) | SoapValue::SparseArray(_) => {
                    return match array.item_kind.as_deref() {
                        Some(kind) => self.decode_array_items(
                            kind,
                            array.size.rank(),
                            value,
                            single_element_arrays,
                        ),
                        None => Ok(value),
                    };
                }
                SoapValue::Struct(fields) => {
                    let values: Vec<SoapValue> = fields.into_iter().map(|(_, v)| v).collect();
                    let values = match array.item_kind.as_deref() {
                        Some(kind) => values
                            .into_iter()
                            .map(|v| self.decode(kind, v, single_element_arrays))
                            .collect::<Result<Vec<_>, _>>()?,
                        None => values,
                    };
                    let dimensions = match &array.size {
                        ArraySize::Soap12(dimensions) => dimensions.as_slice(),
                        _ => &[],
                    };
                    return Ok(arrays::rebuild(dimensions, values));
                }
                SoapValue::String(ref text) if text.is_empty() => {
                    return Ok(SoapValue::Array(Vec::new()));
                }
                _ => {}
            }
        }
        let Some(fields) = self.fields.get(kind) else {
            return Ok(literal_scalar(Some(kind), value));
        };
        let values = match value {
            SoapValue::Struct(values) => values,
            SoapValue::String(text) if text.is_empty() => Vec::new(),
            value => return Ok(value),
        };
        let mut output: Vec<(String, Vec<SoapValue>)> = Vec::new();
        for (name, mut value) in values {
            if let Some(kind) = fields
                .iter()
                .find(|field| field.name == name)
                .and_then(|field| field.wire_type.as_deref())
            {
                value = self.decode(kind, value, single_element_arrays)?;
            }
            if let Some((_, items)) = output.iter_mut().find(|(key, _)| key == &name) {
                items.push(value);
            } else {
                output.push((name, vec![value]));
            }
        }
        let mut fields = output
            .into_iter()
            .map(|(name, values)| {
                let field = single_element_arrays
                    .then(|| fields.iter().find(|field| field.name == name))
                    .flatten();
                (name, decoded_occurrences(values, field))
            })
            .collect::<Vec<_>>();
        if let Some(profile) = profile {
            decode_attributes(profile, &mut fields, &attributes)?;
        }
        Ok(SoapValue::Typed(
            wire.to_owned(),
            Box::new(SoapValue::Struct(fields)),
        ))
    }

    fn decode_array_items(
        &self,
        kind: &str,
        rank: usize,
        value: SoapValue,
        single_element_arrays: bool,
    ) -> Result<SoapValue, String> {
        if rank == 0 {
            return self.decode(kind, value, single_element_arrays);
        }
        match value {
            SoapValue::Source(source, value) => Ok(SoapValue::Source(
                source,
                Box::new(self.decode_array_items(kind, rank, *value, single_element_arrays)?),
            )),
            SoapValue::Array(items) => items
                .into_iter()
                .map(|item| self.decode_array_items(kind, rank - 1, item, single_element_arrays))
                .collect::<Result<Vec<_>, _>>()
                .map(SoapValue::Array),
            SoapValue::SparseArray(items) => items
                .into_iter()
                .map(|(index, item)| {
                    Ok((
                        index,
                        self.decode_array_items(kind, rank - 1, item, single_element_arrays)?,
                    ))
                })
                .collect::<Result<Vec<_>, _>>()
                .map(SoapValue::SparseArray),
            value => Ok(value),
        }
    }
}

fn decoded_occurrences(mut values: Vec<SoapValue>, field: Option<&SchemaField>) -> SoapValue {
    if values.len() == 1
        && !field.is_some_and(|field| {
            field.repeated() && (!field.nillable || values[0] != SoapValue::Null)
        })
    {
        values.pop().unwrap()
    } else {
        SoapValue::Array(values)
    }
}

fn attributed(
    value: SoapValue,
    fields: Vec<(String, String)>,
    after_type: bool,
    reserved_types: Vec<String>,
) -> SoapValue {
    if fields.is_empty() && reserved_types.is_empty() {
        value
    } else {
        SoapValue::Attributed {
            fields,
            value: Box::new(value),
            after_type,
            reserved_types,
        }
    }
}

fn separate_attributes(value: SoapValue) -> (Vec<(String, String)>, SoapValue) {
    match value {
        SoapValue::Attributed { fields, value, .. } => (fields, *value),
        value => (Vec::new(), value),
    }
}

fn simple_content(kind: &str, value: SoapValue) -> SoapValue {
    let value = match value {
        SoapValue::Struct(fields) => fields
            .into_iter()
            .find(|(name, _)| name == "_")
            .map_or(SoapValue::String(String::new()), |(_, value)| value),
        value => value,
    };
    attribute_scalar(Some(kind), value)
}

fn attribute_scalar(kind: Option<&str>, value: SoapValue) -> SoapValue {
    match (kind, value) {
        (Some("boolean"), SoapValue::String(value)) => {
            SoapValue::Bool(!value.is_empty() && value != "0")
        }
        (kind, value) => literal_scalar(kind, value),
    }
}

type DocumentPart<'a> = (Option<&'a str>, &'a str, SoapValue);

type EncodedAttributes = (Vec<(String, String)>, Vec<String>);

fn encode_attributes(
    profile: Option<&Profile>,
    value: &SoapValue,
) -> Result<EncodedAttributes, String> {
    let (Some(profile), SoapValue::Struct(values)) = (profile, value) else {
        return Ok((Vec::new(), Vec::new()));
    };
    let mut output = Vec::new();
    let mut reserved = Vec::new();
    for attr in &profile.attributes {
        if let Some((_, value)) = values.iter().find(|(name, _)| name == &attr.name) {
            // Reserve classmap xsi:type namespaces before into_payload strips Typed.
            if let SoapValue::Typed(kind, _) = value
                && kind.starts_with('{')
                && !reserved.contains(kind)
            {
                reserved.push(kind.clone());
            }
            let payload = value.clone().into_payload();
            let text = match attribute_scalar(attr.kind.as_deref(), payload) {
                SoapValue::String(value) => value,
                SoapValue::Int(value) => value.to_string(),
                SoapValue::Float(value) => value.to_string(),
                SoapValue::Bool(value) => value.to_string(),
                _ => continue,
            };
            if let Some(fixed) = &attr.fixed
                && fixed != &text
            {
                return Err(fixed_attribute_error(&attr.name, fixed, &text));
            }
            output.push((attr.wire_name.clone(), text));
        }
    }
    Ok((output, reserved))
}

fn decode_attributes(
    profile: &Profile,
    fields: &mut Vec<(String, SoapValue)>,
    attributes: &[(String, String)],
) -> Result<(), String> {
    for attr in &profile.attributes {
        let value = attributes
            .iter()
            .find(|(name, _)| {
                codec::expanded_name(name).map_or(name.as_str(), |(_, local)| local) == attr.name
            })
            .map(|(_, value)| value)
            .or(attr.fixed.as_ref())
            .or(attr.default.as_ref());
        if let Some(value) = value {
            if let Some(fixed) = &attr.fixed
                && fixed != value
            {
                return Err(fixed_attribute_error(&attr.name, fixed, value));
            }
            // php_encoding.c master_to_zval for integer attributes: a non-numeric
            // lexical (bug39832 priority="high") is Violation of encoding rules,
            // not a silent zero via unwrap_or_default.
            let value = decode_attribute_scalar(attr.kind.as_deref(), value)?;
            if let Some((_, field)) = fields.iter_mut().find(|(name, _)| name == &attr.name) {
                *field = value;
            } else {
                fields.push((attr.name.clone(), value));
            }
        }
    }
    Ok(())
}

fn decode_attribute_scalar(kind: Option<&str>, text: &str) -> Result<SoapValue, String> {
    const INVALID: &str = "SOAP-ERROR: Encoding: Violation of encoding rules";
    Ok(match kind {
        Some(
            "int" | "integer" | "long" | "short" | "byte" | "unsignedInt" | "unsignedShort"
            | "unsignedByte" | "unsignedLong" | "nonPositiveInteger" | "negativeInteger"
            | "nonNegativeInteger" | "positiveInteger",
        ) => {
            let text = text.trim();
            if text.is_empty() {
                SoapValue::Null
            } else {
                text.parse()
                    .map(SoapValue::Int)
                    .or_else(|_| text.parse().map(SoapValue::Float))
                    .map_err(|_| INVALID.to_owned())?
            }
        }
        Some("float" | "double") => {
            let text = text.trim();
            if text.is_empty() {
                SoapValue::Null
            } else {
                SoapValue::Float(text.parse().map_err(|_| INVALID.to_owned())?)
            }
        }
        Some("boolean") => SoapValue::Bool(matches!(text.trim(), "1" | "true")),
        _ => literal_scalar(kind, SoapValue::String(text.to_owned())),
    })
}

fn fixed_attribute_error(name: &str, fixed: &str, value: &str) -> String {
    format!(
        "SOAP-ERROR: Encoding: Attribute '{name}' has fixed value '{fixed}' (value '{value}' is not allowed)"
    )
}

fn selected_fields<'a>(
    fields: &'a [SchemaField],
    model: Option<&Model>,
    values: &[(String, SoapValue)],
    strict: bool,
) -> Result<Vec<(&'a SchemaField, SoapValue)>, String> {
    fn lookup<'a>(values: &'a [(String, SoapValue)], name: &str) -> Option<&'a SoapValue> {
        values
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value)
    }

    #[derive(Clone, Copy, PartialEq)]
    enum Selection {
        Missing,
        Optional,
        Selected,
    }
    use Selection::*;

    fn select<'a>(
        model: &Model,
        fields: &'a [SchemaField],
        values: &[(String, SoapValue)],
        output: &mut Vec<(&'a SchemaField, SoapValue)>,
        strict: bool,
    ) -> Result<Selection, String> {
        match &model.kind {
            ModelKind::Element(index) => {
                let field = &fields[*index];
                match lookup(values, &field.name) {
                    Some(SoapValue::Null) if !field.nillable && model.optional => Ok(Selected),
                    Some(SoapValue::Null) if !field.nillable && !strict => Ok(Missing),
                    Some(value) => {
                        output.push((field, value.clone()));
                        Ok(Selected)
                    }
                    None if model.optional => Ok(Optional),
                    None if strict && field.nillable => {
                        output.push((field, SoapValue::Null));
                        Ok(Selected)
                    }
                    None if strict => Err(format!(
                        "SOAP-ERROR: Encoding: object has no '{}' property",
                        field.name
                    )),
                    None => Ok(Missing),
                }
            }
            ModelKind::Sequence(children) => {
                let mut strict = strict;
                for child in children {
                    if select(child, fields, values, output, strict && !child.optional)? == Missing
                        && (!strict || !child.optional)
                    {
                        return Ok(Missing);
                    }
                    strict = true;
                }
                Ok(Selected)
            }
            ModelKind::Choice(children) => {
                let mut optional = false;
                for child in children {
                    match select(child, fields, values, output, false)? {
                        Selected => return Ok(Selected),
                        Optional => optional = true,
                        Missing => (),
                    }
                }
                Ok(if optional { Selected } else { Missing })
            }
            ModelKind::Group(group) => {
                select(group, fields, values, output, strict && !model.optional)
            }
            ModelKind::Any => {
                // Content is encoded from the synthetic `any` property after
                // declared particles; presence is optional when minOccurs is 0.
                Ok(if model.optional { Optional } else { Selected })
            }
        }
    }

    let mut selected = Vec::new();
    if let Some(model) = model {
        select(model, fields, values, &mut selected, true)?;
    } else {
        for field in fields {
            if let Some(value) = lookup(values, &field.name) {
                selected.push((field, value.clone()));
            } else if strict && field.min_occurs != 0 {
                // php_encoding.c model_to_xml_object element miss under strict.
                return Err(format!(
                    "SOAP-ERROR: Encoding: object has no '{}' property",
                    field.name
                ));
            }
        }
    }
    Ok(selected)
}

impl SchemaField {
    fn repeated(&self) -> bool {
        self.max_occurs.is_none_or(|max| max > 1)
    }
}

fn any_required(model: Option<&Model>) -> bool {
    fn required(model: &Model) -> bool {
        match &model.kind {
            ModelKind::Any => !model.optional,
            ModelKind::Sequence(children) => children.iter().any(required),
            ModelKind::Choice(children) => !model.optional && children.iter().any(required),
            ModelKind::Group(group) => required(group),
            ModelKind::Element(_) => false,
        }
    }
    model.is_some_and(required)
}

fn literal_scalar(kind: Option<&str>, value: SoapValue) -> SoapValue {
    match (kind, value) {
        (Some("string"), SoapValue::Int(value)) => SoapValue::String(value.to_string()),
        (Some("string"), SoapValue::Bool(value)) => {
            SoapValue::String(if value { "1" } else { "" }.into())
        }
        (
            Some(
                "int" | "integer" | "long" | "short" | "byte" | "unsignedInt" | "unsignedShort"
                | "unsignedByte" | "unsignedLong",
            ),
            SoapValue::String(value),
        ) => SoapValue::Int(value.trim().parse().unwrap_or_default()),
        (
            Some(
                "int" | "integer" | "long" | "short" | "byte" | "unsignedInt" | "unsignedShort"
                | "unsignedByte" | "unsignedLong",
            ),
            SoapValue::Float(value),
        ) => SoapValue::Int(value as i64),
        (Some("float" | "double"), SoapValue::String(value)) => {
            SoapValue::Float(value.trim().parse().unwrap_or_default())
        }
        (Some("float" | "double"), SoapValue::Int(value)) => SoapValue::Float(value as f64),
        (Some("boolean"), SoapValue::String(value)) => {
            SoapValue::Bool(matches!(value.trim(), "1" | "true"))
        }
        (Some("boolean"), SoapValue::Int(value)) => SoapValue::Bool(value != 0),
        (_, value) => value,
    }
}

fn decode_literal_scalar(kind: Option<&str>, value: SoapValue) -> SoapValue {
    match (kind, value) {
        (
            Some(
                "boolean" | "int" | "integer" | "long" | "short" | "byte" | "unsignedInt"
                | "unsignedShort" | "unsignedByte" | "unsignedLong" | "float" | "double",
            ),
            SoapValue::String(text),
        ) if text.is_empty() => SoapValue::Null,
        (kind, value) => literal_scalar(kind, value),
    }
}

impl Part {
    pub(super) fn to_document(&self, value: SoapValue) -> Result<SoapValue, String> {
        self.rpc_types.encode_document_value(
            &self.fields,
            self.kind.as_deref(),
            self.rpc_type.as_deref(),
            value,
        )
    }

    fn decode_document(
        &self,
        value: SoapValue,
        single_element_arrays: bool,
    ) -> Result<SoapValue, String> {
        self.rpc_types.decode_document_fields(
            &self.fields,
            self.kind.as_deref(),
            self.rpc_type.as_deref(),
            value,
            single_element_arrays,
        )
    }
}

impl RpcTypes {
    fn encode_document_value(
        &self,
        fields: &[SchemaField],
        kind: Option<&str>,
        wire_type: Option<&str>,
        value: SoapValue,
    ) -> Result<SoapValue, String> {
        if matches!(
            value,
            SoapValue::CallbackXml(_) | SoapValue::RawXml(_) | SoapValue::AnyXml(_)
        ) {
            return Ok(value);
        }
        // php_encoding.c XSD_ANYXML / to_xml_any: string payload is raw XML text.
        if kind == Some("<anyXML>") {
            return Ok(match value {
                SoapValue::String(text) => SoapValue::RawXml(text),
                SoapValue::Var(var) => SoapValue::Var(var),
                value => value,
            });
        }
        if let SoapValue::Var(mut var) = value {
            if matches!(var.value.as_ref(), SoapValue::RawXml(_)) {
                return Ok(SoapValue::Var(var));
            }
            if let Some(kind) = var.kind.as_deref()
                && self.known(kind)
            {
                let fields = self.fields.get(kind).map_or(&[][..], Vec::as_slice);
                var.value = Box::new(self.encode_document_value(
                    fields,
                    None,
                    Some(kind),
                    var.value.into_payload(),
                )?);
                if wire_type == Some(kind) {
                    var.kind = None;
                }
            }
            return Ok(SoapValue::Var(var));
        }
        if let SoapValue::Typed(explicit, value) = value {
            let matches = wire_type.is_some_and(|kind| self.wire_name(kind) == explicit);
            let wire_type = if matches {
                wire_type
            } else {
                Some(explicit.as_str())
            };
            let fields = wire_type
                .and_then(|kind| self.fields.get(kind))
                .map_or(fields, Vec::as_slice);
            let value = self.encode_document_value(fields, kind, wire_type, *value)?;
            return Ok(if matches {
                value
            } else {
                SoapValue::Typed(explicit, Box::new(value))
            });
        }
        if let Some(simple) = wire_type.and_then(|kind| self.simple.get(kind)) {
            return simple.encode(value);
        }
        if let Some(kind) = kind.filter(|kind| *kind == "boolean" || is_binary_kind(kind))
            && value != SoapValue::Null
        {
            return simple::encode_primitive(kind, value);
        }
        let profile = wire_type.and_then(|kind| self.profile(kind));
        if value == SoapValue::Null {
            return Ok(value);
        }
        if let Some((kind, array)) =
            wire_type.and_then(|kind| self.arrays.get(kind).map(|array| (kind, array)))
        {
            return self.encode_literal_array(kind, array, value);
        }
        let (attributes, reserved_types) = encode_attributes(profile, &value)?;
        let value = if let Some(simple) = profile.and_then(|profile| profile.simple.as_deref()) {
            simple_content(simple, value)
        } else if fields.is_empty() {
            let model = wire_type.and_then(|kind| self.models.get(kind));
            if model.is_some_and(Model::has_any) {
                self.encode_document_fields(fields, model, value)?
            } else if profile.is_some() && matches!(value, SoapValue::Struct(_)) {
                SoapValue::Struct(Vec::new())
            } else {
                literal_scalar(kind, value)
            }
        } else {
            let model = wire_type
                .and_then(|kind| self.models.get(kind))
                .filter(|model| model.selects_branches());
            self.encode_document_fields(fields, model, value)?
        };
        Ok(attributed(
            value,
            attributes,
            profile.is_some_and(|profile| profile.derived),
            reserved_types,
        ))
    }

    fn encode_literal_array(
        &self,
        kind: &str,
        array: &RpcArray,
        value: SoapValue,
    ) -> Result<SoapValue, String> {
        let items = match value {
            SoapValue::Array(items) => items,
            SoapValue::Struct(items) => items.into_iter().map(|(_, value)| value).collect(),
            _ => return Ok(SoapValue::Null),
        };
        let item_kind = self
            .wire_name(
                array
                    .item_kind
                    .as_deref()
                    .unwrap_or_else(|| codec::array_type(&items)),
            )
            .to_owned();
        let item_name = array
            .item_name
            .clone()
            .unwrap_or_else(|| typemap_kind(&item_kind));
        let (dimensions, slots) = arrays::layout(items, &array.size)?;
        let items = slots
            .into_iter()
            .map(|slot| {
                slot.map(|value| {
                    let Some(kind) = array.item_kind.as_deref() else {
                        return Ok(value);
                    };
                    self.encode_document_value(
                        self.fields.get(kind).map_or(&[], Vec::as_slice),
                        (!kind.starts_with('{')).then_some(kind),
                        Some(kind),
                        value,
                    )
                })
                .transpose()
            })
            .collect::<Result<_, _>>()?;
        Ok(SoapValue::EncodedArray {
            kind: self.wire_name(kind).to_owned(),
            item_kind,
            item_name: Some(item_name),
            dimensions: Some(dimensions),
            items,
        })
    }

    fn encode_document_fields(
        &self,
        fields: &[SchemaField],
        model: Option<&Model>,
        value: SoapValue,
    ) -> Result<SoapValue, String> {
        // php_encoding.c to_xml_object: only object/array supply properties; a
        // scalar (bug73237 query("")) yields an empty element, not a fault —
        // and must not run strict selected_fields over an empty property set.
        let values = match value {
            SoapValue::Null => return Ok(SoapValue::Null),
            SoapValue::Struct(fields) => fields,
            SoapValue::Array(items) => {
                if let [field] = fields
                    && field.repeated()
                {
                    vec![(field.name.clone(), SoapValue::Array(items))]
                } else if items.is_empty() {
                    Vec::new()
                } else {
                    return Err("SOAP-ERROR: Encoding: expected a complex document value".into());
                }
            }
            _ => return Ok(SoapValue::Struct(Vec::new())),
        };
        let mut output = Vec::new();
        for (field, value) in selected_fields(fields, model, &values, true)? {
            let items = match value {
                SoapValue::Array(items) if field.repeated() => items,
                value => vec![value],
            };
            if items.len() < field.min_occurs
                || field.max_occurs.is_some_and(|max| items.len() > max)
            {
                return Err("SOAP-ERROR: Encoding: invalid document field occurrence count".into());
            }
            let name = field
                .namespace
                .as_deref()
                .filter(|ns| !ns.is_empty())
                .map_or_else(
                    || field.name.clone(),
                    |namespace| format!("{{{namespace}}}{}", field.name),
                );
            let children = field
                .wire_type
                .as_ref()
                .and_then(|kind| self.fields.get(kind));
            for value in items {
                let value = if value == SoapValue::Null && field.nillable {
                    SoapValue::LiteralNil
                } else {
                    self.encode_document_value(
                        children.map_or(&[], Vec::as_slice),
                        field.kind.as_deref(),
                        field.wire_type.as_deref(),
                        value,
                    )?
                };
                output.push((name.clone(), value));
            }
        }
        if model.is_some_and(Model::has_any) {
            match values.iter().find(|(name, _)| name == "any") {
                Some((_, any)) => output.extend(self.encode_any_property(any.clone())?),
                None if any_required(model) => {
                    return Err("SOAP-ERROR: Encoding: object has no 'any' property".into());
                }
                None => {}
            }
        }
        Ok(SoapValue::Struct(output))
    }

    fn encode_any_property(&self, value: SoapValue) -> Result<Vec<(String, SoapValue)>, String> {
        match value {
            SoapValue::Var(var) => Ok(vec![(String::new(), SoapValue::Var(var))]),
            SoapValue::String(text) | SoapValue::RawXml(text) => {
                Ok(vec![(String::new(), SoapValue::RawXml(text))])
            }
            SoapValue::Typed(kind, value) if codec::is_apache_map(&kind) => {
                self.encode_any_property(*value)
            }
            SoapValue::Struct(fields)
                if fields
                    .iter()
                    .all(|(name, item)| name == "item" && matches!(item, SoapValue::Struct(_))) =>
            {
                let mut output = Vec::new();
                for (_, item) in fields {
                    let SoapValue::Struct(parts) = item else {
                        continue;
                    };
                    let mut key = None;
                    let mut entry = None;
                    for (name, value) in parts {
                        match name.as_str() {
                            "key" => key = Some(value),
                            "value" => entry = Some(value),
                            _ => {}
                        }
                    }
                    let Some(SoapValue::String(name)) = key else {
                        continue;
                    };
                    let Some(entry) = entry else {
                        continue;
                    };
                    let entry = self.encode_document_value(&[], None, None, entry)?;
                    output.push((name, entry));
                }
                Ok(output)
            }
            SoapValue::Struct(fields) => {
                let mut output = Vec::new();
                for (name, value) in fields {
                    let value = self.encode_document_value(&[], None, None, value)?;
                    output.push((name, value));
                }
                Ok(output)
            }
            SoapValue::Array(items) => {
                let mut output = Vec::new();
                for item in items {
                    output.extend(self.encode_any_property(item)?);
                }
                Ok(output)
            }
            value => Ok(vec![(String::new(), value)]),
        }
    }

    fn decode_document_fields(
        &self,
        fields: &[SchemaField],
        kind: Option<&str>,
        wire_type: Option<&str>,
        value: SoapValue,
        single_element_arrays: bool,
    ) -> Result<SoapValue, String> {
        let value = match value {
            SoapValue::Source(mut source, value) => {
                source.declared = wire_type
                    .map(|kind| typemap_kind(self.wire_name(kind)))
                    .or_else(|| kind.map(typemap_kind));
                let kind = kind.filter(|kind| !is_binary_kind(kind) || source.explicit.is_none());
                return Ok(SoapValue::Source(
                    source,
                    Box::new(self.decode_document_fields(
                        fields,
                        kind,
                        wire_type,
                        *value,
                        single_element_arrays,
                    )?),
                ));
            }
            SoapValue::Shared(key, value) => {
                let value = self.decode_document_fields(
                    fields,
                    kind,
                    wire_type,
                    Rc::unwrap_or_clone(value),
                    single_element_arrays,
                )?;
                return Ok(SoapValue::Shared(key, Rc::new(value)));
            }
            SoapValue::Reference(_) => return Ok(value),
            SoapValue::Typed(explicit, value) if codec::is_apache_map(&explicit) => {
                return Ok(SoapValue::Typed(explicit, value));
            }
            // php_encoding.c: anyType / untyped element with xsi:type → SoapVar
            // so the response can re-emit xsi:type (r4_groupI_xsd_028w).
            SoapValue::Typed(explicit, value)
                if self.known(&explicit)
                    && !wire_type.is_some_and(|kind| self.wire_name(kind) == explicit)
                    && {
                        let any = |kind: &str| {
                            matches!(
                                codec::expanded_name(kind)
                                    .map(|(_, local)| local)
                                    .unwrap_or(kind),
                                "anyType" | "ur-type"
                            )
                        };
                        kind.is_some_and(any) || (kind.is_none() && wire_type.is_none_or(any))
                    } =>
            {
                let fields = self.fields.get(&explicit).map_or(&[][..], Vec::as_slice);
                let decoded = self.decode_document_fields(
                    fields,
                    None,
                    Some(&explicit),
                    *value,
                    single_element_arrays,
                )?;
                let namespace = codec::expanded_name(&explicit)
                    .map(|(ns, _)| ns.to_owned())
                    .filter(|ns| !ns.is_empty());
                return Ok(SoapValue::Var(codec::WireVar {
                    kind: Some(explicit),
                    literal_type: true,
                    name: None,
                    namespace,
                    value: Box::new(match decoded {
                        SoapValue::Typed(_, inner) => *inner,
                        other => other,
                    }),
                }));
            }
            SoapValue::Typed(explicit, value)
                if !wire_type.is_some_and(|kind| self.wire_name(kind) == explicit)
                    && self.known(&explicit) =>
            {
                let fields = self.fields.get(&explicit).map_or(&[][..], Vec::as_slice);
                return self.decode_document_fields(
                    fields,
                    None,
                    Some(&explicit),
                    *value,
                    single_element_arrays,
                );
            }
            SoapValue::Typed(_, value) => *value,
            value => value,
        };
        let (attributes, value) = separate_attributes(value);
        if let Some(simple) = wire_type.and_then(|kind| self.simple.get(kind)) {
            return simple.decode(value);
        }
        if let Some(kind) = kind.filter(|kind| is_binary_kind(kind)) {
            return decode_binary(kind, value);
        }
        let profile = wire_type.and_then(|kind| self.profile(kind));
        if value == SoapValue::Null && attributes.is_empty() {
            return Ok(value);
        }
        if let Some(array) = wire_type.and_then(|kind| self.arrays.get(kind)) {
            let values = match value {
                SoapValue::Struct(fields) => fields.into_iter().map(|(_, value)| value).collect(),
                SoapValue::String(value) if value.is_empty() => Vec::new(),
                SoapValue::Array(_) | SoapValue::SparseArray(_) => {
                    return match array.item_kind.as_deref() {
                        Some(kind) => self.decode_array_items(
                            kind,
                            array.size.rank(),
                            value,
                            single_element_arrays,
                        ),
                        None => Ok(value),
                    };
                }
                value => return Ok(value),
            };
            let values = match array.item_kind.as_deref() {
                Some(kind) => values
                    .into_iter()
                    .map(|value| {
                        self.decode_document_fields(
                            self.fields.get(kind).map_or(&[], Vec::as_slice),
                            (!kind.starts_with('{')).then_some(kind),
                            Some(kind),
                            value,
                            single_element_arrays,
                        )
                    })
                    .collect::<Result<_, _>>()?,
                None => values,
            };
            let dimensions = match &array.size {
                ArraySize::Soap12(dimensions) => dimensions.as_slice(),
                _ => &[],
            };
            return Ok(arrays::rebuild(dimensions, values));
        }
        if let (Some(kind), Some(profile)) = (wire_type, profile)
            && let Some(simple) = profile.simple.as_deref()
        {
            let mut fields = vec![("_".to_owned(), literal_scalar(Some(simple), value))];
            decode_attributes(profile, &mut fields, &attributes)?;
            return Ok(SoapValue::Typed(
                self.wire_name(kind).to_owned(),
                Box::new(SoapValue::Struct(fields)),
            ));
        }
        let values = match value {
            SoapValue::Struct(fields) => fields,
            SoapValue::String(value)
                if value.is_empty()
                    && (!fields.is_empty()
                        || wire_type.is_some_and(|kind| self.fields.contains_key(kind))) =>
            {
                Vec::new()
            }
            value => return Ok(decode_literal_scalar(kind, value)),
        };
        let has_any = wire_type
            .and_then(|kind| self.models.get(kind))
            .is_some_and(Model::has_any);
        let mut decoded: Vec<(String, Vec<SoapValue>)> = Vec::new();
        let mut any_entries: Vec<(SoapValue, SoapValue)> = Vec::new();
        let mut any_xml: Vec<(String, SoapValue)> = Vec::new();
        for (name, value) in values {
            let field = fields.iter().find(|field| field.name == name);
            let value = match field {
                Some(field) if field.kind.as_deref() == Some("<anyXML>") => {
                    // php_encoding.c to_zval_any: keep the node so WireDecoder can
                    // xmlNodeDump it to a string (bug30106 schema/any).
                    mark_anyxml_source(value)
                }
                Some(field) => {
                    let children = field
                        .wire_type
                        .as_ref()
                        .and_then(|kind| self.fields.get(kind))
                        .map_or(&[][..], Vec::as_slice);
                    self.decode_document_fields(
                        children,
                        field.kind.as_deref(),
                        field.wire_type.as_deref(),
                        value,
                        single_element_arrays,
                    )?
                }
                None if has_any => {
                    // model_to_zval_any / to_zval_any:
                    // - named SDL elements → assoc entry via element's encode (any.phpt)
                    // - xsi:type of a known SDL type → assoc object, no SoapVar (bug73237 Lead)
                    // - otherwise → xmlNodeDump concat string (bug30106)
                    let items = match value {
                        SoapValue::Array(items) => items,
                        value => vec![value],
                    };
                    for item in items {
                        let typed = typed_kind(&item).filter(|kind| self.known(kind));
                        if self.has_named_type(&name) {
                            let decoded = if let Some(kind) = typed.as_deref() {
                                self.decode_known_type(kind, item, single_element_arrays)?
                            } else {
                                self.decode_dynamic(item, single_element_arrays)?
                            };
                            any_entries.push((SoapValue::String(name.clone()), decoded));
                        } else if let Some(kind) = typed {
                            let decoded =
                                self.decode_known_type(&kind, item, single_element_arrays)?;
                            any_entries.push((SoapValue::String(name.clone()), decoded));
                        } else {
                            any_xml.push((String::new(), mark_anyxml_source(item)));
                        }
                    }
                    continue;
                }
                None => self.decode_dynamic(value, single_element_arrays)?,
            };
            if let Some((_, values)) = decoded.iter_mut().find(|(field, _)| field == &name) {
                values.push(value);
            } else {
                decoded.push((name, vec![value]));
            }
        }
        if !fields.is_empty() {
            decoded.sort_by_key(|(name, _)| {
                fields
                    .iter()
                    .position(|field| field.name == *name)
                    .unwrap_or(usize::MAX)
            });
        }
        let mut values = decoded
            .into_iter()
            .map(|(name, values)| {
                let field = single_element_arrays
                    .then(|| fields.iter().find(|field| field.name == name))
                    .flatten();
                (name, decoded_occurrences(values, field))
            })
            .collect::<Vec<_>>();
        if !any_entries.is_empty() || !any_xml.is_empty() {
            // model_to_zval_any builds one `any` array: xmlNodeDump strings at
            // numeric indexes, typed/named children as assoc keys (bug73237).
            let mut items = any_xml;
            for (key, value) in any_entries {
                let name = match key {
                    SoapValue::String(name) => name,
                    other => {
                        // Fallback for non-string keys (should not happen here).
                        items.push((String::new(), other));
                        continue;
                    }
                };
                items.push((name, value));
            }
            values.push(("any".to_owned(), SoapValue::AnyXml(items)));
        }
        if let Some(profile) = profile {
            decode_attributes(profile, &mut values, &attributes)?;
        }
        let value = SoapValue::Struct(values);
        Ok(
            match wire_type
                .map(|kind| self.wire_name(kind))
                .filter(|kind| kind.starts_with('{'))
            {
                Some(kind) => SoapValue::Typed(kind.to_owned(), Box::new(value)),
                None => value,
            },
        )
    }
}

#[derive(Clone)]
pub(super) struct Body {
    pub namespace: String,
    pub encoded: bool,
    pub parts: Vec<Part>,
}

pub(super) const MISSING_RPC_PARAMETER: &str = "Error cannot find parameter";

impl Body {
    pub fn has_direct_binary_parts(&self) -> bool {
        self.parts
            .iter()
            .any(|part| part.direct_binary_kind().is_some())
    }

    /// Responses with XSD_ANYXML fields / xs:any need the parse tree retained
    /// so to_zval_any can xmlNodeDump the original nodes (bug30106).
    pub fn needs_xml_sources(&self) -> bool {
        self.parts.iter().any(|part| part.rpc_types.has_anyxml())
    }

    pub fn decode_rpc_request(
        &self,
        mut values: Vec<(Option<String>, SoapValue)>,
        single_element_arrays: bool,
    ) -> Result<Vec<SoapValue>, String> {
        if self.parts.is_empty() {
            return Ok(Vec::new());
        }
        if values.iter().any(|(name, _)| {
            name.as_deref()
                .is_some_and(|name| self.parts.iter().any(|part| part.name == name))
        }) {
            values = self
                .parts
                .iter()
                .map(|part| {
                    let value = values
                        .iter()
                        .position(|(name, _)| name.as_deref() == Some(&part.name))
                        .map(|index| std::mem::replace(&mut values[index].1, SoapValue::Null))
                        .unwrap_or(SoapValue::Null);
                    (Some(part.name.clone()), value)
                })
                .collect();
        } else if values.len() > self.parts.len() {
            return Err(MISSING_RPC_PARAMETER.into());
        }
        self.decode_rpc(values, single_element_arrays)
            .map(|values| values.into_iter().map(|(_, value)| value).collect())
    }

    pub fn decode_dynamic(
        &self,
        value: SoapValue,
        single_element_arrays: bool,
    ) -> Result<SoapValue, String> {
        match self.parts.first() {
            Some(part) => part.rpc_types.decode_dynamic(value, single_element_arrays),
            None => Ok(value),
        }
    }

    pub(super) fn mapped_type(&self, name: &str) -> Option<(&str, Vec<&str>)> {
        let rpc_types = &self.parts.first()?.rpc_types;
        let types = &rpc_types.fields;
        let (kind, fields) = types.get_key_value(name).or_else(|| {
            if name.starts_with('{') {
                return None;
            }
            let qualified = wire_type(&self.namespace, name);
            types.get_key_value(&qualified).or_else(|| {
                types
                    .iter()
                    .filter(|(kind, _)| {
                        codec::expanded_name(kind).is_some_and(|(_, local)| local == name)
                    })
                    .min_by_key(|(kind, _)| *kind)
            })
        })?;
        let mut names: Vec<_> = fields.iter().map(|field| field.name.as_str()).collect();
        if let Some(profile) = rpc_types.attributes.get(kind) {
            if profile.simple.is_some() {
                names.push("_");
            }
            for attribute in &profile.attributes {
                if !names.contains(&attribute.name.as_str()) {
                    names.push(&attribute.name);
                }
            }
        }
        Some((kind, names))
    }

    pub fn decode_rpc(
        &self,
        values: Vec<(Option<String>, SoapValue)>,
        single_element_arrays: bool,
    ) -> Result<Vec<(Option<String>, SoapValue)>, String> {
        values
            .into_iter()
            .enumerate()
            .map(|(index, (name, mut value))| {
                let part = name
                    .as_deref()
                    .and_then(|name| self.parts.iter().find(|part| part.name == name))
                    .or_else(|| self.parts.get(index));
                if let SoapValue::Source(source, _) = &mut value
                    && let Some(part) = part
                {
                    source.declared = part.wire_schema().kind();
                }
                if let Some(kind) = part.and_then(Part::direct_binary_kind) {
                    value = decode_binary(kind, value)?;
                }
                if !self.encoded
                    && let Some(part) = part.filter(|part| part.rpc_type.is_some())
                {
                    return Ok((name, part.decode_document(value, single_element_arrays)?));
                }
                let value = match part
                    .and_then(|part| part.rpc_type.as_deref().map(|kind| (part, kind)))
                {
                    Some((part, kind)) => part.rpc_types.decode(kind, value, single_element_arrays),
                    None => self.decode_dynamic(value, single_element_arrays),
                }?;
                Ok((name, value))
            })
            .collect()
    }

    pub fn rpc_response(
        &self,
        value: SoapValue,
    ) -> Result<Vec<(Option<String>, SoapValue)>, String> {
        let mut values = if self.parts.len() == 1 {
            vec![(None, value)]
        } else {
            match value.into_payload() {
                SoapValue::Array(values) => values.into_iter().map(|value| (None, value)).collect(),
                SoapValue::Struct(values) => values
                    .into_iter()
                    .map(|(name, value)| (Some(name), value))
                    .collect(),
                _ => Vec::new(),
            }
        };
        self.parts
            .iter()
            .filter_map(|part| {
                let index = values
                    .iter()
                    .position(|(name, _)| name.as_deref() == Some(&part.name))
                    .or_else(|| values.iter().position(|(name, _)| name.is_none()))?;
                let (_, value) = values.remove(index);
                Some(
                    part.wrap(value, self.encoded)
                        .map(|value| (Some(part.name.clone()), value)),
                )
            })
            .collect()
    }

    fn document_name<'a>(&'a self, part: &'a Part) -> (Option<&'a str>, &'a str) {
        match part.element.as_deref() {
            Some(element) => (
                Some(part.element_namespace.as_deref().unwrap_or(&self.namespace))
                    .filter(|namespace| !namespace.is_empty()),
                element,
            ),
            None => (None, &part.name),
        }
    }

    pub fn encode_document(
        &self,
        version: SoapVersion,
        value: SoapValue,
        headers: &[codec::Header],
        response: bool,
    ) -> Result<String, String> {
        Ok(codec::encode_document(
            version,
            &self.document_parts(value)?,
            headers,
            response,
        )?)
    }

    pub fn document_parts(&self, value: SoapValue) -> Result<Vec<DocumentPart<'_>>, String> {
        let values = match self.parts.as_slice() {
            [] => Vec::new(),
            [part] => vec![(part, value)],
            parts => match value {
                SoapValue::Struct(values) => values
                    .into_iter()
                    .filter_map(|(name, value)| {
                        parts
                            .iter()
                            .find(|part| part.name == name)
                            .map(|part| (part, value))
                    })
                    .collect(),
                SoapValue::Array(values) => parts.iter().zip(values).collect(),
                _ => Vec::new(),
            },
        };
        values
            .into_iter()
            .map(|(part, value)| {
                let (namespace, name) = self.document_name(part);
                Ok((namespace, name, part.to_document(value)?))
            })
            .collect()
    }

    pub fn decode_document(
        &self,
        mut entries: Vec<codec::BodyElement>,
        single_element_arrays: bool,
    ) -> Result<Vec<(String, SoapValue)>, String> {
        self.parts
            .iter()
            .map(|part| {
                let (namespace, name) = self.document_name(part);
                let exact = entries.iter().position(|entry| {
                    entry.name == name && entry.namespace.as_deref() == namespace
                });
                let index = exact.or_else(|| entries.iter().position(|entry| entry.name == name));
                let value = index.map_or(Ok(SoapValue::Null), |index| {
                    part.decode_document(entries.remove(index).value, single_element_arrays)
                })?;
                Ok((part.name.clone(), value))
            })
            .collect()
    }

    pub fn decode_document_request(
        &self,
        mut entries: Vec<codec::BodyElement>,
        single_element_arrays: bool,
    ) -> Result<Vec<SoapValue>, String> {
        // Empty messages can use a function-name element with no parameters.
        if self.parts.is_empty() {
            return Ok(Vec::new());
        }
        if self
            .parts
            .iter()
            .any(|part| entries.iter().any(|entry| entry.name == part.name))
        {
            return self
                .parts
                .iter()
                .map(|part| {
                    entries
                        .iter()
                        .position(|entry| entry.name == part.name)
                        .map_or(Ok(SoapValue::Null), |index| {
                            part.decode_document(entries.remove(index).value, single_element_arrays)
                        })
                })
                .collect();
        }
        self.parts
            .iter()
            .zip(entries)
            .map(|(part, entry)| part.decode_document(entry.value, single_element_arrays))
            .collect()
    }
}

fn decode_binary(kind: &str, value: SoapValue) -> Result<SoapValue, String> {
    match value {
        SoapValue::String(text) => codec::decode_scalar(Some(kind), text),
        SoapValue::Source(source, value) if source.explicit.is_none() => Ok(SoapValue::Source(
            source,
            Box::new(decode_binary(kind, *value)?),
        )),
        SoapValue::Shared(key, value) => Ok(SoapValue::Shared(
            key,
            Rc::new(decode_binary(kind, Rc::unwrap_or_clone(value))?),
        )),
        value => Ok(value),
    }
}

#[derive(Clone)]
pub(super) struct FaultBinding {
    pub name: String,
    pub namespace: Option<String>,
    pub encoded: bool,
    pub parts: Vec<Part>,
}

#[derive(Clone)]
pub(super) struct HeaderBinding {
    pub part: Part,
    pub namespace: String,
    pub encoded: bool,
    pub faults: Vec<HeaderBinding>,
}

impl HeaderBinding {
    pub fn find<'a>(bindings: &'a [Self], namespace: &str, name: &str) -> Option<&'a Self> {
        bindings.iter().find(|binding| {
            binding.namespace == namespace
                && binding
                    .part
                    .element
                    .as_deref()
                    .unwrap_or(&binding.part.name)
                    == name
        })
    }

    pub fn decode(
        &self,
        value: SoapValue,
        single_element_arrays: bool,
    ) -> Result<SoapValue, String> {
        if self.encoded
            && let Some(kind) = self.part.rpc_type.as_deref()
        {
            self.part
                .rpc_types
                .decode(kind, value, single_element_arrays)
        } else {
            self.part.decode_document(value, single_element_arrays)
        }
    }
}

#[derive(Clone)]
pub(super) struct Operation {
    pub name: String,
    pub action: String,
    pub location: String,
    pub input: Body,
    pub output: Option<Body>,
    pub input_headers: Vec<HeaderBinding>,
    pub output_headers: Vec<HeaderBinding>,
    faults: Vec<FaultBinding>,
    pub rpc: bool,
}

impl Operation {
    pub(super) fn fault(&self, name: Option<&str>) -> Option<&FaultBinding> {
        match name {
            Some(name) => self.faults.iter().find(|fault| fault.name == name),
            None => match self.faults.as_slice() {
                [fault] => Some(fault),
                _ => None,
            },
        }
    }
}

#[derive(Clone)]
pub(super) struct Wsdl {
    pub location: String,
    operations: Vec<Operation>,
    types: Vec<String>,
}

crate::native_leaf!(
    Wsdl,
    Wsdl {
        location: _,
        operations: _,
        types: _
    }
);

impl Wsdl {
    pub fn has_direct_binary_input(&self) -> bool {
        self.operations
            .iter()
            .any(|operation| operation.input.has_direct_binary_parts())
    }

    /// Any input Body with xs:any / XSD_ANYXML needs xml sources on decode
    /// (r4_groupI_xsd_029w echoAnyElement).
    pub fn has_anyxml_input(&self) -> bool {
        self.operations
            .iter()
            .any(|operation| operation.input.needs_xml_sources())
    }

    pub fn operation(&self, name: &str) -> Option<&Operation> {
        self.operations
            .iter()
            .find(|op| op.name.eq_ignore_ascii_case(name))
    }

    pub fn request_operation(
        &self,
        entries: &[codec::BodyElement],
        action: Option<&str>,
    ) -> Option<&Operation> {
        if let Some(action) = action
            .map(|action| {
                action
                    .strip_prefix('"')
                    .and_then(|a| a.strip_suffix('"'))
                    .unwrap_or(action)
            })
            .filter(|action| !action.is_empty())
            && let Some(operation) = self
                .operations
                .iter()
                .find(|operation| operation.action == action)
        {
            return Some(operation);
        }
        let Some(first) = entries.first() else {
            return self
                .operations
                .iter()
                .find(|op| !op.rpc && op.input.parts.is_empty());
        };
        self.operation(&first.name)
            .filter(|op| op.rpc || op.input.parts.is_empty() && entries.len() == 1)
            .or_else(|| {
                self.operations.iter().find(|op| {
                    !op.rpc
                        && !op.input.parts.is_empty()
                        && entries.len() >= op.input.parts.len()
                        && op.input.parts.iter().zip(entries).all(|(part, entry)| {
                            let (namespace, name) = op.input.document_name(part);
                            name == entry.name
                                && (part.element.is_none()
                                    || namespace == entry.namespace.as_deref())
                        })
                })
            })
    }

    pub fn types(&self) -> Zval {
        Zval::arr(ZArray::from_list(
            self.types
                .iter()
                .map(|entry| Zval::from(entry.as_str()))
                .collect(),
        ))
    }

    pub fn functions(&self) -> Zval {
        let functions = self
            .operations
            .iter()
            .map(|operation| {
                let output = operation
                    .output
                    .as_ref()
                    .map_or(&[][..], |body| &body.parts);
                let kind = match output {
                    [] => "void".to_owned(),
                    [part] => part.kind.as_deref().unwrap_or("UNKNOWN").to_owned(),
                    parts => format!("list({})", signature_parts(parts)),
                };
                let arguments = signature_parts(&operation.input.parts);
                Zval::Str(ZStr::from(format!(
                    "{kind} {}({arguments})",
                    operation.name
                )))
            })
            .collect();
        Zval::arr(ZArray::from_list(functions))
    }
}

fn signature_parts(parts: &[Part]) -> String {
    parts
        .iter()
        .map(|part| {
            format!(
                "{} ${}",
                part.kind.as_deref().unwrap_or("UNKNOWN"),
                part.name
            )
        })
        .collect::<Vec<_>>()
        .join(", ")
}

pub(super) fn install(vm: &mut Vm, client: &ZObj, wsdl: Wsdl) {
    if let Some(class) = vm.find_class(b"Soap\\Sdl") {
        let object = vm.instantiate_raw(&class);
        *object.extra.borrow_mut() = Extra::Native(Box::new(wsdl));
        super::put(client, b"sdl", Zval::Obj(object));
    }
}

pub(super) fn client_wsdl<T>(client: &ZObj, read: impl FnOnce(&mut Wsdl) -> T) -> Option<T> {
    if let Zval::Obj(sdl) = super::get(client, b"sdl") {
        sdl.native(read)
    } else {
        None
    }
}

pub(super) fn load(vm: &mut Vm, location: &ZStr) -> Result<Wsdl, String> {
    let mut definitions = Vec::new();
    let mut visited = HashSet::new();
    load_definition(
        vm,
        location,
        SchemaLoad::Open,
        &mut definitions,
        &mut visited,
        0,
    )?;
    // Semantic WSDL/schema errors stay as PHP reports them. Only XML load
    // failures from load_definition use "Couldn't load from".
    parse(&definitions)
}

/// How a nested schema document was referenced (`php_schema.c schema_load_file`).
enum SchemaLoad {
    /// Top-level WSDL/schema or `wsdl:import`.
    Open,
    /// `xs:include` — optional enclosing targetNamespace.
    Include(Option<String>),
    /// `xs:import` — optional `namespace` attribute to validate against.
    Import(Option<String>),
}

pub(super) fn describe_load_error(error: &str) -> String {
    if error.starts_with("Parsing Schema:") || error.starts_with("SOAP-ERROR:") {
        if error.starts_with("SOAP-ERROR:") {
            error.to_owned()
        } else {
            format!("SOAP-ERROR: {error}")
        }
    } else {
        format!("SOAP-ERROR: Parsing WSDL: {error}")
    }
}

struct Definition {
    doc: Document,
    root: NodeId,
    inherited_namespace: Option<String>,
}

impl Definition {
    fn namespace(&self) -> &str {
        self.doc
            .attribute(self.root, "targetNamespace")
            .or(self.inherited_namespace.as_deref())
            .unwrap_or("")
    }

    fn is_schema(&self) -> bool {
        self.doc.node_namespace(self.root) == Some(XSD)
    }

    fn schemas(&self) -> Vec<NodeId> {
        if self.is_schema() {
            return vec![self.root];
        }
        child_nodes(&self.doc, self.root, WSDL, "types")
            .flat_map(|types| child_nodes(&self.doc, types, XSD, "schema"))
            .collect()
    }
}

fn import_location(base: &str, location: &str) -> String {
    if Iri::parse(location).is_ok() {
        return location.to_owned();
    }
    if let Ok(base) = Iri::parse(base)
        && let Ok(location) = IriRef::parse(location)
        && let Ok(resolved) = location.resolve_against(&base)
    {
        return resolved.as_str().to_owned();
    }
    let base_directory = if base.ends_with('/') {
        Path::new(base)
    } else {
        Path::new(base).parent().unwrap_or_else(|| Path::new(""))
    };
    base_directory.join(location).to_string_lossy().into_owned()
}

fn import_base(doc: &Document, node: NodeId, location: &str) -> String {
    let mut bases = Vec::new();
    let mut ancestor = Some(node);
    while let Some(node) = ancestor {
        if let Some(base) = doc
            .attributes(node)
            .iter()
            .find(|attr| attr.prefix.as_deref() == Some("xml") && attr.name == "base")
        {
            bases.push(base.value.as_str());
        }
        ancestor = doc.node(node).parent;
    }
    bases
        .into_iter()
        .rev()
        .fold(location.to_owned(), |base, relative| {
            import_location(&base, relative)
        })
}

fn load_definition(
    vm: &mut Vm,
    location: &[u8],
    mode: SchemaLoad,
    definitions: &mut Vec<Definition>,
    visited: &mut HashSet<Vec<u8>>,
    depth: usize,
) -> Result<(), String> {
    let display = String::from_utf8_lossy(location);
    let key = if let Ok(uri) = Iri::parse(display.as_ref()) {
        uri.normalize().as_str().as_bytes().to_vec()
    } else {
        let path = crate::builtins::fs::abs_path(vm, location);
        let source = Path::new(std::ffi::OsStr::from_bytes(&path));
        let mut normalized = std::path::PathBuf::new();
        for component in source.components() {
            if component == std::path::Component::ParentDir {
                normalized.pop();
            } else {
                normalized.push(component);
            }
        }
        normalized.into_os_string().into_encoded_bytes()
    };
    if !visited.insert(key) {
        return Ok(());
    }
    if depth >= 64 {
        return Err("WSDL import depth exceeded".to_owned());
    }
    let invalid = |error: &str| format!("Couldn't load from '{display}' : {error}");
    let source = super::read_stream(vm, location, None)
        .ok_or_else(|| invalid(&format!("failed to load external entity \"{display}\"\n")))?;
    // php_sdl.c: soap_xmlParseFile failure reports xmlGetLastError()->message after
    // " : "; when libxml leaves no xmlError the message has no suffix (libxml2 2.13
    // nesting rejection). xmloxide cannot reproduce libxml's wording, so on failure
    // re-parse with libxml solely for the error text (bug44811).
    let doc = match codec::parse_wsdl_xml(&source) {
        Ok(doc) => doc,
        Err(_) => {
            // soap.c error handler would turn libxml callbacks into
            // "Warning: SoapClient::__construct(): …"; the probe is quiet and
            // only supplies xmlGetLastError text (bug44811).
            let previous_handler = vm.ext.soap_error_handler;
            vm.ext.soap_error_handler = false;
            let message = crate::builtins::dom::libxml::soap_wsdl_parse_error_message(&source);
            vm.ext.soap_error_handler = previous_handler;
            // libxml's xmlError.message keeps its trailing newline; soap.c
            // appends that text after " : " (bug44811 blank line before ok).
            return Err(match message {
                Some(message) => invalid(&message),
                None => format!("Couldn't load from '{display}'"),
            });
        }
    };
    let root = doc
        .root_element()
        .ok_or_else(|| invalid("No WSDL definition"))?;
    let is_wsdl =
        doc.node_name(root) == Some("definitions") && doc.node_namespace(root) == Some(WSDL);
    let is_schema = doc.node_name(root) == Some("schema") && doc.node_namespace(root) == Some(XSD);
    if !(is_wsdl || depth > 0 && is_schema) {
        return Err(format!("Couldn't find <definitions> in '{display}'"));
    }
    // php_schema.c schema_load_file: include vs import targetNamespace checks.
    let inherited_for_def = match &mode {
        SchemaLoad::Include(tns) => {
            let declared = doc.attribute(root, "targetNamespace");
            if let (Some(inherited), Some(declared)) = (tns.as_deref(), declared)
                && inherited != declared
            {
                return Err(format!(
                    "Parsing Schema: can't include schema from '{display}', different 'targetNamespace'"
                ));
            }
            tns.clone()
        }
        SchemaLoad::Import(ns) => {
            let declared = doc.attribute(root, "targetNamespace");
            match (ns.as_deref(), declared) {
                (Some(expected), None) => {
                    return Err(format!(
                        "Parsing Schema: can't import schema from '{display}', missing 'targetNamespace', expected '{expected}'"
                    ));
                }
                (Some(expected), Some(actual)) if expected != actual => {
                    return Err(format!(
                        "Parsing Schema: can't import schema from '{display}', unexpected 'targetNamespace'='{actual}', expected '{expected}'"
                    ));
                }
                (None, Some(actual)) => {
                    return Err(format!(
                        "Parsing Schema: can't import schema from '{display}', unexpected 'targetNamespace'='{actual}', expected no 'targetNamespace'"
                    ));
                }
                _ => {}
            }
            None
        }
        SchemaLoad::Open => None,
    };
    let definition = Definition {
        doc,
        root,
        inherited_namespace: inherited_for_def,
    };
    let doc = &definition.doc;
    let definition_namespace = definition.namespace();
    let imports = child_nodes(doc, root, WSDL, "import")
        .filter_map(|node| Some((node, doc.attribute(node, "location")?, SchemaLoad::Open)))
        .chain(definition.schemas().into_iter().flat_map(|schema| {
            let namespace = doc
                .attribute(schema, "targetNamespace")
                .unwrap_or(definition_namespace);
            doc.children(schema).filter_map(move |node| {
                if doc.node_namespace(node) != Some(XSD) {
                    return None;
                }
                let mode = match doc.node_name(node) {
                    Some("import") => {
                        SchemaLoad::Import(doc.attribute(node, "namespace").map(str::to_owned))
                    }
                    Some("include") => SchemaLoad::Include(Some(namespace.to_owned())),
                    _ => return None,
                };
                Some((node, doc.attribute(node, "schemaLocation")?, mode))
            })
        }))
        .map(|(node, location, mode)| {
            let base = import_base(doc, node, &display);
            (import_location(&base, location), mode)
        })
        .collect::<Vec<_>>();
    for (imported, mode) in imports {
        load_definition(
            vm,
            imported.as_bytes(),
            mode,
            definitions,
            visited,
            depth + 1,
        )?;
    }
    definitions.push(definition);
    Ok(())
}

fn child_nodes<'a>(
    doc: &'a Document,
    parent: NodeId,
    ns: &'a str,
    name: &'a str,
) -> impl Iterator<Item = NodeId> + 'a {
    doc.children(parent).filter(move |node| {
        doc.node_namespace(*node) == Some(ns) && doc.node_name(*node) == Some(name)
    })
}

fn child(doc: &Document, parent: NodeId, ns: &str, name: &str) -> Option<NodeId> {
    child_nodes(doc, parent, ns, name).next()
}

fn named(doc: &Document, parent: NodeId, tag: &str, name: &str) -> Option<NodeId> {
    child_nodes(doc, parent, WSDL, tag).find(|node| doc.attribute(*node, "name") == Some(name))
}

pub(super) fn qname<'a>(
    doc: &'a Document,
    mut node: NodeId,
    value: &'a str,
) -> (Option<&'a str>, &'a str) {
    let (prefix, local) = value.split_once(':').unwrap_or(("", value));
    // XML 1.0 §2.3 / Namespaces in XML: "xml" and "xmlns" are permanently bound.
    if prefix == "xml" {
        return (Some(attributes::XML_NS), local);
    }
    if prefix == "xmlns" {
        return (Some("http://www.w3.org/2000/xmlns/"), local);
    }
    loop {
        if let Some(ns) = doc.attributes(node).iter().find(|attribute| {
            (prefix.is_empty() && attribute.prefix.is_none() && attribute.name == "xmlns")
                || (attribute.prefix.as_deref() == Some("xmlns") && attribute.name == prefix)
        }) {
            return (Some(ns.value.as_str()), local);
        }
        let Some(parent) = doc.node(node).parent else {
            return (None, local);
        };
        node = parent;
    }
}

fn reference<'a>(
    definitions: &'a [Definition],
    origin: &'a Definition,
    node: NodeId,
    attribute: &str,
    tag: &str,
) -> Option<(&'a Definition, NodeId)> {
    let value = origin.doc.attribute(node, attribute)?;
    let (namespace, local) = qname(&origin.doc, node, value);
    let namespace = namespace
        .filter(|ns| *ns != WSDL)
        .unwrap_or_else(|| origin.namespace());
    let mut matches = definitions
        .iter()
        .filter(|definition| !definition.is_schema())
        .filter_map(|definition| {
            named(&definition.doc, definition.root, tag, local).map(|node| (definition, node))
        });
    let first = matches.next()?;
    if first.0.namespace() == namespace {
        return Some(first);
    }
    // PHP also accepts a locally unique WSDL name regardless of its QName namespace.
    let mut fallback = Some(first);
    for candidate in matches {
        if candidate.0.namespace() == namespace {
            return Some(candidate);
        }
        fallback = None;
    }
    fallback
}

fn body(
    definitions: &[Definition],
    port: (&Definition, NodeId),
    binding: (&Definition, NodeId),
    name: &str,
    soap_ns: &str,
    schema_data: &Schema,
) -> Result<Option<Body>, &'static str> {
    let Some(direction) = child(&port.0.doc, port.1, WSDL, name) else {
        return Ok(None);
    };
    let (message_document, message) =
        reference(definitions, port.0, direction, "message", "message")
            .ok_or("Missing WSDL message")?;
    let (definition, binding_operation) = binding;
    let binding = child(&definition.doc, binding_operation, WSDL, name)
        .and_then(|node| child(&definition.doc, node, soap_ns, "body"));
    let field = |key| binding.and_then(|node| definition.doc.attribute(node, key));
    let mut parts = message_parts(message_document, message, schema_data);
    if let Some(selection) = field("parts") {
        parts = selection
            .split_ascii_whitespace()
            .map(|name| {
                let index = parts
                    .iter()
                    .position(|part| part.name == name)
                    .ok_or("Missing WSDL body part")?;
                Ok(parts.remove(index))
            })
            .collect::<Result<Vec<_>, &'static str>>()?;
    }
    Ok(Some(Body {
        // php_sdl.c: absent soap:body/@namespace stays NULL; serialize then
        // reuses the envelope prefix (SOAP-ENV:op) rather than targetNamespace
        // (bug32776). HTTP bindings override this with sdl->target_ns.
        namespace: field("namespace").unwrap_or("").to_owned(),
        encoded: field("use") == Some("encoded"),
        parts,
    }))
}

fn header_bindings(
    definitions: &[Definition],
    binding: (&Definition, NodeId),
    name: &str,
    soap_ns: &str,
    schema: &Schema,
) -> Result<Vec<HeaderBinding>, &'static str> {
    let (definition, operation) = binding;
    let doc = &definition.doc;
    let Some(direction) = child(doc, operation, WSDL, name) else {
        return Ok(Vec::new());
    };
    child_nodes(doc, direction, soap_ns, "header")
        .map(|node| {
            let mut header = header_binding(definitions, definition, node, schema)?;
            header.faults = child_nodes(doc, node, soap_ns, "headerfault")
                .map(|fault| header_binding(definitions, definition, fault, schema))
                .collect::<Result<_, _>>()?;
            Ok(header)
        })
        .collect()
}

fn header_binding(
    definitions: &[Definition],
    definition: &Definition,
    node: NodeId,
    schema: &Schema,
) -> Result<HeaderBinding, &'static str> {
    let doc = &definition.doc;
    let (source, message) = reference(definitions, definition, node, "message", "message")
        .ok_or("Missing message attribute for <header>")?;
    let name = doc
        .attribute(node, "part")
        .ok_or("Missing part attribute for <header>")?;
    let part = message_parts(source, message, schema)
        .into_iter()
        .find(|part| part.name == name)
        .ok_or("Missing WSDL header part")?;
    let namespace = doc
        .attribute(node, "namespace")
        .map(str::to_owned)
        .or_else(|| part.element_namespace.clone())
        .unwrap_or_default();
    Ok(HeaderBinding {
        part,
        namespace,
        encoded: doc.attribute(node, "use") == Some("encoded"),
        faults: Vec::new(),
    })
}

fn message_parts(
    message_document: &Definition,
    message: NodeId,
    schema_data: &Schema,
) -> Vec<Part> {
    let doc = &message_document.doc;
    let target = message_document.namespace();
    child_nodes(doc, message, WSDL, "part")
        .filter_map(|part| {
            let name = doc.attribute(part, "name")?;
            let declared_type = doc.attribute(part, "type");
            let element_ref = doc.attribute(part, "element");
            let ty = declared_type.or(element_ref);
            let (ns, kind) = ty
                .map(|value| qname(doc, part, value))
                .unwrap_or((None, ""));
            let element_namespace = element_ref.and_then(|value| qname(doc, part, value).0);
            let metadata = element_ref.and_then(|value| {
                let (namespace, name) = qname(doc, part, value);
                schema_data
                    .elements
                    .get(&(namespace.unwrap_or(target).to_owned(), name.to_owned()))
            });
            let fields = metadata
                .map(|element| element.fields.clone())
                .or_else(|| {
                    declared_type.and_then(|value| {
                        let (namespace, name) = qname(doc, part, value);
                        schema_data
                            .types
                            .get(&(namespace.unwrap_or(target).to_owned(), name.to_owned()))
                            .cloned()
                    })
                })
                .unwrap_or_default();
            let rpc_type = declared_type
                .filter(|_| ns != Some(XSD) && !kind.is_empty())
                .map(|_| wire_type(ns.unwrap_or(target), kind))
                .filter(|kind| schema_data.rpc_types.known(kind))
                .or_else(|| metadata.and_then(|elt| elt.wire_type.clone()));
            Some(Part {
                name: name.to_owned(),
                kind: metadata
                    .and_then(|element| element.kind.clone())
                    .or_else(|| ty.map(|_| kind.to_owned())),
                element: element_ref.map(|value| qname(doc, part, value).1.to_owned()),
                element_namespace: element_namespace.map(str::to_owned),
                fields,
                schema: metadata.map_or(ns == Some(XSD), |element| element.primitive),
                rpc_type,
                rpc_types: Arc::clone(&schema_data.rpc_types),
            })
        })
        .collect()
}
fn fault_bindings(
    definitions: &[Definition],
    port: (&Definition, NodeId),
    binding: (&Definition, NodeId),
    soap_ns: &str,
    schema_data: &Schema,
) -> Result<Vec<FaultBinding>, &'static str> {
    child_nodes(&port.0.doc, port.1, WSDL, "fault")
        .map(|fault| {
            let name = port
                .0
                .doc
                .attribute(fault, "name")
                .ok_or("Missing WSDL fault name")?;
            let (message_doc, message) =
                reference(definitions, port.0, fault, "message", "message")
                    .ok_or("Missing WSDL fault message")?;
            let attributes = child_nodes(&binding.0.doc, binding.1, WSDL, "fault")
                .find(|node| binding.0.doc.attribute(*node, "name") == Some(name))
                .and_then(|node| child(&binding.0.doc, node, soap_ns, "fault"));
            let field = |name| attributes.and_then(|node| binding.0.doc.attribute(node, name));
            Ok(FaultBinding {
                name: name.to_owned(),
                namespace: field("namespace").map(str::to_owned),
                encoded: field("use") == Some("encoded"),
                parts: message_parts(message_doc, message, schema_data),
            })
        })
        .collect()
}

#[derive(Default)]
struct Schema {
    elements: std::collections::HashMap<(String, String), SchemaElement>,
    types: std::collections::HashMap<(String, String), Vec<SchemaField>>,
    descriptions: Vec<String>,
    rpc_types: Arc<RpcTypes>,
}

fn describe_type(
    name: &str,
    fields: &[SchemaField],
    profile: Option<&Profile>,
    has_any: bool,
) -> String {
    use std::fmt::Write;
    let mut text = format!("struct {name} {{\n");
    if let Some(simple) = profile.and_then(|p| p.simple.as_deref()) {
        writeln!(text, " {simple} _;").unwrap();
    }
    for field in fields {
        // PHP type_to_string / model_to_string only appends [] for soapenc:Array
        // types, not for unbounded sequence particles.
        let kind = field.kind.as_deref().unwrap_or("anyType");
        writeln!(text, " {kind} {};", field.name).unwrap();
    }
    if has_any {
        // php_encoding.c / soap.c model_to_string XSD_CONTENT_ANY
        writeln!(text, " <anyXML> any;").unwrap();
    }
    if let Some(profile) = profile {
        for attribute in &profile.attributes {
            let kind = attribute.kind.as_deref().unwrap_or("string");
            writeln!(text, " {kind} {};", attribute.name).unwrap();
        }
    }
    text.push('}');
    text
}

fn push_type_and_nested(
    descriptions: &mut Vec<String>,
    rpc: &RpcTypes,
    name: &str,
    fields: &[SchemaField],
    kind: &str,
) {
    // soap.c type_to_string: soap-enc Array restrictions print
    // "{itemType} {name}[]" instead of a struct body (bug68361).
    if let Some(array) = rpc.arrays.get(kind) {
        let item = array
            .item_kind
            .as_deref()
            .map(|kind| {
                codec::expanded_name(kind)
                    .map(|(_, local)| local)
                    .unwrap_or(kind)
            })
            .unwrap_or("anyType");
        let suffix = match array.size {
            ArraySize::Soap12(ref dims) => {
                let body = dims
                    .iter()
                    .map(|d| d.to_string())
                    .collect::<Vec<_>>()
                    .join(",");
                format!("[{body}]")
            }
            _ => "[]".to_owned(),
        };
        descriptions.push(format!("{item} {name}{suffix}"));
        return;
    }
    let profile = rpc.profile(kind);
    let has_any = rpc.models.get(kind).is_some_and(Model::has_any);
    descriptions.push(describe_type(name, fields, profile, has_any));
    for field in fields {
        let Some(wire) = field.wire_type.as_deref() else {
            continue;
        };
        if !wire.starts_with('@') {
            continue;
        }
        let Some(nested) = rpc.fields.get(wire) else {
            continue;
        };
        let nested_name = rpc
            .inline_names
            .get(wire)
            .map(|display| {
                codec::expanded_name(display)
                    .map(|(_, local)| local)
                    .unwrap_or(display.as_str())
            })
            .or(field.kind.as_deref())
            .unwrap_or(field.name.as_str());
        push_type_and_nested(descriptions, rpc, nested_name, nested, wire);
    }
}

/// Collect the subset of XML Schema metadata needed by document/literal SOAP:
/// Global elements and fields of named complex types, keyed by schema namespace and local name.
fn schema_metadata(definitions: &[Definition]) -> Result<Schema, String> {
    let mut schema_data = Schema::default();
    let mut bases = HashMap::new();
    let schemas = definitions
        .iter()
        .flat_map(|definition| {
            definition
                .schemas()
                .into_iter()
                .map(move |node| (definition, node))
        })
        .collect::<Vec<_>>();
    let catalog = ParticleCatalog::new(&schemas);
    let simple_catalog = SimpleTypeCatalog::new(&schemas);
    Arc::get_mut(&mut schema_data.rpc_types).unwrap().attributes =
        attributes::definitions(&schemas, &catalog)?;
    for &(definition, schema) in &schemas {
        let (doc, target) = (&definition.doc, definition.namespace());
        let namespace = doc.attribute(schema, "targetNamespace").unwrap_or(target);
        for ty in child_nodes(doc, schema, XSD, "simpleType") {
            if let Some(name) = doc.attribute(ty, "name") {
                let rpc = Arc::get_mut(&mut schema_data.rpc_types).unwrap();
                rpc.simple.insert(
                    wire_type(namespace, name),
                    simple_catalog.resolve((definition, schema, ty)),
                );
            }
        }
        for ty in child_nodes(doc, schema, XSD, "complexType") {
            if let Some(name) = doc.attribute(ty, "name") {
                // php_schema.c schema_complexContent: both extension and
                // restriction peel the model from the complexContent child.
                // Only extension inherits base fields (RESTRICTION replaces).
                let content = child(doc, ty, XSD, "complexContent");
                let extension = content.and_then(|content| child(doc, content, XSD, "extension"));
                let restriction =
                    content.and_then(|content| child(doc, content, XSD, "restriction"));
                let model = extension.or(restriction).unwrap_or(ty);
                let rpc = Arc::get_mut(&mut schema_data.rpc_types).unwrap();
                let kind = wire_type(namespace, name);
                let fields = register_fields(
                    &catalog,
                    &simple_catalog,
                    rpc,
                    (definition, schema, model),
                    &kind,
                )?;
                schema_data
                    .types
                    .insert((namespace.to_owned(), name.to_owned()), fields);
                if let Some((extension, base)) =
                    extension.and_then(|node| doc.attribute(node, "base").map(|base| (node, base)))
                {
                    let (ns, base) = qname(doc, extension, base);
                    bases.insert(kind.clone(), wire_type(ns.unwrap_or(namespace), base));
                }
            }
        }
    }
    // soap.c type_to_string walks only the type's own model — inherited
    // complexContent fields are not listed (bug28985 empty extension).
    let own_types = schema_data.types.clone();
    let rpc = Arc::get_mut(&mut schema_data.rpc_types).unwrap();
    let inherited: Vec<_> = bases
        .keys()
        .filter_map(|kind| {
            let mut chain = vec![kind.as_str()];
            let mut seen = HashSet::from([kind.as_str()]);
            while let Some(base) = chain.last().and_then(|kind| bases.get(*kind)) {
                if !seen.insert(base) {
                    return None;
                }
                chain.push(base);
            }
            let mut fields = Vec::new();
            let mut models = Vec::new();
            for step in chain.into_iter().rev() {
                if let Some(model) = rpc.models.get(step) {
                    models.push(model.offset(fields.len()));
                }
                if let Some(step_fields) = rpc.fields.get(step) {
                    fields.extend_from_slice(step_fields);
                }
            }
            Some((kind.clone(), fields, models))
        })
        .collect();
    for (kind, fields, models) in inherited {
        if !models.is_empty() {
            rpc.models.insert(
                kind.clone(),
                Model {
                    optional: false,
                    kind: ModelKind::Sequence(models),
                },
            );
        }
        if let Some((ns, name)) = codec::expanded_name(&kind) {
            schema_data
                .types
                .insert((ns.to_owned(), name.to_owned()), fields.clone());
        }
        rpc.fields.insert(kind, fields);
    }
    for &(definition, schema) in &schemas {
        let (doc, target) = (&definition.doc, definition.namespace());
        let namespace = doc.attribute(schema, "targetNamespace").unwrap_or(target);
        for element in child_nodes(doc, schema, XSD, "element") {
            let Some(name) = doc.attribute(element, "name") else {
                continue;
            };
            let (kind, wire_type, primitive, fields) =
                if let Some(value) = doc.attribute(element, "type") {
                    let (ns, local) = qname(doc, element, value);
                    let fields = schema_data
                        .types
                        .get(&(ns.unwrap_or(namespace).to_owned(), local.to_owned()))
                        .cloned()
                        .unwrap_or_default();
                    let wire = wire_type(ns.unwrap_or(namespace), local);
                    let wire = schema_data.rpc_types.known(&wire).then_some(wire);
                    (Some(local.to_owned()), wire, ns == Some(XSD), fields)
                } else if let Some(complex) = child(doc, element, XSD, "complexType") {
                    let rpc = Arc::get_mut(&mut schema_data.rpc_types).unwrap();
                    let key = catalog.anonymous_key(definition, element);
                    rpc.inline_names
                        .entry(key.clone())
                        .or_insert_with(|| wire_type(namespace, name));
                    let fields = register_fields(
                        &catalog,
                        &simple_catalog,
                        rpc,
                        (definition, schema, complex),
                        &key,
                    )?;
                    (Some(name.to_owned()), Some(key), false, fields)
                } else if let Some(simple) = child(doc, element, XSD, "simpleType") {
                    let rpc = Arc::get_mut(&mut schema_data.rpc_types).unwrap();
                    let key = catalog.anonymous_key(definition, element);
                    rpc.inline_names
                        .insert(key.clone(), wire_type(namespace, name));
                    rpc.simple.insert(
                        key.clone(),
                        simple_catalog.resolve((definition, schema, simple)),
                    );
                    (Some(name.to_owned()), Some(key), false, Vec::new())
                } else {
                    (None, None, false, Vec::new())
                };
            schema_data.elements.insert(
                (namespace.to_owned(), name.to_owned()),
                SchemaElement {
                    kind,
                    wire_type,
                    primitive,
                    fields,
                },
            );
        }
    }
    // Mirrors zend_hash_num_elements(sdl->types) while descriptions are built:
    // each named type and each list/union anonymous member increments it.
    let mut types_registered = 0usize;
    for (definition, schema) in schemas {
        let (doc, target) = (&definition.doc, definition.namespace());
        let namespace = doc.attribute(schema, "targetNamespace").unwrap_or(target);
        for node in doc
            .children(schema)
            .filter(|node| doc.node_namespace(*node) == Some(XSD))
        {
            let Some(name) = doc.attribute(node, "name") else {
                continue;
            };
            let simple = match doc.node_name(node) {
                Some("simpleType") => Some(node),
                Some("element") => child(doc, node, XSD, "simpleType"),
                _ => None,
            };
            if let Some(simple) = simple {
                let declaration = (definition, schema, simple);
                types_registered += 1;
                let resolved = simple_catalog.resolve(declaration);
                // php_schema.c schema_list names the inline item anonymous{N}
                // from the types count after the parent was inserted (bug42359).
                let (description, anonymous) =
                    simple::describe(name, declaration, &resolved, types_registered);
                schema_data.descriptions.push(description);
                if let Some(anonymous) = anonymous {
                    types_registered += 1;
                    schema_data.descriptions.push(anonymous);
                }
                continue;
            }
            let key = (namespace.to_owned(), name.to_owned());
            let fields = match doc.node_name(node) {
                Some("complexType") => own_types.get(&key),
                Some("element") if child(doc, node, XSD, "complexType").is_some() => schema_data
                    .elements
                    .get(&key)
                    .map(|element| &element.fields),
                _ => None,
            };
            if let Some(fields) = fields {
                let kind = schema_data
                    .elements
                    .get(&key)
                    .and_then(|element| element.wire_type.as_deref())
                    .filter(|_| doc.node_name(node) == Some("element"));
                let named = wire_type(namespace, name);
                let type_key = kind.unwrap_or(&named);
                let before = schema_data.descriptions.len();
                push_type_and_nested(
                    &mut schema_data.descriptions,
                    &schema_data.rpc_types,
                    name,
                    fields,
                    type_key,
                );
                types_registered += schema_data.descriptions.len() - before;
            }
        }
    }
    Ok(schema_data)
}

fn array_type(catalog: &ParticleCatalog<'_>, declaration: Declaration<'_>) -> Option<RpcArray> {
    const SOAP_11_ENCODING: &str = "http://schemas.xmlsoap.org/soap/encoding/";
    const SOAP_12_ENCODING: &str = "http://www.w3.org/2003/05/soap-encoding";
    let (definition, schema, complex) = declaration;
    let doc = &definition.doc;
    let target = doc
        .attribute(schema, "targetNamespace")
        .unwrap_or(definition.namespace());
    // register_fields may already pass the restriction/extension node when the
    // complexType was peeled in schema_metadata. php_schema.c also accepts
    // extension base="SOAP-ENC:Array" (server030.wsdl).
    let array_decl = match doc.node_name(complex) {
        Some("restriction" | "extension") if doc.node_namespace(complex) == Some(XSD) => complex,
        _ => {
            let content = child(doc, complex, XSD, "complexContent")?;
            child(doc, content, XSD, "restriction")
                .or_else(|| child(doc, content, XSD, "extension"))?
        }
    };
    let base = doc.attribute(array_decl, "base")?;
    if !matches!(
        qname(doc, array_decl, base),
        (Some(SOAP_11_ENCODING | SOAP_12_ENCODING), "Array")
    ) {
        return None;
    }
    let array_attribute = |encoding, name| {
        child_nodes(doc, array_decl, XSD, "attribute").find_map(|node| {
            let reference = doc.attribute(node, "ref")?;
            if qname(doc, node, reference) != (Some(encoding), name) {
                return None;
            }
            let attr = doc.attributes(node).iter().find(|attribute| {
                attribute.namespace.as_deref() == Some(WSDL) && attribute.name == name
            })?;
            Some((node, attr.value.as_str()))
        })
    };
    let item_kind = |node, value| {
        let (namespace, name) = qname(doc, node, value);
        wire_type(namespace.unwrap_or(target), name)
    };
    if let Some((node, quantity)) = array_attribute(SOAP_11_ENCODING, "arrayType") {
        let (item, extents) = arrays::soap11_type(quantity)?;
        return Some(RpcArray {
            item_kind: Some(item_kind(node, item)),
            item_name: None,
            size: ArraySize::Soap11(extents.split(',').count()),
        });
    }
    let fixed_dimensions = array_attribute(SOAP_12_ENCODING, "arraySize")
        .and_then(|(_, value)| arrays::soap12_dimensions(value).ok())
        .filter(|dimensions| !dimensions.is_empty());
    if let Some((node, item)) = array_attribute(SOAP_12_ENCODING, "itemType") {
        return Some(RpcArray {
            item_kind: Some(item_kind(node, item)),
            item_name: None,
            size: fixed_dimensions.map_or(ArraySize::CountWithoutItems, ArraySize::Soap12),
        });
    }
    let Ok((leaves, _)) = catalog.fields((definition, schema, array_decl)) else {
        return None;
    };
    let (kind, name) = if let [leaf] = leaves.as_slice() {
        let (definition, schema, node) = leaf.declaration;
        let doc = &definition.doc;
        let kind = doc.attribute(node, "type").map(|value| {
            let (namespace, name) = qname(doc, node, value);
            let target = doc
                .attribute(schema, "targetNamespace")
                .unwrap_or(definition.namespace());
            wire_type(namespace.unwrap_or(target), name)
        });
        (kind, doc.attribute(node, "name").map(str::to_owned))
    } else {
        (None, None)
    };
    Some(RpcArray {
        item_kind: kind,
        item_name: name,
        size: fixed_dimensions.map_or(ArraySize::Soap11(1), ArraySize::Soap12),
    })
}

fn register_fields<'a>(
    catalog: &ParticleCatalog<'a>,
    simple_catalog: &SimpleTypeCatalog<'a>,
    rpc: &mut RpcTypes,
    declaration: Declaration<'a>,
    key: &str,
) -> Result<Vec<SchemaField>, String> {
    if let Some(fields) = rpc.fields.get(key) {
        return Ok(fields.clone());
    }
    rpc.fields.insert(key.to_owned(), Vec::new());
    if let Some(array) = array_type(catalog, declaration) {
        rpc.arrays.insert(key.to_owned(), array);
    }
    let (leaves, model) = catalog.fields(declaration)?;
    let fields = leaves
        .into_iter()
        .map(|leaf| -> Result<SchemaField, String> {
            let (definition, schema, field) = leaf.declaration;
            let doc = &definition.doc;
            let target = doc
                .attribute(schema, "targetNamespace")
                .unwrap_or(definition.namespace());
            // php_schema.c: ref XSD_NAMESPACE ":schema" → XSD_ANYXML named "schema".
            if let Some(reference) = doc.attribute(field, "ref") {
                let (namespace, local) = qname(doc, field, reference);
                if namespace == Some(XSD) && local == "schema" {
                    return Ok(SchemaField {
                        name: local.to_owned(),
                        kind: Some("<anyXML>".to_owned()),
                        wire_type: None,
                        min_occurs: leaf.min_occurs,
                        max_occurs: leaf.max_occurs,
                        nillable: false,
                        namespace: Some(target.to_owned()),
                    });
                }
            }
            let name = doc.attribute(field, "name").unwrap();
            let typed: Result<(Option<String>, Option<String>), String> =
                if let Some(ty) = doc.attribute(field, "type") {
                    let (namespace, name) = qname(doc, field, ty);
                    Ok((
                        Some(name.to_owned()),
                        Some(wire_type(namespace.unwrap_or(target), name)),
                    ))
                } else if let Some(complex) = child(doc, field, XSD, "complexType") {
                    let key = catalog.anonymous_key(definition, field);
                    rpc.inline_names
                        .entry(key.clone())
                        .or_insert_with(|| wire_type(target, name));
                    register_fields(
                        catalog,
                        simple_catalog,
                        rpc,
                        (definition, schema, complex),
                        &key,
                    )?;
                    Ok((Some(name.to_owned()), Some(key)))
                } else if let Some(simple) = child(doc, field, XSD, "simpleType") {
                    let key = catalog.anonymous_key(definition, field);
                    rpc.inline_names
                        .insert(key.clone(), wire_type(target, name));
                    rpc.simple.insert(
                        key.clone(),
                        simple_catalog.resolve((definition, schema, simple)),
                    );
                    Ok((Some(name.to_owned()), Some(key)))
                } else {
                    Ok((None, None))
                };
            let (kind, wire_type) = typed?;
            let (source, _, use_site) = leaf.occurrence;
            let global = source.doc.attribute(use_site, "ref").is_some();
            let qualified = doc.attribute(field, "form").map_or_else(
                || global || doc.attribute(schema, "elementFormDefault") == Some("qualified"),
                |form| form == "qualified",
            );
            Ok(SchemaField {
                name: name.to_owned(),
                kind,
                wire_type,
                min_occurs: leaf.min_occurs,
                max_occurs: leaf.max_occurs,
                nillable: matches!(doc.attribute(field, "nillable"), Some("true" | "1")),
                namespace: qualified.then(|| target.to_owned()),
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    if let Some(model) = model {
        rpc.models.insert(key.to_owned(), model);
    }
    rpc.fields.insert(key.to_owned(), fields.clone());
    Ok(fields)
}

fn parse(definitions: &[Definition]) -> Result<Wsdl, String> {
    for definition in definitions
        .iter()
        .filter(|definition| !definition.is_schema())
    {
        reject_definition_noise(&definition.doc, definition.root)?;
    }
    let schema_data = schema_metadata(definitions)?;
    let mut ports = Vec::new();
    // php_sdl.c: an http:address port is skipped while a SOAP port (or a later
    // port/service) exists, but the final leftover HTTP port is still accepted
    // (bug47049). SOAP defaults then apply as RPC/encoded.
    let mut http_fallback = None;
    let mut saw_service = false;
    for definition in definitions
        .iter()
        .filter(|definition| !definition.is_schema())
    {
        let doc = &definition.doc;
        for service in child_nodes(doc, definition.root, WSDL, "service") {
            saw_service = true;
            for port in child_nodes(doc, service, WSDL, "port") {
                let Some(binding) = reference(definitions, definition, port, "binding", "binding")
                else {
                    continue;
                };
                if let Some((location, soap_ns)) = [SOAP11, SOAP12].into_iter().find_map(|ns| {
                    let address = child(doc, port, ns, "address")?;
                    Some((doc.attribute(address, "location")?, ns))
                }) {
                    // php_sdl.c skips a SOAP port whose soap:binding transport is not HTTP.
                    if !http_soap_transport(binding.0, binding.1, soap_ns) {
                        continue;
                    }
                    reject_required_extensions(&binding.0.doc, binding.1)?;
                    ports.push((location, binding, soap_ns, false));
                    continue;
                }
                if let Some(location) = [HTTP11, HTTP12].into_iter().find_map(|ns| {
                    let address = child(doc, port, ns, "address")?;
                    doc.attribute(address, "location")
                }) {
                    reject_required_extensions(&binding.0.doc, binding.1)?;
                    http_fallback = Some((location, binding));
                }
            }
        }
    }
    if ports.is_empty()
        && let Some((location, binding)) = http_fallback
    {
        ports.push((location, binding, SOAP11, true));
    }
    let Some((location, _, _, _)) = ports.first().copied() else {
        return Err(if saw_service {
            "Could not find any usable binding services in WSDL.".into()
        } else {
            "Couldn't bind to service".into()
        });
    };
    let mut operations = Vec::new();
    for (location, binding, soap_ns, http_binding) in ports {
        operations.extend(binding_operations(
            definitions,
            &schema_data,
            binding,
            soap_ns,
            location,
            http_binding,
        )?);
    }
    Ok(Wsdl {
        location: location.to_owned(),
        operations,
        types: schema_data.descriptions,
    })
}

fn reject_definition_noise(doc: &Document, root: NodeId) -> Result<(), String> {
    for node in doc.children(root) {
        match &doc.node(node).kind {
            NodeKind::CData { .. } => {
                return Err("Unexpected WSDL element <>".into());
            }
            NodeKind::Text { content } if !content.trim().is_empty() => {
                return Err("Unexpected WSDL element <>".into());
            }
            _ => {}
        }
    }
    Ok(())
}

fn http_soap_transport(definition: &Definition, binding: NodeId, soap_ns: &str) -> bool {
    let doc = &definition.doc;
    let Some(node) = child(doc, binding, soap_ns, "binding") else {
        return true;
    };
    matches!(
        doc.attribute(node, "transport"),
        Some(HTTP_TRANSPORT) | None
    )
}

fn reject_required_extensions(doc: &Document, binding: NodeId) -> Result<(), String> {
    for node in doc.children(binding) {
        let NodeKind::Element { namespace, .. } = &doc.node(node).kind else {
            continue;
        };
        if namespace.as_deref() == Some(WSDL) || !wsdl_required(doc, node) {
            continue;
        }
        return Err(format!(
            "Unknown required WSDL extension '{}'",
            namespace.as_deref().unwrap_or("")
        ));
    }
    Ok(())
}

fn wsdl_required(doc: &Document, node: NodeId) -> bool {
    doc.attributes(node).iter().any(|attribute| {
        attribute.namespace.as_deref() == Some(WSDL)
            && attribute.name == "required"
            && matches!(attribute.value.as_str(), "1" | "true")
    })
}

fn binding_operations(
    definitions: &[Definition],
    schema_data: &Schema,
    binding: (&Definition, NodeId),
    soap_ns: &str,
    location: &str,
    http_binding: bool,
) -> Result<Vec<Operation>, &'static str> {
    let (binding_document, binding) = binding;
    let doc = &binding_document.doc;
    let target = binding_document.namespace();
    // soap.c serialize_function_call: a non-SOAP binding falls back to
    // RPC + ENCODED defaults and ignores soap:* body/style attributes.
    let soap_ns = if http_binding { "" } else { soap_ns };
    let binding_style =
        child(doc, binding, soap_ns, "binding").and_then(|node| doc.attribute(node, "style"));
    let (port_document, port_type) =
        reference(definitions, binding_document, binding, "type", "portType")
            .ok_or("Missing WSDL port type")?;
    child_nodes(doc, binding, WSDL, "operation")
        .map(|operation| {
            let name = doc
                .attribute(operation, "name")
                .ok_or("Missing SOAP operation name")?;
            let definition = named(&port_document.doc, port_type, "operation", name)
                .ok_or("Missing WSDL operation")?;
            let soap_operation = child(doc, operation, soap_ns, "operation");
            let field = |field| soap_operation.and_then(|node| doc.attribute(node, field));
            let port = (port_document, definition);
            let binding = (binding_document, operation);
            let mut input = body(definitions, port, binding, "input", soap_ns, schema_data)?
                .unwrap_or_else(|| Body {
                    namespace: target.to_owned(),
                    encoded: false,
                    parts: Vec::new(),
                });
            let mut output = body(definitions, port, binding, "output", soap_ns, schema_data)?;
            let rpc = if http_binding {
                // soap.c: non-SOAP binding uses sdl->target_ns + RPC/ENCODED.
                input.namespace = target.to_owned();
                input.encoded = true;
                if let Some(output) = output.as_mut() {
                    output.namespace = target.to_owned();
                    output.encoded = true;
                }
                true
            } else {
                field("style").or(binding_style) == Some("rpc")
            };
            Ok(Operation {
                name: name.to_owned(),
                action: field("soapAction").unwrap_or("").to_owned(),
                location: location.to_owned(),
                input,
                output,
                input_headers: header_bindings(
                    definitions,
                    binding,
                    "input",
                    soap_ns,
                    schema_data,
                )?,
                output_headers: header_bindings(
                    definitions,
                    binding,
                    "output",
                    soap_ns,
                    schema_data,
                )?,
                faults: fault_bindings(definitions, port, binding, soap_ns, schema_data)?,
                rpc,
            })
        })
        .collect()
}
