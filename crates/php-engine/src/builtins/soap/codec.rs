//! SOAP envelopes, including RPC and document/literal bodies.
use super::{SoapVersion, arrays, fragments::CallbackXml};
use std::rc::Rc;
use std::{
    borrow::Cow,
    collections::{HashMap, HashSet},
    fmt::Write,
};
use xmloxide::{
    Document,
    tree::{NodeId, NodeKind},
};

const XSD: &str = "http://www.w3.org/2001/XMLSchema";
const XSI: &str = "http://www.w3.org/2001/XMLSchema-instance";
const RPC: &str = "http://www.w3.org/2003/05/soap-rpc";
const SOAP_ENC11: &str = "http://schemas.xmlsoap.org/soap/encoding/";
const SOAP_ENC12: &str = "http://www.w3.org/2003/05/soap-encoding";
pub(super) const SOAP_STRUCT: &str = "{http://schemas.xmlsoap.org/soap/encoding/}Struct";
pub(super) const SOAP_ARRAY: &str = "{http://schemas.xmlsoap.org/soap/encoding/}Array";
pub(super) const APACHE_NS: &str = "http://xml.apache.org/xml-soap";
pub(super) const APACHE_MAP: &str = "{http://xml.apache.org/xml-soap}Map";
const XML: &str = "http://www.w3.org/XML/1998/namespace";

pub(super) fn is_apache_map(kind: &str) -> bool {
    kind == APACHE_MAP || matches!(expanded_name(kind), Some((APACHE_NS, "Map")))
}

/// XSD list builtins: to_xml_list never emits xsi:type (gh15711 NMTOKENS).
fn is_xsd_list_type(kind: &str) -> bool {
    matches!(
        expanded_name(kind).map(|(_, local)| local).unwrap_or(kind),
        "NMTOKENS" | "IDREFS" | "ENTITIES"
    )
}

/// Build an Apache Map value from key/value pairs (SOAP-ENC item/key/value shape).
pub(super) fn apache_map(entries: impl IntoIterator<Item = (SoapValue, SoapValue)>) -> SoapValue {
    SoapValue::Typed(
        APACHE_MAP.to_owned(),
        Box::new(SoapValue::Struct(
            entries
                .into_iter()
                .map(|(key, value)| {
                    (
                        "item".to_owned(),
                        SoapValue::Struct(vec![
                            ("key".to_owned(), key),
                            ("value".to_owned(), value),
                        ]),
                    )
                })
                .collect(),
        )),
    )
}

/// Validate and normalize a decoded Apache Map struct of `<item>` children.
pub(super) fn decode_apache_map_fields(
    fields: Vec<(String, SoapValue)>,
) -> Result<SoapValue, String> {
    if fields.is_empty() {
        return Ok(SoapValue::Null);
    }
    let mut items = Vec::new();
    for (name, item) in fields {
        if name != "item" {
            continue;
        }
        let SoapValue::Struct(parts) = item else {
            return Err("SOAP-ERROR: Encoding: Can't decode apache map, missing key".into());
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
        let key = key.ok_or("SOAP-ERROR: Encoding: Can't decode apache map, missing key")?;
        let value = value.ok_or("SOAP-ERROR: Encoding: Can't decode apache map, missing value")?;
        if !matches!(key, SoapValue::String(_) | SoapValue::Int(_)) {
            return Err(
                "SOAP-ERROR: Encoding: Can't decode apache map, only Strings or Longs are allowed as keys"
                    .into(),
            );
        }
        items.push((
            "item".to_owned(),
            SoapValue::Struct(vec![("key".to_owned(), key), ("value".to_owned(), value)]),
        ));
    }
    Ok(SoapValue::Typed(
        APACHE_MAP.to_owned(),
        Box::new(SoapValue::Struct(items)),
    ))
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum SoapValue {
    Null,
    LiteralNil,
    Typed(String, Box<SoapValue>),
    Var(WireVar),
    Source(XmlSource, Box<SoapValue>),
    CallbackXml(CallbackXml),
    /// XSD_ANYXML / to_xml_any: unescaped XML injected as a child text node
    /// whose name is libxml's xmlStringTextNoenc (serialize_zval will not
    /// rename it to paramN / the part element name).
    RawXml(String),
    /// XSD_ANYXML array: each entry is spliced as a sibling under the parent.
    /// An empty name keeps BOGUS / the encoder's default element name.
    AnyXml(Vec<(String, SoapValue)>),
    Attributed {
        fields: Vec<(String, String)>,
        value: Box<SoapValue>,
        after_type: bool,
        /// Clark names whose namespaces (+ xsi) must be declared even when the
        /// attribute text was not emitted (gh18640 classmap attribute redirect).
        reserved_types: Vec<String>,
    },
    Shared(String, Rc<SoapValue>),
    Reference(String),
    EncodedArray {
        kind: String,
        item_kind: String,
        item_name: Option<String>,
        dimensions: Option<Vec<usize>>,
        items: Vec<Option<SoapValue>>,
    },
    String(String),
    Binary(Vec<u8>),
    Int(i64),
    Float(f64),
    Bool(bool),
    Array(Vec<SoapValue>),
    SparseArray(Vec<(i64, SoapValue)>),
    Struct(Vec<(String, SoapValue)>),
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct WireVar {
    pub kind: Option<String>,
    pub literal_type: bool,
    pub name: Option<String>,
    pub namespace: Option<String>,
    pub value: Box<SoapValue>,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct XmlSource {
    pub node: NodeId,
    pub explicit: Option<String>,
    pub declared: Option<String>,
    pub raw_text: bool,
}

pub(super) struct Header {
    pub name: String,
    pub namespace: String,
    pub value: SoapValue,
    pub must_understand: bool,
    pub encoded: bool,
    pub rpc_operation: bool,
    pub role: Option<String>,
}

impl Header {
    pub fn response(name: String, namespace: String, value: SoapValue) -> Self {
        Self {
            name,
            namespace,
            value,
            must_understand: false,
            encoded: false,
            rpc_operation: false,
            role: None,
        }
    }

    pub fn targets(&self, version: SoapVersion, actor: Option<&str>) -> bool {
        match self.role.as_deref() {
            None => true,
            Some(role) if Some(role) == actor => true,
            Some(role) => match version {
                SoapVersion::V11 => role == "http://schemas.xmlsoap.org/soap/actor/next",
                SoapVersion::V12 => matches!(
                    role,
                    "http://www.w3.org/2003/05/soap-envelope/role/next"
                        | "http://www.w3.org/2003/05/soap-envelope/role/ultimateReceiver"
                ),
            },
        }
    }
}

pub(super) struct SoapFault {
    pub code: String,
    pub namespace: Option<String>,
    pub reason: String,
    pub raw_reason: bool,
    /// Kept when the envelope document is retained so typemap from_xml can
    /// re-encode the faultstring/Reason node (php_packet_soap.c / bug66049).
    pub reason_node: Option<NodeId>,
    pub language: String,
    pub actor: Option<String>,
    pub raw_actor: bool,
    pub detail: Option<FaultDetail>,
}

pub(super) enum FaultDetail {
    Generic(SoapValue),
    Bound {
        name: String,
        namespace: Option<String>,
        encoded: bool,
        value: SoapValue,
    },
}

pub(super) struct BodyElement {
    pub namespace: Option<String>,
    pub name: String,
    pub value: SoapValue,
}

pub(super) struct SoapEnvelope {
    pub version: SoapVersion,
    pub entries: Vec<BodyElement>,
    pub headers: Vec<Header>,
    pub fault: Option<SoapFault>,
    pub document: Option<Rc<Document>>,
}

impl SoapEnvelope {
    pub fn into_rpc_values(self) -> Vec<(Option<String>, SoapValue)> {
        self.entries
            .into_iter()
            .next()
            .map_or_else(Vec::new, |entry| entry.value.into_rpc_parameters())
    }
}

impl SoapVersion {
    fn prefix(self) -> &'static str {
        match self {
            Self::V11 => "SOAP-ENV",
            Self::V12 => "env",
        }
    }
    fn encoding(self) -> (&'static str, &'static str) {
        match self {
            Self::V11 => ("SOAP-ENC", SOAP_ENC11),
            Self::V12 => ("enc", SOAP_ENC12),
        }
    }
}

impl SoapValue {
    pub fn into_rpc_parameters(self) -> Vec<(Option<String>, SoapValue)> {
        match self.into_payload() {
            Self::Struct(fields) => fields
                .into_iter()
                .map(|(name, value)| (Some(name), value))
                .collect(),
            _ => Vec::new(),
        }
    }

    pub(super) fn into_payload(self) -> Self {
        match self {
            Self::Typed(_, value) | Self::Source(_, value) => value.into_payload(),
            Self::Var(var) => var.value.into_payload(),
            Self::Shared(_, value) => Rc::unwrap_or_clone(value).into_payload(),
            Self::Attributed { value, .. } => value.into_payload(),
            value => value,
        }
    }

    pub(super) fn schema_type(&self) -> Option<&str> {
        match self {
            Self::Typed(kind, _) => Some(kind),
            Self::Var(var) => var.kind.as_deref().or_else(|| match var.value.as_ref() {
                Self::Array(_) => Some(SOAP_ARRAY),
                _ => var.value.schema_type(),
            }),
            Self::Shared(_, value) if matches!(value.as_ref(), Self::Struct(_)) => {
                Some(SOAP_STRUCT)
            }
            Self::Shared(_, value) => value.schema_type(),
            Self::Attributed { value, .. } => value.schema_type(),
            Self::Reference(_) => Some(SOAP_STRUCT),
            // php_encoding.c get_array_type: a list of arrays is SOAP-ENC:Array
            // (not xsd:anyType / ur-type). Nested arrayType needs this.
            Self::Array(_) | Self::EncodedArray { .. } => Some(SOAP_ARRAY),
            Self::String(_) => Some("string"),
            Self::Int(value) if i32::try_from(*value).is_ok() => Some("int"),
            Self::Int(_) => Some("long"),
            Self::Float(_) => Some("float"),
            Self::Bool(_) => Some("boolean"),
            _ => None,
        }
    }

    fn uses_schema(&self, encoded: bool) -> bool {
        match self {
            Self::Array(items) => items.iter().any(|item| item.uses_schema(true)),
            Self::Struct(fields) => fields.iter().any(|(_, value)| value.uses_schema(encoded)),
            Self::Shared(_, value) => value.uses_schema(encoded),
            Self::Attributed { value, .. } => value.uses_schema(encoded),
            _ => encoded && self.schema_type().is_some(),
        }
    }
}

fn escape(out: &mut String, value: &str, attribute: bool) {
    for ch in value.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' if attribute => out.push_str("&quot;"),
            '\n' if attribute => out.push_str("&#10;"),
            '\t' if attribute => out.push_str("&#9;"),
            '\r' => out.push_str("&#13;"),
            _ => out.push(ch),
        }
    }
}

fn name_is_valid(name: &str) -> bool {
    let mut bytes = name.bytes();
    bytes
        .next()
        .is_some_and(|b| b == b'_' || b.is_ascii_alphabetic())
        && bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
}

fn homogeneous_array_type(items: &[SoapValue]) -> Option<&str> {
    let kind = items.first()?.schema_type()?;
    items
        .iter()
        .all(|item| item.schema_type() == Some(kind))
        .then_some(kind)
}

pub(super) fn array_type(items: &[SoapValue]) -> &str {
    homogeneous_array_type(items).unwrap_or("anyType")
}

pub(super) fn expanded_name(name: &str) -> Option<(&str, &str)> {
    name.strip_prefix('{').and_then(|s| s.split_once('}'))
}

fn type_name(kind: &str) -> (&str, &str) {
    expanded_name(kind).unwrap_or((XSD, kind))
}

struct Namespaces<'a> {
    body: Option<&'a str>,
    enc: &'a str,
    use_xsi_array_type: bool,
    declarations: Vec<&'a str>,
}

impl<'a> Namespaces<'a> {
    fn register(&mut self, uri: &'a str) {
        if !uri.is_empty() && !self.declarations.contains(&uri) {
            self.declarations.push(uri);
        }
    }

    fn collect_headers(&mut self, headers: &'a [Header]) {
        for header in headers {
            if header.rpc_operation {
                self.register(&header.namespace);
            }
            if header.encoded {
                self.collect(&header.value);
            } else {
                self.collect_document(&header.value);
            }
            self.register(&header.namespace);
        }
    }

    fn prefix(&self, uri: &str, version: SoapVersion) -> String {
        match uri {
            // encode_add_ns(NULL) → element inherits the envelope prefix.
            "" => version.prefix().into(),
            XSD => "xsd".into(),
            XSI => "xsi".into(),
            XML => "xml".into(),
            uri if uri == self.enc => version.encoding().0.into(),
            SOAP_ENC11 => "SOAP-ENC".into(),
            uri if Some(uri) == self.body => "ns1".into(),
            _ => {
                let index = self
                    .declarations
                    .iter()
                    .copied()
                    .filter(|ns| {
                        Some(*ns) != self.body
                            && !ns.is_empty()
                            && !matches!(*ns, XSI | XSD | SOAP_ENC11)
                            && *ns != self.enc
                    })
                    .position(|ns| ns == uri)
                    .expect("SOAP namespace collected before serialization");
                format!(
                    "ns{}",
                    index + 1 + usize::from(self.body.is_some_and(|ns| !ns.is_empty()))
                )
            }
        }
    }

    fn collect(&mut self, value: &'a SoapValue) {
        match value {
            SoapValue::CallbackXml(fragment) => {
                self.register(type_name(&fragment.kind).0);
                if fragment.xsi_prefix.is_none() {
                    self.register(XSI);
                }
            }
            SoapValue::Shared(_, value) => {
                self.collect(value);
                if matches!(value.as_ref(), SoapValue::Struct(_)) {
                    self.register(self.enc);
                    self.register(XSI);
                }
            }
            SoapValue::Var(var) => {
                self.collect(&var.value);
                if let Some(kind) = &var.kind {
                    self.register(type_name(kind).0);
                    if !matches!(var.value.as_ref(), SoapValue::CallbackXml(fragment) if fragment.xsi_prefix.is_some())
                    {
                        self.register(XSI);
                    }
                }
                if let Some(namespace) = &var.namespace {
                    self.register(namespace);
                }
            }
            SoapValue::Reference(_) => {}
            SoapValue::EncodedArray {
                kind,
                item_kind,
                dimensions,
                items,
                ..
            } => {
                if dimensions.is_some() {
                    self.register(type_name(item_kind).0);
                    self.register(self.enc);
                    for item in items.iter().flatten() {
                        self.collect(item);
                    }
                } else {
                    self.register(XSI);
                }
                if self.use_xsi_array_type || kind == SOAP_ARRAY {
                    self.register(self.enc);
                } else {
                    self.register(type_name(kind).0);
                }
                self.register(XSI);
            }
            SoapValue::Typed(kind, value) => {
                // schema054 xmlns order: xsi, then child xsd:*, then apache Map.
                if is_apache_map(kind) {
                    self.register(XSI);
                    if matches!(
                        value.as_ref(),
                        SoapValue::Struct(_)
                            | SoapValue::Typed(_, _)
                            | SoapValue::Array(_)
                            | SoapValue::EncodedArray { .. }
                            | SoapValue::Attributed { .. }
                    ) {
                        self.collect(value);
                    } else if matches!(value.as_ref(), SoapValue::Null | SoapValue::LiteralNil) {
                        self.register(XSI);
                    }
                    self.register(APACHE_NS);
                    self.register(XSI);
                    return;
                }
                if matches!(value.as_ref(), SoapValue::Null | SoapValue::LiteralNil) {
                    self.register(XSI);
                }
                if matches!(
                    value.as_ref(),
                    SoapValue::Struct(_)
                        | SoapValue::Typed(_, _)
                        | SoapValue::Array(_)
                        | SoapValue::EncodedArray { .. }
                        | SoapValue::Attributed { .. }
                ) {
                    self.collect(value);
                }
                self.register(if kind == SOAP_STRUCT {
                    self.enc
                } else {
                    type_name(kind).0
                });
                self.register(XSI);
            }
            SoapValue::Struct(fields) => {
                for (_, value) in fields {
                    self.collect(value);
                }
            }
            SoapValue::Attributed {
                fields,
                value,
                reserved_types,
                ..
            } => {
                self.collect(value);
                if matches!(value.as_ref(), SoapValue::Null)
                    || matches!(value.as_ref(), SoapValue::Struct(fields) if fields.is_empty())
                {
                    self.register(XSI);
                    self.register(XSD);
                }
                for kind in reserved_types {
                    self.register(type_name(kind).0);
                    self.register(XSI);
                }
                self.collect_attributes(fields);
            }
            SoapValue::Array(items) => {
                let item_kind = homogeneous_array_type(items);
                if let Some(kind) = item_kind {
                    let namespace = if matches!(kind, SOAP_ARRAY | SOAP_STRUCT) {
                        self.enc
                    } else {
                        type_name(kind).0
                    };
                    self.register(namespace);
                }
                self.register(self.enc);
                // The item encoder can retain the SOAP 1.1 namespace under SOAP 1.2.
                self.register(item_kind.map_or(XSD, |kind| type_name(kind).0));
                for item in items {
                    self.collect(item);
                }
                self.register(XSI);
            }
            SoapValue::Null | SoapValue::LiteralNil => self.register(XSI),
            // XSD_ANYXML text nodes carry no schema/xsi type attributes.
            SoapValue::RawXml(_) => {}
            // Array ANYXML children still emit xsi:type on each element (gh25267).
            SoapValue::AnyXml(items) => {
                self.register(XSD);
                self.register(XSI);
                for (_, item) in items {
                    self.collect(item);
                }
            }
            _ => {
                self.register(XSD);
                self.register(XSI);
            }
        }
    }

    fn collect_document(&mut self, value: &'a SoapValue) {
        match value {
            SoapValue::LiteralNil => self.register(XSI),
            SoapValue::Shared(_, value) => self.collect_document(value),
            SoapValue::Var(var) => {
                let payload = match var.value.as_ref() {
                    SoapValue::Typed(_, value) => value,
                    value => value,
                };
                self.collect_document(payload);
                if let Some(kind) = var.kind.as_ref().filter(|_| var.literal_type) {
                    self.register(type_name(kind).0);
                    self.register(XSI);
                }
                if let Some(namespace) = &var.namespace {
                    self.register(namespace);
                }
            }
            SoapValue::Attributed {
                fields,
                value,
                reserved_types,
                ..
            } => {
                self.collect_document(value);
                for kind in reserved_types {
                    self.register(type_name(kind).0);
                    self.register(XSI);
                }
                self.collect_attributes(fields);
            }
            SoapValue::Typed(kind, value) => {
                self.collect_document(value);
                self.register(type_name(kind).0);
                self.register(XSI);
            }
            SoapValue::EncodedArray {
                item_kind,
                dimensions,
                items,
                ..
            } => {
                if dimensions.is_some() {
                    self.register(type_name(item_kind).0);
                }
                for item in items.iter().flatten() {
                    self.collect_document(item);
                }
            }
            SoapValue::Struct(fields) => {
                for (name, value) in fields {
                    self.collect_document(value);
                    if let Some((uri, _)) = expanded_name(name) {
                        self.register(uri);
                    }
                }
            }
            SoapValue::Array(items) => {
                for value in items {
                    self.collect_document(value);
                }
            }
            // Document literal responses that inject xsd:schema via ANYXML need
            // the XSD prefix declared on the envelope (bug30106). Unprefixed
            // fragments (bug40609) must not pull xmlns:xsd onto the envelope.
            SoapValue::RawXml(xml) if xml.contains("xsd:") => self.register(XSD),
            SoapValue::AnyXml(items) => {
                for (_, item) in items {
                    self.collect_document(item);
                }
            }
            _ => {}
        }
    }

    fn collect_attributes(&mut self, fields: &'a [(String, String)]) {
        for (name, _) in fields {
            if let Some((uri, _)) = expanded_name(name)
                && uri != XML
            {
                self.register(uri);
            }
        }
    }

    fn qname(&self, kind: &str, version: SoapVersion) -> Result<String, &'static str> {
        if matches!(kind, SOAP_STRUCT | SOAP_ARRAY) {
            let (_, local) = type_name(kind);
            return Ok(format!("{}:{local}", version.encoding().0));
        }
        let (uri, local) = type_name(kind);
        if !name_is_valid(local) {
            return Err("Invalid SOAP schema type");
        }
        if uri.is_empty() {
            Ok(local.to_owned())
        } else {
            Ok(format!("{}:{local}", self.prefix(uri, version)))
        }
    }
}

fn has_custom_type(value: &SoapValue) -> bool {
    match value {
        SoapValue::EncodedArray { .. }
        | SoapValue::Var(_)
        | SoapValue::CallbackXml(_)
        | SoapValue::AnyXml(_) => true,
        SoapValue::Typed(kind, value) => kind.starts_with('{') || has_custom_type(value),
        SoapValue::Shared(_, value) => has_custom_type(value),
        SoapValue::Attributed { .. } => true,
        SoapValue::Struct(fields) => fields
            .iter()
            .any(|(name, value)| expanded_name(name).is_some() || has_custom_type(value)),
        SoapValue::Array(items) => items
            .iter()
            .any(|item| item.schema_type() == Some(SOAP_STRUCT) || has_custom_type(item)),
        _ => false,
    }
}

/// Reference labels are assigned in the order objects are first referenced.
#[derive(Default)]
struct ReferenceLayout {
    labels: HashMap<String, String>,
    cyclic: HashSet<String>,
}

fn reference_layout(values: &[(Option<String>, SoapValue)]) -> ReferenceLayout {
    fn visit<'a>(
        value: &'a SoapValue,
        active: &mut HashSet<&'a str>,
        layout: &mut ReferenceLayout,
    ) {
        match value {
            SoapValue::Reference(key) => {
                let next = layout.labels.len() + 1;
                layout
                    .labels
                    .entry(key.clone())
                    .or_insert_with(|| format!("ref{next}"));
                if active.contains(key.as_str()) {
                    layout.cyclic.insert(key.clone());
                }
            }
            SoapValue::Shared(key, value) => {
                active.insert(key);
                visit(value, active, layout);
                active.remove(key.as_str());
            }
            SoapValue::Typed(_, value) => visit(value, active, layout),
            SoapValue::Var(var) => visit(&var.value, active, layout),
            SoapValue::Attributed { value, .. } => visit(value, active, layout),
            SoapValue::Array(items) => {
                for item in items {
                    visit(item, active, layout);
                }
            }
            SoapValue::EncodedArray { items, .. } => {
                for item in items.iter().flatten() {
                    visit(item, active, layout);
                }
            }
            SoapValue::AnyXml(items) => {
                for (_, item) in items {
                    visit(item, active, layout);
                }
            }
            SoapValue::SparseArray(items) => {
                for (_, item) in items {
                    visit(item, active, layout);
                }
            }
            SoapValue::Struct(fields) => {
                for (_, value) in fields {
                    visit(value, active, layout);
                }
            }
            _ => {}
        }
    }
    let mut layout = ReferenceLayout::default();
    let mut active = HashSet::new();
    for (_, value) in values {
        visit(value, &mut active, &mut layout);
    }
    layout
}

fn write_value(
    out: &mut String,
    version: SoapVersion,
    name: &str,
    value: &SoapValue,
    encoded: bool,
    namespaces: &Namespaces<'_>,
    refs: Option<&ReferenceLayout>,
) -> Result<(), &'static str> {
    write_value_with_header(
        out, version, name, value, encoded, namespaces, None, refs, false,
    )
}

#[allow(
    clippy::too_many_arguments,
    reason = "Keep SOAP wire options and encoding context explicit"
)]
fn write_value_with_header(
    out: &mut String,
    version: SoapVersion,
    name: &str,
    value: &SoapValue,
    encoded: bool,
    namespaces: &Namespaces<'_>,
    header: Option<&Header>,
    refs: Option<&ReferenceLayout>,
    fixed_name: bool,
) -> Result<(), &'static str> {
    let (var, data) = match value {
        SoapValue::Var(var) => (Some(var), var.value.as_ref()),
        value => (None, value),
    };
    if let SoapValue::CallbackXml(fragment) = data {
        let mut name = if fixed_name {
            expanded_name(name).map_or_else(
                || name.to_owned(),
                |(uri, local)| format!("{}:{local}", namespaces.prefix(uri, version)),
            )
        } else if let Some(name) = var.and_then(|var| var.name.as_ref()) {
            if !name_is_valid(name) {
                return Err("Invalid XML element name");
            }
            name.clone()
        } else if fragment.name == "BOGUS" {
            name.to_owned()
        } else {
            fragment.name.clone()
        };
        if !name.contains(':')
            && let Some(namespace) = var.and_then(|var| var.namespace.as_deref())
        {
            name = format!("{}:{name}", namespaces.prefix(namespace, version));
        }
        write!(out, "<{name}{}", fragment.attributes).unwrap();
        if encoded {
            let kind = var
                .and_then(|var| var.kind.as_deref())
                .unwrap_or(&fragment.kind);
            let kind = namespaces.qname(kind, version)?;
            let prefix = fragment.xsi_prefix.as_deref().unwrap_or("xsi");
            write!(out, " {prefix}:type=\"{kind}\"").unwrap();
        }
        if let Some(header) = header {
            write_header_attributes(out, version, header);
        }
        if let Some(content) = &fragment.content {
            write!(out, ">{content}</{name}>").unwrap();
        } else {
            out.push_str("/>");
        }
        return Ok(());
    }
    // to_xml_any: xmlStringTextNoenc — serialize_zval does not rename to paramN.
    if let SoapValue::RawXml(xml) = data {
        out.push_str(xml);
        return Ok(());
    }
    // to_xml_any array branch: splice each entry as a sibling of the parent
    // (integer keys keep BOGUS / the encoder name; string keys rename).
    if let SoapValue::AnyXml(items) = data {
        for (name, item) in items {
            let fixed = !name.is_empty();
            let name = if fixed { name.as_str() } else { "BOGUS" };
            write_value_with_header(
                out, version, name, item, encoded, namespaces, None, refs, fixed,
            )?;
        }
        return Ok(());
    }
    let (metadata, value) = match value {
        SoapValue::Var(var) => (Some(var), var.value.as_ref()),
        value => (None, value),
    };
    let (shared_key, value) = match value {
        SoapValue::Shared(key, value) => (Some(key), value.as_ref()),
        value => (None, value),
    };
    let fixed_name = fixed_name || header.is_some();
    let (declared_namespace, local_name) =
        expanded_name(name).map_or((None, name), |(uri, local)| (Some(uri), local));
    let local_name = if fixed_name {
        local_name
    } else {
        metadata
            .and_then(|var| var.name.as_deref())
            .unwrap_or(local_name)
    };
    let namespace =
        declared_namespace.or_else(|| metadata.and_then(|var| var.namespace.as_deref()));
    let name = if let Some(uri) = namespace.filter(|_| header.is_none()) {
        if !namespaces.declarations.contains(&uri) {
            return Err("Invalid XML element name");
        }
        Cow::Owned(format!("{}:{local_name}", namespaces.prefix(uri, version)))
    } else {
        Cow::Borrowed(local_name)
    };
    let (prefix, local) = name.split_once(':').unwrap_or(("", &name));
    if !name_is_valid(local)
        || (!prefix.is_empty()
            && !namespaces
                .declarations
                .iter()
                .any(|ns| namespaces.prefix(ns, version) == prefix)
            && header.is_none())
            && prefix != "xsd"
            && prefix != version.prefix()
    {
        return Err("Invalid XML element name");
    }
    write!(out, "<{name}").unwrap();
    let (enc, _) = version.encoding();
    if let SoapValue::Reference(key) = value {
        let label = refs
            .and_then(|refs| refs.labels.get(key))
            .ok_or("Missing SOAP reference definition")?;
        match version {
            SoapVersion::V11 => write!(out, " href=\"#{label}\"/>").unwrap(),
            SoapVersion::V12 => write!(out, " {enc}:ref=\"#{label}\"/>").unwrap(),
        }
        return Ok(());
    }
    let identity = shared_key.and_then(|key| {
        let refs = refs?;
        Some((refs.labels.get(key)?, refs.cyclic.contains(key)))
    });
    if let Some((label, true)) = identity {
        write_identity(out, version, label);
    }
    let mut payload = value;
    while let SoapValue::Typed(_, value) = payload {
        payload = value;
    }
    let (attributes, payload, after_type) = match payload {
        SoapValue::Attributed {
            fields,
            value,
            after_type,
            ..
        } => (fields.as_slice(), value.as_ref(), *after_type),
        _ => (&[][..], payload, false),
    };
    if matches!(payload, SoapValue::LiteralNil) {
        out.push_str(" xsi:nil=\"true\"");
    }
    if encoded
        && matches!(
            payload,
            SoapValue::Null
                | SoapValue::EncodedArray {
                    dimensions: None,
                    ..
                }
        )
    {
        out.push_str(" xsi:nil=\"true\"");
    }
    if !after_type {
        write_attributes(out, version, namespaces, attributes)?;
    }
    let explicit = metadata
        .filter(|var| encoded || var.literal_type)
        .and_then(|var| var.kind.as_deref());
    if encoded {
        if let SoapValue::EncodedArray {
            kind,
            item_kind,
            dimensions,
            ..
        } = value
        {
            if let Some(dimensions) = dimensions {
                let item_kind = if item_kind == "anyType" && version == SoapVersion::V11 {
                    "ur-type"
                } else {
                    item_kind
                };
                let item_kind = namespaces.qname(item_kind, version)?;
                write_array_type(out, version, &item_kind, dimensions);
            }
            if let Some(kind) = explicit {
                let kind = namespaces.qname(kind, version)?;
                write!(out, " xsi:type=\"{kind}\"").unwrap();
            } else if namespaces.use_xsi_array_type {
                write!(out, " xsi:type=\"{enc}:Array\"").unwrap();
            } else {
                let kind = namespaces.qname(kind, version)?;
                write!(out, " xsi:type=\"{kind}\"").unwrap();
            }
        } else if let SoapValue::Array(items) = payload {
            let kind = array_type(items);
            let kind = if kind == "anyType" && version == SoapVersion::V11 {
                "ur-type"
            } else {
                kind
            };
            let kind = namespaces.qname(kind, version)?;
            write_array_type(out, version, &kind, &[items.len()]);
            if let Some(kind) = explicit.or(match value {
                SoapValue::Typed(kind, _) => Some(kind.as_str()),
                _ => None,
            }) {
                let kind = namespaces.qname(kind, version)?;
                write!(out, " xsi:type=\"{kind}\"").unwrap();
            } else {
                write!(out, " xsi:type=\"{enc}:Array\"").unwrap();
            }
        } else if let Some(kind) = explicit.or_else(|| match value {
            // to_xml_list never calls set_ns_and_type (gh15711 NMTOKENS).
            SoapValue::Typed(kind, _) if is_xsd_list_type(kind) => None,
            value => value.schema_type(),
        }) {
            let kind = namespaces.qname(kind, version)?;
            write!(out, " xsi:type=\"{kind}\"").unwrap();
        } else if shared_key.is_some() && matches!(value, SoapValue::Struct(_)) {
            write!(out, " xsi:type=\"{enc}:Struct\"").unwrap();
        }
    } else if let Some(kind) = explicit.or_else(|| match value {
        SoapValue::Typed(kind, _) if metadata.is_none() && kind.starts_with('{') => {
            Some(kind.as_str())
        }
        _ => None,
    }) {
        let kind = namespaces.qname(kind, version)?;
        write!(out, " xsi:type=\"{kind}\"").unwrap();
    }
    if let Some((label, false)) = identity {
        write_identity(out, version, label);
    }
    if after_type {
        write_attributes(out, version, namespaces, attributes)?;
    }
    if let Some(header) = header {
        write_header_attributes(out, version, header);
    }
    let value = payload;
    if matches!(value, SoapValue::Null | SoapValue::LiteralNil)
        || matches!(value, SoapValue::Array(items) if items.is_empty())
        || matches!(value, SoapValue::EncodedArray { items, .. } if items.is_empty())
        || matches!(value, SoapValue::Struct(fields) if fields.is_empty())
    {
        out.push_str("/>");
        return Ok(());
    }
    out.push('>');
    match value {
        SoapValue::Null
        | SoapValue::LiteralNil
        | SoapValue::Typed(_, _)
        | SoapValue::Var(_)
        | SoapValue::Source(_, _)
        | SoapValue::CallbackXml(_)
        | SoapValue::RawXml(_)
        | SoapValue::AnyXml(_)
        | SoapValue::Attributed { .. }
        | SoapValue::Shared(_, _)
        | SoapValue::Reference(_) => {}
        SoapValue::String(value) => escape(out, value, false),
        SoapValue::Binary(value) => {
            let text = match std::str::from_utf8(value) {
                Ok(text) => text,
                Err(_) => {
                    return Err(super::invalid_utf8_message(value));
                }
            };
            escape(out, text, false);
        }
        SoapValue::Int(value) => write!(out, "{value}").unwrap(),
        SoapValue::Float(value) if value.is_nan() => out.push_str("NAN"),
        SoapValue::Float(value) if *value == f64::INFINITY => out.push_str("INF"),
        SoapValue::Float(value) if *value == f64::NEG_INFINITY => out.push_str("-INF"),
        SoapValue::Float(value) => write!(out, "{value}").unwrap(),
        SoapValue::Bool(value) => write!(out, "{value}").unwrap(),
        SoapValue::Array(items) => {
            for item in items {
                if !encoded && let Some(kind) = item.schema_type() {
                    write_value(
                        out,
                        version,
                        &format!("xsd:{kind}"),
                        item,
                        false,
                        namespaces,
                        refs,
                    )?;
                } else {
                    write_value_with_header(
                        out, version, "item", item, encoded, namespaces, None, refs, true,
                    )?;
                }
            }
        }
        SoapValue::EncodedArray {
            item_name, items, ..
        } => {
            let name = item_name.as_deref().unwrap_or("item");
            for item in items {
                write_value_with_header(
                    out,
                    version,
                    name,
                    item.as_ref().unwrap_or(&SoapValue::Null),
                    encoded && item.is_some(),
                    namespaces,
                    None,
                    refs,
                    true,
                )?;
            }
        }
        SoapValue::SparseArray(_) => return Err("Unexpected decoded SOAP array"),
        SoapValue::Struct(fields) => {
            for (name, value) in fields {
                let fixed_name = !name.is_empty();
                let name = if fixed_name { name } else { "BOGUS" };
                write_value_with_header(
                    out, version, name, value, encoded, namespaces, None, refs, fixed_name,
                )?;
            }
        }
    }
    write!(out, "</{name}>").unwrap();
    Ok(())
}

fn write_header_attributes(out: &mut String, version: SoapVersion, header: &Header) {
    let env = version.prefix();
    if header.rpc_operation && header.encoded && version == SoapVersion::V12 {
        write!(out, " {env}:encodingStyle=\"{SOAP_ENC12}\"").unwrap();
    }
    if header.must_understand {
        let value = if version == SoapVersion::V11 {
            "1"
        } else {
            "true"
        };
        write!(out, " {env}:mustUnderstand=\"{value}\"").unwrap();
    }
    if let Some(role) = &header.role {
        let attribute = if version == SoapVersion::V11 {
            "actor"
        } else {
            "role"
        };
        write!(out, " {env}:{attribute}=\"").unwrap();
        escape(out, role, true);
        out.push('"');
    }
}

fn write_attributes(
    out: &mut String,
    version: SoapVersion,
    namespaces: &Namespaces<'_>,
    fields: &[(String, String)],
) -> Result<(), &'static str> {
    for (name, value) in fields {
        let (uri, local) = expanded_name(name).unwrap_or(("", name));
        if !name_is_valid(local)
            || local == "xmlns"
            || (!uri.is_empty() && uri != XML && !namespaces.declarations.contains(&uri))
        {
            return Err("Invalid XML attribute name");
        }
        out.push(' ');
        if !uri.is_empty() {
            out.push_str(&namespaces.prefix(uri, version));
            out.push(':');
        }
        write!(out, "{local}=\"").unwrap();
        escape(out, value, true);
        out.push('"');
    }
    Ok(())
}

fn write_identity(out: &mut String, version: SoapVersion, label: &str) {
    let (enc, _) = version.encoding();
    match version {
        SoapVersion::V11 => write!(out, " id=\"{label}\"").unwrap(),
        SoapVersion::V12 => write!(out, " {enc}:id=\"{label}\"").unwrap(),
    }
}

fn write_array_type(out: &mut String, version: SoapVersion, kind: &str, dimensions: &[usize]) {
    let (enc, _) = version.encoding();
    let separator = match version {
        SoapVersion::V11 => {
            write!(out, " {enc}:arrayType=\"{kind}[").unwrap();
            ','
        }
        SoapVersion::V12 => {
            write!(out, " {enc}:itemType=\"{kind}\" {enc}:arraySize=\"").unwrap();
            ' '
        }
    };
    for (index, extent) in dimensions.iter().enumerate() {
        if index > 0 {
            out.push(separator);
        }
        write!(out, "{extent}").unwrap();
    }
    if version == SoapVersion::V11 {
        out.push(']');
    }
    out.push('"');
}

#[allow(
    clippy::too_many_arguments,
    reason = "Keep SOAP wire options and encoding context explicit"
)]
pub(super) fn encode_message(
    version: SoapVersion,
    uri: &str,
    method: &str,
    values: &[(Option<String>, SoapValue)],
    encoded: bool,
    response_parts: Option<usize>,
    headers: &[Header],
    use_xsi_array_type: bool,
) -> Result<String, &'static str> {
    encode_message_ex(
        version,
        uri,
        method,
        values,
        encoded,
        response_parts,
        headers,
        use_xsi_array_type,
        false,
    )
}

#[allow(
    clippy::too_many_arguments,
    reason = "Keep SOAP wire options and encoding context explicit"
)]
pub(super) fn encode_message_ex(
    version: SoapVersion,
    uri: &str,
    method: &str,
    values: &[(Option<String>, SoapValue)],
    encoded: bool,
    response_parts: Option<usize>,
    headers: &[Header],
    use_xsi_array_type: bool,
    emit_empty_header: bool,
) -> Result<String, &'static str> {
    // Non-WSDL clients may call __soapCall('') — soap.c still builds a request
    // and dispatches __doRequest (bug54911). Reject only non-empty invalid names.
    if !method.is_empty() && !name_is_valid(method) {
        return Err("Invalid SOAP operation name");
    }
    let env = version.prefix();
    let (_, enc_ns) = version.encoding();
    let response = response_parts.is_some();
    let rpc_result = if version == SoapVersion::V12 && response_parts == Some(1) {
        values
            .first()
            .map(|(name, _)| name.as_deref().unwrap_or("return"))
    } else {
        None
    };
    let tag = if response {
        format!("{method}Response")
    } else {
        method.to_owned()
    };
    let refs = encoded.then(|| reference_layout(values));
    let (mut out, namespaces) = envelope_open(
        version,
        uri,
        headers,
        encoded,
        values,
        use_xsi_array_type,
        response,
        emit_empty_header,
    )?;
    let prefix = namespaces.prefix(uri, version);
    write!(out, "<{env}:Body").unwrap();
    if rpc_result.is_some() {
        write!(out, " xmlns:rpc=\"{RPC}\"").unwrap();
    }
    write!(out, "><{prefix}:{tag}").unwrap();
    if version == SoapVersion::V12 && (encoded || !response && headers.iter().any(|h| h.encoded)) {
        write!(out, " {env}:encodingStyle=\"{enc_ns}\"").unwrap();
    }
    if values.is_empty() {
        out.push_str("/>");
    } else {
        out.push('>');
        if let Some(name) = rpc_result {
            out.push_str("<rpc:result>");
            escape(&mut out, name, false);
            out.push_str("</rpc:result>");
        }
        for (index, (name, value)) in values.iter().enumerate() {
            let default_name;
            let name = match name {
                Some(name) => name,
                None if response => "return",
                None => {
                    default_name = format!("param{index}");
                    &default_name
                }
            };
            write_value(
                &mut out,
                version,
                name,
                value,
                encoded,
                &namespaces,
                refs.as_ref(),
            )?;
        }
        write!(out, "</{prefix}:{tag}>").unwrap();
    }
    writeln!(out, "</{env}:Body></{env}:Envelope>").unwrap();
    Ok(out)
}

#[allow(
    clippy::too_many_arguments,
    reason = "Keep SOAP wire options and encoding context explicit"
)]
fn envelope_open<'a>(
    version: SoapVersion,
    uri: &'a str,
    headers: &'a [Header],
    encoded: bool,
    values: &'a [(Option<String>, SoapValue)],
    use_xsi_array_type: bool,
    response: bool,
    emit_empty_header: bool,
) -> Result<(String, Namespaces<'a>), &'static str> {
    let env = version.prefix();
    let (_, enc_ns) = version.encoding();
    let mut out = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<{env}:Envelope xmlns:{env}=\"{}\"",
        version.ns()
    );
    let mut namespaces = Namespaces {
        body: (!response).then_some(uri),
        enc: enc_ns,
        use_xsi_array_type,
        declarations: Vec::new(),
    };
    if response {
        namespaces.collect_headers(headers);
    }
    // RPC always has an operation namespace entry, including an empty URI.
    if !namespaces.declarations.contains(&uri) {
        namespaces.declarations.push(uri);
    }
    if encoded {
        for (_, value) in values {
            namespaces.collect(value);
        }
    } else if !encoded && values.iter().any(|(_, value)| has_custom_type(value)) {
        for (_, value) in values {
            namespaces.collect_document(value);
        }
    } else if values.iter().any(|(_, value)| value.uses_schema(false)) {
        namespaces.register(XSD);
    }
    if !response {
        namespaces.collect_headers(headers);
    }
    let encoded = encoded
        || headers
            .iter()
            .any(|header| header.encoded && (!response || header.rpc_operation));
    if encoded {
        namespaces.register(XSD);
        namespaces.register(enc_ns);
    }
    for ns in namespaces.declarations.iter().copied() {
        // Empty URI reuses the envelope prefix; no xmlns: declaration.
        if ns.is_empty() {
            continue;
        }
        let prefix = namespaces.prefix(ns, version);
        write!(out, " xmlns:{prefix}=\"").unwrap();
        escape(&mut out, ns, true);
        out.push('"');
    }
    if encoded && version == SoapVersion::V11 {
        write!(out, " {env}:encodingStyle=\"{enc_ns}\"").unwrap();
    }
    out.push('>');
    write_headers(&mut out, version, headers, &namespaces, emit_empty_header)?;
    Ok((out, namespaces))
}

fn write_headers(
    out: &mut String,
    version: SoapVersion,
    headers: &[Header],
    namespaces: &Namespaces<'_>,
    emit_empty: bool,
) -> Result<(), &'static str> {
    if headers.is_empty() {
        if emit_empty {
            let env = version.prefix();
            write!(out, "<{env}:Header/>").unwrap();
        }
        return Ok(());
    }
    let env = version.prefix();
    write!(out, "<{env}:Header>").unwrap();
    for header in headers {
        if !name_is_valid(&header.name) {
            return Err("Invalid SOAP header name");
        }
        let name = if header.namespace.is_empty() {
            header.name.clone()
        } else {
            format!(
                "{}:{}",
                namespaces.prefix(&header.namespace, version),
                header.name
            )
        };
        write_value_with_header(
            out,
            version,
            &name,
            &header.value,
            header.encoded,
            namespaces,
            Some(header),
            None,
            true,
        )?;
    }
    write!(out, "</{env}:Header>").unwrap();
    Ok(())
}

pub(super) fn encode_document(
    version: SoapVersion,
    parts: &[(Option<&str>, &str, SoapValue)],
    headers: &[Header],
    response: bool,
) -> Result<String, &'static str> {
    let env = version.prefix();
    let mut namespaces = Namespaces {
        body: None,
        enc: version.encoding().1,
        use_xsi_array_type: false,
        declarations: Vec::new(),
    };
    if response {
        namespaces.collect_headers(headers);
    }
    for (namespace, _, value) in parts {
        namespaces.collect_document(value);
        if let Some(namespace) = namespace {
            namespaces.register(namespace);
        }
    }
    if !response {
        namespaces.collect_headers(headers);
    }
    let encoded = headers
        .iter()
        .any(|header| header.encoded && (!response || header.rpc_operation));
    if encoded {
        namespaces.register(XSD);
        namespaces.register(version.encoding().1);
    }
    let mut out = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<{env}:Envelope xmlns:{env}=\"{}\"",
        version.ns()
    );
    for ns in &namespaces.declarations {
        let prefix = namespaces.prefix(ns, version);
        write!(out, " xmlns:{prefix}=\"").unwrap();
        escape(&mut out, ns, true);
        out.push('"');
    }
    if encoded && version == SoapVersion::V11 {
        write!(out, " {env}:encodingStyle=\"{SOAP_ENC11}\"").unwrap();
    }
    out.push('>');
    write_headers(&mut out, version, headers, &namespaces, false)?;
    if parts.is_empty() {
        write!(out, "<{env}:Body/>").unwrap();
    } else {
        write!(out, "<{env}:Body>").unwrap();
        for (namespace, name, value) in parts {
            if !name_is_valid(name) {
                return Err("Invalid SOAP document element name");
            }
            let scoped = namespace.map(|ns| format!("{{{ns}}}{name}"));
            let wire_name = scoped.as_deref().unwrap_or(name);
            write_value_with_header(
                &mut out,
                version,
                wire_name,
                value,
                false,
                &namespaces,
                None,
                None,
                namespace.is_some(),
            )?;
        }
        write!(out, "</{env}:Body>").unwrap();
    }
    writeln!(out, "</{env}:Envelope>").unwrap();
    Ok(out)
}

pub(super) fn encode_fault(version: SoapVersion, fault: &SoapFault) -> String {
    encode_fault_with_headers(version, fault, &[])
}

pub(super) fn encode_fault_with_headers(
    version: SoapVersion,
    fault: &SoapFault,
    headers: &[Header],
) -> String {
    encode_fault_xml(version, fault, fault.detail.as_ref(), headers)
        .or_else(|_| encode_fault_xml(version, fault, None, headers))
        .unwrap_or_else(|_| encode_fault_xml(version, fault, None, &[]).unwrap())
}

fn encode_fault_xml(
    version: SoapVersion,
    fault: &SoapFault,
    detail: Option<&FaultDetail>,
    headers: &[Header],
) -> Result<String, &'static str> {
    let env = version.prefix();
    let (_, enc_ns) = version.encoding();
    let mut namespaces = Namespaces {
        body: None,
        enc: enc_ns,
        use_xsi_array_type: false,
        declarations: Vec::new(),
    };
    namespaces.collect_headers(headers);
    if let Some(ns) = fault.namespace.as_deref().filter(|ns| *ns != version.ns()) {
        namespaces.register(ns);
    }
    let encoded = match detail {
        Some(FaultDetail::Generic(value)) => {
            namespaces.collect_document(value);
            false
        }
        Some(FaultDetail::Bound {
            namespace,
            encoded,
            value,
            ..
        }) => {
            if *encoded {
                namespaces.collect(value);
            } else {
                namespaces.collect_document(value);
            }
            if let Some(namespace) = namespace {
                namespaces.register(namespace);
            }
            if *encoded {
                namespaces.register(XSD);
                namespaces.register(enc_ns);
            }
            *encoded
        }
        None => false,
    };
    let any_encoded = encoded || headers.iter().any(|header| header.encoded);
    if any_encoded {
        namespaces.register(XSD);
        namespaces.register(enc_ns);
    }
    let mut out = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<{env}:Envelope xmlns:{env}=\"{}\"",
        version.ns()
    );
    for ns in &namespaces.declarations {
        let prefix = namespaces.prefix(ns, version);
        write!(out, " xmlns:{prefix}=\"").unwrap();
        escape(&mut out, ns, true);
        out.push('"');
    }
    if any_encoded && version == SoapVersion::V11 {
        write!(out, " {env}:encodingStyle=\"{enc_ns}\"").unwrap();
    }
    out.push('>');
    write_headers(&mut out, version, headers, &namespaces, false)?;
    write!(out, "<{env}:Body><{env}:Fault>").unwrap();
    if !fault.code.is_empty() {
        match version {
            SoapVersion::V11 => out.push_str("<faultcode>"),
            SoapVersion::V12 => write!(out, "<{env}:Code><{env}:Value>").unwrap(),
        }
        if let Some(ns) = fault.namespace.as_deref().filter(|ns| !ns.is_empty()) {
            let prefix = if ns == version.ns() {
                env.into()
            } else {
                namespaces.prefix(ns, version)
            };
            write!(out, "{prefix}:").unwrap();
        }
        escape(&mut out, &fault.code, false);
        match version {
            SoapVersion::V11 => out.push_str("</faultcode>"),
            SoapVersion::V12 => write!(out, "</{env}:Value></{env}:Code>").unwrap(),
        }
    }
    match version {
        SoapVersion::V11 => out.push_str("<faultstring>"),
        SoapVersion::V12 => {
            write!(out, "<{env}:Reason><{env}:Text xml:lang=\"").unwrap();
            escape(&mut out, &fault.language, true);
            out.push_str("\">");
        }
    }
    escape(&mut out, &fault.reason, false);
    match version {
        SoapVersion::V11 => {
            out.push_str("</faultstring>");
            if let Some(actor) = &fault.actor {
                out.push_str("<faultactor>");
                escape(&mut out, actor, false);
                out.push_str("</faultactor>");
            }
        }
        SoapVersion::V12 => write!(out, "</{env}:Text></{env}:Reason>").unwrap(),
    }
    let detail_name = if version == SoapVersion::V11 {
        "detail"
    } else {
        "env:Detail"
    };
    match detail {
        Some(FaultDetail::Generic(value)) => {
            write_value_with_header(
                &mut out,
                version,
                detail_name,
                value,
                false,
                &namespaces,
                None,
                None,
                false,
            )?;
        }
        Some(FaultDetail::Bound {
            name,
            namespace,
            value,
            ..
        }) => {
            let name = namespace
                .as_deref()
                .map_or_else(|| name.clone(), |ns| format!("{{{ns}}}{name}"));
            write!(out, "<{detail_name}>").unwrap();
            let start = out.len();
            write_value_with_header(
                &mut out,
                version,
                &name,
                value,
                encoded,
                &namespaces,
                None,
                None,
                name.starts_with('{'),
            )?;
            if encoded && version == SoapVersion::V12 {
                let end = out[start..]
                    .find('>')
                    .map(|index| start + index)
                    .ok_or("Invalid SOAP fault detail")?;
                let end = end - usize::from(out.as_bytes()[end - 1] == b'/');
                out.insert_str(end, &format!(" {env}:encodingStyle=\"{enc_ns}\""));
            }
            write!(out, "</{detail_name}>").unwrap();
        }
        None => {}
    }
    writeln!(out, "</{env}:Fault></{env}:Body></{env}:Envelope>").unwrap();
    Ok(out)
}

fn children(doc: &Document, node: NodeId) -> impl Iterator<Item = NodeId> + '_ {
    doc.children(node).filter(|node| doc.is_element(*node))
}

fn child(doc: &Document, node: NodeId, name: &str) -> Option<NodeId> {
    children(doc, node).find(|node| doc.node_name(*node) == Some(name))
}

fn attr<'a>(doc: &'a Document, node: NodeId, ns: &str, name: &str) -> Option<&'a str> {
    doc.attributes(node).iter().find_map(|attribute| {
        (attribute.namespace.as_deref() == Some(ns) && attribute.name == name)
            .then_some(attribute.value.as_str())
    })
}

/// php_soap.h: SOAP_MAX_DECODE_DEPTH = SOAP_MAX_XML_DEPTH * 2.
const MAX_DECODE_DEPTH: usize = 4096;

struct DecodeContext {
    ids: HashMap<String, NodeId>,
    /// Fully decoded id nodes → later hrefs become SoapValue::Reference.
    emitted: HashSet<NodeId>,
    /// Nodes currently on the decode stack (SOAP 1.1 href cycles).
    active: HashSet<NodeId>,
    sources: bool,
}

impl DecodeContext {
    fn id(doc: &Document, node: NodeId, version: SoapVersion) -> Option<&str> {
        match version {
            SoapVersion::V11 => doc.attributes(node).iter().find_map(|attribute| {
                (attribute.name == "id" && attribute.namespace.is_none())
                    .then_some(attribute.value.as_str())
            }),
            SoapVersion::V12 => attr(doc, node, version.encoding().1, "id"),
        }
    }

    fn build(doc: &Document, root: NodeId, version: SoapVersion, sources: bool) -> Self {
        let mut ids = HashMap::new();
        let mut stack = vec![root];
        while let Some(node) = stack.pop() {
            if let Some(id) = Self::id(doc, node, version) {
                ids.entry(id.to_owned()).or_insert(node);
            }
            let children: Vec<_> = children(doc, node).collect();
            stack.extend(children.into_iter().rev());
        }
        Self {
            ids,
            emitted: HashSet::new(),
            active: HashSet::new(),
            sources,
        }
    }
}

fn nesting_too_deep() -> String {
    "SOAP-ERROR: Encoding: Nesting level too deep".into()
}

fn decode_value(
    doc: &Document,
    node: NodeId,
    version: SoapVersion,
    context: &mut DecodeContext,
    depth: usize,
) -> Result<SoapValue, String> {
    decode_typed_value(doc, node, version, context, depth, None)
}

fn decode_typed_value(
    doc: &Document,
    node: NodeId,
    version: SoapVersion,
    context: &mut DecodeContext,
    depth: usize,
    item_type: Option<&str>,
) -> Result<SoapValue, String> {
    if depth == 0 {
        return Err(nesting_too_deep());
    }
    let reference = match version {
        SoapVersion::V11 => doc
            .attributes(node)
            .iter()
            .find_map(|a| (a.name == "href" && a.namespace.is_none()).then_some(a.value.as_str())),
        SoapVersion::V12 => attr(doc, node, version.encoding().1, "ref"),
    };
    if let Some(reference) = reference {
        let id = match reference.strip_prefix('#') {
            Some(id) => id,
            None if version == SoapVersion::V12 => reference,
            None => {
                return Err(format!(
                    "SOAP-ERROR: Encoding: External reference '{reference}'"
                ));
            }
        };
        let target =
            context.ids.get(id).copied().ok_or_else(|| {
                format!("SOAP-ERROR: Encoding: Unresolved reference '{reference}'")
            })?;
        if target == node {
            return Err(format!(
                "SOAP-ERROR: Encoding: Violation of id and ref information items '{reference}'"
            ));
        }
        return decode_typed_value(doc, target, version, context, depth - 1, item_type);
    }
    let identity = DecodeContext::id(doc, node, version);
    if let Some(id) = identity {
        // Completed decode of this id → shared SoapValue::Reference (multi-ref).
        if context.emitted.contains(&node) {
            return Ok(SoapValue::Reference(id.to_owned()));
        }
        // Still on the stack → cycle. Object self-href becomes a shared
        // SoapValue::Reference (bug55323 *RECURSION*). Array self-href must
        // fault (GHSA-rgrp href-cycle); PHP keeps walking until depth trips,
        // which overflows the native stack here, so fault immediately.
        if context.active.contains(&node) {
            let array_type = encoding_attribute(doc, node, "arrayType");
            let array_size = encoding_attribute(doc, node, "arraySize");
            let is_array = array_type.is_some()
                || array_size.is_some()
                || matches!(
                    attr(doc, node, XSI, "type").map(|kind| super::wsdl::qname(doc, node, kind)),
                    Some((Some(SOAP_ENC11 | SOAP_ENC12), "Array"))
                );
            if is_array {
                return Err(nesting_too_deep());
            }
            return Ok(SoapValue::Reference(id.to_owned()));
        }
        context.active.insert(node);
    }
    let decoded = decode_node(doc, node, version, context, depth - 1, item_type);
    if identity.is_some() {
        context.active.remove(&node);
        if decoded.is_ok() {
            context.emitted.insert(node);
        }
    }
    let mut value = decoded?;
    let fields: Vec<_> = doc
        .attributes(node)
        .iter()
        .filter_map(|attribute| {
            let namespace = attribute.namespace.as_deref();
            if attribute.name == "xmlns"
                || attribute.prefix.as_deref() == Some("xmlns")
                || matches!(
                    namespace,
                    Some(XSI | SOAP_ENC11 | SOAP_ENC12 | "http://www.w3.org/2000/xmlns/")
                )
                || namespace == Some(version.ns())
                || namespace == Some(version.encoding().1)
            {
                return None;
            }
            let name = namespace.filter(|ns| !ns.is_empty()).map_or_else(
                || attribute.name.clone(),
                |ns| format!("{{{ns}}}{}", attribute.name),
            );
            Some((name, attribute.value.clone()))
        })
        .collect();
    if !fields.is_empty() {
        let attributed = |value| SoapValue::Attributed {
            fields,
            value: Box::new(value),
            after_type: false,
            reserved_types: Vec::new(),
        };
        value = match value {
            SoapValue::Typed(kind, value) => SoapValue::Typed(kind, Box::new(attributed(*value))),
            value => attributed(value),
        };
    }
    let raw_text = has_only_cdata(doc, node);
    if context.sources || raw_text {
        let explicit = attr(doc, node, XSI, "type").map(|kind| {
            let (namespace, local) = super::wsdl::qname(doc, node, kind);
            format!("{{{}}}{local}", namespace.unwrap_or(""))
        });
        value = SoapValue::Source(
            XmlSource {
                node,
                explicit,
                declared: item_type.map(|kind| format!("{{{XSD}}}{kind}")),
                raw_text,
            },
            Box::new(value),
        );
    }
    Ok(match identity {
        Some(id) => SoapValue::Shared(id.to_owned(), Rc::new(value)),
        None => value,
    })
}

fn has_only_cdata(doc: &Document, node: NodeId) -> bool {
    let mut children = value_children(doc, node);
    children
        .next()
        .is_some_and(|child| matches!(doc.node(child).kind, NodeKind::CData { .. }))
        && children.next().is_none()
}

fn value_children(doc: &Document, node: NodeId) -> impl Iterator<Item = NodeId> + '_ {
    doc.children(node)
        .filter(|&child| match &doc.node(child).kind {
            NodeKind::Element { .. } | NodeKind::CData { .. } => true,
            NodeKind::Text { content } => !content.trim_ascii().is_empty(),
            _ => false,
        })
}

fn decode_node(
    doc: &Document,
    node: NodeId,
    version: SoapVersion,
    context: &mut DecodeContext,
    depth: usize,
    item_type: Option<&str>,
) -> Result<SoapValue, String> {
    if attr(doc, node, XSI, "nil").is_some() {
        return Ok(SoapValue::Null);
    }
    let explicit = attr(doc, node, XSI, "type").map(|kind| super::wsdl::qname(doc, node, kind));
    let kind = explicit.map(|(_, kind)| kind);
    if let Some(declared) = item_type {
        let scalar = match explicit {
            Some((Some(XSD), kind)) if is_xsd_scalar(kind) => Some(kind),
            Some(_) => None,
            None if is_xsd_scalar(declared) => Some(declared),
            None => None,
        };
        if let Some(scalar) = scalar {
            return decode_array_scalar(doc, node, scalar);
        }
    }
    let custom_type = explicit.and_then(|(namespace, kind)| {
        namespace
            .filter(|ns| *ns != XSD && *ns != version.encoding().1)
            .map(|ns| format!("{{{ns}}}{kind}"))
    });
    // SOAP-ENC:Struct is filtered out of custom_type above; still wrap so
    // classmap can resolve type_str "Struct" (segfault_assertion_props).
    let soap_struct = matches!(explicit, Some((Some(SOAP_ENC11 | SOAP_ENC12), "Struct")));
    let array_type = encoding_attribute(doc, node, "arrayType");
    let array_size = encoding_attribute(doc, node, "arraySize");
    let array_item = encoding_attribute(doc, node, "itemType");
    if kind == Some("Array") || array_type.is_some() || array_size.is_some() || array_item.is_some()
    {
        let array_type = array_type.and_then(arrays::soap11_type);
        let dimensions = if let Some((_, size)) = array_type {
            size.split(',')
                .map(arrays::soap11_extent)
                .collect::<Result<Vec<_>, _>>()?
        } else if let Some(size) = array_size {
            arrays::soap12_dimensions(size)?
        } else {
            Vec::new()
        };
        if dimensions.len() > arrays::MAX_RANK {
            // PHP has no rank ceiling; to_zval_array array_init's intermediates
            // until memory_limit (oom_soapclient_call / soapcall). Avoid
            // 1000-deep Rust recursion: charge large runs until the next 2 MiB
            // chunk won't fit (tried=2097152).
            while !crate::mem::overflow_pending() {
                crate::mem::note_alloc(64 * 1024);
            }
            return Ok(SoapValue::Null);
        }
        let item_kind = array_type
            .map(|(kind, _)| kind)
            .or(array_item)
            .map(|kind| super::wsdl::qname(doc, node, kind))
            .filter(|(namespace, _)| *namespace == Some(XSD))
            .map(|(_, kind)| kind);
        let items = children(doc, node)
            .map(|item| {
                let position = encoding_attribute(doc, item, "position");
                let value = if item_kind.is_none()
                    && doc.children(item).next().is_none()
                    && doc.attributes(item).iter().all(|attribute| {
                        attribute.name == "position"
                            && matches!(
                                attribute.namespace.as_deref(),
                                Some(SOAP_ENC11 | SOAP_ENC12)
                            )
                    }) {
                    SoapValue::Null
                } else {
                    decode_typed_value(doc, item, version, context, depth, item_kind)?
                };
                Ok::<_, String>((position, value))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let offset = encoding_attribute(doc, node, "offset");
        return if offset.is_some() || items.iter().any(|(position, _)| position.is_some()) {
            arrays::rebuild_positioned(&dimensions, offset, items)
        } else {
            Ok(arrays::rebuild(
                &dimensions,
                items.into_iter().map(|(_, value)| value).collect(),
            ))
        };
    }
    let mut fields = children(doc, node)
        .filter(|field| {
            doc.node_namespace(*field) != Some(RPC) || doc.node_name(*field) != Some("result")
        })
        .peekable();
    if fields.peek().is_some() {
        let fields = fields
            .map(|field| {
                Ok::<_, String>((
                    doc.node_name(field).unwrap_or_default().to_owned(),
                    decode_value(doc, field, version, context, depth)?,
                ))
            })
            .collect::<Result<Vec<_>, _>>()?;
        if custom_type.as_deref().is_some_and(is_apache_map) {
            return decode_apache_map_fields(fields);
        }
        let fields = SoapValue::Struct(fields);
        let value = match custom_type {
            Some(kind) => SoapValue::Typed(kind, Box::new(fields)),
            None if soap_struct => SoapValue::Typed(SOAP_STRUCT.to_owned(), Box::new(fields)),
            None => fields,
        };
        return Ok(value);
    }
    if custom_type.as_deref().is_some_and(is_apache_map) {
        return Ok(SoapValue::Null);
    }
    let value = decode_scalar(
        kind.filter(|_| custom_type.is_none()),
        doc.text_content(node),
    )?;
    Ok(match (custom_type, value) {
        (Some(kind), value @ SoapValue::String(_)) => SoapValue::Typed(kind, Box::new(value)),
        (_, value) => value,
    })
}

fn encoding_attribute<'a>(doc: &'a Document, node: NodeId, name: &str) -> Option<&'a str> {
    attr(doc, node, SOAP_ENC11, name).or_else(|| attr(doc, node, SOAP_ENC12, name))
}

/// Collapse repeated element names into array properties (to_zval_object_ex).
pub(super) fn group_struct_fields(fields: Vec<(String, SoapValue)>) -> Vec<(String, SoapValue)> {
    let mut grouped = indexmap::IndexMap::<String, Vec<SoapValue>>::new();
    for (name, value) in fields {
        grouped.entry(name).or_default().push(value);
    }
    grouped
        .into_iter()
        .map(|(name, mut values)| {
            let value = if values.len() == 1 {
                values.pop().unwrap()
            } else {
                SoapValue::Array(values)
            };
            (name, value)
        })
        .collect()
}

fn fault_detail_value(value: SoapValue) -> SoapValue {
    match value {
        SoapValue::Struct(fields) => SoapValue::Struct(group_struct_fields(
            fields
                .into_iter()
                .map(|(name, value)| (name, fault_detail_value(value)))
                .collect(),
        )),
        SoapValue::Array(values) => {
            SoapValue::Array(values.into_iter().map(fault_detail_value).collect())
        }
        SoapValue::Typed(kind, value) => {
            SoapValue::Typed(kind, Box::new(fault_detail_value(*value)))
        }
        SoapValue::Source(source, value) => {
            SoapValue::Source(source, Box::new(fault_detail_value(*value)))
        }
        SoapValue::Attributed {
            fields,
            value,
            after_type,
            reserved_types,
        } => SoapValue::Attributed {
            fields,
            value: Box::new(fault_detail_value(*value)),
            after_type,
            reserved_types,
        },
        SoapValue::Shared(key, value) => {
            SoapValue::Shared(key, Rc::new(fault_detail_value(Rc::unwrap_or_clone(value))))
        }
        value => value,
    }
}

fn is_numeric_scalar(kind: &str) -> bool {
    matches!(
        kind,
        "boolean"
            | "float"
            | "double"
            | "int"
            | "long"
            | "integer"
            | "short"
            | "byte"
            | "unsignedByte"
            | "unsignedShort"
            | "unsignedInt"
            | "unsignedLong"
            | "negativeInteger"
            | "positiveInteger"
            | "nonNegativeInteger"
            | "nonPositiveInteger"
    )
}

fn is_xsd_scalar(kind: &str) -> bool {
    is_numeric_scalar(kind)
        || matches!(
            kind,
            "string"
                | "normalizedString"
                | "base64Binary"
                | "hexBinary"
                | "decimal"
                | "duration"
                | "dateTime"
                | "time"
                | "date"
                | "gYearMonth"
                | "gYear"
                | "gMonthDay"
                | "gDay"
                | "gMonth"
                | "anyURI"
                | "QName"
                | "NOTATION"
                | "token"
                | "language"
                | "NMTOKEN"
                | "NMTOKENS"
                | "Name"
                | "NCName"
                | "ID"
                | "IDREF"
                | "IDREFS"
                | "ENTITY"
                | "ENTITIES"
        )
}

fn decode_array_scalar(doc: &Document, node: NodeId, kind: &str) -> Result<SoapValue, String> {
    const ERROR: &str = "SOAP-ERROR: Encoding: Violation of encoding rules";
    let mut children = value_children(doc, node);
    let Some(child) = children.next() else {
        return Ok(if is_numeric_scalar(kind) {
            SoapValue::Null
        } else {
            decode_scalar(Some(kind), String::new())?
        });
    };
    let text = match &doc.node(child).kind {
        // libxml drops comments while reading, so adjacent text is coalesced.
        NodeKind::Text { .. }
            if doc.children(node).all(|child| {
                matches!(
                    doc.node(child).kind,
                    NodeKind::Text { .. } | NodeKind::Comment { .. }
                )
            }) =>
        {
            doc.text_content(node)
        }
        NodeKind::Text { content } if children.next().is_none() => content.clone(),
        NodeKind::CData { content } if !is_numeric_scalar(kind) && children.next().is_none() => {
            if !matches!(kind, "base64Binary" | "hexBinary") {
                return Ok(SoapValue::String(content.clone()));
            }
            content.clone()
        }
        _ => return Err(ERROR.into()),
    };
    if kind == "boolean" {
        let text = text.trim_ascii();
        return Ok(SoapValue::Bool(
            !text.is_empty()
                && text != "0"
                && !text.eq_ignore_ascii_case("f")
                && !text.eq_ignore_ascii_case("false"),
        ));
    }
    if is_numeric_scalar(kind) && !matches!(kind, "float" | "double") {
        use crate::vm::ops::{Num, is_numeric_str};
        return match is_numeric_str(text.as_bytes(), false).map(|number| number.num) {
            Some(Num::Long(value)) => Ok(SoapValue::Int(value)),
            Some(Num::Double(value)) => Ok(SoapValue::Float(value)),
            None => Err(ERROR.into()),
        };
    }
    decode_scalar(Some(kind), text).map_err(|_| ERROR.into())
}

pub(super) fn decode_scalar(kind: Option<&str>, text: String) -> Result<SoapValue, String> {
    let value = text.trim();
    Ok(match kind {
        Some(
            "int" | "long" | "integer" | "short" | "byte" | "unsignedByte" | "unsignedShort"
            | "unsignedInt" | "unsignedLong" | "negativeInteger" | "positiveInteger"
            | "nonNegativeInteger" | "nonPositiveInteger",
        ) => SoapValue::Int(value.parse().map_err(|_| "Invalid SOAP integer")?),
        Some("float" | "double") => {
            SoapValue::Float(value.parse().map_err(|_| "Invalid SOAP float")?)
        }
        Some("boolean") => SoapValue::Bool(matches!(value, "1" | "true")),
        Some("base64Binary") => {
            use base64::{
                Engine,
                engine::general_purpose::{STANDARD, STANDARD_NO_PAD},
            };
            let compact: Vec<_> = text
                .bytes()
                .filter(|byte| !byte.is_ascii_whitespace())
                .collect();
            let value = STANDARD
                .decode(&compact)
                .or_else(|_| STANDARD_NO_PAD.decode(&compact))
                .map_err(|_| "Invalid SOAP base64Binary")?;
            SoapValue::Binary(value)
        }
        Some("hexBinary") => {
            let value = value
                .as_bytes()
                .chunks(2)
                .map(|pair| {
                    let pair = std::str::from_utf8(pair).map_err(|_| "Invalid SOAP hexBinary")?;
                    u8::from_str_radix(pair, 16).map_err(|_| "Invalid SOAP hexBinary")
                })
                .collect::<Result<Vec<_>, _>>()?;
            SoapValue::Binary(value)
        }
        Some("normalizedString") => SoapValue::String(text.replace(['\r', '\n', '\t'], " ")),
        Some(
            "decimal" | "duration" | "dateTime" | "time" | "date" | "gYearMonth" | "gYear"
            | "gMonthDay" | "gDay" | "gMonth" | "anyURI" | "QName" | "NOTATION" | "token"
            | "language" | "NMTOKEN" | "NMTOKENS" | "Name" | "NCName" | "ID" | "IDREF" | "IDREFS"
            | "ENTITY" | "ENTITIES",
        ) => SoapValue::String(text.split_ascii_whitespace().collect::<Vec<_>>().join(" ")),
        _ => SoapValue::String(text),
    })
}

enum XmlError {
    Invalid,
    Dtd(Option<SoapVersion>),
}

impl XmlError {
    fn message(self) -> &'static str {
        match self {
            Self::Invalid => "looks like we got no XML document",
            Self::Dtd(_) => "DTD are not supported by SOAP",
        }
    }
}

pub(super) fn parse_xml(xml: &[u8]) -> Result<Document, &'static str> {
    // Envelopes: recover unbound prefixes (bug65018 soapenv:mustUnderstand).
    parse_document(xml, true, true).map_err(XmlError::message)
}

/// Typemap `to_xml()` fragments: `soap_xmlParseMemory` allows a DOCTYPE or PI
/// before the root element, which `CallbackXml::parse` skips via `root_element()`.
pub(super) fn parse_callback_xml(xml: &[u8]) -> Result<Document, &'static str> {
    parse_document(xml, false, true).map_err(XmlError::message)
}

/// WSDL may carry an internal DTD subset for entity expansion (GHSA-rgrp entity
/// fixture). SOAP envelopes still reject DTD outright.
///
/// WSDL loads do **not** recover: libxml's soap_xmlParseFile rejects HTML and
/// other garbage so bug44811 can quote xmlGetLastError after " : ". Recovering
/// would accept php.net's homepage and lose that suffix.
pub(super) fn parse_wsdl_xml(xml: &[u8]) -> Result<Document, &'static str> {
    parse_document(xml, false, false).map_err(XmlError::message)
}

fn parse_document(xml: &[u8], reject_dtd: bool, recover: bool) -> Result<Document, XmlError> {
    let text = crate::builtins::xml_decode::decode_xml_source(xml, None, false)
        .ok_or(XmlError::Invalid)?;
    let mut tokens = xmlparser::Tokenizer::from(text.as_ref());
    while let Some(token) = tokens.next() {
        match token.map_err(|_| XmlError::Invalid)? {
            xmlparser::Token::DtdStart { name, .. } | xmlparser::Token::EmptyDtd { name, .. } => {
                if reject_dtd {
                    // libxml's DTD node also participates in PHP's search for an Envelope.
                    // Inspect the root's namespace declaration without loading the DTD.
                    let version = if name.as_str() == "Envelope" {
                        None
                    } else {
                        rejected_envelope_version(tokens)
                    };
                    return Err(XmlError::Dtd(version));
                }
                break;
            }
            xmlparser::Token::ElementStart { .. } => break,
            _ => {}
        }
    }
    // php_soap.h SOAP_MAX_XML_DEPTH / libxml2 2.13 HUGE ceiling.
    const MAX_XML_DEPTH: u32 = 2048;
    let options = xmloxide::parser::ParseOptions::default()
        .recover(recover)
        .max_depth(MAX_XML_DEPTH);
    xmloxide::parser::parse_str_with_options(&text, &options).map_err(|_| XmlError::Invalid)
}

fn rejected_envelope_version(tokens: xmlparser::Tokenizer<'_>) -> Option<SoapVersion> {
    use xmlparser::Token;
    let mut envelope_prefix = None;
    for token in tokens {
        match token.ok()? {
            Token::ElementStart { prefix, local, .. } => {
                if local.as_str() != "Envelope" {
                    return None;
                }
                envelope_prefix = Some(prefix.as_str());
            }
            Token::Attribute {
                prefix,
                local,
                value,
                ..
            } if envelope_prefix.is_some() => {
                let namespace = prefix.as_str() == "xmlns"
                    && envelope_prefix == Some(local.as_str())
                    || envelope_prefix == Some("")
                        && prefix.as_str().is_empty()
                        && local.as_str() == "xmlns";
                if namespace {
                    return [SoapVersion::V11, SoapVersion::V12]
                        .into_iter()
                        .find(|version| version.ns() == value.as_str());
                }
            }
            Token::ElementEnd { .. } => break,
            _ => {}
        }
    }
    None
}

pub(super) struct RequestFault {
    pub version: SoapVersion,
    pub code: &'static str,
    pub reason: String,
    pub exit_status: Option<i32>,
}

fn envelope_root(doc: &Document) -> Result<(NodeId, SoapVersion), &'static str> {
    let root = doc
        .root_element()
        .ok_or("looks like we got no XML document")?;
    let version = match doc.node_namespace(root) {
        Some(ns) if ns == SoapVersion::V11.ns() => SoapVersion::V11,
        Some(ns) if ns == SoapVersion::V12.ns() => SoapVersion::V12,
        _ => return Err("Wrong Version"),
    };
    if doc.node_name(root) != Some("Envelope") {
        return Err("Wrong Version");
    }
    Ok((root, version))
}

pub(super) fn decode_message(xml: &[u8], sources: bool) -> Result<SoapEnvelope, String> {
    let doc = parse_xml(xml)?;
    let (root, version) = envelope_root(&doc)?;
    let header = children(&doc, root).find(|node| envelope_element(&doc, version, *node, "Header"));
    let body = children(&doc, root)
        .find(|node| envelope_element(&doc, version, *node, "Body"))
        .ok_or("Body must be present in a SOAP envelope")?;
    decode_envelope(
        doc,
        root,
        version,
        header,
        body,
        sources,
        EnvelopeDirection::Response,
    )
}

pub(super) fn decode_request(
    xml: &[u8],
    sources: bool,
    default_version: SoapVersion,
    actor: Option<&str>,
) -> Result<SoapEnvelope, RequestFault> {
    let parse_fault = |reason: &'static str| RequestFault {
        version: default_version,
        code: if reason == "Wrong Version" {
            "VersionMismatch"
        } else {
            "Client"
        },
        reason: reason.into(),
        exit_status: (reason == "Wrong Version").then_some(0),
    };
    let doc = parse_document(xml, true, true).map_err(|error| match error {
        // soap.c: soap_xmlParseMemory NULL → Client "Bad Request"
        XmlError::Invalid => parse_fault("Bad Request"),
        XmlError::Dtd(version) => RequestFault {
            version: version.unwrap_or(default_version),
            code: "Server",
            reason: error.message().into(),
            exit_status: Some(0),
        },
    })?;
    let (root, version) = envelope_root(&doc).map_err(parse_fault)?;
    let (header, body) =
        request_parts(&doc, version, root).map_err(|(code, reason)| RequestFault {
            version,
            code,
            reason: reason.into(),
            exit_status: Some(0),
        })?;
    decode_envelope(
        doc,
        root,
        version,
        header,
        body,
        sources,
        EnvelopeDirection::Request { actor },
    )
    .map_err(|reason| {
        let encoding = reason.starts_with("SOAP-ERROR: Encoding:");
        RequestFault {
            version,
            code: if encoding { "Server" } else { "Client" },
            exit_status: Some(if encoding { 255 } else { 0 }),
            reason,
        }
    })
}

fn envelope_element(doc: &Document, version: SoapVersion, node: NodeId, name: &str) -> bool {
    doc.node_name(node) == Some(name) && doc.node_namespace(node) == Some(version.ns())
}

enum EnvelopeDirection<'a> {
    Request { actor: Option<&'a str> },
    Response,
}

fn decode_envelope(
    doc: Document,
    root: NodeId,
    version: SoapVersion,
    header: Option<NodeId>,
    body: NodeId,
    sources: bool,
    direction: EnvelopeDirection<'_>,
) -> Result<SoapEnvelope, String> {
    let mut context = DecodeContext::build(&doc, root, version, sources);
    let mut headers = Vec::new();
    if let Some(header) = header {
        let role_attr = if version == SoapVersion::V11 {
            "actor"
        } else {
            "role"
        };
        for node in children(&doc, header) {
            let must_understand = attr(&doc, node, version.ns(), "mustUnderstand");
            let mut header = Header {
                name: doc.node_name(node).unwrap_or_default().to_owned(),
                namespace: doc.node_namespace(node).unwrap_or_default().to_owned(),
                value: SoapValue::Null,
                must_understand: matches!(must_understand, Some("1" | "true")),
                encoded: false,
                rpc_operation: false,
                role: attr(&doc, node, version.ns(), role_attr).map(str::to_owned),
            };
            if let EnvelopeDirection::Request { actor } = direction {
                if !header.targets(version, actor) {
                    continue;
                }
                if !matches!(must_understand, None | Some("0" | "1" | "false" | "true")) {
                    return Err("mustUnderstand value is not boolean".into());
                }
            }
            header.value = decode_value(&doc, node, version, &mut context, MAX_DECODE_DEPTH)?;
            // soap.c deserialize_function_call: each soapHeader is emalloc'd and
            // the libxml node tree for the header stays live. xmloxide does not
            // charge memory_limit. Charge a large run per header so free pages
            // in the current 2 MiB chunk exhaust and the soft trip reports
            // CHUNK (2097152), matching oom_soapserver_handle_headers.
            crate::mem::note_alloc(64 * 1024);
            if crate::mem::overflow_pending() {
                headers.push(header);
                break;
            }
            headers.push(header);
        }
    }
    let mut nodes = children(&doc, body).peekable();
    if let Some(entry) = nodes.peek().copied()
        && doc.node_name(entry) == Some("Fault")
        && doc.node_namespace(entry) == Some(version.ns())
    {
        let (code, reason, detail) = if version == SoapVersion::V11 {
            (
                child(&doc, entry, "faultcode"),
                child(&doc, entry, "faultstring"),
                child(&doc, entry, "detail"),
            )
        } else {
            (
                child(&doc, entry, "Code").and_then(|code| child(&doc, code, "Value")),
                child(&doc, entry, "Reason").and_then(|reason| child(&doc, reason, "Text")),
                child(&doc, entry, "Detail"),
            )
        };
        let code = code.map(|node| doc.text_content(node)).unwrap_or_default();
        let language = reason
            .and_then(|node| attr(&doc, node, "http://www.w3.org/XML/1998/namespace", "lang"))
            .unwrap_or("en")
            .to_owned();
        let actor = (version == SoapVersion::V11)
            .then(|| child(&doc, entry, "faultactor"))
            .flatten();
        let raw_actor = actor.is_some_and(|node| has_only_cdata(&doc, node));
        let actor = actor.map(|node| doc.text_content(node));
        let detail = detail
            .map(|node| {
                decode_value(&doc, node, version, &mut context, MAX_DECODE_DEPTH)
                    .map(fault_detail_value)
                    .map(FaultDetail::Generic)
            })
            .transpose()?;
        let raw_reason = reason.is_some_and(|node| has_only_cdata(&doc, node));
        let reason_node = reason;
        let reason = reason_node
            .map(|node| doc.text_content(node))
            .unwrap_or_default();
        drop(nodes);
        return Ok(SoapEnvelope {
            version,
            entries: Vec::new(),
            headers,
            document: sources.then(|| Rc::new(doc)),
            fault: Some(SoapFault {
                code,
                namespace: None,
                reason,
                raw_reason,
                reason_node: sources.then_some(reason_node).flatten(),
                language,
                actor,
                raw_actor,
                detail,
            }),
        });
    }
    let entries = nodes
        .map(|node| {
            Ok(BodyElement {
                namespace: doc.node_namespace(node).map(str::to_owned),
                name: doc.node_name(node).unwrap_or_default().to_owned(),
                value: decode_value(&doc, node, version, &mut context, MAX_DECODE_DEPTH)?,
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    Ok(SoapEnvelope {
        version,
        entries,
        headers,
        fault: None,
        document: sources.then(|| Rc::new(doc)),
    })
}

type EnvelopeParts = (Option<NodeId>, NodeId);
type WireFault = (&'static str, &'static str);

fn request_parts(
    doc: &Document,
    version: SoapVersion,
    envelope: NodeId,
) -> Result<EnvelopeParts, WireFault> {
    validate_container(doc, version, envelope, "Envelope")?;
    let is = |node, name| envelope_element(doc, version, node, name);
    let mut elements = children(doc, envelope).peekable();
    let header = elements.next_if(|node| is(*node, "Header"));
    let body = elements
        .next_if(|node| is(*node, "Body"))
        .ok_or(("Client", "Body must be present in a SOAP envelope"))?;
    validate_container(doc, version, body, "Body")?;
    if version == SoapVersion::V12 && elements.next().is_some() {
        return Err((
            "Client",
            "A SOAP 1.2 envelope can contain only Header and Body",
        ));
    }
    if let Some(operation) = children(doc, body).next() {
        validate_encoding(doc, version, operation)?;
    }
    if let Some(header) = header {
        validate_container(doc, version, header, "Header")?;
        for node in children(doc, header) {
            validate_encoding(doc, version, node)?;
        }
    }
    Ok((header, body))
}

fn validate_encoding(doc: &Document, version: SoapVersion, node: NodeId) -> Result<(), WireFault> {
    if let Some(style) = attr(doc, node, version.ns(), "encodingStyle")
        && style != version.encoding().1
    {
        let code = if version == SoapVersion::V12 {
            "DataEncodingUnknown"
        } else {
            "Client"
        };
        return Err((code, "Unknown Data Encoding Style"));
    }
    Ok(())
}

fn validate_container(
    doc: &Document,
    version: SoapVersion,
    node: NodeId,
    name: &str,
) -> Result<(), WireFault> {
    // Native C checks for an attribute in the SOAP 1.2 envelope namespace for
    // all three container names, even on a SOAP 1.1 envelope.
    for attr in doc.attributes(node) {
        // xmloxide retains namespace declarations in the attribute list.
        if attr.name == "xmlns" || attr.prefix.as_deref() == Some("xmlns") {
            continue;
        }
        if attr.namespace.is_none() && (version == SoapVersion::V12 || name != "Body") {
            let reason = match name {
                "Body" => "A SOAP Body element cannot have non Namespace qualified attributes",
                "Header" => "A SOAP Header element cannot have non Namespace qualified attributes",
                _ => "A SOAP Envelope element cannot have non Namespace qualified attributes",
            };
            return Err(("Client", reason));
        }
        if attr.namespace.as_deref() == Some(SoapVersion::V12.ns()) && attr.name == "encodingStyle"
        {
            if version == SoapVersion::V12 {
                let reason = match name {
                    "Body" => "encodingStyle cannot be specified on the Body",
                    "Header" => "encodingStyle cannot be specified on the Header",
                    _ => "encodingStyle cannot be specified on the Envelope",
                };
                return Err(("Client", reason));
            }
            if attr.value != SOAP_ENC11 {
                return Err(("Client", "Unknown data encoding style"));
            }
        }
    }
    Ok(())
}
