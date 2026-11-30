use super::{Definition, XSD, child, child_nodes, qname};
use std::collections::{HashMap, HashSet};
use xmloxide::tree::NodeId;

type Declaration<'a> = (&'a Definition, NodeId, NodeId);

#[derive(Clone)]
pub(super) enum SimpleType {
    Primitive(String),
    List(Box<SimpleType>),
    Union,
    Dynamic,
}

pub(super) struct SimpleTypeCatalog<'a> {
    named: HashMap<(&'a str, &'a str), Declaration<'a>>,
}

impl<'a> SimpleTypeCatalog<'a> {
    pub(super) fn new(schemas: &[(&'a Definition, NodeId)]) -> Self {
        let mut named = HashMap::new();
        for &(definition, schema) in schemas {
            let doc = &definition.doc;
            let target = doc
                .attribute(schema, "targetNamespace")
                .unwrap_or(definition.namespace());
            for node in child_nodes(doc, schema, XSD, "simpleType") {
                if let Some(name) = doc.attribute(node, "name") {
                    named.insert((target, name), (definition, schema, node));
                }
            }
        }
        Self { named }
    }

    pub(super) fn resolve(&self, declaration: Declaration<'a>) -> SimpleType {
        self.resolve_type(declaration, &mut HashSet::new(), 64)
    }

    fn resolve_type(
        &self,
        (definition, schema, node): Declaration<'a>,
        seen: &mut HashSet<(&'a str, &'a str)>,
        depth: usize,
    ) -> SimpleType {
        if depth == 0 {
            return SimpleType::Dynamic;
        }
        let doc = &definition.doc;
        if let Some(restriction) = child(doc, node, XSD, "restriction") {
            self.base((definition, schema, restriction), "base", seen, depth - 1)
        } else if let Some(list) = child(doc, node, XSD, "list") {
            SimpleType::List(Box::new(self.base(
                (definition, schema, list),
                "itemType",
                seen,
                depth - 1,
            )))
        } else if child(doc, node, XSD, "union").is_some() {
            // PHP uses the generic lexical list encoder even when a union
            // declares concrete member types.
            SimpleType::Union
        } else {
            SimpleType::Dynamic
        }
    }

    fn base(
        &self,
        (definition, schema, node): Declaration<'a>,
        attribute: &str,
        seen: &mut HashSet<(&'a str, &'a str)>,
        depth: usize,
    ) -> SimpleType {
        let doc = &definition.doc;
        let Some(value) = doc.attribute(node, attribute) else {
            return child(doc, node, XSD, "simpleType").map_or(SimpleType::Dynamic, |inline| {
                self.resolve_type((definition, schema, inline), seen, depth)
            });
        };
        let (namespace, local) = qname(doc, node, value);
        if namespace.is_none() && value.contains(':') {
            return SimpleType::Dynamic;
        }
        let namespace = namespace.unwrap_or_else(|| {
            doc.attribute(schema, "targetNamespace")
                .unwrap_or(definition.namespace())
        });
        if namespace == XSD {
            return SimpleType::Primitive(local.to_owned());
        }
        let key = (namespace, local);
        let Some(&declaration) = self.named.get(&key) else {
            return SimpleType::Dynamic;
        };
        if !seen.insert(key) {
            return SimpleType::Dynamic;
        }
        let result = self.resolve_type(declaration, seen, depth);
        seen.remove(&key);
        result
    }
}

pub(super) fn describe(
    name: &str,
    (definition, _, node): Declaration<'_>,
    resolved: &SimpleType,
    types_registered: usize,
) -> (String, Option<String>) {
    let doc = &definition.doc;
    if let Some(list) = child(doc, node, XSD, "list") {
        if let Some(item) = doc.attribute(list, "itemType") {
            let member = qname(doc, list, item).1;
            return (format!("list {name} {{{member}}}"), None);
        }
        if let Some(inline) = child(doc, list, XSD, "simpleType") {
            // php_schema.c schema_list: unnamed inline item → anonymous{N}.
            let member = doc
                .attribute(inline, "name")
                .map(str::to_owned)
                .unwrap_or_else(|| format!("anonymous{types_registered}"));
            let anonymous = if doc.attribute(inline, "name").is_none() {
                Some(describe_restriction(&member, doc, inline, resolved))
            } else {
                None
            };
            return (format!("list {name} {{{member}}}"), anonymous);
        }
        return (format!("list {name}"), None);
    }
    if let Some(union) = child(doc, node, XSD, "union") {
        let members = doc
            .attribute(union, "memberTypes")
            .into_iter()
            .flat_map(str::split_ascii_whitespace)
            .map(|member| qname(doc, union, member).1)
            .chain(
                child_nodes(doc, union, XSD, "simpleType")
                    .map(|node| doc.attribute(node, "name").unwrap_or(name)),
            )
            .collect::<Vec<_>>();
        let description = if members.is_empty() {
            format!("union {name}")
        } else {
            format!("union {name} {{,{}}}", members.join(","))
        };
        return (description, None);
    }
    (describe_restriction(name, doc, node, resolved), None)
}

fn describe_restriction(
    name: &str,
    doc: &xmloxide::Document,
    node: NodeId,
    resolved: &SimpleType,
) -> String {
    let restriction = child(doc, node, XSD, "restriction");
    let base = restriction
        .and_then(|node| {
            doc.attribute(node, "base").map(|base| {
                let (namespace, local) = qname(doc, node, base);
                if namespace.is_none() && base.contains(':') {
                    "anyType"
                } else {
                    local
                }
            })
        })
        .unwrap_or_else(|| match resolved {
            SimpleType::Primitive(kind) => kind.as_str(),
            _ => "anyType",
        });
    let mut description = format!("{base} {name}");
    if let Some(restriction) = restriction {
        let values: Vec<_> = child_nodes(doc, restriction, XSD, "enumeration")
            .filter_map(|node| doc.attribute(node, "value"))
            .collect();
        if !values.is_empty() {
            description.push_str(" {");
            description.push_str(&values.join(", "));
            description.push('}');
        }
    }
    description
}

use super::codec::{self, SoapValue};
use crate::vm::ops;
use crate::zval::Zval;

const INVALID: &str = "SOAP-ERROR: Encoding: Violation of encoding rules";

fn lexical(value: SoapValue) -> Result<String, String> {
    Ok(match value.into_payload() {
        SoapValue::String(value) => value,
        SoapValue::Int(value) => value.to_string(),
        SoapValue::Float(value) => crate::vm::fmt::format_double_prec(value, 14),
        SoapValue::Bool(value) => if value { "1" } else { "" }.to_owned(),
        _ => return Err(INVALID.to_owned()),
    })
}

fn binary_bytes(value: SoapValue) -> Result<Vec<u8>, String> {
    match value.into_payload() {
        SoapValue::Binary(bytes) => Ok(bytes),
        value => lexical(value).map(String::into_bytes),
    }
}

pub(super) fn integer(kind: &str) -> bool {
    matches!(
        kind,
        "int"
            | "integer"
            | "long"
            | "short"
            | "byte"
            | "unsignedInt"
            | "unsignedShort"
            | "unsignedByte"
            | "unsignedLong"
            | "nonPositiveInteger"
            | "negativeInteger"
            | "nonNegativeInteger"
            | "positiveInteger"
    )
}

impl SimpleType {
    pub(super) fn primitive_name(&self) -> Option<&str> {
        match self {
            Self::Primitive(kind) => Some(kind.as_str()),
            Self::List(_) | Self::Union | Self::Dynamic => None,
        }
    }

    pub(super) fn encode(&self, value: SoapValue) -> Result<SoapValue, String> {
        if value == SoapValue::Null {
            return Ok(value);
        }
        match self {
            Self::Primitive(kind) => encode_primitive(kind, value),
            Self::List(item) => list(value, item),
            Self::Union => list(value, &Self::Dynamic),
            Self::Dynamic => Ok(value),
        }
    }

    pub(super) fn base_wire_type<'a>(&'a self, value: &'a SoapValue) -> Option<&'a str> {
        if *value == SoapValue::Null {
            return None;
        }
        match self {
            Self::Primitive(kind) if kind != "anyType" && kind != "ur-type" => Some(kind),
            Self::Dynamic | Self::Primitive(_) => value.schema_type(),
            Self::List(_) | Self::Union => None,
        }
    }

    pub(super) fn decode(&self, value: SoapValue) -> Result<SoapValue, String> {
        let value = match value {
            SoapValue::String(text) => text,
            value => return Ok(value),
        };
        match self {
            Self::Primitive(kind) if integer(kind) => {
                let text = value.trim();
                if text.is_empty() {
                    Ok(SoapValue::Null)
                } else if let Ok(integer) = text.parse() {
                    Ok(SoapValue::Int(integer))
                } else {
                    text.parse()
                        .map(SoapValue::Float)
                        .map_err(|_| INVALID.to_owned())
                }
            }
            Self::Primitive(kind) => codec::decode_scalar(Some(kind), value),
            Self::List(_) | Self::Union => Ok(SoapValue::String(
                value.split_ascii_whitespace().collect::<Vec<_>>().join(" "),
            )),
            Self::Dynamic => Ok(SoapValue::String(value)),
        }
    }
}

pub(super) fn is_date_kind(kind: &str) -> bool {
    matches!(
        kind,
        "dateTime" | "time" | "date" | "gYearMonth" | "gYear" | "gMonthDay" | "gDay" | "gMonth"
    )
}

/// `to_xml_datetime_ex` for integer timestamps: local wall time + TZ (`Z`/offset).
fn encode_date_int(kind: &str, timestamp: i64) -> Result<String, String> {
    // Mirror Zend's strftime formats, then the `p`-style offset (`+00:00` → `Z`).
    let fmt: &[u8] = match kind {
        "dateTime" => br"Y-m-d\TH:i:sp",
        "time" => b"H:i:sp",
        "date" => b"Y-m-dp",
        "gYearMonth" => b"Y-mp",
        "gYear" => b"Yp",
        "gMonthDay" => b"--m-dp",
        "gDay" => b"---dp",
        "gMonth" => b"--m--p",
        _ => return Err(INVALID.to_owned()),
    };
    let bytes = crate::builtins::datetime::format_zoned(
        fmt,
        timestamp,
        crate::builtins::datetime::Zone::Local,
    );
    let mut text = String::from_utf8(bytes).map_err(|_| INVALID.to_owned())?;
    // php_encoding.c to_xml_datetime_ex: "+00:00" becomes "Z".
    if let Some(prefix) = text.strip_suffix("+00:00") {
        text = format!("{prefix}Z");
    }
    Ok(text)
}

pub(super) fn encode_primitive(kind: &str, value: SoapValue) -> Result<SoapValue, String> {
    Ok(if integer(kind) {
        match value {
            SoapValue::Int(_) => value,
            SoapValue::Float(value) => SoapValue::String(format!("{:.0}", value.floor())),
            value => SoapValue::Int(ops::to_long(&Zval::from(lexical(value)?.as_str()))),
        }
    } else {
        match (kind, value) {
            ("anyType" | "ur-type", value) => value,
            ("float" | "double", value) => {
                let value = match value {
                    SoapValue::Float(_) => value,
                    SoapValue::Int(value) => SoapValue::Float(value as f64),
                    value => {
                        SoapValue::Float(ops::to_double(&Zval::from(lexical(value)?.as_str())))
                    }
                };
                SoapValue::String(lexical(value)?)
            }
            ("boolean", value @ SoapValue::Bool(_)) => value,
            ("boolean", SoapValue::Int(value)) => SoapValue::Bool(value != 0),
            ("boolean", SoapValue::Float(value)) => SoapValue::Bool(value != 0.0),
            ("boolean", value) => {
                let text = lexical(value)?;
                SoapValue::Bool(!text.is_empty() && text != "0")
            }
            ("base64Binary", value) => {
                use base64::{Engine, engine::general_purpose::STANDARD};
                SoapValue::String(STANDARD.encode(binary_bytes(value)?))
            }
            ("hexBinary", value) => {
                use std::fmt::Write;
                let bytes = binary_bytes(value)?;
                let mut result = String::with_capacity(bytes.len() * 2);
                for byte in bytes {
                    write!(result, "{byte:02X}").unwrap();
                }
                SoapValue::String(result)
            }
            (kind, SoapValue::Int(timestamp)) if is_date_kind(kind) => {
                SoapValue::String(encode_date_int(kind, timestamp)?)
            }
            (kind, value) if is_date_kind(kind) => SoapValue::String(lexical(value)?),
            (_, value) => SoapValue::String(lexical(value)?),
        }
    })
}

fn list(value: SoapValue, item: &SimpleType) -> Result<SoapValue, String> {
    let items = match value {
        SoapValue::Array(items) => items,
        SoapValue::Struct(items) => items.into_iter().map(|(_, value)| value).collect(),
        value => lexical(value)?
            .split_ascii_whitespace()
            .map(|word| SoapValue::String(word.to_owned()))
            .collect(),
    };
    let mut text = String::new();
    for value in items {
        let encoded = item.encode(value)?;
        let value = match encoded {
            SoapValue::Bool(value) => value.to_string(),
            encoded => lexical(encoded)?,
        };
        if !text.is_empty() {
            text.push(' ');
        }
        text.push_str(&value);
    }
    Ok(SoapValue::String(text))
}
