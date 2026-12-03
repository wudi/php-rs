#![forbid(unsafe_code)]

use super::codec::{Emitter, encoding};
use super::*;
use crate::vm::fmt::gcvt;
use libyaml_rs::{
    YAML_DOUBLE_QUOTED_SCALAR_STYLE, YAML_LITERAL_SCALAR_STYLE, YAML_PLAIN_SCALAR_STYLE,
    yaml_scalar_style_t,
};
use std::collections::{HashMap, HashSet};

pub(super) fn emit(
    vm: &mut Vm,
    mut value: Zval,
    encoding_option: i64,
    linebreak: i64,
    callbacks: Option<&ArrayHandle>,
) -> (Vec<u8>, bool) {
    // PHP separates a shared top-level array parameter before walking it.
    // A self-reference in that copy still points at the caller's array.
    if let Zval::Arr(array) = &mut value {
        ArrayHandle::make_mut(array);
    }
    let encoding = encoding(encoding_option);
    let Some(raw) = Emitter::new(
        encoding,
        linebreak,
        ini_bool(vm, b"yaml.output_canonical"),
        ini_long(vm, b"yaml.output_indent", 2),
        ini_long(vm, b"yaml.output_width", 80),
    ) else {
        return (Vec::new(), false);
    };

    let mut writer = Writer {
        raw,
        callbacks,
        active: HashSet::new(),
        anchors: HashMap::new(),
        next_anchor: 1,
    };
    let result = writer
        .scan(vm, &value)
        .and_then(|()| writer.raw.start(encoding).map_err(Some))
        .and_then(|()| writer.value(vm, &value, None))
        .and_then(|()| writer.raw.end().map_err(Some));
    if let Err(Some(message)) = &result {
        warn(vm, message);
    }
    let mut bytes = writer.raw.take_output();
    // LibYAML advances the logical line for an out-of-range break enum, but
    // emits no separator. Use its LF formatting and strip those separators.
    if !(0..=3).contains(&(linebreak as i32)) {
        match encoding {
            libyaml_rs::YAML_UTF16LE_ENCODING => strip_breaks(&mut bytes, [b'\n', 0]),
            libyaml_rs::YAML_UTF16BE_ENCODING => strip_breaks(&mut bytes, [0, b'\n']),
            _ => bytes.retain(|&byte| byte != b'\n'),
        }
    }
    (bytes, result.is_ok())
}

fn strip_breaks(bytes: &mut Vec<u8>, newline: [u8; 2]) {
    let mut out = 0;
    for at in (0..bytes.len().saturating_sub(1)).step_by(2) {
        if bytes[at..at + 2] != newline {
            bytes.copy_within(at..at + 2, out);
            out += 2;
        }
    }
    bytes.truncate(out);
}

type WriteResult = Result<(), Option<String>>;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Address {
    Array(usize),
    Object(usize),
}

struct Writer<'a> {
    raw: Emitter,
    callbacks: Option<&'a ArrayHandle>,
    active: HashSet<Address>,
    anchors: HashMap<Address, usize>,
    next_anchor: usize,
}

impl Writer<'_> {
    fn scan(&mut self, vm: &mut Vm, value: &Zval) -> WriteResult {
        if vm.stack_overflow() {
            return Err(None);
        }
        let value = value.deref();
        let address = match &value {
            Zval::Arr(array) => Address::Array(ArrayHandle::as_ptr(array) as usize),
            Zval::Obj(object) => Address::Object(object.as_ptr() as usize),
            _ => return Ok(()),
        };
        if !self.active.insert(address) {
            self.anchors.entry(address).or_insert(self.next_anchor);
            self.next_anchor += 1;
            return Ok(());
        }
        match value {
            Zval::Arr(array) => {
                for (_, value) in array.iter() {
                    self.scan(vm, &value)?;
                }
            }
            Zval::Obj(object) => {
                for (_, value) in super::super::serialize::object_props(&object) {
                    self.scan(vm, &value)?;
                }
            }
            _ => unreachable!(),
        }
        self.active.remove(&address);
        Ok(())
    }

    fn value(&mut self, vm: &mut Vm, value: &Zval, tag: Option<&[u8]>) -> WriteResult {
        if vm.exception.is_some() || vm.stack_overflow() {
            return Err(None);
        }
        let plain = YAML_PLAIN_SCALAR_STYLE;
        match value.deref() {
            Zval::Null => self.scalar(b"~", tag, YAML_NULL_TAG, plain),
            Zval::Bool(value) => self.scalar(
                if value { b"true" } else { b"false" },
                tag,
                YAML_BOOL_TAG,
                plain,
            ),
            Zval::Long(value) => self.scalar(
                itoa::Buffer::new().format(value).as_bytes(),
                tag,
                YAML_INT_TAG,
                plain,
            ),
            Zval::Double(value) => self.scalar(
                gcvt(value, vm.serialize_precision, 'E').as_bytes(),
                tag,
                YAML_FLOAT_TAG,
                plain,
            ),
            Zval::Str(value) => {
                let bytes = value.as_bytes();
                if std::str::from_utf8(bytes).is_err() {
                    return Err(Some("Invalid UTF-8 sequence in argument".into()));
                }
                let style = if scalar::detect(bytes).is_some() {
                    YAML_DOUBLE_QUOTED_SCALAR_STYLE
                } else if bytes.contains(&b'\n') {
                    YAML_LITERAL_SCALAR_STYLE
                } else {
                    plain
                };
                self.scalar(bytes, tag, YAML_STR_TAG, style)
            }
            Zval::Arr(array) => self.array(vm, &array, tag),
            Zval::Obj(object) => self.object(vm, object, tag),
            Zval::Resource(_) => {
                notice(vm, "Unable to emit PHP resources.");
                Err(None)
            }
            _ => {
                notice(vm, "Unsupported php zval type 0.");
                Err(None)
            }
        }
    }

    fn scalar(
        &mut self,
        data: &[u8],
        tag: Option<&[u8]>,
        default: &[u8],
        style: yaml_scalar_style_t,
    ) -> WriteResult {
        self.raw
            .scalar(data, tag.unwrap_or(default), tag.is_none(), style)
            .map_err(Some)
    }

    fn array(&mut self, vm: &mut Vm, array: &ArrayHandle, tag: Option<&[u8]>) -> WriteResult {
        let address = Address::Array(ArrayHandle::as_ptr(array) as usize);
        let anchor = self
            .anchors
            .get(&address)
            .map(|index| format!("refid{index}"));
        if !self.active.insert(address) {
            return match anchor {
                Some(anchor) => self.raw.alias(&anchor).map_err(Some),
                None => Err(Some("Unable to emit a recursive callback result".into())),
            };
        }
        let mapping = !array.is_list();
        let default = if mapping { YAML_MAP_TAG } else { YAML_SEQ_TAG };
        self.raw
            .collection(
                mapping,
                tag.unwrap_or(default),
                tag.is_none(),
                anchor.as_deref(),
            )
            .map_err(Some)?;
        for (key, value) in array.iter() {
            if mapping {
                let key = match &*key {
                    Key::Int(value) => Zval::Long(*value),
                    Key::Str(value) => Zval::Str(value.clone()),
                };
                self.value(vm, &key, None)?;
            }
            self.value(vm, &value, None)?;
        }
        self.active.remove(&address);
        self.raw.collection_end(mapping).map_err(Some)
    }

    fn object(
        &mut self,
        vm: &mut Vm,
        object: crate::object::ZObj,
        tag: Option<&[u8]>,
    ) -> WriteResult {
        let name = object.class_name().clone();
        let callback = self
            .callbacks
            .and_then(|callbacks| callbacks.query_str(name.as_bytes(), Zval::deref));
        let data = Zval::Obj(object);
        if let Some(callback) = callback {
            let class = name.to_string_lossy();
            let Some(result) = vm.call_value(&callback, vec![data]) else {
                return Err(vm.exception.is_none().then(|| {
                    format!(
                        "Failed to apply callback for class '{class}' with user defined function"
                    )
                }));
            };
            let Zval::Arr(result) = result.unref() else {
                return Err(Some(format!(
                    "Expected callback for class '{class}' to return an array"
                )));
            };
            let Some(Zval::Str(tag)) = result.query_str(b"tag", Clone::clone) else {
                return Err(Some(format!(
                    "Expected callback result for class '{class}' to contain a key named 'tag' with a string value"
                )));
            };
            let Some(value) = result.query_str(b"data", Clone::clone) else {
                return Err(Some(format!(
                    "Expected callback result for class '{class}' to contain a key named 'data'"
                )));
            };
            return self.value(vm, &value, Some(tag.as_bytes()));
        }
        if b"DateTime".starts_with(name.as_bytes()) {
            let Some(Zval::Str(formatted)) =
                vm.call_method_by_name(&data, b"format", vec![Zval::str(r"Y-m-d\TH:i:s.uP")])
            else {
                return Err(None);
            };
            return self.scalar(
                formatted.as_bytes(),
                tag,
                YAML_TIMESTAMP_TAG,
                YAML_PLAIN_SCALAR_STYLE,
            );
        }
        let Some(bytes) = super::super::serialize::serialize_value(vm, &data) else {
            return Err(None);
        };
        self.scalar(
            bytes.as_bytes(),
            Some(YAML_PHP_TAG),
            YAML_PHP_TAG,
            YAML_DOUBLE_QUOTED_SCALAR_STYLE,
        )
    }
}
