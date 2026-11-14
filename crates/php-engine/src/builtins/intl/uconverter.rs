//! PHP's UConverter API, with native Unicode and single-byte codecs and ICU
//! fallback for other encodings.

mod callback;

use super::icu::{self, U_ZERO_ERROR};
use super::{U_AMBIGUOUS_ALIAS_WARNING, U_INVALID_STATE_ERROR};
use crate::object::{Extra, ZObj};
use crate::vm::Vm;
use crate::vm::ops::to_long;
use crate::zval::{ZStr, Zval};
use std::rc::Rc;

use super::super::{BuiltinClass, arg, has_arg};

#[derive(Clone, Copy)]
enum Encoding {
    Utf8,
    Cesu8,
    Ascii,
    Latin1,
    SingleByte(&'static SingleByte),
    Utf16(ByteOrder, u8),
    Utf32(ByteOrder),
}

#[derive(Clone, Copy)]
enum ByteOrder {
    Big,
    Little,
    Bom,
}

impl ByteOrder {
    fn read16(self, bytes: [u8; 2]) -> u16 {
        match self {
            Self::Little => u16::from_le_bytes(bytes),
            _ => u16::from_be_bytes(bytes),
        }
    }

    fn read32(self, bytes: [u8; 4]) -> u32 {
        match self {
            Self::Little => u32::from_le_bytes(bytes),
            _ => u32::from_be_bytes(bytes),
        }
    }

    fn write16(self, word: u16) -> [u8; 2] {
        match self {
            Self::Big => word.to_be_bytes(),
            Self::Little => word.to_le_bytes(),
            Self::Bom => word.to_ne_bytes(),
        }
    }

    fn write32(self, word: u32) -> [u8; 4] {
        match self {
            Self::Big => word.to_be_bytes(),
            Self::Little => word.to_le_bytes(),
            Self::Bom => word.to_ne_bytes(),
        }
    }

    fn detect(self, src: &mut &[u8], big: &[u8], little: &[u8]) -> Self {
        if !matches!(self, Self::Bom) {
            return self;
        }
        if let Some(rest) = src.strip_prefix(little) {
            *src = rest;
            Self::Little
        } else {
            if let Some(rest) = src.strip_prefix(big) {
                *src = rest;
            }
            Self::Big
        }
    }
}

struct SingleByte {
    name: &'static str,
    substitution: u8,
    decode: [char; 256],
    encode: Vec<(char, u8)>,
}

static SINGLE_BYTE: std::sync::LazyLock<std::collections::HashMap<&str, SingleByte>> =
    std::sync::LazyLock::new(|| {
        let code_point = |text| char::from_u32(u32::from_str_radix(text, 16).unwrap()).unwrap();
        include_str!("converter_single_byte.txt")
            .lines()
            .skip(2)
            .map(|row| {
                let mut fields = row.split('\t');
                let name = fields.next().unwrap();
                let substitution = u8::from_str_radix(fields.next().unwrap(), 16).unwrap();
                let mut points = fields.next().unwrap().split(',');
                let decode = std::array::from_fn(|_| code_point(points.next().unwrap()));
                let encode = fields
                    .next()
                    .unwrap()
                    .split(',')
                    .map(|pair| {
                        let (point, byte) = pair.split_once(':').unwrap();
                        (code_point(point), u8::from_str_radix(byte, 16).unwrap())
                    })
                    .collect();
                (
                    name,
                    SingleByte {
                        name,
                        substitution,
                        decode,
                        encode,
                    },
                )
            })
            .collect()
    });

#[derive(Clone)]
struct NativeConverter {
    encoding: Encoding,
    substitution: [u8; 4],
    substitution_len: usize,
}

#[derive(Clone)]
enum Converter {
    Native(NativeConverter),
    Icu(Rc<IcuConverter>),
}

struct IcuConverter {
    ptr: *mut icu::UConverter,
    active: std::cell::Cell<bool>,
}

impl IcuConverter {
    fn new(ptr: *mut icu::UConverter) -> Rc<Self> {
        Rc::new(Self {
            ptr,
            active: std::cell::Cell::new(false),
        })
    }

    fn run<R>(
        &self,
        convert: impl FnOnce(*mut icu::UConverter) -> Result<R, i32>,
    ) -> Result<R, i32> {
        if self.active.replace(true) {
            // Re-entry must not reset an ICU handle already on the stack.
            let mut status = U_ZERO_ERROR;
            let ptr = callback::silent(|| unsafe { icu::ucnv_clone(self.ptr, &mut status) });
            if ptr.is_null() {
                return Err(status);
            }
            let duplicate = Self::new(ptr);
            let result = convert(duplicate.ptr);
            // This temporary is not a PHP converter and has no close event.
            callback::silent(|| drop(duplicate));
            return result;
        }
        struct Clear<'a>(&'a std::cell::Cell<bool>);
        impl Drop for Clear<'_> {
            fn drop(&mut self) {
                self.0.set(false);
            }
        }
        let _clear = Clear(&self.active);
        convert(self.ptr)
    }
}

impl Drop for IcuConverter {
    fn drop(&mut self) {
        unsafe { icu::ucnv_close(self.ptr) };
    }
}

impl Converter {
    fn open(name: &[u8], native: bool) -> Result<(Self, i32), i32> {
        if native && let Some((converter, status)) = NativeConverter::open(name) {
            return Ok((Self::Native(converter), status));
        }
        let name = icu::cstring(name);
        let mut status = U_ZERO_ERROR;
        let ptr = unsafe { icu::ucnv_open(name.as_ptr(), &mut status) };
        if icu::u_failure(status) || ptr.is_null() {
            if !ptr.is_null() {
                unsafe { icu::ucnv_close(ptr) };
            }
            return Err(status);
        }
        Ok((Self::Icu(IcuConverter::new(ptr)), status))
    }

    fn duplicate(&self) -> Option<Self> {
        match self {
            Self::Native(converter) => Some(Self::Native(converter.clone())),
            Self::Icu(ptr) => {
                let mut status = U_ZERO_ERROR;
                let copy = unsafe { icu::ucnv_clone(ptr.ptr, &mut status) };
                (!copy.is_null()).then(|| Self::Icu(IcuConverter::new(copy)))
            }
        }
    }

    fn name(&self) -> String {
        match self {
            Self::Native(converter) => converter.name().into(),
            Self::Icu(ptr) => converter_name(ptr.ptr),
        }
    }

    fn kind(&self) -> i32 {
        match self {
            Self::Native(converter) => match converter.encoding {
                Encoding::SingleByte(_) => 0,
                Encoding::Latin1 => 3,
                Encoding::Utf8 => 4,
                Encoding::Cesu8 => 31,
                Encoding::Ascii => 26,
                Encoding::Utf16(ByteOrder::Big, _) => 5,
                Encoding::Utf16(ByteOrder::Little, _) => 6,
                Encoding::Utf16(ByteOrder::Bom, _) => 29,
                Encoding::Utf32(ByteOrder::Big) => 7,
                Encoding::Utf32(ByteOrder::Little) => 8,
                Encoding::Utf32(ByteOrder::Bom) => 30,
            },
            Self::Icu(ptr) => unsafe { icu::ucnv_getType(ptr.ptr) },
        }
    }

    fn set_substitution(&mut self, bytes: &[u8], len: i8) -> i32 {
        match self {
            Self::Native(converter) => {
                let lengths = match converter.encoding {
                    Encoding::Utf8 | Encoding::Cesu8 => 1..=3,
                    Encoding::Utf16(..) => 2..=2,
                    Encoding::Utf32(_) => 4..=4,
                    _ => 1..=1,
                };
                if !lengths.contains(&len) {
                    return super::U_ILLEGAL_ARGUMENT_ERROR;
                }
                let len = len as usize;
                converter.substitution[..len].copy_from_slice(&bytes[..len]);
                converter.substitution_len = len;
                U_ZERO_ERROR
            }
            Self::Icu(ptr) => {
                let mut status = U_ZERO_ERROR;
                unsafe {
                    icu::ucnv_setSubstChars(ptr.ptr, bytes.as_ptr().cast(), len, &mut status)
                };
                status
            }
        }
    }

    fn substitution(&self) -> Result<Vec<u8>, i32> {
        match self {
            Self::Native(converter) => Ok(converter.substitution().to_vec()),
            Self::Icu(ptr) => {
                let mut buf = [0u8; 127];
                let mut len = 127;
                let mut status = U_ZERO_ERROR;
                unsafe {
                    icu::ucnv_getSubstChars(ptr.ptr, buf.as_mut_ptr().cast(), &mut len, &mut status)
                };
                if icu::u_failure(status) {
                    return Err(status);
                }
                Ok(buf[..len.max(0) as usize].to_vec())
            }
        }
    }
}

impl NativeConverter {
    fn open(name: &[u8]) -> Option<(Self, i32)> {
        let name = icu::cstr_bytes(name);
        let mut fields = name.splitn(2, |&byte| byte == b',');
        let name = fields.next()?;
        let options = fields.next();
        if name.len() >= 60 {
            return None;
        }
        let &(group, ambiguous) = METADATA.aliases.get(&alias_key(name)).or_else(|| {
            let name = name.strip_prefix(b"x-")?;
            METADATA.aliases.get(&alias_key(name))
        })?;
        let canonical = match METADATA.groups[group][0] {
            "UTF16_PlatformEndian" if cfg!(target_endian = "little") => "UTF-16LE",
            "UTF16_PlatformEndian" => "UTF-16BE",
            "UTF16_OppositeEndian" if cfg!(target_endian = "little") => "UTF-16BE",
            "UTF16_OppositeEndian" => "UTF-16LE",
            "UTF32_PlatformEndian" if cfg!(target_endian = "little") => "UTF-32LE",
            "UTF32_PlatformEndian" => "UTF-32BE",
            "UTF32_OppositeEndian" if cfg!(target_endian = "little") => "UTF-32BE",
            "UTF32_OppositeEndian" => "UTF-32LE",
            canonical => canonical,
        };
        let status = if ambiguous {
            U_AMBIGUOUS_ALIAS_WARNING
        } else {
            U_ZERO_ERROR
        };
        if let Some(table) = SINGLE_BYTE.get(canonical) {
            let table = if let Some(options) = options {
                let option = options.split(|&byte| byte == b',');
                // Leave other option syntax to ICU. Its parser recognizes
                // swaplfnl as a case-sensitive prefix.
                if !option
                    .into_iter()
                    .all(|option| option.starts_with(b"swaplfnl"))
                {
                    return None;
                }
                if canonical.ends_with(",swaplfnl") {
                    table
                } else {
                    SINGLE_BYTE
                        .get(format!("{canonical},swaplfnl").as_str())
                        .unwrap_or(table)
                }
            } else {
                table
            };
            return Some((
                Self {
                    encoding: Encoding::SingleByte(table),
                    substitution: [table.substitution, 0, 0, 0],
                    substitution_len: 1,
                },
                status,
            ));
        }
        let (encoding, substitution, substitution_len) = match canonical {
            "UTF-8" => (Encoding::Utf8, [0xEF, 0xBF, 0xBD, 0], 3),
            "CESU-8" => (Encoding::Cesu8, [0xEF, 0xBF, 0xBD, 0], 3),
            "US-ASCII" => (Encoding::Ascii, [0x1A, 0, 0, 0], 1),
            "ISO-8859-1" => (Encoding::Latin1, [0x1A, 0, 0, 0], 1),
            canonical if canonical.starts_with("UTF-16") => {
                let (name, implied_version) = match canonical.split_once(",version=") {
                    Some((name, "1")) => (name, Some(1)),
                    Some((name, "2")) => (name, Some(2)),
                    Some(_) => return None,
                    None => (canonical, None),
                };
                let mut version = 0;
                if let Some(options) = options {
                    for option in options.split(|&byte| byte == b',') {
                        if let Some(value) = option.strip_prefix(b"version=") {
                            version = match value.first() {
                                Some(b'0'..=b'9') => value[0] - b'0',
                                None => 0,
                                _ => return None,
                            };
                        } else if option.starts_with(b"swaplfnl") {
                            // This option does not affect UTF-16.
                        } else if let Some(locale) = option.strip_prefix(b"locale=") {
                            if locale.len() >= 157 {
                                return None;
                            }
                        } else {
                            return None;
                        }
                    }
                }
                let version = implied_version.unwrap_or(version);
                let order = match name {
                    "UTF-16BE" if version <= 1 => ByteOrder::Big,
                    "UTF-16LE" if version <= 1 => ByteOrder::Little,
                    "UTF-16" if version <= 2 => ByteOrder::Bom,
                    _ => return None,
                };
                let [first, second] = utf16_output_order(order, version).write16(0xFFFD);
                (Encoding::Utf16(order, version), [first, second, 0, 0], 2)
            }
            canonical
                if options.is_none_or(|options| {
                    options.split(|&byte| byte == b',').all(|option| {
                        option.starts_with(b"swaplfnl")
                            || option
                                .strip_prefix(b"version=")
                                .is_some_and(|value| value.is_empty() || value[0].is_ascii_digit())
                            || option
                                .strip_prefix(b"locale=")
                                .is_some_and(|locale| locale.len() < 157)
                    })
                }) =>
            {
                let order = match canonical {
                    "UTF-32BE" => ByteOrder::Big,
                    "UTF-32LE" => ByteOrder::Little,
                    "UTF-32" => ByteOrder::Bom,
                    _ => return None,
                };
                (Encoding::Utf32(order), order.write32(0xFFFD), 4)
            }
            _ => return None,
        };
        Some((
            Self {
                encoding,
                substitution,
                substitution_len,
            },
            status,
        ))
    }

    fn name(&self) -> &'static str {
        match self.encoding {
            Encoding::Utf8 => "UTF-8",
            Encoding::Cesu8 => "CESU-8",
            Encoding::Ascii => "US-ASCII",
            Encoding::Latin1 => "ISO-8859-1",
            Encoding::SingleByte(table) => table.name,
            Encoding::Utf16(ByteOrder::Big, 1) => "UTF-16BE,version=1",
            Encoding::Utf16(ByteOrder::Little, 1) => "UTF-16LE,version=1",
            Encoding::Utf16(ByteOrder::Bom, 1) => "UTF-16,version=1",
            Encoding::Utf16(ByteOrder::Bom, 2) => "UTF-16,version=2",
            Encoding::Utf16(ByteOrder::Big, _) => "UTF-16BE",
            Encoding::Utf16(ByteOrder::Little, _) => "UTF-16LE",
            Encoding::Utf16(ByteOrder::Bom, _) => "UTF-16",
            Encoding::Utf32(ByteOrder::Big) => "UTF-32BE",
            Encoding::Utf32(ByteOrder::Little) => "UTF-32LE",
            Encoding::Utf32(ByteOrder::Bom) => "UTF-32",
        }
    }

    fn substitution(&self) -> &[u8] {
        &self.substitution[..self.substitution_len]
    }
}

fn utf16_output_order(order: ByteOrder, version: u8) -> ByteOrder {
    if version == 2 { ByteOrder::Big } else { order }
}

fn check_single_byte_source(source: &NativeConverter, src: &[u8]) -> Option<()> {
    // PHP checks the temporary UTF-16 allocation before allocating output.
    if matches!(
        source.encoding,
        Encoding::Ascii | Encoding::Latin1 | Encoding::SingleByte(_)
    ) && crate::mem::demand(src.len().checked_mul(2)?.checked_add(4)?)
    {
        return None;
    }
    Some(())
}

fn native_encoder(
    dest: &NativeConverter,
    out: &mut Vec<u8>,
) -> impl FnMut(Option<char>) -> Option<()> {
    use icu_properties::{CodePointSetData, props::DefaultIgnorableCodePoint};

    let ignorable = CodePointSetData::new::<DefaultIgnorableCodePoint>();
    move |scalar: Option<char>| {
        if out.is_empty() {
            match dest.encoding {
                Encoding::Utf16(order, version)
                    if matches!(order, ByteOrder::Bom) || version == 1 =>
                {
                    out.extend_from_slice(&utf16_output_order(order, version).write16(0xFEFF));
                }
                Encoding::Utf32(ByteOrder::Bom) => out.extend_from_slice(&0xFEFFu32.to_ne_bytes()),
                _ => {}
            }
        }
        let mut utf8 = [0; 4];
        let mut one_byte = [scalar.unwrap_or_default() as u8];
        let bytes: &[u8] = if let Some(ch) = scalar {
            match dest.encoding {
                Encoding::Utf8 => ch.encode_utf8(&mut utf8).as_bytes(),
                Encoding::Utf16(order, version) => {
                    let order = utf16_output_order(order, version);
                    let mut words = [0; 2];
                    let words = ch.encode_utf16(&mut words);
                    for (output, word) in utf8.chunks_exact_mut(2).zip(words.iter()) {
                        output.copy_from_slice(&order.write16(*word));
                    }
                    &utf8[..words.len() * 2]
                }
                Encoding::Utf32(order) => {
                    utf8 = order.write32(u32::from(ch));
                    &utf8
                }
                Encoding::Ascii if ch.is_ascii() => &one_byte,
                Encoding::Latin1 if u32::from(ch) <= 255 => &one_byte,
                Encoding::SingleByte(table) => {
                    match table.encode.binary_search_by_key(&ch, |&(point, _)| point) {
                        Ok(index) => {
                            one_byte[0] = table.encode[index].1;
                            &one_byte
                        }
                        Err(_) if ignorable.contains(ch) => &[],
                        Err(_) => dest.substitution(),
                    }
                }
                _ if ignorable.contains(ch) => &[],
                _ => dest.substitution(),
            }
        } else {
            dest.substitution()
        };
        if !reserve(out, bytes.len()) {
            return None;
        }
        out.extend_from_slice(bytes);
        Some(())
    }
}

/// Emit Unicode scalars with one replacement per malformed input sequence.
fn native_decode(
    source: &NativeConverter,
    src: &[u8],
    mut write: impl FnMut(char) -> Option<()>,
) -> Option<()> {
    match source.encoding {
        Encoding::Cesu8 => unreachable!("CESU-8 decodes to UTF-16 code units"),
        Encoding::Utf8 => {
            for chunk in src.utf8_chunks() {
                for ch in chunk.valid().chars() {
                    write(ch)?;
                }
                if !chunk.invalid().is_empty() {
                    write(char::REPLACEMENT_CHARACTER)?;
                }
            }
        }
        Encoding::Ascii => {
            for &byte in src {
                write(if byte.is_ascii() {
                    char::from(byte)
                } else {
                    char::REPLACEMENT_CHARACTER
                })?;
            }
        }
        Encoding::Latin1 => {
            for &byte in src {
                write(char::from(byte))?;
            }
        }
        Encoding::SingleByte(table) => {
            for &byte in src {
                write(table.decode[usize::from(byte)])?;
            }
        }
        Encoding::Utf16(order, version) => {
            let mut src = src;
            let big_bom = [0xFE, 0xFF];
            let little_bom = [0xFF, 0xFE];
            let order = if version != 1 {
                order.detect(&mut src, &big_bom, &little_bom)
            } else {
                // Java's unqualified variant requires a BOM. Its explicit
                // variants consume a matching BOM and substitute a reversed BOM.
                let original = src;
                let detected = ByteOrder::Bom.detect(&mut src, &big_bom, &little_bom);
                let found_bom = src.len() != original.len();
                let reject = match order {
                    ByteOrder::Bom => !found_bom && src.len() >= 2,
                    ByteOrder::Big => found_bom && matches!(detected, ByteOrder::Little),
                    ByteOrder::Little => found_bom && matches!(detected, ByteOrder::Big),
                };
                if reject {
                    write(char::REPLACEMENT_CHARACTER)?;
                    src = &original[2..];
                }
                if matches!(order, ByteOrder::Bom) {
                    detected
                } else {
                    order
                }
            };
            let mut words = src.chunks_exact(2);
            let mut decoded = char::decode_utf16(
                words
                    .by_ref()
                    .map(|bytes| order.read16([bytes[0], bytes[1]])),
            );
            let mut last_unpaired_lead = false;
            for ch in &mut decoded {
                last_unpaired_lead = ch
                    .as_ref()
                    .is_err_and(|error| error.unpaired_surrogate() < 0xDC00);
                write(ch.unwrap_or(char::REPLACEMENT_CHARACTER))?;
            }
            // ICU consumes an odd final byte with a preceding lead surrogate.
            if !words.remainder().is_empty() && !last_unpaired_lead {
                write(char::REPLACEMENT_CHARACTER)?;
            }
        }
        Encoding::Utf32(order) => {
            let mut src = src;
            let order = order.detect(&mut src, &[0, 0, 0xFE, 0xFF], &[0xFF, 0xFE, 0, 0]);
            let mut words = src.chunks_exact(4);
            for word in &mut words {
                let value = order.read32([word[0], word[1], word[2], word[3]]);
                write(char::from_u32(value).unwrap_or(char::REPLACEMENT_CHARACTER))?;
            }
            if !words.remainder().is_empty() {
                write(char::REPLACEMENT_CHARACTER)?;
            }
        }
    }
    Some(())
}

fn decode_cesu8(mut src: &[u8]) -> Option<Vec<u16>> {
    let mut out = Vec::new();
    while let Some((&lead, rest)) = src.split_first() {
        let width: usize = match lead {
            0x00..=0x7F => 1,
            0xC2..=0xDF => 2,
            0xE0..=0xEF => 3,
            0xF0..=0xF4 => 4,
            _ => 0,
        };
        let mut count = 1;
        let mut value = u16::from(lead & (0xFF >> (width + 1)));
        for &trail in rest.iter().take(width.saturating_sub(1)) {
            let allowed = match (lead, count) {
                (0xE0, 1) => 0xA0..=0xBF,
                (0xF0, 1) => 0x90..=0xBF,
                (0xF4, 1) => 0x80..=0x8F,
                _ => 0x80..=0xBF,
            };
            if !allowed.contains(&trail) {
                break;
            }
            value = (value << 6) | u16::from(trail & 0x3F);
            count += 1;
        }
        let word = match width {
            1 => u16::from(lead),
            2 | 3 if count == width => value,
            // Valid prefixes of four-byte UTF-8 sequences are consumed as
            // one error. CESU-8 represents supplementary text as two units.
            _ => 0xFFFD,
        };
        if !reserve(&mut out, 1) {
            return None;
        }
        out.push(word);
        src = &src[count..];
    }
    Some(out)
}

fn encode_cesu8(words: &[u16]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    for &word in words {
        let mut bytes = [0; 3];
        let trail = |value: u16| 0x80 | (value & 0x3F) as u8;
        let len = match word {
            0..=0x7F => {
                bytes[0] = word as u8;
                1
            }
            0x80..=0x7FF => {
                bytes[0] = 0xC0 | (word >> 6) as u8;
                bytes[1] = trail(word);
                2
            }
            _ => {
                bytes[0] = 0xE0 | (word >> 12) as u8;
                bytes[1] = trail(word >> 6);
                bytes[2] = trail(word);
                3
            }
        };
        if !reserve(&mut out, len) {
            return None;
        }
        out.extend_from_slice(&bytes[..len]);
    }
    Some(out)
}

#[derive(Default)]
pub struct ConvData {
    src: Option<Converter>,
    dest: Option<Converter>,
    error: super::IntlError,
}

fn create(_vm: &mut Vm, _ce: &std::rc::Rc<crate::class::ClassEntry>) -> Extra {
    Extra::Native(Box::new(ConvData::default()))
}

fn this_obj(vm: &Vm) -> Option<ZObj> {
    vm.this()
}

/// `THROW_UFAILURE(obj, error)`: `"returned error N: U_..."`, recorded on the
/// object (when there is one) and the global error.
fn throw_ufailure(vm: &mut Vm, obj: Option<&ZObj>, code: i32) {
    let msg = format!("returned error {code}: {}", icu::error_name(code));
    if let Some(o) = obj {
        o.native(|d: &mut ConvData| {
            d.error.code = code;
            d.error.message = Some(format!("{}(): {msg}", vm.current_function_name()));
        });
    }
    super::error_set(vm, code, &msg);
}

/// `intl_errors_reset(&objval->error)`: the instance methods clear the object's
/// error too.
fn reset_obj(vm: &mut Vm, o: &ZObj) {
    super::error_reset(vm);
    o.native(|d: &mut ConvData| {
        d.error.code = U_ZERO_ERROR;
        d.error.message = None;
    });
}

/// `php_converter_throw_failure(objval, code, msg)`: sets the object's error and
/// the global one.
fn throw_failure(vm: &mut Vm, o: &ZObj, code: i32, msg: &str) {
    super::error_set(vm, code, msg);
    o.native(|d: &mut ConvData| {
        d.error.code = code;
        d.error.message = Some(format!("{}(): {msg}", vm.current_function_name()));
    });
}

/// The encoding name ICU reports, or "(unknown)" when it cannot.
fn converter_name(cnv: *const icu::UConverter) -> String {
    let mut gerr: i32 = U_ZERO_ERROR;
    let actual = unsafe { icu::ucnv_getName(cnv, &mut gerr) };
    if icu::u_failure(gerr) || actual.is_null() {
        "(unknown)".to_string()
    } else {
        unsafe { std::ffi::CStr::from_ptr(actual) }
            .to_string_lossy()
            .into_owned()
    }
}

/// `php_converter_set_encoding` (converter.c:361).
fn open_converter(vm: &mut Vm, obj: Option<&ZObj>, name: &[u8]) -> Option<Converter> {
    let native = obj.is_none_or(|obj| obj.ce().name.as_bytes().eq_ignore_ascii_case(b"UConverter"));
    match Converter::open(name, native) {
        Ok((converter, status)) => {
            if status == U_AMBIGUOUS_ALIAS_WARNING {
                super::error_set(
                    vm,
                    status,
                    &format!("Ambiguous encoding specified, using {}", converter.name()),
                );
            }
            Some(converter)
        }
        Err(status) => {
            if obj.is_some() {
                throw_ufailure(vm, obj, status);
            } else {
                super::error_set(
                    vm,
                    status,
                    &format!(
                        "Error setting encoding: {status} - {}",
                        icu::error_name(status)
                    ),
                );
            }
            None
        }
    }
}

fn set_encoding(vm: &mut Vm, obj: &ZObj, is_src: bool, name: &[u8]) -> bool {
    let Some(converter) = open_converter(vm, Some(obj), name) else {
        return false;
    };
    if is_callback_object(obj)
        && let Converter::Icu(handle) = &converter
        && let Err(status) = callback::install(handle.ptr)
    {
        throw_ufailure(vm, Some(obj), status);
        return false;
    }
    let old = obj.native(|data: &mut ConvData| {
        let slot = if is_src {
            &mut data.src
        } else {
            &mut data.dest
        };
        slot.replace(converter)
    });
    callback::scoped(vm, obj, || drop(old));
    true
}

/// `UConverter::__construct` (converter.c:522): the source converter first,
/// then the destination; a failure throws `IntlException`.
fn construct(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let dest = if has_arg(a, 0) && !arg(a, 0).is_null() {
        vm.zval_to_bytes_silent(&arg(a, 0))
    } else {
        b"utf-8".to_vec()
    };
    let src = if has_arg(a, 1) && !arg(a, 1).is_null() {
        vm.zval_to_bytes_silent(&arg(a, 1))
    } else {
        b"utf-8".to_vec()
    };
    let old_exc = vm.ext.intl.use_exceptions;
    let old_level = vm.ext.intl.error_level;
    vm.ext.intl.use_exceptions = true;
    vm.ext.intl.error_level = 0;
    super::error_reset(vm);
    let ok = set_encoding(vm, &o, true, &src);
    if ok {
        set_encoding(vm, &o, false, &dest);
    }
    vm.ext.intl.use_exceptions = old_exc;
    vm.ext.intl.error_level = old_level;
    Zval::Null
}

fn do_set_encoding(vm: &mut Vm, a: &mut [Zval], is_src: bool) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    reset_obj(vm, &o);
    let enc = vm.zval_to_bytes_silent(&arg(a, 0));
    Zval::Bool(set_encoding(vm, &o, is_src, &enc))
}

fn set_source_encoding(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    do_set_encoding(vm, a, true)
}
fn set_destination_encoding(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    do_set_encoding(vm, a, false)
}

fn do_get_encoding(vm: &mut Vm, is_src: bool) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    reset_obj(vm, &o);
    o.native(|data: &mut ConvData| {
        let converter = if is_src { &data.src } else { &data.dest };
        converter
            .as_ref()
            .map(|converter| Zval::from(converter.name()))
    })
    .flatten()
    .unwrap_or(Zval::Null)
}

fn get_source_encoding(vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    do_get_encoding(vm, true)
}
fn get_destination_encoding(vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    do_get_encoding(vm, false)
}

fn do_get_type(vm: &mut Vm, is_src: bool) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    reset_obj(vm, &o);
    o.native(|data: &mut ConvData| {
        let converter = if is_src { &data.src } else { &data.dest };
        converter
            .as_ref()
            .map(|converter| Zval::Long(i64::from(converter.kind())))
    })
    .flatten()
    .unwrap_or(Zval::Null)
}

fn get_source_type(vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    do_get_type(vm, true)
}
fn get_destination_type(vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    do_get_type(vm, false)
}

fn set_subst_chars(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    reset_obj(vm, &o);
    let chars = vm.zval_to_bytes_silent(&arg(a, 0));
    let Some(statuses) = o.native(|data: &mut ConvData| {
        [&mut data.src, &mut data.dest].map(|slot| {
            slot.as_mut()
                .map(|converter| converter.set_substitution(&chars, chars.len() as i8))
        })
    }) else {
        return Zval::Null;
    };
    let mut ok = true;
    for (status, side) in statuses.into_iter().zip(["Source", "Destination"]) {
        match status {
            None => {
                throw_failure(
                    vm,
                    &o,
                    U_INVALID_STATE_ERROR,
                    &format!("{side} Converter has not been initialized yet"),
                );
                ok = false;
            }
            Some(status) if icu::u_failure(status) => {
                throw_ufailure(vm, Some(&o), status);
                ok = false;
            }
            _ => {}
        }
    }
    Zval::Bool(ok)
}

fn source_substitution(o: &ZObj) -> Option<Result<Vec<u8>, i32>> {
    o.native(|data: &mut ConvData| data.src.as_ref().map(Converter::substitution))
        .flatten()
}

fn get_subst_chars(vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    reset_obj(vm, &o);
    match source_substitution(&o) {
        Some(Ok(bytes)) => Zval::Str(ZStr::new(bytes)),
        Some(Err(status)) => {
            throw_ufailure(vm, Some(&o), status);
            Zval::Bool(false)
        }
        None => Zval::Null,
    }
}

fn get_error_code(vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    match this_obj(vm).and_then(|o| o.native(|d: &mut ConvData| d.error.code)) {
        Some(c) => Zval::Long(c as i64),
        None => Zval::Null,
    }
}

fn get_error_message(vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    let Some((code, msg)) = this_obj(vm)
        .and_then(|o| o.native(|d: &mut ConvData| (d.error.code, d.error.message.clone())))
    else {
        return Zval::Null;
    };
    let name = icu::error_name(code);
    Zval::from(match msg {
        Some(m) => format!("{m}: {name}"),
        None => name.to_string(),
    })
}

/// `php_converter_do_convert` (converter.c:624).
fn do_convert(dest: &Converter, source: &Converter, src: &[u8]) -> Result<Option<Vec<u8>>, i32> {
    if let Converter::Native(source) = source {
        if check_single_byte_source(source, src).is_none() {
            return Ok(None);
        }
        if let Converter::Native(dest) = dest
            && !matches!(source.encoding, Encoding::Cesu8)
            && !matches!(dest.encoding, Encoding::Cesu8)
        {
            let mut out = Vec::new();
            let result = {
                let mut write = native_encoder(dest, &mut out);
                native_decode(source, src, |ch| write(Some(ch)))
            };
            return Ok(result.map(|()| out));
        }
    }
    let temp = match source {
        Converter::Icu(ptr) => ptr.run(|ptr| decode_icu(ptr, src))?,
        Converter::Native(source) if matches!(source.encoding, Encoding::Cesu8) => {
            decode_cesu8(src)
        }
        Converter::Native(source) => {
            let mut temp = Vec::new();
            let result = native_decode(source, src, |ch| {
                let mut words = [0; 2];
                let words = ch.encode_utf16(&mut words);
                if !reserve(&mut temp, words.len()) {
                    return None;
                }
                temp.extend_from_slice(words);
                Some(())
            });
            result.map(|()| temp)
        }
    };
    let Some(temp) = temp else { return Ok(None) };
    match dest {
        Converter::Icu(ptr) => ptr.run(|ptr| encode_icu(ptr, &temp)),
        Converter::Native(dest) if matches!(dest.encoding, Encoding::Cesu8) => {
            Ok(encode_cesu8(&temp))
        }
        Converter::Native(dest) => {
            let mut out = Vec::new();
            {
                let mut write = native_encoder(dest, &mut out);
                for ch in char::decode_utf16(temp) {
                    if write(ch.ok()).is_none() {
                        return Ok(None);
                    }
                }
            }
            Ok(Some(out))
        }
    }
}

fn reserve<T>(buffer: &mut Vec<T>, extra: usize) -> bool {
    extra <= buffer.capacity() - buffer.len()
        || (!crate::mem::overflow_pending()
            && !crate::mem::demand(
                buffer
                    .capacity()
                    .saturating_mul(2)
                    .max(buffer.len().saturating_add(extra))
                    .saturating_mul(std::mem::size_of::<T>()),
            )
            && buffer.try_reserve(extra).is_ok())
}

fn decode_icu(src_cnv: *mut icu::UConverter, src: &[u8]) -> Result<Option<Vec<u16>>, i32> {
    let mut status: i32 = U_ZERO_ERROR;
    let need = unsafe {
        icu::ucnv_toUChars(
            src_cnv,
            std::ptr::null_mut(),
            0,
            src.as_ptr() as *const _,
            src.len() as i32,
            &mut status,
        )
    };
    if icu::u_failure(status) && status != super::U_BUFFER_OVERFLOW_ERROR {
        return Err(status);
    }
    let capacity = need.max(0) as usize + 1;
    if crate::mem::demand(capacity * 2 + 2) {
        return Ok(None);
    }
    let mut temp = Vec::new();
    if temp.try_reserve_exact(capacity).is_err() {
        return Ok(None);
    }
    temp.resize(capacity, 0u16);
    status = U_ZERO_ERROR;
    let tlen = unsafe {
        icu::ucnv_toUChars(
            src_cnv,
            temp.as_mut_ptr(),
            temp.len() as i32,
            src.as_ptr() as *const _,
            src.len() as i32,
            &mut status,
        )
    };
    if icu::u_failure(status) {
        return Err(status);
    }
    temp.truncate(tlen.max(0) as usize);
    Ok(Some(temp))
}

fn encode_icu(dest_cnv: *mut icu::UConverter, temp: &[u16]) -> Result<Option<Vec<u8>>, i32> {
    let mut status = U_ZERO_ERROR;
    let need = unsafe {
        icu::ucnv_fromUChars(
            dest_cnv,
            std::ptr::null_mut(),
            0,
            temp.as_ptr(),
            temp.len() as i32,
            &mut status,
        )
    };
    if icu::u_failure(status) && status != super::U_BUFFER_OVERFLOW_ERROR {
        return Err(status);
    }
    let capacity = need.max(0) as usize + 1;
    if crate::mem::demand_string(capacity + 24) {
        return Ok(None);
    }
    let mut out = Vec::new();
    if out.try_reserve_exact(capacity).is_err() {
        return Ok(None);
    }
    out.resize(capacity, 0u8);
    status = U_ZERO_ERROR;
    let n = unsafe {
        icu::ucnv_fromUChars(
            dest_cnv,
            out.as_mut_ptr() as *mut _,
            out.len() as i32,
            temp.as_ptr(),
            temp.len() as i32,
            &mut status,
        )
    };
    if icu::u_failure(status) {
        return Err(status);
    }
    out.truncate(n.max(0) as usize);
    Ok(Some(out))
}

fn convert(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    reset_obj(vm, &o);
    let s = vm.zval_to_bytes_silent(&arg(a, 0));
    let reverse = crate::vm::ops::truthy(&arg(a, 1));
    let pair = o
        .native(|data: &mut ConvData| {
            let (dest, source) = if reverse {
                (&data.src, &data.dest)
            } else {
                (&data.dest, &data.src)
            };
            dest.clone().zip(source.clone())
        })
        .flatten();
    let result =
        pair.map(|(dest, source)| callback::scoped(vm, &o, move || do_convert(&dest, &source, &s)));
    if vm.exception.is_some() || vm.bailout {
        return Zval::Bool(false);
    }
    match result {
        Some(Ok(Some(bytes))) => Zval::Str(ZStr::new(bytes)),
        Some(Ok(None)) => Zval::Bool(false),
        Some(Err(status)) => {
            throw_ufailure(vm, Some(&o), status);
            Zval::Bool(false)
        }
        None => {
            throw_failure(
                vm,
                &o,
                U_INVALID_STATE_ERROR,
                "Internal converters not initialized",
            );
            Zval::Bool(false)
        }
    }
}

fn transcode(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    super::error_reset(vm);
    let s = vm.zval_to_bytes_silent(&arg(a, 0));
    let dest = vm.zval_to_bytes_silent(&arg(a, 1));
    let src = vm.zval_to_bytes_silent(&arg(a, 2));
    let Some(mut source) = open_converter(vm, None, &src) else {
        return Zval::Bool(false);
    };
    let Some(mut dest) = open_converter(vm, None, &dest) else {
        return Zval::Bool(false);
    };
    if let Zval::Arr(options) = arg(a, 3) {
        for (key, converter) in [
            (b"from_subst".as_slice(), &mut source),
            (b"to_subst", &mut dest),
        ] {
            if let Some(Zval::Str(sub)) = options.get_str(key).map(|v| v.deref()) {
                let status =
                    converter.set_substitution(sub.as_bytes(), (sub.as_bytes().len() & 0x7f) as i8);
                if icu::u_failure(status) {
                    throw_ufailure(vm, None, status);
                    return Zval::Bool(false);
                }
            }
        }
    }
    match do_convert(&dest, &source, &s) {
        Ok(Some(bytes)) => Zval::Str(ZStr::new(bytes)),
        Ok(None) => Zval::Null,
        Err(status) => {
            throw_ufailure(vm, None, status);
            Zval::Null
        }
    }
}

fn to_u_callback(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    default_callback(vm, a)
}
fn from_u_callback(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    default_callback(vm, a)
}

/// `php_converter_default_callback` (converter.c:64).
fn default_callback(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let reason = to_long(&arg(a, 0));
    // UCNV_UNASSIGNED / UCNV_ILLEGAL / UCNV_IRREGULAR are 0..=2
    if !(0..=2).contains(&reason) {
        return Zval::Null;
    }
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let (bytes, status) = match source_substitution(&o) {
        Some(Ok(bytes)) => {
            set_ref_long(a.get(3), i64::from(U_ZERO_ERROR));
            return Zval::Str(ZStr::new(bytes));
        }
        Some(Err(status)) => {
            throw_ufailure(vm, Some(&o), status);
            (0x1A, status)
        }
        None => {
            throw_failure(
                vm,
                &o,
                U_INVALID_STATE_ERROR,
                "Source Converter has not been initialized yet",
            );
            (0x1A, U_INVALID_STATE_ERROR)
        }
    };
    set_ref_long(a.get(3), i64::from(status));
    Zval::Str(ZStr::from_slice(&[bytes]))
}

/// `ZEND_TRY_ASSIGN_REF_LONG`: write only when the parameter is a reference.
fn set_ref_long(v: Option<&Zval>, n: i64) {
    if let Some(Zval::Ref(r)) = v {
        r.set(Zval::Long(n));
    }
}

fn reason_text(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    super::error_reset(vm);
    let r = to_long(&arg(a, 0));
    // UCNV_UNASSIGNED..UCNV_CLONE are 0..=5
    if (0..=5).contains(&r) {
        const NAMES: [&str; 6] = [
            "REASON_UNASSIGNED",
            "REASON_ILLEGAL",
            "REASON_IRREGULAR",
            "REASON_RESET",
            "REASON_CLOSE",
            "REASON_CLONE",
        ];
        return Zval::from(NAMES[r as usize]);
    }
    vm.arg_value_error(1, "must be a UConverter::REASON_* constant");
    Zval::Null
}

struct ConverterMetadata {
    available: Vec<&'static str>,
    standards: Vec<&'static str>,
    groups: Vec<Vec<&'static str>>,
    aliases: std::collections::HashMap<Vec<u8>, (usize, bool)>,
}

static METADATA: std::sync::LazyLock<ConverterMetadata> = std::sync::LazyLock::new(|| {
    let mut data = ConverterMetadata {
        available: Vec::new(),
        standards: Vec::new(),
        groups: Vec::new(),
        aliases: std::collections::HashMap::new(),
    };
    for row in include_str!("converter_data.txt").lines().skip(2) {
        let (key, fields) = row.split_once('\t').unwrap();
        match key {
            "@available" => data.available.extend(fields.split('\t')),
            "@standards" => data.standards.extend(
                fields
                    .split('\t')
                    .map(|field| if field == "-" { "" } else { field }),
            ),
            "@aliases" => data.groups.push(fields.split('\t').collect()),
            _ => {
                let (group, ambiguous) = fields
                    .strip_suffix('!')
                    .map_or((fields, false), |group| (group, true));
                data.aliases.insert(
                    alias_key(key.as_bytes()),
                    (group.parse().unwrap(), ambiguous),
                );
            }
        }
    }
    data
});

/// ICU ignores punctuation and case. Punctuation also starts a new run for
/// the leading-zero rule, even though it is omitted from the result.
fn alias_key(name: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(name.len());
    let mut after_digit = false;
    for (index, &byte) in name.iter().enumerate() {
        match byte {
            b'0' if !after_digit && name.get(index + 1).is_some_and(u8::is_ascii_digit) => {
                continue;
            }
            b'1'..=b'9' => after_digit = true,
            b'0' => {}
            _ => after_digit = false,
        }
        if byte.is_ascii_alphanumeric() {
            out.push(byte.to_ascii_lowercase());
        }
    }
    out
}

fn metadata_array(values: &[&str]) -> Zval {
    let mut out = crate::array::ZArray::with_capacity(values.len());
    for &value in values {
        out.push(Zval::from(value));
    }
    Zval::arr(out)
}

fn get_available(vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    super::error_reset(vm);
    metadata_array(&METADATA.available)
}

fn get_aliases(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    super::error_reset(vm);
    let name = vm.zval_to_bytes_silent(&arg(a, 0));
    let name = icu::cstr_bytes(&name);
    if name.len() >= 60 {
        throw_ufailure(vm, None, super::U_BUFFER_OVERFLOW_ERROR);
        return Zval::Bool(false);
    }
    let values = METADATA
        .aliases
        .get(&alias_key(name))
        .map_or(&[][..], |&(group, _)| METADATA.groups[group].as_slice());
    metadata_array(values)
}

fn get_standards(vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    super::error_reset(vm);
    metadata_array(&METADATA.standards)
}

pub static CONVERTER: BuiltinClass = BuiltinClass {
    name: "uconverter",
    methods: &[
        ("__construct", construct),
        ("toucallback", to_u_callback),
        ("fromucallback", from_u_callback),
        ("setsourceencoding", set_source_encoding),
        ("setdestinationencoding", set_destination_encoding),
        ("getsourceencoding", get_source_encoding),
        ("getdestinationencoding", get_destination_encoding),
        ("getsourcetype", get_source_type),
        ("getdestinationtype", get_destination_type),
        ("setsubstchars", set_subst_chars),
        ("getsubstchars", get_subst_chars),
        ("convert", convert),
        ("transcode", transcode),
        ("reasontext", reason_text),
        ("geterrorcode", get_error_code),
        ("geterrormessage", get_error_message),
        ("getavailable", get_available),
        ("getaliases", get_aliases),
        ("getstandards", get_standards),
    ],
    create: Some(create),
    no_new: false,
    no_clone: false,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

pub(crate) fn is_callback_object(o: &ZObj) -> bool {
    o.ce().is_subclass_of_name(b"uconverter")
        && !o.ce().name.as_bytes().eq_ignore_ascii_case(b"uconverter")
}

pub(crate) fn close_callbacks(vm: &mut Vm, o: &ZObj) {
    if let Some((source, dest)) =
        o.native(|data: &mut ConvData| (data.src.take(), data.dest.take()))
    {
        callback::scoped(vm, o, || {
            drop(source);
            drop(dest);
        });
    }
}

/// `UConverter` clones by `ucnv_clone`, so a clone gets its own converters.
pub fn clone_data(vm: &mut Vm, o: &ZObj) -> Option<Extra> {
    let (source, dest) = o.native(|data: &mut ConvData| (data.src.clone(), data.dest.clone()))?;
    let (src, dest) = callback::scoped(vm, o, move || {
        let src = source.as_ref().and_then(Converter::duplicate);
        let dest = src
            .as_ref()
            .and_then(|_| dest.as_ref().and_then(Converter::duplicate));
        (src, dest)
    });
    if (src.is_none() || dest.is_none()) && vm.exception.is_none() {
        vm.plain_error("Failed to clone UConverter");
    }
    Some(Extra::Native(Box::new(ConvData {
        src,
        dest,
        error: Default::default(),
    })))
}

// Owns native handles/scalars only; no collectable PHP references.
crate::native_leaf!(
    ConvData,
    ConvData {
        src: _,
        dest: _,
        error: _
    }
);
