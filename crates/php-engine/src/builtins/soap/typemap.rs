use super::{Vm, Zval, option, string};
use std::collections::HashMap;

#[derive(Clone, Default)]
pub(super) struct TypeMap {
    entries: HashMap<String, Callbacks>,
}

#[derive(Clone)]
pub(super) struct Callbacks {
    pub to_xml: Option<Zval>,
    pub from_xml: Option<Zval>,
}

impl TypeMap {
    pub(super) fn parse(value: &Zval) -> Result<Self, Zval> {
        let mut map = Self::default();
        let Zval::Arr(entries) = value else {
            return Ok(map);
        };
        for (_, entry) in entries.iter() {
            let entry = entry.deref();
            let Zval::Arr(properties) = &entry else {
                return Err(entry);
            };
            let Some(local) = string(&option(&entry, b"type_name")) else {
                continue;
            };
            let namespace = string(&option(&entry, b"type_ns")).unwrap_or_default();
            let to_xml = properties.query_str(b"to_xml", Zval::deref);
            let from_xml = properties.query_str(b"from_xml", Zval::deref);
            map.entries.insert(
                format!("{{{namespace}}}{local}"),
                Callbacks { to_xml, from_xml },
            );
        }
        Ok(map)
    }

    pub(super) fn find(&self, kind: &str) -> Option<&Callbacks> {
        self.entries.get(kind)
    }

    pub(super) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub(super) fn needs_xml(&self) -> bool {
        self.entries.values().any(|entry| entry.from_xml.is_some())
    }

    pub(super) fn visit_values(&self, visit: &mut dyn FnMut(&Zval)) {
        for callbacks in self.entries.values() {
            callbacks
                .to_xml
                .iter()
                .chain(&callbacks.from_xml)
                .for_each(&mut *visit);
        }
    }
}

pub(super) fn invalid_entry(vm: &mut Vm, value: &Zval) {
    vm.type_error(format!(
        "SoapHeader::__construct(): \"typemap\" option must be of type array, {} given",
        crate::vm::ops::binop_type_name(value)
    ));
}

pub(super) fn primitive_kind(value: &Zval) -> Option<String> {
    let name = match value {
        Zval::Str(_) => "string",
        Zval::Long(_) => "int",
        Zval::Double(_) => "float",
        Zval::Bool(_) => "boolean",
        _ => return None,
    };
    Some(format!("{{http://www.w3.org/2001/XMLSchema}}{name}"))
}
