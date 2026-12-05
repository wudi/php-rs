//! MessagePack primitives use rmp. The nil keys in maps carry the PHP
//! extension's metadata for classes, custom state and existing values.

use rmp::{Marker, decode, encode};

use super::*;
use crate::array::ArrayHandle;
use crate::builtins::serialize::{SerializedObject, serialized_object};
use crate::extension::FunctionDefinition;

const REFERENCE: i64 = 1;
const ARRAY_ALIAS: i64 = 2;
const CUSTOM: i64 = 3;
const OBJECT_ALIAS: i64 = 4;
const OBJECT_REFERENCE: i64 = 5;
const ENUM: i64 = 6;

pub(in crate::builtins) const DEFINITION: ExtensionDefinition = ExtensionDefinition::new("msgpack")
    .with_version(|| "3.0.1")
    .with_functions(&[
        FunctionDefinition {
            name: "msgpack_serialize",
            declaration: "function msgpack_serialize($value) {}",
            handler: pack,
        },
        FunctionDefinition {
            name: "msgpack_unserialize",
            declaration: "function msgpack_unserialize($str, $object = null) {}",
            handler: unpack,
        },
        FunctionDefinition {
            name: "msgpack_pack",
            declaration: "function msgpack_pack($value) {}",
            handler: pack,
        },
        FunctionDefinition {
            name: "msgpack_unpack",
            declaration: "function msgpack_unpack($str, $object = null) {}",
            handler: unpack,
        },
    ])
    .with_ini(&[
        ini("msgpack.error_display", "1"),
        ini("msgpack.use_str8_serialization", "1"),
        ini("msgpack.force_f32", "0"),
    ]);

fn pack(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    serialize(vm, &arg(args, 0)).map_or_else(|| Zval::from(""), Zval::from)
}

fn unpack(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(bytes) = vm.to_zstr(&arg(args, 0)) else {
        return Zval::Null;
    };
    unserialize(vm, &bytes).unwrap_or(FALSE)
}

pub(in crate::builtins::redis) fn serialize(vm: &mut Vm, value: &Zval) -> Option<Vec<u8>> {
    let mut encoder = Encoder {
        str8: vm.ini_on(b"msgpack.use_str8_serialization"),
        f32: vm.ini_on(b"msgpack.force_f32"),
        ..Encoder::default()
    };
    encoder.value(vm, value)?;
    Some(encoder.data)
}

#[derive(Default)]
struct Encoder {
    data: Vec<u8>,
    ids: HashMap<usize, i64>,
    keep: Vec<Zval>,
    next_id: i64,
    str8: bool,
    f32: bool,
}

impl Encoder {
    fn string(&mut self, value: &[u8]) -> Option<()> {
        if !self.str8 && (32..=255).contains(&value.len()) {
            self.data.push(Marker::Str16.to_u8());
            self.data
                .extend_from_slice(&(value.len() as u16).to_be_bytes());
        } else {
            encode::write_str_len(&mut self.data, value.len().try_into().ok()?).ok()?;
        }
        self.data.extend_from_slice(value);
        Some(())
    }

    fn map(&mut self, count: usize) -> Option<()> {
        encode::write_map_len(&mut self.data, count.try_into().ok()?).ok()?;
        Some(())
    }

    fn null(&mut self) -> Option<()> {
        encode::write_nil(&mut self.data).ok()
    }

    fn integer(&mut self, value: i64) -> Option<()> {
        encode::write_sint(&mut self.data, value).ok()?;
        Some(())
    }

    fn metadata(&mut self, tag: i64) -> Option<()> {
        self.null()?;
        self.integer(tag)
    }

    fn alias(&mut self, tag: i64, id: i64) -> Option<()> {
        self.map(2)?;
        self.metadata(tag)?;
        self.integer(0)?;
        self.integer(id)
    }

    fn fields(
        &mut self,
        vm: &mut Vm,
        entries: impl IntoIterator<Item = (Key, Zval)>,
        list: bool,
    ) -> Option<()> {
        for (key, value) in entries {
            if !list {
                match key {
                    Key::Int(value) => self.integer(value)?,
                    Key::Str(value) => self.string(&value)?,
                }
            }
            self.value(vm, &value)?;
        }
        Some(())
    }

    fn array(&mut self, vm: &mut Vm, array: &ArrayHandle, reference: bool) -> Option<()> {
        let list = array.is_empty() || (!reference && array.is_list());
        if list {
            encode::write_array_len(&mut self.data, array.len().try_into().ok()?).ok()?;
        } else {
            self.map(array.len() + usize::from(reference))?;
            if reference {
                self.metadata(REFERENCE)?;
            }
        }
        self.fields(vm, array_entries(array), list)
    }

    fn value(&mut self, vm: &mut Vm, input: &Zval) -> Option<()> {
        if vm.exception.is_some() || vm.stack_overflow() {
            return None;
        }
        let value = input.deref();
        let reference = match input {
            Zval::Ref(reference) => Some(Rc::as_ptr(&reference.0) as usize),
            _ => None,
        };
        match &value {
            Zval::Null | Zval::Undef => self.null(),
            Zval::Bool(value) => encode::write_bool(&mut self.data, *value).ok(),
            Zval::Long(value) => self.integer(*value),
            Zval::Double(value) if self.f32 => {
                encode::write_f32(&mut self.data, *value as f32).ok()
            }
            Zval::Double(value) => encode::write_f64(&mut self.data, *value).ok(),
            Zval::Str(value) => self.string(value),
            Zval::Arr(array) => {
                if let Some(id) = reference {
                    if let Some(&existing) = self.ids.get(&id) {
                        return self.alias(ARRAY_ALIAS, existing);
                    }
                    self.ids.insert(id, self.next_id + 1);
                    self.keep.push(input.clone());
                }
                self.next_id += 1;
                self.array(vm, array, reference.is_some())
            }
            Zval::Obj(object) => {
                let id = object.as_ptr() as usize;
                if let Some(&existing) = self.ids.get(&id) {
                    let tag = if reference.is_some() {
                        OBJECT_REFERENCE
                    } else {
                        OBJECT_ALIAS
                    };
                    self.next_id += i64::from(reference.is_none());
                    return self.alias(tag, existing);
                }
                self.next_id += 1;
                self.ids.insert(id, self.next_id);
                self.keep.push(value.clone());
                match serialized_object(vm, object)? {
                    SerializedObject::Properties(name, fields) => {
                        self.map(fields.len() + 1 + usize::from(reference.is_some()))?;
                        if reference.is_some() {
                            self.metadata(REFERENCE)?;
                        }
                        self.null()?;
                        self.string(&name)?;
                        self.fields(vm, fields, false)
                    }
                    SerializedObject::State(name, state) => {
                        self.map(2)?;
                        self.null()?;
                        self.string(&name)?;
                        self.null()?;
                        self.next_id += 1;
                        self.array(vm, &state, false)
                    }
                    SerializedObject::Custom(name, payload) => {
                        self.map(2)?;
                        self.metadata(CUSTOM)?;
                        self.string(&name)?;
                        self.string(&payload)
                    }
                    SerializedObject::Enum(name, case) => {
                        self.map(2)?;
                        self.metadata(ENUM)?;
                        self.string(&name)?;
                        self.string(&case)
                    }
                    SerializedObject::Null(_) => self.null(),
                }
            }
            _ => {
                if vm.ini_on(b"msgpack.error_display") {
                    vm.warn(
                        "[msgpack] (msgpack_serialize_zval) type is unsupported, encoded as null",
                    );
                }
                self.null()
            }
        }
    }
}

pub(in crate::builtins::redis) fn unserialize(vm: &mut Vm, bytes: &[u8]) -> Option<Zval> {
    if bytes.is_empty() {
        return None;
    }
    let mut decoder = Decoder {
        input: bytes,
        output: PhpValue::default(),
        containers: Vec::new(),
    };
    if decoder.value(vm).is_none() {
        if vm.exception.is_none() && vm.ini_on(b"msgpack.error_display") {
            let diagnostic = if decoder.input.is_empty() {
                "Insufficient data"
            } else {
                "Parse error"
            };
            vm.warn(format!("[msgpack] (php_msgpack_unserialize) {diagnostic}"));
        }
        return None;
    }
    if !decoder.input.is_empty() && vm.ini_on(b"msgpack.error_display") {
        vm.warn("[msgpack] (php_msgpack_unserialize) Extra bytes");
    }
    decoder.output.finish(vm)
}

struct Decoder<'a> {
    input: &'a [u8],
    output: PhpValue,
    containers: Vec<(usize, bool)>,
}

fn is_array(marker: Marker) -> bool {
    matches!(
        marker,
        Marker::FixArray(_) | Marker::Array16 | Marker::Array32
    )
}

fn is_map(marker: Marker) -> bool {
    matches!(marker, Marker::FixMap(_) | Marker::Map16 | Marker::Map32)
}

fn is_string(marker: Marker) -> bool {
    matches!(
        marker,
        Marker::FixStr(_)
            | Marker::Str8
            | Marker::Str16
            | Marker::Str32
            | Marker::Bin8
            | Marker::Bin16
            | Marker::Bin32
    )
}

impl<'a> Decoder<'a> {
    fn peek(&self) -> Option<Marker> {
        Some(Marker::from_u8(*self.input.first()?))
    }

    fn take_null(&mut self) -> bool {
        if let Some(rest) = self.input.strip_prefix(&[Marker::Null.to_u8()]) {
            self.input = rest;
            true
        } else {
            false
        }
    }

    fn string(&mut self) -> Option<&'a [u8]> {
        let len = match self.peek()? {
            Marker::Bin8 | Marker::Bin16 | Marker::Bin32 => decode::read_bin_len(&mut self.input),
            _ => decode::read_str_len(&mut self.input),
        }
        .ok()?;
        take(&mut self.input, len as usize)
    }

    fn key(&mut self) -> Option<()> {
        if is_string(self.peek()?) {
            let key = self.string()?;
            self.output.string(key);
        } else {
            self.int_value()?;
        }
        Some(())
    }

    fn int_value(&mut self) -> Option<()> {
        if self.peek()? == Marker::U64 {
            let value = decode::read_u64(&mut self.input).ok()?;
            if let Ok(value) = i64::try_from(value) {
                self.output.integer(value);
            } else {
                self.output
                    .string(itoa::Buffer::new().format(value).as_bytes());
            }
        } else {
            self.output.integer(decode::read_int(&mut self.input).ok()?);
        }
        Some(())
    }

    fn array_items(&mut self, vm: &mut Vm, count: u32) -> Option<()> {
        if count as usize > self.input.len() {
            return None;
        }
        for key in 0..count {
            self.output.integer(i64::from(key));
            self.value(vm)?;
        }
        self.output.end();
        Some(())
    }

    fn map_items(&mut self, vm: &mut Vm, count: u32) -> Option<()> {
        if count as usize > self.input.len() / 2 {
            return None;
        }
        for _ in 0..count {
            self.key()?;
            self.value(vm)?;
        }
        self.output.end();
        Some(())
    }

    fn object_state(&mut self, vm: &mut Vm, name: &[u8]) -> Option<()> {
        self.containers.push((0, false));
        let marker = self.peek()?;
        if is_array(marker) {
            let count = decode::read_array_len(&mut self.input).ok()?;
            self.output.object(name, count as usize);
            self.array_items(vm, count)
        } else if is_map(marker) {
            let count = decode::read_map_len(&mut self.input).ok()?;
            self.output.object(name, count as usize);
            self.map_items(vm, count)
        } else {
            None
        }
    }

    fn map(&mut self, vm: &mut Vm) -> Option<()> {
        let mut count = decode::read_map_len(&mut self.input).ok()?;
        if count == 0 {
            let slot = self.output.slot();
            self.containers.push((slot, false));
            self.output.object(b"stdClass", 0);
            self.output.end();
            return Some(());
        }
        let mut reference = false;
        let mut class = None;
        if self.take_null() {
            count -= 1;
            if is_string(self.peek()?) {
                class = Some(self.string()?);
            } else {
                match decode::read_int(&mut self.input).ok()? {
                    REFERENCE => reference = true,
                    tag @ (ARRAY_ALIAS | OBJECT_ALIAS | OBJECT_REFERENCE) if count == 1 => {
                        let _: i64 = decode::read_int(&mut self.input).ok()?;
                        let id: usize = decode::read_int(&mut self.input).ok()?;
                        let (slot, referenced) = *self.containers.get(id.checked_sub(1)?)?;
                        if slot == 0 {
                            return None;
                        }
                        self.containers
                            .push((slot, referenced || tag != OBJECT_ALIAS));
                        // Object aliases can target a PHP reference after it
                        // has been introduced by a preceding map.
                        self.output
                            .alias(slot, referenced || tag != OBJECT_ALIAS, true);
                        return Some(());
                    }
                    tag @ (CUSTOM | ENUM) if count == 1 => {
                        let slot = self.output.slot();
                        self.containers.push((slot, false));
                        let class = self.string()?;
                        let value = self.string()?;
                        if tag == CUSTOM {
                            self.output.custom(class, value, true);
                        } else {
                            self.output.enumeration(class, value);
                        }
                        return Some(());
                    }
                    _ => return None,
                }
                if count > 0 && self.take_null() {
                    count -= 1;
                    class = Some(self.string()?);
                }
            }
        }
        let slot = self.output.slot();
        self.containers.push((slot, reference));
        if let Some(class) = class {
            if count == 1 && self.take_null() {
                return self.object_state(vm, class);
            }
            self.output.object(class, count as usize);
        } else if count == 0 {
            self.output.null();
            return Some(());
        } else {
            self.output.array(count as usize);
        }
        self.map_items(vm, count)
    }

    fn value(&mut self, vm: &mut Vm) -> Option<()> {
        if vm.stack_overflow() {
            return None;
        }
        let marker = self.peek()?;
        if is_map(marker) {
            return self.map(vm);
        }
        let slot = self.output.slot();
        match marker {
            marker if is_array(marker) => {
                self.containers.push((slot, false));
                let count = decode::read_array_len(&mut self.input).ok()?;
                self.output.array(count as usize);
                self.array_items(vm, count)?;
            }
            marker if is_string(marker) => {
                let value = self.string()?;
                self.output.string(value);
            }
            Marker::Null => {
                self.take_null();
                self.output.null();
            }
            Marker::True | Marker::False => {
                self.output
                    .boolean(decode::read_bool(&mut self.input).ok()?);
            }
            Marker::F32 => self
                .output
                .double(decode::read_f32(&mut self.input).ok()?.into()),
            Marker::F64 => self.output.double(decode::read_f64(&mut self.input).ok()?),
            Marker::FixExt1
            | Marker::FixExt2
            | Marker::FixExt4
            | Marker::FixExt8
            | Marker::FixExt16
            | Marker::Ext8
            | Marker::Ext16
            | Marker::Ext32 => {
                let meta = decode::read_ext_meta(&mut self.input).ok()?;
                take(&mut self.input, meta.size as usize)?;
                self.output.null();
            }
            _ => self.int_value()?,
        }
        Some(())
    }
}
