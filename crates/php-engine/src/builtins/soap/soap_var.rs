use super::codec::{
    APACHE_MAP, SOAP_ARRAY, SOAP_STRUCT, SoapValue, WireVar, apache_map, is_apache_map,
};
use super::{EncodeContext, Vm, ZObj, Zval, get, ops, string, to_wire};
use crate::array::Key;
use base64::{Engine, engine::general_purpose::STANDARD};
use std::{collections::HashMap, fmt::Write};

const XSD: &str = "http://www.w3.org/2001/XMLSchema";

pub(super) fn encode(
    vm: &mut Vm,
    object: &ZObj,
    depth: usize,
    context: EncodeContext<'_>,
    objects: &mut Option<HashMap<u32, ZObj>>,
) -> Result<SoapValue, &'static str> {
    let Zval::Long(code) = get(object, b"enc_type") else {
        return Err("SOAP-ERROR: Encoding: SoapVar has no 'enc_type' property");
    };
    let data = get(object, b"enc_value");
    let type_name = string(&get(object, b"enc_stype"));
    let type_namespace = string(&get(object, b"enc_ns"));
    let explicit_type = type_name
        .as_deref()
        .map(|name| format!("{{{}}}{name}", type_namespace.as_deref().unwrap_or("")));
    let node_name = string(&get(object, b"enc_name"));
    let node_namespace = string(&get(object, b"enc_namens"));
    let base_type = (!context.typemap.is_empty())
        .then(|| schema_type(code).map(|kind| format!("{{{XSD}}}{kind}")))
        .flatten();
    let requested = explicit_type.as_deref().or(base_type.as_deref());
    let callback = match requested {
        Some(kind) => context.callback(vm, &data, kind)?,
        None => None,
    };
    let callback = match (callback, explicit_type.as_ref(), base_type.as_deref()) {
        (None, Some(_), Some(kind)) => context.callback(vm, &data, kind)?,
        (callback, _, _) => callback,
    };
    if let Some(value) = callback {
        let override_type = explicit_type.filter(
            |kind| !matches!(&value, SoapValue::CallbackXml(fragment) if fragment.kind == *kind),
        );
        if node_name.is_none() && node_namespace.is_none() && override_type.is_none() {
            return Ok(value);
        }
        return Ok(SoapValue::Var(WireVar {
            kind: override_type,
            literal_type: false,
            name: node_name,
            namespace: node_namespace,
            value: Box::new(value),
        }));
    }

    let explicit_schema = type_name.as_deref().filter(|name| {
        type_namespace.as_deref() == Some(XSD)
            && (101..=144).any(|code| schema_type(code) == Some(name))
    });
    let value = if data.is_null() || code == 1 {
        match code {
            300 => SoapValue::EncodedArray {
                kind: SOAP_ARRAY.to_owned(),
                item_kind: String::new(),
                item_name: None,
                dimensions: None,
                items: Vec::new(),
            },
            8 | 301 => SoapValue::Typed(SOAP_STRUCT.to_owned(), Box::new(SoapValue::Null)),
            _ => SoapValue::Null,
        }
    } else if code == 147 {
        // XSD_ANYXML — php_encoding.c to_xml_any.
        if let Zval::Arr(array) = &data {
            // Array branch: each entry becomes a sibling under the parent.
            // Integer keys keep BOGUS; string keys rename the node (gh25267).
            let mut items = Vec::new();
            for (key, value) in array.iter() {
                let value = value.deref();
                let item = if let Zval::Obj(object) = &value
                    && object.ce().is_subclass_of_name(b"soapvar")
                {
                    encode(vm, object, depth, context, objects)?
                } else {
                    to_wire(vm, &value, depth, context, objects)?
                };
                let name = match &*key {
                    Key::Str(name) => name.to_string_lossy(),
                    _ => String::new(),
                };
                items.push((name, item));
            }
            SoapValue::AnyXml(items)
        } else {
            // String branch: unescaped XML fragment (xmlStringTextNoenc).
            let text = vm
                .to_zstr(&data)
                .ok_or("SOAP-ERROR: Encoding: unable to convert SoapVar to string")?;
            SoapValue::RawXml(super::wire_string(vm, &text)?)
        }
    } else if let Some(kind) = explicit_schema.or_else(|| schema_type(code)) {
        let payload = scalar(vm, kind, &data)?;
        SoapValue::Typed(kind.to_owned(), Box::new(payload))
    } else {
        // SOAP_ENC_ARRAY (300): expand Traversable like to_xml_array before
        // falling through to generic object encoding (gh22895).
        let data = if code == 300
            && let Zval::Obj(object) = &data
            && object.ce().is_subclass_of_name(b"traversable")
        {
            match super::expand_traversable_array(vm, object) {
                Some(array) => Zval::arr(array),
                None => return Err("SOAP-ERROR: Encoding: Error iterating Traversable"),
            }
        } else {
            data
        };
        // SOAP_ENC_ARRAY and SOAP_ENC_OBJECT must not fall through
        // guess_array_map -> apache Map (gh22895 ArrayIterator, SoapVar object).
        let array_context = EncodeContext {
            guess_map: false,
            ..context
        };
        let wire = to_wire(
            vm,
            &data,
            depth,
            if matches!(code, 8 | 300 | 301) {
                array_context
            } else {
                context
            },
            objects,
        )?;
        match code {
            300 => match wire {
                SoapValue::Struct(fields) => {
                    SoapValue::Array(fields.into_iter().map(|(_, value)| value).collect())
                }
                SoapValue::Typed(kind, value) if is_apache_map(&kind) => match *value {
                    SoapValue::Struct(fields) => SoapValue::Array(
                        fields
                            .into_iter()
                            .filter_map(|(_, item)| match item {
                                SoapValue::Struct(parts) => parts
                                    .into_iter()
                                    .find(|(name, _)| name == "value")
                                    .map(|(_, value)| value),
                                other => Some(other),
                            })
                            .collect(),
                    ),
                    other => other,
                },
                wire => wire,
            },
            8 | 301 => object_value(wire),
            200 => match wire {
                SoapValue::Typed(kind, value) if is_apache_map(&kind) => {
                    SoapValue::Typed(kind, value)
                }
                SoapValue::Struct(fields) if fields.iter().all(|(name, _)| name == "item") => {
                    SoapValue::Typed(APACHE_MAP.to_owned(), Box::new(SoapValue::Struct(fields)))
                }
                SoapValue::Struct(fields) => apache_map(fields.into_iter().map(|(name, value)| {
                    (
                        name.parse::<i64>()
                            .map(SoapValue::Int)
                            .unwrap_or_else(|_| SoapValue::String(name)),
                        value,
                    )
                })),
                wire => SoapValue::Typed(APACHE_MAP.to_owned(), Box::new(wire)),
            },
            _ => wire,
        }
    };
    let mut var = WireVar {
        kind: explicit_type.or_else(|| (code == 200).then(|| APACHE_MAP.to_owned())),
        literal_type: context.mapping.is_some(),
        name: node_name,
        namespace: node_namespace,
        value: Box::new(value),
    };
    if let SoapValue::Var(inner) = *var.value {
        var.kind = var.kind.or(inner.kind);
        var.name = var.name.or(inner.name);
        var.namespace = var.namespace.or(inner.namespace);
        var.value = inner.value;
    }
    Ok(SoapValue::Var(var))
}

fn object_value(value: SoapValue) -> SoapValue {
    match value {
        SoapValue::Shared(key, value) => SoapValue::Shared(
            key,
            std::rc::Rc::new(object_value(std::rc::Rc::unwrap_or_clone(value))),
        ),
        // Classmap / schema typing wraps the struct; SOAP_ENC_OBJECT only
        // needs the field payload (xsi:type comes from SoapVar.enc_stype).
        SoapValue::Typed(_, value) | SoapValue::Attributed { value, .. } => object_value(*value),
        value => {
            let payload = match value {
                SoapValue::Array(items) => SoapValue::Struct(
                    items
                        .into_iter()
                        .map(|value| (String::new(), value))
                        .collect(),
                ),
                SoapValue::Struct(fields) => SoapValue::Struct(
                    fields
                        .into_iter()
                        .map(|(name, value)| {
                            (
                                if name.parse::<i64>().is_ok() {
                                    String::new()
                                } else {
                                    name
                                },
                                value,
                            )
                        })
                        .collect(),
                ),
                _ => SoapValue::Struct(Vec::new()),
            };
            SoapValue::Typed(SOAP_STRUCT.to_owned(), Box::new(payload))
        }
    }
}

fn scalar(vm: &mut Vm, kind: &str, data: &Zval) -> Result<SoapValue, &'static str> {
    Ok(match kind {
        "boolean" => SoapValue::Bool(ops::truthy(data)),
        "float" | "double" => SoapValue::String(crate::vm::fmt::format_double_prec(
            ops::to_double(data),
            vm.precision,
        )),
        "integer" | "nonPositiveInteger" | "negativeInteger" | "long" | "int" | "short"
        | "byte" | "nonNegativeInteger" | "unsignedLong" | "unsignedInt" | "unsignedShort"
        | "unsignedByte" | "positiveInteger" => match data {
            Zval::Double(value) => SoapValue::String(format!("{:.0}", value.floor())),
            _ => SoapValue::Int(ops::to_long(data)),
        },
        _ => {
            let text = vm
                .to_zstr(data)
                .ok_or("SOAP-ERROR: Encoding: unable to convert SoapVar to string")?;
            let text = match kind {
                "base64Binary" => STANDARD.encode(text.as_bytes()),
                "hexBinary" => {
                    let mut result = String::with_capacity(text.len() * 2);
                    for byte in text.iter() {
                        write!(result, "{byte:02X}").unwrap();
                    }
                    result
                }
                _ => super::wire_string(vm, &text)?,
            };
            SoapValue::String(text)
        }
    })
}

fn schema_type(code: i64) -> Option<&'static str> {
    Some(match code {
        6 | 101 => "string",
        2 | 3 | 102 => "boolean",
        103 => "decimal",
        5 | 104 => "float",
        105 => "double",
        106 => "duration",
        107 => "dateTime",
        108 => "time",
        109 => "date",
        110 => "gYearMonth",
        111 => "gYear",
        112 => "gMonthDay",
        113 => "gDay",
        114 => "gMonth",
        115 => "hexBinary",
        116 => "base64Binary",
        117 => "anyURI",
        118 => "QName",
        119 => "NOTATION",
        120 => "normalizedString",
        121 => "token",
        122 => "language",
        123 => "NMTOKEN",
        124 => "Name",
        125 => "NCName",
        126 => "ID",
        127 => "IDREF",
        129 => "ENTITY",
        131 => "integer",
        132 => "nonPositiveInteger",
        133 => "negativeInteger",
        134 => "long",
        4 | 135 => "int",
        136 => "short",
        137 => "byte",
        138 => "nonNegativeInteger",
        139 => "unsignedLong",
        140 => "unsignedInt",
        141 => "unsignedShort",
        142 => "unsignedByte",
        143 => "positiveInteger",
        _ => return None,
    })
}
