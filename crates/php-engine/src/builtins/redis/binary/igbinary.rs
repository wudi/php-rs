//! Igbinary versions 1 and 2 share the same value tags. New values use v2.

use super::*;
use crate::array::ArrayHandle;
use crate::builtins::serialize::{SerializedObject, serialized_object};
use crate::extension::FunctionDefinition;
use crate::zval::ZStr;

const VERSION: [u8; 4] = [0, 0, 0, 2];

pub(in crate::builtins) const DEFINITION: ExtensionDefinition =
    ExtensionDefinition::new("igbinary")
        .with_version(|| "3.2.17RC1")
        .with_dependencies(&[
            Dependency {
                name: "standard",
                kind: DependencyKind::Required,
            },
            Dependency {
                name: "session",
                kind: DependencyKind::Required,
            },
        ])
        .with_functions(&[
            FunctionDefinition {
                name: "igbinary_serialize",
                declaration: "function igbinary_serialize($value) {}",
                handler: |vm, args| serialize(vm, &arg(args, 0)).map_or(Zval::Null, Zval::from),
            },
            FunctionDefinition {
                name: "igbinary_unserialize",
                declaration: "function igbinary_unserialize($str) {}",
                handler: |vm, args| {
                    let Some(bytes) = vm.to_zstr(&arg(args, 0)) else {
                        return Zval::Null;
                    };
                    unserialize(vm, &bytes).unwrap_or(Zval::Null)
                },
            },
        ])
        .with_ini(&[ini("igbinary.compact_strings", "1")]);

pub(in crate::builtins::redis) fn serialize(vm: &mut Vm, value: &Zval) -> Option<Vec<u8>> {
    let mut encoder = Encoder {
        data: VERSION.to_vec(),
        strings: HashMap::new(),
        string_count: 0,
        compact: vm.ini_on(b"igbinary.compact_strings"),
        ids: HashMap::new(),
        keep: Vec::new(),
    };
    encoder.value(vm, value)?;
    Some(encoder.data)
}

struct Encoder {
    data: Vec<u8>,
    strings: HashMap<ZStr, usize>,
    string_count: usize,
    compact: bool,
    ids: HashMap<usize, usize>,
    keep: Vec<Zval>,
}

impl Encoder {
    fn size(&mut self, tag: u8, value: usize) -> Option<()> {
        if let Ok(value) = u8::try_from(value) {
            self.data.extend_from_slice(&[tag, value]);
        } else if let Ok(value) = u16::try_from(value) {
            self.data.push(tag + 1);
            self.data.extend_from_slice(&value.to_be_bytes());
        } else {
            self.data.push(tag + 2);
            self.data
                .extend_from_slice(&u32::try_from(value).ok()?.to_be_bytes());
        }
        Some(())
    }

    fn integer(&mut self, value: i64) {
        let sign = u8::from(value < 0);
        let value = value.unsigned_abs();
        if let Ok(value) = u8::try_from(value) {
            self.data.extend_from_slice(&[0x06 + sign, value]);
        } else if let Ok(value) = u16::try_from(value) {
            self.data.push(0x08 + sign);
            self.data.extend_from_slice(&value.to_be_bytes());
        } else if let Ok(value) = u32::try_from(value) {
            self.data.push(0x0a + sign);
            self.data.extend_from_slice(&value.to_be_bytes());
        } else {
            self.data.push(0x20 + sign);
            self.data.extend_from_slice(&value.to_be_bytes());
        }
    }

    fn string(&mut self, value: &ZStr, class: bool) -> Option<()> {
        if value.is_empty() && !class {
            self.data.push(0x0d);
            return Some(());
        }
        if class || self.compact {
            if let Some(&id) = self.strings.get(value) {
                return self.size(if class { 0x1a } else { 0x0e }, id);
            }
            self.strings.insert(value.clone(), self.string_count);
        }
        self.string_count += 1;
        if !class && u32::try_from(value.len()).is_err() {
            self.data.push(0x26);
            self.data
                .extend_from_slice(&(value.len() as u64).to_be_bytes());
        } else {
            self.size(if class { 0x17 } else { 0x11 }, value.len())?;
        }
        self.data.extend_from_slice(value);
        Some(())
    }

    fn track(&mut self, id: usize, tag: u8, value: &Zval) -> Option<bool> {
        // The root array has its own reserved identity, even when an array
        // sharing the same storage appears inside it through a PHP reference.
        let id = if self.ids.is_empty() && tag == 0x01 {
            0
        } else {
            id
        };
        if let Some(&offset) = self.ids.get(&id) {
            self.size(tag, offset)?;
            return Some(false);
        }
        self.ids.insert(id, self.ids.len());
        self.keep.push(value.clone());
        Some(true)
    }

    fn fields(
        &mut self,
        vm: &mut Vm,
        entries: impl IntoIterator<Item = (Key, Zval), IntoIter: ExactSizeIterator>,
    ) -> Option<()> {
        let entries = entries.into_iter();
        self.size(0x14, entries.len())?;
        for (key, value) in entries {
            match key {
                Key::Int(value) => self.integer(value),
                Key::Str(value) => self.string(&value, false)?,
            }
            self.value(vm, &value)?;
        }
        Some(())
    }

    fn value(&mut self, vm: &mut Vm, input: &Zval) -> Option<()> {
        if vm.exception.is_some() || vm.stack_overflow() {
            return None;
        }
        let (value, reference) = match input {
            Zval::Ref(reference) if reference.refcount() >= 2 => {
                self.data.push(0x25);
                (reference.get(), Some(Rc::as_ptr(&reference.0) as usize))
            }
            value => (value.deref(), None),
        };
        if let Some(id) = reference
            && !matches!(value, Zval::Arr(_) | Zval::Obj(_))
            && !self.track(id, 0x01, input)?
        {
            return Some(());
        }
        match &value {
            Zval::Bool(value) => self.data.push(if *value { 0x05 } else { 0x04 }),
            Zval::Long(value) => self.integer(*value),
            Zval::Double(value) => {
                self.data.push(0x0c);
                self.data.extend_from_slice(&value.to_be_bytes());
            }
            Zval::Str(value) => self.string(value, false)?,
            Zval::Arr(array) => {
                let id = reference.unwrap_or_else(|| ArrayHandle::as_ptr(array) as usize);
                if self.track(id, 0x01, input)? {
                    self.fields(vm, array_entries(array))?;
                }
            }
            Zval::Obj(object) => {
                if self.track(object.as_ptr() as usize, 0x22, &value)? {
                    match serialized_object(vm, object)? {
                        SerializedObject::Properties(name, fields) => {
                            self.string(&name, true)?;
                            self.fields(vm, fields)?;
                        }
                        SerializedObject::State(name, state) => {
                            self.string(&name, true)?;
                            self.fields(vm, array_entries(&state))?;
                        }
                        SerializedObject::Custom(name, payload) => {
                            self.string(&name, true)?;
                            self.size(0x1d, payload.len())?;
                            self.data.extend_from_slice(&payload);
                        }
                        SerializedObject::Enum(name, case) => {
                            self.string(&name, true)?;
                            self.data.push(0x27);
                            self.string(&case, false)?;
                        }
                        SerializedObject::Null(_) => self.data.push(0),
                    }
                }
            }
            _ => self.data.push(0),
        }
        Some(())
    }
}

pub(in crate::builtins::redis) fn unserialize(vm: &mut Vm, bytes: &[u8]) -> Option<Zval> {
    let (version, input) = bytes.split_at_checked(4)?;
    if !matches!(version, [0, 0, 0, 1 | 2]) {
        return None;
    }
    let mut decoder = Decoder {
        input,
        output: PhpValue::default(),
        strings: Vec::new(),
        refs: Vec::new(),
    };
    decoder.value(vm)?;
    if !decoder.input.is_empty() {
        vm.warn("igbinary_unserialize: received more data to unserialize than expected");
        return None;
    }
    decoder.output.strings = decoder
        .strings
        .into_iter()
        .map(ZStr::try_from_slice)
        .collect::<Option<_>>()?;
    decoder.output.finish(vm)
}

struct Decoder<'a> {
    input: &'a [u8],
    output: PhpValue,
    strings: Vec<&'a [u8]>,
    refs: Vec<usize>,
}

impl<'a> Decoder<'a> {
    fn number(&mut self, width: usize) -> Option<u64> {
        let mut bytes = [0; 8];
        bytes[8 - width..].copy_from_slice(take(&mut self.input, width)?);
        Some(u64::from_be_bytes(bytes))
    }

    fn size(&mut self, offset: u8) -> Option<usize> {
        usize::try_from(self.number(1 << offset)?).ok()
    }

    fn integer(&mut self, tag: u8) -> Option<i64> {
        let offset = if tag >= 0x20 { 3 } else { (tag - 0x06) / 2 };
        let value = self.number(1 << offset)?;
        if tag & 1 == 1 {
            (value <= 1 << 63).then_some(value.wrapping_neg() as i64)
        } else {
            i64::try_from(value).ok()
        }
    }

    fn string(&mut self, tag: u8) -> Option<(&'a [u8], Option<usize>)> {
        let len = match tag {
            0x0d => return Some((b"", None)),
            0x0e..=0x10 | 0x1a..=0x1c => {
                let base = if tag <= 0x10 { 0x0e } else { 0x1a };
                let id = self.size(tag - base)?;
                return Some((*self.strings.get(id)?, Some(id)));
            }
            0x11..=0x13 => self.size(tag - 0x11)?,
            0x17..=0x19 => self.size(tag - 0x17)?,
            0x26 => self.size(3)?,
            _ => return None,
        };
        let value = take(&mut self.input, len)?;
        let index = self.strings.len();
        self.strings.push(value);
        Some((value, Some(index)))
    }

    fn string_value(&mut self, tag: u8) -> Option<()> {
        let (value, index) = self.string(tag)?;
        if let Some(index) = index {
            self.output.interned(index);
        } else {
            self.output.string(value);
        }
        Some(())
    }

    fn fields(&mut self, vm: &mut Vm, tag: u8, name: Option<&[u8]>) -> Option<()> {
        let count = self.size(tag - 0x14)?;
        if count > self.input.len() {
            return None;
        }
        let header = self.output.data.len();
        if let Some(name) = name {
            self.output.object(name, count);
        } else {
            self.output.array(count);
        }
        let start = self.output.data.len();
        let mut entries = count;
        for _ in 0..count {
            match read_byte(&mut self.input)? {
                // Igbinary pads entries removed by a serialization hook.
                0 => {
                    entries -= 1;
                    continue;
                }
                key @ (0x06..=0x0b | 0x20..=0x21) => {
                    let value = self.integer(key)?;
                    self.output.integer(value);
                }
                key => self.string_value(key)?,
            }
            self.value(vm)?;
        }
        self.output.end();
        if entries != count {
            let body = self.output.data.split_off(start);
            self.output.data.truncate(header);
            if let Some(name) = name {
                self.output.object(name, entries);
            } else {
                self.output.array(entries);
            }
            self.output.data.extend_from_slice(&body);
        }
        Some(())
    }

    fn value(&mut self, vm: &mut Vm) -> Option<()> {
        if vm.stack_overflow() {
            return None;
        }
        let tag = read_byte(&mut self.input)?;
        let (tag, reference) = if tag == 0x25 {
            (read_byte(&mut self.input)?, true)
        } else {
            (tag, false)
        };
        if matches!(tag, 0x01..=0x03 | 0x22..=0x24) {
            let object = tag >= 0x22;
            let index = self.size(if object { tag - 0x22 } else { tag - 0x01 })?;
            self.output.alias(*self.refs.get(index)?, reference, object);
            return Some(());
        }
        let slot = self.output.slot();
        if reference || matches!(tag, 0x14..=0x1c) {
            self.refs.push(slot);
        }
        match tag {
            0 => self.output.null(),
            0x04 | 0x05 => self.output.boolean(tag == 0x05),
            0x06..=0x0b | 0x20..=0x21 => {
                let value = self.integer(tag)?;
                self.output.integer(value);
            }
            0x0c => {
                let value = f64::from_bits(self.number(8)?);
                self.output.double(value);
            }
            0x0d..=0x13 | 0x26 => self.string_value(tag)?,
            0x14..=0x16 => self.fields(vm, tag, None)?,
            0x17..=0x1c => {
                let (name, _) = self.string(tag)?;
                match read_byte(&mut self.input)? {
                    tag @ 0x14..=0x16 => self.fields(vm, tag, Some(name))?,
                    tag @ 0x1d..=0x1f => {
                        let len = self.size(tag - 0x1d)?;
                        self.output.custom(name, take(&mut self.input, len)?, false);
                    }
                    0x27 => {
                        let tag = read_byte(&mut self.input)?;
                        let (case, _) = self.string(tag)?;
                        self.output.enumeration(name, case);
                    }
                    _ => return None,
                }
            }
            _ => return None,
        }
        Some(())
    }
}
