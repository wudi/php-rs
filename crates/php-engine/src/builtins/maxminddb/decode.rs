//! MaxMind DB data-section decoder.
//!
//! Values are delivered through a [`Builder`] so a caller can assemble PHP
//! arrays directly. Depth, value count and copied payload bytes are bounded.

use super::error::{Error, Result};

const MAX_DEPTH: u32 = 512;
const MAX_VALUES: usize = 1 << 16;
const MAX_BYTES: usize = 1 << 21;

const TYPE_EXTENDED: u16 = 0;
const TYPE_POINTER: u16 = 1;
const TYPE_UTF8: u16 = 2;
const TYPE_DOUBLE: u16 = 3;
const TYPE_BYTES: u16 = 4;
const TYPE_UINT16: u16 = 5;
const TYPE_UINT32: u16 = 6;
const TYPE_MAP: u16 = 7;
const TYPE_INT32: u16 = 8;
const TYPE_UINT64: u16 = 9;
const TYPE_UINT128: u16 = 10;
const TYPE_ARRAY: u16 = 11;
const TYPE_BOOL: u16 = 14;
const TYPE_FLOAT: u16 = 15;

/// One decoded scalar.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Scalar<'a> {
    Utf8(&'a [u8]),
    Bytes(&'a [u8]),
    Double(f64),
    Float(f32),
    Uint16(u16),
    Uint32(u32),
    Int32(i32),
    Uint64(u64),
    Uint128(u128),
    Bool(bool),
    Unknown(u16),
}

/// Assembles decoded values. `len` is an upper bound for preallocation.
pub(super) trait Builder {
    type Value;
    type Container;

    /// `Err` rejects the value. Structural errors elsewhere in the record
    /// still take precedence.
    fn scalar(&mut self, scalar: Scalar<'_>) -> Result<Self::Value>;
    fn container(&mut self, len: usize, is_map: bool) -> Self::Container;
    fn push(&mut self, array: &mut Self::Container, value: Self::Value);
    fn insert(&mut self, map: &mut Self::Container, key: &[u8], value: Self::Value);
    fn finish(&mut self, container: Self::Container) -> Self::Value;
}

#[derive(Clone, Copy)]
enum Item<'a> {
    Pointer(usize),
    Scalar(Scalar<'a>),
    Array(usize),
    Map(usize),
}

/// Decode the value at `offset`. Sections are shorter than 4 GiB.
pub(super) fn decode<B: Builder>(
    section: &[u8],
    offset: usize,
    builder: &mut B,
) -> Result<B::Value> {
    let mut decoder = Decoder {
        section,
        builder,
        values: MAX_VALUES,
        bytes: MAX_BYTES,
        rejected: None,
    };
    let (value, _) = decoder.value(offset, 0)?;
    match decoder.rejected {
        Some(error) => Err(error),
        None => value.ok_or(Error::InvalidData),
    }
}

struct Decoder<'a, 'b, B> {
    section: &'a [u8],
    builder: &'b mut B,
    values: usize,
    bytes: usize,
    rejected: Option<Error>,
}

impl<'a, B: Builder> Decoder<'a, '_, B> {
    fn enter(&mut self, offset: usize, depth: u32) -> Result<(Item<'a>, usize, Option<usize>)> {
        self.values = self.values.checked_sub(1).ok_or(Error::DecoderLimit)?;
        if depth >= MAX_DEPTH {
            return Err(Error::DecoderLimit);
        }
        follow(self.section, offset)
    }

    fn charge(&mut self, bytes: usize) -> Result<()> {
        self.bytes = self.bytes.checked_sub(bytes).ok_or(Error::DecoderLimit)?;
        Ok(())
    }

    /// Returns the value, absent once the builder rejected one, and the
    /// offset of the following sibling.
    fn value(&mut self, offset: usize, depth: u32) -> Result<(Option<B::Value>, usize)> {
        let (item, mut next, after_pointer) = self.enter(offset, depth)?;
        let mut depth = depth + 1;
        if after_pointer.is_some() && !matches!(item, Item::Scalar(_)) {
            // Following a pointer into a container costs one more level.
            if depth >= MAX_DEPTH {
                return Err(Error::DecoderLimit);
            }
            depth += 1;
        }
        let remaining = self.section.len() - next;
        let value = match item {
            Item::Pointer(_) => return Err(Error::InvalidData),
            Item::Scalar(scalar) => {
                if let Scalar::Utf8(bytes) | Scalar::Bytes(bytes) = scalar {
                    self.charge(bytes.len())?;
                }
                match self.builder.scalar(scalar) {
                    Ok(value) => Some(value),
                    Err(error) => {
                        self.rejected.get_or_insert(error);
                        None
                    }
                }
            }
            Item::Array(len) => {
                if len > remaining {
                    return Err(Error::InvalidData);
                }
                let mut array = self.builder.container(len.min(self.values), false);
                for _ in 0..len {
                    let (value, end) = self.value(next, depth)?;
                    next = end;
                    if let Some(value) = value {
                        self.builder.push(&mut array, value);
                    }
                }
                Some(self.builder.finish(array))
            }
            Item::Map(len) => {
                if len > remaining / 2 {
                    return Err(Error::InvalidData);
                }
                let mut map = self.builder.container(len.min(self.values / 2), true);
                for _ in 0..len {
                    let (Item::Scalar(Scalar::Utf8(key)), start, after) =
                        self.enter(next, depth)?
                    else {
                        return Err(Error::InvalidData);
                    };
                    self.charge(key.len())?;
                    let (value, end) = self.value(after.unwrap_or(start), depth)?;
                    next = end;
                    if let Some(value) = value {
                        self.builder.insert(&mut map, key, value);
                    }
                }
                Some(self.builder.finish(map))
            }
        };
        Ok((value, after_pointer.unwrap_or(next)))
    }
}

/// A metadata map inspected field by field without decoding unrelated values.
pub(super) struct Fields<'a> {
    section: &'a [u8],
    len: usize,
    start: usize,
}

/// One metadata field.
pub(super) struct Field<'a> {
    section: &'a [u8],
    item: Item<'a>,
    start: usize,
}

impl<'a> Fields<'a> {
    pub(super) fn new(section: &'a [u8]) -> Result<Self> {
        match follow(section, 0)? {
            (Item::Map(len), start, _) => Ok(Self {
                section,
                len,
                start,
            }),
            _ => Err(Error::InvalidMetadata),
        }
    }

    /// The first field named `name`.
    pub(super) fn get(&self, name: &[u8]) -> Result<Field<'a>> {
        let mut offset = self.start;
        for _ in 0..self.len {
            let (Item::Scalar(Scalar::Utf8(key)), next, after) = follow(self.section, offset)?
            else {
                return Err(Error::InvalidData);
            };
            offset = after.unwrap_or(next);
            if key == name {
                let (item, start, _) = follow(self.section, offset)?;
                return Ok(Field {
                    section: self.section,
                    item,
                    start,
                });
            }
            offset = skip(self.section, offset, 0)?;
        }
        Err(Error::InvalidMetadata)
    }
}

impl<'a> Field<'a> {
    pub(super) fn scalar(&self) -> Result<Scalar<'a>> {
        match self.item {
            Item::Scalar(scalar) => Ok(scalar),
            _ => Err(Error::InvalidMetadata),
        }
    }

    /// Require an array of strings, or a map of strings when `is_map`.
    pub(super) fn expect_strings(&self, is_map: bool) -> Result<()> {
        let count = match (self.item, is_map) {
            (Item::Array(len), false) => len,
            (Item::Map(len), true) => len * 2,
            _ => return Err(Error::InvalidMetadata),
        };
        if count >= MAX_VALUES {
            return Err(Error::DecoderLimit);
        }
        let mut offset = self.start;
        let mut bytes = MAX_BYTES;
        for _ in 0..count {
            let (Item::Scalar(Scalar::Utf8(text)), next, after) = follow(self.section, offset)?
            else {
                return Err(Error::InvalidMetadata);
            };
            bytes = bytes.checked_sub(text.len()).ok_or(Error::DecoderLimit)?;
            offset = after.unwrap_or(next);
        }
        Ok(())
    }
}

/// Skip one inline value without following pointers.
fn skip(section: &[u8], offset: usize, depth: u32) -> Result<usize> {
    if depth >= MAX_DEPTH {
        return Err(Error::DecoderLimit);
    }
    let (item, mut next) = read(section, offset)?;
    match item {
        Item::Array(len) => {
            for _ in 0..len {
                next = skip(section, next, depth + 1)?;
            }
        }
        Item::Map(len) => {
            for _ in 0..len {
                next = skip(section, read(section, next)?.1, depth + 1)?;
            }
        }
        Item::Pointer(_) | Item::Scalar(_) => {}
    }
    Ok(next)
}

/// Read an item, following at most one pointer. The third element is the
/// offset after the pointer when one was followed.
#[inline]
fn follow(section: &[u8], offset: usize) -> Result<(Item<'_>, usize, Option<usize>)> {
    match read(section, offset)? {
        (Item::Pointer(target), after) => match read(section, target)? {
            (Item::Pointer(_), _) => Err(Error::InvalidData),
            (item, next) => Ok((item, next, Some(after))),
        },
        (item, next) => Ok((item, next, None)),
    }
}

fn take<'a>(section: &'a [u8], cursor: &mut usize, len: usize) -> Result<&'a [u8]> {
    let bytes = section
        .get(*cursor..)
        .and_then(|rest| rest.get(..len))
        .ok_or(Error::InvalidData)?;
    *cursor += len;
    Ok(bytes)
}

fn be(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0, |acc, &b| (acc << 8) | u64::from(b))
}

fn uint(bytes: &[u8], max: usize) -> Result<u64> {
    if bytes.len() > max {
        return Err(Error::InvalidData);
    }
    Ok(be(bytes))
}

fn fixed<const N: usize>(bytes: &[u8]) -> Result<[u8; N]> {
    bytes.try_into().map_err(|_| Error::InvalidData)
}

/// Read one item and the offset after its inline payload.
fn read(section: &[u8], offset: usize) -> Result<(Item<'_>, usize)> {
    let mut cursor = offset;
    let ctrl = take(section, &mut cursor, 1)?[0];
    let mut kind = u16::from(ctrl >> 5);
    if kind == TYPE_POINTER {
        let len = usize::from((ctrl >> 3) & 3) + 1;
        let low = be(take(section, &mut cursor, len)?) as usize;
        let high = usize::from(ctrl & 7);
        let target = match len {
            1 => (high << 8) | low,
            2 => 2048 + ((high << 16) | low),
            3 => 526_336 + ((high << 24) | low),
            _ => low,
        };
        return Ok((Item::Pointer(target), cursor));
    }
    if kind == TYPE_EXTENDED {
        kind = 7 + u16::from(take(section, &mut cursor, 1)?[0]);
    }
    let size = match ctrl & 31 {
        29 => 29 + be(take(section, &mut cursor, 1)?) as usize,
        30 => 285 + be(take(section, &mut cursor, 2)?) as usize,
        31 => 65821 + be(take(section, &mut cursor, 3)?) as usize,
        size => usize::from(size),
    };
    let item = match kind {
        TYPE_MAP => Item::Map(size),
        TYPE_ARRAY => Item::Array(size),
        TYPE_BOOL => Item::Scalar(Scalar::Bool(size != 0)),
        _ => {
            let p = take(section, &mut cursor, size)?;
            Item::Scalar(match kind {
                TYPE_UTF8 => Scalar::Utf8(p),
                TYPE_BYTES => Scalar::Bytes(p),
                TYPE_DOUBLE => Scalar::Double(f64::from_be_bytes(fixed(p)?)),
                TYPE_FLOAT => Scalar::Float(f32::from_be_bytes(fixed(p)?)),
                TYPE_UINT16 => Scalar::Uint16(uint(p, 2)? as u16),
                TYPE_UINT32 => Scalar::Uint32(uint(p, 4)? as u32),
                TYPE_INT32 => Scalar::Int32(uint(p, 4)? as u32 as i32),
                TYPE_UINT64 => Scalar::Uint64(uint(p, 8)?),
                TYPE_UINT128 => {
                    if p.len() > 16 {
                        return Err(Error::InvalidData);
                    }
                    let mut buf = [0u8; 16];
                    buf[16 - p.len()..].copy_from_slice(p);
                    Scalar::Uint128(u128::from_be_bytes(buf))
                }
                _ => Scalar::Unknown(kind),
            })
        }
    };
    Ok((item, cursor))
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    #[derive(Debug, PartialEq)]
    pub(in super::super) enum Value {
        Int(i64),
        Text(Vec<u8>),
        Other,
        Array(Vec<Value>),
        Map(Vec<(Vec<u8>, Value)>),
    }

    pub(in super::super) struct Tree;

    impl Builder for Tree {
        type Value = Value;
        type Container = Value;

        fn scalar(&mut self, scalar: Scalar<'_>) -> Result<Value> {
            Ok(match scalar {
                Scalar::Utf8(s) => Value::Text(s.to_vec()),
                Scalar::Uint16(v) => Value::Int(v.into()),
                Scalar::Int32(v) => Value::Int(v.into()),
                Scalar::Unknown(kind) => return Err(Error::UnsupportedType(kind)),
                _ => Value::Other,
            })
        }
        fn container(&mut self, _: usize, is_map: bool) -> Value {
            if is_map {
                Value::Map(Vec::new())
            } else {
                Value::Array(Vec::new())
            }
        }
        fn push(&mut self, array: &mut Value, value: Value) {
            if let Value::Array(items) = array {
                items.push(value);
            }
        }
        fn insert(&mut self, map: &mut Value, key: &[u8], value: Value) {
            if let Value::Map(items) = map {
                items.push((key.to_vec(), value));
            }
        }
        fn finish(&mut self, container: Value) -> Value {
            container
        }
    }

    fn tree(section: &[u8]) -> Result<Value> {
        decode(section, 0, &mut Tree)
    }

    #[test]
    fn decodes_nested_containers_and_pointers() {
        // [ ["a" => 7], -1, pointer to the map at 2 ]
        let section = [
            3, 4, 0xe1, 0x41, b'a', 0xa1, 7, 4, 1, 0xff, 0xff, 0xff, 0xff, 0x20, 2,
        ];
        let map = || Value::Map(vec![(b"a".to_vec(), Value::Int(7))]);
        assert_eq!(
            tree(&section),
            Ok(Value::Array(vec![map(), Value::Int(-1), map()]))
        );
    }

    #[test]
    fn rejects_bad_records() {
        assert_eq!(tree(&[0x20, 0x00]), Err(Error::InvalidData));
        assert_eq!(tree(&[]), Err(Error::InvalidData));
        assert_eq!(tree(&[0x00, 0xff]), Err(Error::UnsupportedType(262)));
        // A structural error later in the record wins.
        assert_eq!(tree(&[2, 4, 0x00, 5, 0x43]), Err(Error::InvalidData));
        let deep = [1u8, 4].repeat(600);
        assert_eq!(tree(&deep), Err(Error::DecoderLimit));
    }

    #[test]
    fn fields_take_the_first_match() {
        let section = [0xe2, 0x41, b'k', 0xa1, 4, 0x41, b'k', 0xa1, 6];
        let fields = Fields::new(&section).unwrap();
        assert_eq!(fields.get(b"k").unwrap().scalar(), Ok(Scalar::Uint16(4)));
        assert!(fields.get(b"x").is_err());
    }
}
