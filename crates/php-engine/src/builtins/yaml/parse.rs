#![forbid(unsafe_code)]

use super::codec::{Event, Mark, Parser, Scalar};
use super::*;
use crate::array::ZArray;
use crate::vm::ops::{to_double, zval_to_key_silent};
use crate::zval::ZRef;
use libyaml_rs::{YAML_ANY_SCALAR_STYLE, YAML_PLAIN_SCALAR_STYLE};
use std::collections::HashMap;

pub(super) fn parse(
    vm: &mut Vm,
    parser: Option<Parser<'_>>,
    pos: i64,
    callbacks: Option<&ArrayHandle>,
) -> (Option<Zval>, i64) {
    let Some(parser) = parser else {
        return (None, 0);
    };
    let mut reader = Reader {
        parser,
        callbacks,
        anchors: HashMap::new(),
        failed: false,
    };
    let mut count = 0;
    let result = reader.documents(vm, pos, &mut count);
    (result, count)
}

struct Reader<'input, 'callbacks> {
    parser: Parser<'input>,
    callbacks: Option<&'callbacks ArrayHandle>,
    anchors: HashMap<Vec<u8>, ZRef>,
    failed: bool,
}

struct Node {
    value: Zval,
    source: Source,
    mark: Mark,
}

#[derive(Clone, Copy)]
enum Source {
    Scalar { merge: bool },
    Alias,
    Collection,
}

struct Collection {
    mapping: bool,
    tag: Option<Vec<u8>>,
    value: Zval,
    key: Option<Node>,
}

impl Reader<'_, '_> {
    fn next(&mut self, vm: &mut Vm) -> Option<(Event, Mark)> {
        if self.failed || vm.exception.is_some() || vm.bailout {
            return None;
        }
        match self.parser.next() {
            Ok(event) => Some(event),
            Err(message) => {
                self.failed = true;
                warn(vm, message);
                None
            }
        }
    }

    fn documents(&mut self, vm: &mut Vm, pos: i64, count: &mut i64) -> Option<Zval> {
        let mut all = ZArray::new();
        loop {
            match self.next(vm)?.0 {
                Event::StreamStart => {}
                Event::DocumentStart => {
                    if pos < 0 || *count == pos {
                        self.anchors.clear();
                        let (event, mark) = self.next(vm)?;
                        let doc = self.node(vm, event, mark);
                        self.anchors.clear();
                        let end = self.next(vm);
                        let doc = doc?;
                        if end.is_some_and(|(event, _)| !matches!(event, Event::DocumentEnd))
                            || vm.exception.is_some()
                        {
                            return None;
                        }
                        *count += 1;
                        if pos >= 0 {
                            return Some(doc.value.unref());
                        }
                        all.set(Key::Int(*count - 1), doc.value);
                    } else {
                        // A skipped document is scanned without resolving tags
                        // or aliases and without calling user functions.
                        *count += 1;
                    }
                }
                Event::StreamEnd => {
                    if pos < 0 {
                        if *count == 0 {
                            all.set(Key::Int(0), Zval::Null);
                            *count = 1;
                        }
                        return Some(Zval::arr(all));
                    }
                    if pos == 0 {
                        return Some(Zval::Null);
                    }
                    warn(
                        vm,
                        format!("end of stream reached without finding document {pos}"),
                    );
                    return None;
                }
                _ => {}
            }
        }
    }

    fn anchor(&mut self, anchor: Option<Vec<u8>>, value: Zval) -> Zval {
        if let Some(name) = anchor {
            let reference = ZRef::new(value.unref());
            self.anchors.insert(name, reference.clone());
            Zval::Ref(reference)
        } else {
            value
        }
    }

    fn callback(&self, tag: &[u8]) -> Option<Zval> {
        self.callbacks?.query_str(tag, Zval::deref)
    }

    fn node(&mut self, vm: &mut Vm, mut event: Event, mut mark: Mark) -> Option<Node> {
        let mut parents: Vec<Collection> = Vec::new();
        loop {
            let node = match event {
                Event::Scalar(mut event) => {
                    let plain =
                        matches!(event.style, YAML_PLAIN_SCALAR_STYLE | YAML_ANY_SCALAR_STYLE);
                    let merge = plain
                        && (event.plain_implicit || event.tag.as_deref() == Some(YAML_MERGE_TAG));
                    let anchor = event.anchor.take();
                    let value = self.scalar(vm, event, plain)?;
                    Some(Node {
                        value: self.anchor(anchor, value),
                        source: Source::Scalar { merge },
                        mark,
                    })
                }
                Event::Alias(name) => {
                    let Some(value) = self.anchors.get(&name) else {
                        warn(
                            vm,
                            format!(
                                "alias {} is not registered ({mark})",
                                String::from_utf8_lossy(&name)
                            ),
                        );
                        return None;
                    };
                    Some(Node {
                        value: Zval::Ref(value.clone()),
                        source: Source::Alias,
                        mark,
                    })
                }
                Event::Collection {
                    mapping,
                    tag,
                    anchor,
                } => {
                    let value = self.anchor(anchor, Zval::new_arr());
                    parents.push(Collection {
                        mapping,
                        tag,
                        value,
                        key: None,
                    });
                    None
                }
                Event::MappingEnd | Event::SequenceEnd => {
                    let parent = parents.pop()?;
                    debug_assert_eq!(parent.mapping, matches!(event, Event::MappingEnd));
                    debug_assert!(parent.key.is_none());
                    Some(self.finish_collection(vm, parent, mark)?)
                }
                _ => return None,
            };
            if let Some(node) = node {
                let Some(parent) = parents.last_mut() else {
                    return Some(node);
                };
                if !parent.mapping {
                    with_array(&mut parent.value, |array| {
                        array.set(Key::Int(array.next_index()), node.value);
                    });
                } else if let Some(key) = parent.key.take() {
                    self.insert(vm, &mut parent.value, key, node);
                } else {
                    parent.key = Some(node);
                }
            }
            (event, mark) = self.next(vm)?;
        }
    }

    fn finish_collection(&self, vm: &mut Vm, collection: Collection, mark: Mark) -> Option<Node> {
        let Collection {
            mapping,
            tag,
            mut value,
            ..
        } = collection;
        let tag = tag
            .as_deref()
            .unwrap_or(if mapping { YAML_MAP_TAG } else { YAML_SEQ_TAG });
        if let Some(callback) = self.callback(tag) {
            let result = vm.call_value(
                &callback,
                vec![value.deref(), Zval::str(tag.to_vec()), Zval::Long(0)],
            );
            let Some(result) = result else {
                if vm.exception.is_none() {
                    warn(
                        vm,
                        format!(
                            "Failed to apply filter for tag '{}' with user defined function",
                            String::from_utf8_lossy(tag)
                        ),
                    );
                }
                return None;
            };
            if let Zval::Ref(reference) = &value {
                reference.set(result.unref());
            } else {
                value = result.unref();
            }
        }
        Some(Node {
            value,
            source: Source::Collection,
            mark,
        })
    }

    fn insert(&mut self, vm: &mut Vm, mapping: &mut Zval, key: Node, item: Node) {
        if matches!(key.source, Source::Scalar { merge: true })
            && matches!(&key.value, Zval::Str(s) if s.as_bytes() == b"<<")
            && let Zval::Arr(array) = item.value.deref()
        {
            if matches!(item.source, Source::Alias) {
                merge(mapping, &array);
            } else {
                for value in array.values() {
                    if let Zval::Ref(reference) = &*value
                        && let Zval::Arr(source) = reference.get()
                    {
                        merge(mapping, &source);
                    } else {
                        warn(
                            vm,
                            format!(
                                "expected a mapping for merging, but found scalar ({})",
                                item.mark
                            ),
                        );
                    }
                }
            }
            return;
        }

        let offset = key.value.unref();
        let key = match &offset {
            Zval::Double(value) => Some(Key::Int(vm.dval_to_lval_safe(*value))),
            Zval::Null => {
                vm.deprecated(
                    "Using null as an array offset is deprecated, use an empty string instead",
                );
                Some(Key::Str(ZStr::empty()))
            }
            Zval::Resource(resource) => {
                vm.warn(format!(
                    "Resource ID#{} used as offset, casting to integer ({})",
                    resource.id, resource.id
                ));
                Some(Key::Int(resource.id))
            }
            _ => zval_to_key_silent(&offset),
        };
        if let Some(key) = key {
            if vm.exception.is_none() {
                with_array(mapping, |array| {
                    array.set(key, item.value);
                });
            }
        } else {
            warn(
                vm,
                format!(
                    "Illegal offset type {} ({})",
                    offset.value_name(),
                    item.mark
                ),
            );
        }
    }

    fn scalar(&self, vm: &mut Vm, event: Scalar, plain: bool) -> Option<Zval> {
        let tag = event.tag.as_deref();
        let bytes = &event.value;
        if self.callbacks.is_some() {
            let resolved = tag
                .or_else(|| plain.then(|| scalar::detect(bytes)).flatten())
                .unwrap_or(YAML_STR_TAG);
            if let Some(callback) = self.callback(resolved) {
                let result = vm.call_value(
                    &callback,
                    vec![
                        Zval::str(event.value),
                        Zval::str(resolved.to_vec()),
                        Zval::Long(event.style as i64),
                    ],
                );
                if result.is_none() && vm.exception.is_none() {
                    warn(
                        vm,
                        format!(
                            "Failed to evaluate value for tag '{}' with user defined function",
                            String::from_utf8_lossy(resolved)
                        ),
                    );
                }
                return result.map(Zval::unref);
            }
        }
        if tag == Some(b"!") || event.quoted_implicit {
            return Some(Zval::str(event.value));
        }
        if tag == Some(YAML_NULL_TAG)
            || event.plain_implicit
                && (scalar::is_null(bytes)
                    || matches!(c_string_prefix(bytes), b"null" | b"Null" | b"NULL"))
        {
            return Some(Zval::Null);
        }
        if plain && (event.plain_implicit || tag == Some(YAML_BOOL_TAG)) {
            let prefix = c_string_prefix(bytes);
            if let Some(value) =
                scalar::boolean(prefix).filter(|_| prefix.len() != 1 || bytes.len() == 1)
            {
                return Some(Zval::Bool(value));
            }
        } else if tag == Some(YAML_BOOL_TAG) {
            return Some(Zval::Bool(!matches!(bytes.as_slice(), b"" | b"0")));
        }
        if event.plain_implicit || matches!(tag, Some(YAML_INT_TAG | YAML_FLOAT_TAG)) {
            let number = scalar::number(bytes);
            match tag {
                Some(YAML_FLOAT_TAG) => {
                    return Some(Zval::Double(to_double(
                        &number.unwrap_or_else(|| Zval::str(event.value)),
                    )));
                }
                Some(YAML_INT_TAG) => {
                    return Some(Zval::Long(
                        vm.to_long_cast(&number.unwrap_or_else(|| Zval::str(event.value))),
                    ));
                }
                _ if number.is_some() => return number,
                _ => {}
            }
        }
        if tag == Some(YAML_TIMESTAMP_TAG) || scalar::timestamp(bytes) {
            let decoder = self.callback(YAML_TIMESTAMP_TAG).or_else(|| {
                let function = match ini_long(vm, b"yaml.decode_timestamp", 0) {
                    1 => "strtotime",
                    2 => "date_create",
                    _ => return None,
                };
                Some(Zval::str(function))
            });
            if let Some(decoder) = decoder {
                let result = vm.call_value(&decoder, vec![Zval::str(bytes.to_vec())]);
                if result.is_none() && vm.exception.is_none() {
                    warn(
                        vm,
                        format!(
                            "Failed to evaluate string '{}' as timestamp",
                            String::from_utf8_lossy(bytes)
                        ),
                    );
                }
                return Some(result.unwrap_or(Zval::Null));
            }
        }
        if tag == Some(YAML_BINARY_TAG) && ini_bool(vm, b"yaml.decode_binary") {
            return Some(super::super::hash::base64_decode(bytes, false).map_or_else(
                || {
                    warn(vm, "Failed to decode binary");
                    Zval::Null
                },
                Zval::str,
            ));
        }
        if tag == Some(YAML_PHP_TAG) && ini_bool(vm, b"yaml.decode_php") {
            if let Some(value) = super::super::serialize::unserialize_embedded(vm, bytes) {
                return Some(value);
            }
            if vm.exception.is_none() {
                notice(vm, "Failed to unserialize class");
            }
        }
        Some(Zval::str(event.value))
    }
}

fn with_array(value: &mut Zval, f: impl FnOnce(&mut ZArray)) {
    match value {
        Zval::Arr(array) => f(ArrayHandle::make_mut(array)),
        Zval::Ref(reference) => {
            if let Zval::Arr(array) = &mut *reference.borrow_mut() {
                f(ArrayHandle::make_mut(array));
            }
        }
        _ => unreachable!("collection being built"),
    }
}

fn merge(target: &mut Zval, source: &ZArray) {
    with_array(target, |target| {
        for (key, value) in source.iter() {
            if target.get(&key).is_none() {
                target.set((*key).clone(), (*value).clone());
            }
        }
    });
}
