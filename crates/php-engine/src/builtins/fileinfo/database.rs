#![forbid(unsafe_code)]

//! Compiled magic database decoding and rule value conversion.

use super::operand::pstring_width;
use super::output::{file_badread, file_error, file_magerror, file_magwarn, file_oomem};
use super::rule::{RECORD_SIZE, Rule as WireRule};
use super::rule_database::{MagicMap, RuleMaps};
use super::{database_native as native, format_bytes::c_text, format_native::is_space};
use std::ffi::{CStr, CString, c_char, c_int, c_uint, c_ulonglong};
use std::fs::File;
use std::io::Read;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::rc::Rc;

use super::{
    detectors::{MIME_ENCODING, MIME_TYPE},
    evaluator::Rule,
    magic_getflags, magic_set,
};

const VERSION: u32 = 19;
const MAGIC: u32 = 0xf11e_041c;

#[derive(Debug)]
enum HeaderError {
    Magic,
    Version(u32),
    Size,
    Count(u64),
}

fn decode_header(data: &[u8], embedded: bool) -> Result<(bool, [u32; 2]), HeaderError> {
    let header = data.first_chunk::<16>().ok_or(HeaderError::Magic)?;
    let word = |i| u32::from_ne_bytes(header[i..i + 4].try_into().unwrap());
    let swap = match word(0) {
        MAGIC => false,
        other if other.swap_bytes() == MAGIC => true,
        _ => return Err(HeaderError::Magic),
    };
    let read = |i| if swap { word(i).swap_bytes() } else { word(i) };
    let version = read(4);
    if version != VERSION {
        return Err(HeaderError::Version(version));
    }
    if !embedded && !data.len().is_multiple_of(RECORD_SIZE) {
        return Err(HeaderError::Size);
    }
    let counts = [read(8), read(12)];
    let total = u64::from(counts[0]) + u64::from(counts[1]) + 1;
    let records = (data.len() / RECORD_SIZE) as u64;
    if total > records || (!embedded && total != records) {
        return Err(HeaderError::Count(total));
    }
    Ok((swap, counts))
}

pub(super) fn clear_database(ms: &mut magic_set) {
    { &mut *ms }.database = None;
}

pub(super) fn rule_groups(
    ms: &magic_set,
    set: usize,
) -> impl Iterator<Item = super::rule_database::RuleGroup> + use<> {
    super::rule_database::groups(ms.database.clone(), set)
}

fn database_name(path: &[u8], suffix: &[u8]) -> CString {
    // The libmagic compatibility layer truncates diagnostic filenames at MAXPATHLEN.
    let mut name = path.strip_suffix(b".mgc").unwrap_or(path).to_vec();
    name.extend_from_slice(suffix);
    name.truncate(libc::PATH_MAX as usize);
    // The source path has already been read as a C string.
    CString::new(name).expect("database name contains no interior NUL")
}

fn load_one(ms: &mut magic_set, source: Option<(&CStr, &CStr)>) -> c_int {
    let map = match map_database(ms, source) {
        Some(map) => map,
        None if source.is_none() => return -1,
        None => {
            let Some(map) = load_text_database(ms, source.unwrap().0) else {
                return -1;
            };
            map
        }
    };
    let state = { &mut *ms };
    if state.database.is_none() {
        let mut maps = Vec::new();
        if maps.try_reserve(1).is_err() {
            {
                file_oomem(ms, size_of::<MagicMap>())
            };
            return -1;
        }
        if crate::mem::overflow_pending() || crate::mem::demand(size_of::<RuleMaps>()) {
            {
                file_oomem(ms, size_of::<RuleMaps>())
            };
            return -1;
        }
        maps.push(map);
        let _pause = crate::mem::pause();
        state.database = Some(Rc::new(RuleMaps(maps)));
        return 0;
    }
    let maps =
        Rc::get_mut(state.database.as_mut().unwrap()).expect("database is private while loading");
    if maps.0.try_reserve(1).is_err() {
        {
            file_oomem(ms, size_of::<MagicMap>())
        };
        return -1;
    }
    maps.0.push(map);
    0
}

fn load_named(ms: &mut magic_set, path: &CStr) -> c_int {
    let bytes = path.to_bytes();
    let flags = { magic_getflags(ms) };
    if flags & (MIME_TYPE | MIME_ENCODING) != 0 {
        let mime = database_name(bytes, b".mime.mgc");
        if native::readable(&mime) {
            {
                (*ms).flags &= MIME_TYPE
            };
            return load_one(ms, Some((path, &mime)));
        }
    }
    if bytes.windows(5).any(|part| part == b".mime") {
        {
            (*ms).flags &= MIME_TYPE
        };
    }
    let name = database_name(bytes, b".mgc");
    load_one(ms, Some((path, &name)))
}

pub(super) fn load(ms: &mut magic_set, paths: Option<&CStr>) -> c_int {
    {
        super::file_reset(ms, 0);
        clear_database(ms);
    }
    let env = paths.is_none().then(|| std::env::var_os("MAGIC")).flatten();
    let paths = if paths.is_none() {
        let Some(env) = env.as_deref() else {
            return load_one(ms, None);
        };
        env.as_bytes()
    } else {
        paths.unwrap().to_bytes()
    };

    let mut loaded = false;
    for path in paths
        .split(|&byte| byte == b':')
        .take_while(|path| !path.is_empty())
    {
        let Ok(path) = CString::new(path) else { break };
        loaded |= load_named(ms, &path) == 0;
    }
    if loaded {
        return 0;
    }
    {
        clear_database(ms);
        file_error!(ms, 0, c"could not find any valid magic files!");
    }
    -1
}

#[derive(Default)]
struct TextEntry {
    rules: Option<Box<Vec<Rule>>>,
    count: u32,
    capacity: u32,
}
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<TextEntry>() == 16);

const DIRECTIVES: [&CStr; 4] = [c"mime", c"apple", c"ext", c"strength"];

fn first(input: &CStr) -> u8 {
    input.to_bytes().first().copied().unwrap_or(0)
}

fn skip_rule_space(input: &CStr) -> &CStr {
    let bytes = input.to_bytes();
    &input[bytes.len() - skip_space(bytes).len()..]
}

fn skip_numeric_suffix(mut input: &CStr) -> &CStr {
    if first(input).eq_ignore_ascii_case(&b'u') {
        input = &input[1..];
    }
    if matches!(
        first(input).to_ascii_lowercase(),
        b'l' | b's' | b'h' | b'b' | b'c'
    ) {
        input = &input[1..];
    }
    input
}

fn sign_extend_rule(ms: &mut magic_set, rule: &Rule, value: u64) -> u64 {
    if rule.flags & 8 != 0 {
        return value;
    }
    if let Some(extended) = super::matching::sign_extend(rule.kind, value) {
        return extended;
    }
    if { magic_getflags(ms) } & CHECK != 0 {
        {
            file_magwarn!(c"cannot happen: m->type=%d\n", c_int::from(rule.kind),)
        };
    }
    libc::c_ulong::MAX as u64
}

const PASCAL_LENGTH: u32 = 0xf80;
const CHECK: c_int = 0x40;

fn validate_string_modifiers(ms: &mut magic_set, kind: u8, range: u32, flags: u32) -> bool {
    if { magic_getflags(ms) } & CHECK == 0 {
        return true;
    }
    let warning =
        if kind != 13 && flags & PASCAL_LENGTH != 0 && !(kind == 17 && flags & (1 << 11) != 0) {
            c"'/BHhLl' modifiers are only allowed for pascal strings\n"
        } else {
            match kind {
                18 | 19 if flags != 0 => c"no modifiers allowed for 16-bit strings\n",
                5 | 13 if flags & 16 != 0 => c"'/s' only allowed on regex and search\n",
                20 if range == 0 => c"missing range; defaulting to 100\n",
                17 if flags & 1 != 0 => c"'/W' not allowed on regex\n",
                17 if flags & 2 != 0 => c"'/w' not allowed on regex\n",
                5 | 13 | 17..=20 => return true,
                _ => {
                    {
                        file_magwarn!(c"coding error: m->type=%d\n", c_int::from(kind),)
                    };
                    return false;
                }
            }
        };
    {
        file_magwarn!(c"%s", &(warning))
    };
    false
}

fn parse_string_modifiers<'a>(
    ms: &mut magic_set,
    kind: u8,
    mut cursor: &'a CStr,
    flags: &mut u32,
    range: &mut u32,
) -> Option<&'a CStr> {
    let check = { magic_getflags(ms) } & CHECK != 0;
    let mut have_range = false;
    loop {
        let byte = first(cursor);
        if is_space(byte) {
            break;
        }
        if byte.is_ascii_digit() && kind != 41 {
            if have_range && check {
                {
                    file_magwarn!(c"multiple ranges")
                };
            }
            have_range = true;
            let parsed = native::unsigned_long(cursor);
            *range = parsed.value as u32;
            if *range == 0 {
                {
                    file_magwarn!(c"zero range")
                };
            }
            cursor = parsed.tail;
        } else {
            let bit = match (kind, byte) {
                (41, b'r') => 0,
                (41, _) => {
                    if check {
                        {
                            file_magwarn!(c"indirect modifier `%c' invalid", c_int::from(byte),)
                        };
                    }
                    return None;
                }
                (_, b'W') => 0,
                (_, b'w') => 1,
                (_, b'c') => 2,
                (_, b'C') => 3,
                (_, b's') => 4,
                (_, b't') => 5,
                (_, b'b') => 6,
                (13, b'B') => 7,
                (13, b'H') => 8,
                (13, b'h') => 9,
                (13, b'L') => 10,
                (13 | 17, b'l') => 11,
                (13, b'J') => 12,
                (_, b'T') => 13,
                (_, b'f') => 14,
                _ => {
                    if check {
                        {
                            file_magwarn!(c"string modifier `%c' invalid", c_int::from(byte),)
                        };
                    }
                    return None;
                }
            };
            if (7..=11).contains(&bit) {
                *flags &= !PASCAL_LENGTH;
            }
            *flags |= 1 << bit;
            cursor = &cursor[1..];
        }
        // Slashes between string flags are allowed for readability.
        if kind != 41
            && (first(cursor) == b'/' && !is_space(cursor.to_bytes().get(1).copied().unwrap_or(0)))
        {
            cursor = &cursor[1..];
        }
    }
    if kind != 41 && !{ validate_string_modifiers(ms, kind, *range, *flags) } {
        return None;
    }
    Some(cursor)
}

fn parse_offset<'a>(
    ms: &mut magic_set,
    rule: &mut Rule,
    mut cursor: &'a CStr,
) -> Option<(&'a CStr, c_int)> {
    let check = { magic_getflags(ms) } & CHECK != 0;
    const INDIRECT: u8 = 1;
    const RELATIVE: u8 = 2;
    const RELATIVE_RESULT: u8 = 4;
    const FROM_END: u8 = 0x80;

    if first(cursor) == b'&' {
        rule.flags |= RELATIVE;
        cursor = &cursor[1..];
    }
    if first(cursor) == b'(' {
        rule.flags |= INDIRECT;
        cursor = &cursor[1..];
        if rule.flags & RELATIVE != 0 {
            rule.flags = (rule.flags & !RELATIVE) | RELATIVE_RESULT;
        }
        if first(cursor) == b'&' {
            rule.flags |= RELATIVE;
            cursor = &cursor[1..];
        }
    }
    if rule.level() == 0 && rule.flags & (RELATIVE | RELATIVE_RESULT) != 0 {
        if check {
            {
                file_magwarn!(c"relative offset at level 0")
            };
        }
        return None;
    }
    if first(cursor) == b'-' {
        rule.flags |= FROM_END;
        cursor = &cursor[1..];
    }
    let parsed = native::signed(cursor);
    rule.offset = parsed.value as i32;
    if parsed.tail.to_bytes().len() == cursor.to_bytes().len() {
        if check {
            {
                file_magwarn!(c"offset `%s' invalid", &(cursor))
            };
        }
        return None;
    }
    cursor = parsed.tail;
    let mut numeric_end = first(cursor) as c_char;
    if rule.flags & INDIRECT == 0 {
        return Some((cursor, c_int::from(numeric_end)));
    }

    rule.indirect_kind = 4; // Native long.
    let marker = first(cursor);
    if matches!(marker, b'.' | b',') {
        if marker == b',' {
            rule.indirect_op |= 0x20;
        }
        cursor = &cursor[1..];
        let byte = first(cursor);
        rule.indirect_kind = match byte {
            b'l' => 11,
            b'L' => 8,
            b'm' => 23,
            b'h' | b's' => 10,
            b'H' | b'S' => 7,
            b'c' | b'b' | b'C' | b'B' => 1,
            b'e' | b'f' | b'g' => 38,
            b'E' | b'F' | b'G' => 37,
            b'i' => 40,
            b'I' => 39,
            b'o' => 59,
            b'q' => 25,
            b'Q' => 26,
            _ => {
                if check {
                    {
                        file_magwarn!(c"indirect offset type `%c' invalid", c_int::from(byte),);
                    }
                }
                return None;
            }
        };
        cursor = &cursor[1..];
    }

    if first(cursor) == b'~' {
        rule.indirect_op |= 0x40;
        cursor = &cursor[1..];
    }
    if let Some(op) = magic_operator(first(cursor)) {
        rule.indirect_op |= op;
        cursor = &cursor[1..];
    }
    let nested = first(cursor) == b'(';
    if nested {
        rule.indirect_op |= 0x80;
        cursor = &cursor[1..];
    }
    let byte = first(cursor);
    if byte.is_ascii_digit() || byte == b'-' {
        let parsed = native::signed(cursor);
        rule.indirect_offset = parsed.value as i32;
        if parsed.tail.to_bytes().len() == cursor.to_bytes().len() {
            if check {
                {
                    file_magwarn!(c"in_offset `%s' invalid", &(cursor))
                };
            }
            return None;
        }
        cursor = parsed.tail;
        numeric_end = first(cursor) as c_char;
    }
    if first(cursor) != b')' || (nested && cursor.to_bytes().get(1) != Some(&b')')) {
        if check {
            {
                file_magwarn!(c"missing ')' in indirect offset")
            };
        }
        return None;
    }
    Some((&cursor[1 + usize::from(nested)..], c_int::from(numeric_end)))
}

fn magic_operator(byte: u8) -> Option<u8> {
    b"&|^+-*/%"
        .iter()
        .position(|&candidate| candidate == byte)
        .map(|op| op as u8)
}

fn parse_modifiers<'a>(
    ms: &mut magic_set,
    rule: &mut Rule,
    mut cursor: &'a CStr,
    type_start: c_int,
) -> Option<&'a CStr> {
    let string = matches!(rule.kind, 5 | 13 | 17..=20 | 41 | 45 | 46 | 59);
    let check = { magic_getflags(ms) } & CHECK != 0;
    rule.mask_op = 0;
    if first(cursor) == b'~' {
        if !string {
            rule.mask_op = 0x40;
        } else if check {
            {
                file_magwarn!(c"'~' invalid for string types")
            };
        }
        cursor = &cursor[1..];
    }
    let mut range = 0u32;
    let mut flags: u32 = if rule.kind == 13 { 1 << 7 } else { 0 };
    rule.operands[..4].copy_from_slice(&range.to_ne_bytes());
    rule.operands[4..8].copy_from_slice(&flags.to_ne_bytes());
    let byte = first(cursor);
    let Some(op) = magic_operator(byte) else {
        return Some(cursor);
    };
    cursor = &cursor[1..];
    if !string {
        rule.mask_op |= op;
        let parsed = native::unsigned(cursor, false);
        let value = parsed.value;
        let mask = { sign_extend_rule(ms, rule, value) };
        rule.operands[..8].copy_from_slice(&mask.to_ne_bytes());
        return Some(skip_numeric_suffix(parsed.tail));
    }
    if byte != b'/' {
        if check {
            {
                file_magwarn!(c"invalid string/indirect op: `%c'", type_start)
            };
        }
        return None;
    }
    let next = parse_string_modifiers(ms, rule.kind, cursor, &mut flags, &mut range);
    rule.operands[..4].copy_from_slice(&range.to_ne_bytes());
    rule.operands[4..8].copy_from_slice(&flags.to_ne_bytes());
    next
}

fn parse_value<'a>(
    ms: &mut magic_set,
    rule: &mut Rule,
    input: &'a CStr,
    type_name: &CStr,
) -> Option<&'a CStr> {
    if matches!(rule.kind, 5 | 13 | 17..=20 | 45 | 46 | 48 | 59) {
        let next = parse_string(ms, rule, input);
        let pattern = c_text(&rule.operands[8..]);
        if next.is_none() {
            if { magic_getflags(ms) } & 0x40 != 0 {
                {
                    file_magwarn!(c"cannot get string from `%s'", &(pattern),)
                };
            }
        } else if rule.kind == 17 && !super::regex::validate(pattern.to_bytes()) {
            return None;
        }
        return next;
    }
    if rule.relation == b'x' {
        return Some(input);
    }
    if rule.kind == 49 {
        // Keep the GUID scanner's accepted syntax and the fixed-width cursor.
        if input.to_bytes().len() < 36 {
            return None;
        }
        let Some(guid) = native::guid(input) else {
            return None;
        };
        rule.operands[8..24].copy_from_slice(&guid);
        return Some(&input[36..]);
    }

    let (end, errno) = match rule.kind {
        33..=35 => {
            // The compatibility build uses strtod followed by a float cast.
            let parsed = native::double(input);
            let value = parsed.value as f32;
            rule.operands[8..12].copy_from_slice(&value.to_ne_bytes());
            (parsed.tail, parsed.errno)
        }
        36..=38 => {
            let parsed = native::double(input);
            let value = parsed.value;
            rule.operands[8..16].copy_from_slice(&value.to_ne_bytes());
            (parsed.tail, parsed.errno)
        }
        _ => {
            let parsed = native::unsigned(input, true);
            let raw = parsed.value;
            let value = { sign_extend_rule(ms, rule, raw) };
            rule.operands[8..16].copy_from_slice(&value.to_ne_bytes());
            if parsed.tail.to_bytes().len() == input.to_bytes().len() {
                {
                    file_magwarn!(c"Unparsable number `%s'", &(input))
                };
                return None;
            }
            let width = numeric_width(rule.kind);
            if !matches!(width, 1 | 2 | 4 | 8) {
                {
                    file_magwarn!(c"Expected numeric type got `%s'", &(type_name))
                };
                return None;
            }
            let bytes = input.to_bytes();
            let magnitude = if skip_space(bytes).first() == Some(&b'-') && raw != u64::MAX {
                raw.wrapping_neg()
            } else {
                raw
            };
            if width < 8 {
                let high_bits = u64::MAX << (width * 8);
                let high = magnitude & high_bits;
                if high != 0 && high != high_bits {
                    {
                        file_magwarn!(
                            c"Overflow for numeric type `%s' value %#llx",
                            &(type_name),
                            magnitude as c_ulonglong,
                        );
                    }
                    return None;
                }
            }
            if parsed.errno == 0 {
                return Some(skip_numeric_suffix(parsed.tail));
            }
            (parsed.tail, parsed.errno)
        }
    };
    Some(if errno == 0 { end } else { input })
}

// Decode the string token in a custom rule. Whitespace ends the token
// unless escaped, and a trailing backslash consumes no output byte.
fn parse_string<'a>(ms: &mut magic_set, rule: &mut Rule, input: &'a CStr) -> Option<&'a CStr> {
    let bytes = input.to_bytes();
    let (flags, value) = rule.operands.split_at_mut(8);
    let mut cursor = 0;
    let mut written = 0;
    while let Some(&byte) = bytes.get(cursor) {
        if is_space(byte) {
            break;
        }
        if written == value.len() - 1 {
            {
                file_error!(ms, 0, c"string too long: `%s'", &(input))
            };
            return None;
        }
        cursor += 1;
        let byte = if byte == b'\\' {
            let Some(&escaped) = bytes.get(cursor) else {
                break;
            };
            cursor += 1;
            match escaped {
                b'a' => 7,
                b'b' => 8,
                b'f' => 12,
                b'n' => b'\n',
                b'r' => b'\r',
                b't' => b'\t',
                b'v' => 11,
                b'0'..=b'7' => {
                    let mut number = escaped - b'0';
                    for _ in 0..2 {
                        let Some(&digit @ b'0'..=b'7') = bytes.get(cursor) else {
                            break;
                        };
                        number = (number << 3) | (digit - b'0');
                        cursor += 1;
                    }
                    number
                }
                b'x' => {
                    let mut number = None;
                    for _ in 0..2 {
                        let Some(digit) = bytes
                            .get(cursor)
                            .and_then(|&byte| char::from(byte).to_digit(16))
                        else {
                            break;
                        };
                        number = Some((number.unwrap_or(0) << 4) | digit as u8);
                        cursor += 1;
                    }
                    number.unwrap_or(b'x')
                }
                _ => escaped,
            }
        } else {
            byte
        };
        value[written] = byte;
        written += 1;
    }
    value[written] = 0;
    rule.value_len = written as u8;
    if rule.kind == 13 {
        let flag = u32::from_ne_bytes(flags[4..8].try_into().unwrap()) & 0xf80;
        let width = pstring_width(flag);
        if width == 0 {
            {
                file_error!(
                    ms,
                    0,
                    c"corrupt magic file (bad pascal string length %d)",
                    flag as c_int,
                );
            }
            return None;
        }
        rule.value_len += width as u8;
    }
    Some(&input[cursor..])
}

fn is_magic_space(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t'..=b'\r')
}

fn skip_space(bytes: &[u8]) -> &[u8] {
    let start = bytes
        .iter()
        .position(|&byte| !is_magic_space(byte))
        .unwrap_or(bytes.len());
    &bytes[start..]
}

fn standard_integer_kind(input: &[u8]) -> Option<(u8, usize)> {
    let kind = match *input.get(1)? {
        b'C' => 1,
        b'S' => 2,
        b'I' | b'L' => 4,
        b'Q' => 24,
        digit if digit.is_ascii_digit() => {
            if input.get(2).is_some_and(u8::is_ascii_digit) {
                return None;
            }
            match digit {
                b'1' => 1,
                b'2' => 2,
                b'4' => 4,
                b'8' => 24,
                _ => return None,
            }
        }
        byte if !byte.is_ascii_alphabetic() => return Some((4, 1)),
        _ => return None,
    };
    Some((kind, 2))
}

#[derive(Clone, Copy)]
enum DescriptionFormat {
    None,
    Integer,
    Quad,
    Float,
    String,
}

const RULE_TYPES: [(&CStr, DescriptionFormat); 60] = [
    (c"invalid", DescriptionFormat::None),
    (c"byte", DescriptionFormat::Integer),
    (c"short", DescriptionFormat::Integer),
    (c"default", DescriptionFormat::None),
    (c"long", DescriptionFormat::Integer),
    (c"string", DescriptionFormat::String),
    (c"date", DescriptionFormat::String),
    (c"beshort", DescriptionFormat::Integer),
    (c"belong", DescriptionFormat::Integer),
    (c"bedate", DescriptionFormat::String),
    (c"leshort", DescriptionFormat::Integer),
    (c"lelong", DescriptionFormat::Integer),
    (c"ledate", DescriptionFormat::String),
    (c"pstring", DescriptionFormat::String),
    (c"ldate", DescriptionFormat::String),
    (c"beldate", DescriptionFormat::String),
    (c"leldate", DescriptionFormat::String),
    (c"regex", DescriptionFormat::String),
    (c"bestring16", DescriptionFormat::String),
    (c"lestring16", DescriptionFormat::String),
    (c"search", DescriptionFormat::String),
    (c"medate", DescriptionFormat::String),
    (c"meldate", DescriptionFormat::String),
    (c"melong", DescriptionFormat::Integer),
    (c"quad", DescriptionFormat::Quad),
    (c"lequad", DescriptionFormat::Quad),
    (c"bequad", DescriptionFormat::Quad),
    (c"qdate", DescriptionFormat::String),
    (c"leqdate", DescriptionFormat::String),
    (c"beqdate", DescriptionFormat::String),
    (c"qldate", DescriptionFormat::String),
    (c"leqldate", DescriptionFormat::String),
    (c"beqldate", DescriptionFormat::String),
    (c"float", DescriptionFormat::Float),
    (c"befloat", DescriptionFormat::Float),
    (c"lefloat", DescriptionFormat::Float),
    (c"double", DescriptionFormat::Float),
    (c"bedouble", DescriptionFormat::Float),
    (c"ledouble", DescriptionFormat::Float),
    (c"beid3", DescriptionFormat::Integer),
    (c"leid3", DescriptionFormat::Integer),
    (c"indirect", DescriptionFormat::Integer),
    (c"qwdate", DescriptionFormat::String),
    (c"leqwdate", DescriptionFormat::String),
    (c"beqwdate", DescriptionFormat::String),
    (c"name", DescriptionFormat::None),
    (c"use", DescriptionFormat::None),
    (c"clear", DescriptionFormat::None),
    (c"der", DescriptionFormat::String),
    (c"guid", DescriptionFormat::String),
    (c"offset", DescriptionFormat::Quad),
    (c"bevarint", DescriptionFormat::String),
    (c"levarint", DescriptionFormat::String),
    (c"msdosdate", DescriptionFormat::String),
    (c"lemsdosdate", DescriptionFormat::String),
    (c"bemsdosdate", DescriptionFormat::String),
    (c"msdostime", DescriptionFormat::String),
    (c"lemsdostime", DescriptionFormat::String),
    (c"bemsdostime", DescriptionFormat::String),
    (c"octal", DescriptionFormat::String),
];

pub(super) fn rule_type_name(kind: u8) -> Option<&'static str> {
    RULE_TYPES
        .get(usize::from(kind))
        .and_then(|(name, _)| name.to_str().ok())
}

fn keyword_kind(input: &[u8]) -> Option<(u8, usize)> {
    RULE_TYPES.iter().enumerate().find_map(|(kind, (name, _))| {
        let keyword = name.to_bytes();
        input
            .starts_with(keyword)
            .then_some((kind as u8, keyword.len()))
    })
}

fn parse_rule_body(
    ms: &mut magic_set,
    rule: &mut Rule,
    input: &CStr,
    path: &CStr,
    type_start: c_int,
) -> c_int {
    let check = { magic_getflags(ms) } & CHECK != 0;
    let original = input.to_bytes();
    let unsigned = original.first() == Some(&b'u');
    let keyword_input = if unsigned { &original[1..] } else { original };
    let (mut kind, mut consumed) = keyword_kind(keyword_input)
        .map(|(kind, len)| (kind, len + usize::from(unsigned)))
        .unwrap_or((0, 0));
    if kind == 0 {
        let remaining = &original[consumed..];
        let fallback = if unsigned || remaining.first() == Some(&b'd') {
            standard_integer_kind(remaining)
        } else if remaining.first() == Some(&b's')
            && !remaining.get(1).is_some_and(u8::is_ascii_alphabetic)
        {
            Some((5, 1))
        } else {
            None
        };
        if let Some((fallback_kind, len)) = fallback {
            kind = fallback_kind;
            consumed += len;
        }
    }
    let unsigned = unsigned && kind != 0;
    if kind == 0 {
        let remaining = &original[consumed..];
        for (name, special_kind) in [
            (b"der".as_slice(), 48),
            (b"name", 45),
            (b"use", 46),
            (b"octal", 59),
        ] {
            if remaining.starts_with(name) {
                kind = special_kind;
                consumed += name.len();
                break;
            }
        }
    }
    let mut cursor = &input[consumed..];
    if kind == 0 {
        if check {
            {
                file_magwarn!(c"type `%s' invalid", &(cursor))
            };
        }
        return -1;
    }
    if kind == 45 && rule.level != 0 {
        if check {
            {
                file_magwarn!(
                    c"`name%s' entries can only be declared at top level",
                    &(cursor),
                );
            }
        }
        return -1;
    }
    rule.kind = kind;
    if unsigned {
        rule.flags |= 0x08;
    }
    let Some(modified) = parse_modifiers(ms, rule, cursor, type_start) else {
        return -1;
    };
    cursor = modified;
    let token_input = skip_rule_space(cursor);
    let token = token_input.to_bytes();
    let next = token.get(1).copied().unwrap_or(0);
    let (relation, len) = match token.first().copied() {
        Some(op @ (b'>' | b'<')) if check && next == b'=' => {
            {
                file_magwarn!(c"%c= not supported", c_int::from(op))
            };
            return -1;
        }
        Some(op @ (b'>' | b'<' | b'&' | b'^' | b'=')) => (op, 1 + usize::from(next == b'=')),
        Some(b'!') => (b'!', 1),
        Some(b'x') if next == 0 || is_magic_space(next) => (b'x', 1),
        _ => (b'=', 0),
    };
    rule.relation = relation;
    cursor = &token_input[len..];
    if relation != b'x' {
        // The source table places leid3 before beid3 despite their numeric IDs.
        let type_index = match kind {
            39 => 40,
            40 => 39,
            _ => kind,
        };
        let Some(value_tail) = parse_value(ms, rule, cursor, RULE_TYPES[usize::from(type_index)].0)
        else {
            return -1;
        };
        cursor = value_tail;
    }

    let mut description = skip_space(cursor.to_bytes());
    if let Some(rest) = description
        .strip_prefix(b"\\b")
        .or_else(|| description.strip_prefix(b"\x08"))
    {
        rule.flags |= 0x10;
        description = rest;
    }
    let max = rule.description.len() - 1;
    let len = description.len().min(max);
    rule.description[..len].copy_from_slice(&description[..len]);
    if description.is_empty() {
        let bytes = path.to_bytes();
        let len = bytes.len().min(max - 1);
        rule.description[1..1 + len].copy_from_slice(&bytes[..len]);
    }
    if check && description.len() >= max {
        {
            file_magwarn!(c"description `%s' truncated", &(rule.description),)
        };
    }
    0
}

fn parse_strength(ms: &mut magic_set, rule: &mut Rule, line: &CStr) -> bool {
    if rule.factor_op != 0 {
        {
            file_magwarn!(
                c"Current entry already has a strength type: %c %d",
                c_int::from(rule.factor_op),
                c_int::from(rule.factor),
            );
        }
        return false;
    }
    if rule.kind == 45 {
        let mut text = [0; 512];
        let value = &rule.operands[8..];
        {
            super::format::file_printable((*ms).flags, &mut text, value);
            let name = &text;
            file_magwarn!(
                c"%s: Strength setting is not supported in \"name\" magic entries",
                name,
            );
        }
        return false;
    }
    let mut number = skip_rule_space(line);
    let op = first(number);
    if matches!(op, b'+' | b'-' | b'*' | b'/') {
        number = skip_rule_space(&number[1..]);
    } else if op != 0 {
        {
            file_magwarn!(c"Unknown factor op `%c'", c_int::from(op))
        };
        return false;
    }
    // A suffix of the C string shares its terminator even when empty.
    let parsed = native::unsigned_long(number);
    let factor = parsed.value;
    let next = first(parsed.tail);
    if factor > 255 {
        {
            file_magwarn!(c"Too large factor `%lu'", factor)
        };
    } else if next != 0 && !is_space(next) {
        {
            file_magwarn!(c"Bad factor `%s'", &(number))
        };
    } else if factor == 0 && op == b'/' {
        {
            file_magwarn!(
                c"Cannot have factor op `%c' and factor %u",
                c_int::from(op),
                0 as c_uint,
            )
        };
    } else {
        rule.factor = factor as u8;
        rule.factor_op = op;
        return true;
    }
    rule.factor = 0;
    false
}

fn parse_annotation(
    ms: &mut magic_set,
    entry: &mut TextEntry,
    index: usize,
    line: &CStr,
    len: usize,
) -> bool {
    if index == 3 {
        return parse_strength(ms, &mut entry.rules.as_mut().unwrap()[0], line);
    }
    let rule = &mut entry.rules.as_mut().unwrap()[entry.count.saturating_sub(1) as usize];
    let (name, field, allowed, terminate): (&CStr, &mut [u8], &[u8], bool) = match index {
        0 => (c"MIME", &mut rule.mime, b"+-/.$?:{};=", true),
        1 => (c"APPLE", &mut rule.apple, b"!+-./?", false),
        _ => (c"EXTENSION", &mut rule.extension, b",!+-/@?_$&~", false),
    };
    if field[0] != 0 {
        let old_len = if terminate {
            field
                .iter()
                .position(|&byte| byte == 0)
                .unwrap_or(field.len())
        } else {
            field.len()
        };
        {
            file_magwarn!(
                c"Current entry already has a %s type `%.*s', new type `%s'",
                &(name),
                old_len as c_int,
                &(field),
                &(line),
            );
        }
        return false;
    }
    if rule.description[0] == 0 {
        {
            file_magwarn!(
                c"Current entry does not yet have a description for adding a %s type",
                &(name),
            )
        };
        return false;
    }
    let input = skip_space(line.to_bytes());
    let good = |byte: u8| byte.is_ascii_alphanumeric() || allowed.contains(&byte);
    let copied = input
        .iter()
        .copied()
        .take(len.min(field.len()))
        .take_while(|&byte| good(byte))
        .count();
    field[..copied].copy_from_slice(&input[..copied]);
    if let Some(&next) = input.get(copied) {
        if copied == field.len() {
            if terminate {
                field[copied - 1] = 0;
            }
            if { magic_getflags(ms) } & 0x40 != 0 {
                {
                    file_magwarn!(c"%s type `%s' truncated %zu", &(name), &(line), copied,)
                };
            }
        } else if !is_space(next) && !good(next) {
            {
                file_magwarn!(
                    c"%s type `%s' has bad char '%c'",
                    &(name),
                    &(line),
                    c_int::from(next),
                )
            };
        }
    }
    if terminate && copied < field.len() {
        field[copied] = 0;
    }
    if copied == 0 {
        {
            file_magerror!(ms, c"Bad magic entry '%s'", &(line))
        };
        return false;
    }
    true
}

// Consume at most fgets' capacity minus the terminator, including the LF.
fn read_text_line(source: &mut impl std::io::BufRead, output: &mut [u8]) -> Option<usize> {
    let mut written = 0;
    while written < output.len() - 1 {
        let input = source.fill_buf().ok()?;
        let input = &input[..input.len().min(output.len() - 1 - written)];
        if input.is_empty() {
            break;
        }
        let newline = input.iter().position(|&byte| byte == b'\n');
        let count = newline.map_or(input.len(), |index| index + 1);
        output[written..written + count].copy_from_slice(&input[..count]);
        written += count;
        source.consume(count);
        if newline.is_some() {
            break;
        }
    }
    if written == 0 {
        return None;
    }
    output[written] = 0;
    Some(
        output[..written]
            .iter()
            .position(|&byte| byte == 0)
            .unwrap_or(written),
    )
}

fn format_digits(input: &[u8], bounded: bool) -> Result<&[u8], &'static CStr> {
    let len = input
        .iter()
        .take_while(|byte| byte.is_ascii_digit())
        .count();
    if bounded
        && (len > 5
            || input[..len]
                .iter()
                .fold(0u32, |n, &byte| n * 10 + u32::from(byte - b'0'))
                > 1024)
    {
        return Err(c"too long");
    }
    Ok(&input[len..])
}

fn skip_format_byte(input: &[u8], byte: u8) -> &[u8] {
    input.strip_prefix(&[byte][..]).unwrap_or(input)
}

fn check_conversion(
    input: &[u8],
    kind: u8,
    format: DescriptionFormat,
) -> Result<(), &'static CStr> {
    if input.is_empty() {
        return Err(c"missing format spec");
    }
    let invalid = c"not valid";
    let valid = match format {
        DescriptionFormat::Integer | DescriptionFormat::Quad => {
            let flags = input
                .iter()
                .take_while(|&&byte| matches!(byte, b'-' | b'.' | b'#'))
                .count();
            let input = format_digits(&input[flags..], true)?;
            let input = format_digits(skip_format_byte(input, b'.'), true)?;
            let input = if matches!(format, DescriptionFormat::Quad) {
                input.strip_prefix(b"ll").ok_or(invalid)?
            } else {
                input
            };
            matches!(input.first(), Some(b'i' | b'd' | b'u' | b'o' | b'x' | b'X'))
                || kind == 1 && input.first() == Some(&b'c')
        }
        DescriptionFormat::Float => {
            let input = format_digits(skip_format_byte(skip_format_byte(input, b'-'), b'.'), true)?;
            let input = format_digits(skip_format_byte(input, b'.'), true)?;
            matches!(input.first(), Some(b'e' | b'E' | b'f' | b'F' | b'g' | b'G'))
        }
        DescriptionFormat::String => {
            let input = format_digits(skip_format_byte(input, b'-'), false)?;
            let input = if let Some(tail) = input.strip_prefix(b".") {
                format_digits(tail, false)?
            } else {
                input
            };
            input.first() == Some(&b's')
        }
        DescriptionFormat::None => false,
    };
    if valid { Ok(()) } else { Err(invalid) }
}

fn check_description_format(rule: &Rule) -> bool {
    let desc = c_text(&rule.description);
    let Some(start) = desc.to_bytes().iter().position(|&byte| byte == b'%') else {
        return true;
    };
    let (name, format) = RULE_TYPES[usize::from(rule.kind)];
    let spec = &desc.to_bytes()[start + 1..];
    {
        if matches!(format, DescriptionFormat::None) {
            file_magwarn!(
                c"No format string for `%s' with description `%s'",
                &(desc),
                &(name),
            );
        } else if let Err(reason) = check_conversion(spec, rule.kind, format) {
            file_magwarn!(
                c"Printf format is %s for type `%s' in description `%s'",
                &(reason),
                &(name),
                &(desc),
            );
        } else if spec.contains(&b'%') {
            file_magwarn!(
                c"Too many format strings (should have at most one) for `%s' with description `%s'",
                &(name),
                &(desc),
            );
        } else {
            return true;
        }
    }
    false
}

#[derive(Default)]
struct RuleConditions {
    levels: Vec<u8>,
    previous_level: usize,
}

impl RuleConditions {
    fn start_rule(&mut self, level: usize) {
        if level >= self.levels.len() {
            self.levels.resize(level + 1, 0);
        }
        if level == 0 || level > self.previous_level {
            self.levels[level] = 0;
        }
        self.previous_level = level;
    }

    fn parse<'a>(
        &mut self,
        level: usize,
        input: &'a [u8],
    ) -> Result<(u8, &'a [u8]), &'static CStr> {
        let last = &mut self.levels[level];
        for (condition, name) in [(1, c"if"), (2, c"elif"), (3, c"else")] {
            let Some(tail) = input.strip_prefix(name.to_bytes()) else {
                continue;
            };
            if !tail.first().copied().is_some_and(is_magic_space) {
                continue;
            }
            let valid = if condition == 1 {
                matches!(*last, 0 | 2)
            } else {
                matches!(*last, 1 | 2)
            };
            if !valid {
                return Err(name);
            }
            *last = if condition == 3 { 0 } else { condition };
            return Ok((condition, skip_space(tail)));
        }
        *last = 0;
        Ok((0, input))
    }
}

fn parse_rule(
    ms: &mut magic_set,
    entry: &mut TextEntry,
    conditions: &mut RuleConditions,
    path: &CStr,
    line: &CStr,
    newline_count: usize,
) -> c_int {
    let level = line
        .to_bytes()
        .iter()
        .take_while(|&&byte| byte == b'>')
        .count();
    conditions.start_rule(level);
    if level == 0 && entry.rules.is_some() {
        return 1;
    }
    if level != 0 {
        if entry.rules.is_none() {
            {
                file_magerror!(ms, c"No current entry for continuation")
            };
            return -1;
        }
        let Some(previous) = entry.count.checked_sub(1) else {
            {
                file_magerror!(ms, c"Continuations present with 0 count")
            };
            return -1;
        };
        let previous_level = entry.rules.as_ref().unwrap()[previous as usize].level;
        if level > usize::from(previous_level) + 1 {
            {
                file_magwarn!(
                    c"New continuation level %u is more than one larger than current level %u",
                    level as c_uint,
                    c_uint::from(previous_level),
                )
            };
        }
    }
    if entry.count == entry.capacity {
        let capacity = entry.capacity as usize + 10;
        let size = capacity * size_of::<Rule>();
        if crate::mem::overflow_pending() || crate::mem::demand(size) {
            return -1;
        }
        let mut fresh = Vec::new();
        let rules = entry.rules.as_deref_mut().unwrap_or(&mut fresh);
        let reserved = {
            let _pause = crate::mem::pause();
            rules.try_reserve_exact(capacity - rules.len())
        };
        if reserved.is_err() {
            {
                file_oomem(ms, size)
            };
            return -1;
        }
        if entry.rules.is_none() {
            let _pause = crate::mem::pause();
            entry.rules = Some(Box::new(fresh));
        }
        entry.capacity = capacity as u32;
    }
    let rules = entry.rules.as_deref_mut().unwrap();
    rules.push(Rule::ZERO);
    let rule = &mut rules[entry.count as usize];
    entry.count += 1;
    rule.level = level as u16;
    rule.line = newline_count as u32;

    let Some((cursor, type_start)) = parse_offset(ms, rule, &line[level..]) else {
        return -1;
    };
    let input = skip_rule_space(cursor);
    let input_bytes = input.to_bytes();
    let (condition, body) = match conditions.parse(level, input_bytes) {
        Ok(parsed) => parsed,
        Err(name) => {
            if { magic_getflags(ms) } & CHECK != 0 {
                {
                    file_magwarn!(c"syntax error: `%s'", &(name))
                };
            }
            return -1;
        }
    };
    rule.conditional = condition;
    if {
        parse_rule_body(
            ms,
            rule,
            &input[input_bytes.len() - body.len()..],
            path,
            type_start,
        )
    } == -1
    {
        return -1;
    }
    if { magic_getflags(ms) } & CHECK != 0 && !{ check_description_format(rule) } {
        return -1;
    }
    0
}

fn parse_text_file(
    ms: &mut magic_set,
    path: &CStr,
    sets: &mut [Vec<TextEntry>; 2],
    conditions: &mut RuleConditions,
) -> bool {
    let name = Path::new(std::ffi::OsStr::from_bytes(path.to_bytes()));
    let file = match File::open(name) {
        Ok(file) => file,
        Err(error) => {
            let errno = error.raw_os_error().unwrap_or(libc::EIO);
            if errno != libc::ENOENT {
                {
                    file_error!(ms, errno, c"cannot read magic file `%s'", &(path),)
                };
            }
            return false;
        }
    };
    let mut source = std::io::BufReader::new(file);
    let mut line = vec![0u8; libc::BUFSIZ as usize];
    let mut entry = TextEntry::default();
    let mut newline_count = 0;
    let mut chunk = 1u32;
    let mut success = true;
    while let Some(len) = read_text_line(&mut source, &mut line) {
        {
            (*ms).line = chunk as usize;
        }
        chunk = chunk.wrapping_add(1);
        if len == 0 {
            continue;
        }
        if line[len - 1] == b'\n' {
            newline_count += 1;
            line[len - 1] = 0;
        }
        match line[0] {
            0 | b'#' => {}
            b'!' if line[1] == b':' => {
                let directive = &line[2..len];
                let selected = DIRECTIVES.iter().enumerate().find(|(_, name)| {
                    directive.len() > name.to_bytes().len()
                        && directive.starts_with(name.to_bytes())
                });
                let Some((index, name)) = selected else {
                    {
                        file_error!(ms, 0, c"Unknown !: entry `%s'", &(line),)
                    };
                    success = false;
                    continue;
                };
                if entry.rules.is_none() {
                    {
                        file_error!(ms, 0, c"No current entry for :!%s type", &(name),)
                    };
                    success = false;
                    continue;
                }
                let start = 2 + name.to_bytes().len();
                success &= {
                    let args = &c_text(&line)[start..];
                    parse_annotation(ms, &mut entry, index, args, len - start)
                };
            }
            _ => loop {
                match {
                    parse_rule(
                        ms,
                        &mut entry,
                        conditions,
                        path,
                        c_text(&line),
                        newline_count,
                    )
                } {
                    0 => break,
                    1 if add_entry(ms, &mut entry, sets) => continue,
                    _ => {
                        success = false;
                        break;
                    }
                }
            },
        }
    }
    {
        (*ms).line = chunk as usize
    };
    if entry.rules.is_some() {
        success &= add_entry(ms, &mut entry, sets);
    }
    success
}

fn visit_text_files(ms: &mut magic_set, path: &CStr, sets: &mut [Vec<TextEntry>; 2]) -> bool {
    let mut conditions = RuleConditions::default();
    let bytes = path.to_bytes();
    let directory = Path::new(std::ffi::OsStr::from_bytes(bytes));
    if !directory.is_dir() {
        return parse_text_file(ms, path, sets, &mut conditions);
    }
    let Ok(entries) = std::fs::read_dir(directory) else {
        return false;
    };
    let mut paths = Vec::new();
    for entry in entries.map_while(Result::ok) {
        let mut candidate = bytes.to_vec();
        candidate.push(b'/');
        candidate.extend_from_slice(entry.file_name().as_bytes());
        candidate.truncate((libc::PATH_MAX as usize).min(1024) - 1);
        if Path::new(std::ffi::OsStr::from_bytes(&candidate)).is_file() {
            paths.push(candidate);
        }
    }
    paths.sort_unstable();
    let mut success = true;
    for candidate in paths {
        if let Ok(candidate) = CString::new(candidate) {
            success &= parse_text_file(ms, &candidate, sets, &mut conditions);
        }
    }
    success
}

fn numeric_width(kind: u8) -> usize {
    match kind {
        1 => 1,
        2 | 7 | 10 | 53..=58 => 2,
        4 | 6 | 8 | 9 | 11 | 12 | 14..=16 | 21..=23 | 33..=35 | 39 | 40 => 4,
        24..=32 | 36..=38 | 42..=44 | 50..=52 => 8,
        49 => 16,
        _ => 0,
    }
}

fn literal_regex_weight(pattern: &[u8]) -> usize {
    let mut bytes = pattern.iter().copied().take_while(|&byte| byte != 0);
    let mut weight = 0;
    while let Some(byte) = bytes.next() {
        match byte {
            b'\\' => {
                bytes.next();
                weight += 1;
            }
            b'?' | b'*' | b'.' | b'+' | b'^' | b'$' => {}
            b'[' => weight += usize::from(bytes.any(|byte| byte == b']')),
            b'{' => {
                bytes.any(|byte| byte == b'}');
            }
            _ => weight += 1,
        }
    }
    weight.max(1)
}

pub(super) fn warn_strength_factor(op: u8) {
    if op != 0 {
        file_magwarn!(c"Unsupported factor_op in default %d", c_int::from(op));
    }
}

pub(super) fn rule_strength(rule: &Rule) -> usize {
    if rule.kind == 3 {
        warn_strength_factor(rule.factor_op);
    }
    strength_without_warning(rule)
}

fn strength_without_warning(rule: &Rule) -> usize {
    const MULTIPLIER: usize = 10;
    let length = usize::from(rule.value_len);
    let weight = |len: usize| len * (MULTIPLIER / len.max(1)).max(1);
    let mut strength = if rule.kind == 3 {
        0
    } else {
        let width = match rule.kind {
            5 | 13 | 59 => length * MULTIPLIER,
            18 | 19 => length * MULTIPLIER / 2,
            17 => weight(literal_regex_weight(&rule.operands[8..])),
            20 => weight(length),
            48 => MULTIPLIER,
            kind => numeric_width(kind) * MULTIPLIER,
        };
        let baseline = (2 * MULTIPLIER + width) as i32;
        match rule.relation {
            b'x' | b'!' => 0,
            b'=' => baseline + 10,
            b'>' | b'<' => baseline - 20,
            b'^' | b'&' => baseline - 10,
            _ => baseline,
        }
    };
    let factor = i32::from(rule.factor);
    match rule.factor_op {
        b'+' => strength += factor,
        b'-' => strength -= factor,
        b'*' => strength *= factor,
        b'/' if factor != 0 => strength /= factor,
        _ => {}
    }
    strength.max(1) as usize + usize::from(rule.description[0] == 0)
}

fn add_entry(ms: &mut magic_set, entry: &mut TextEntry, sets: &mut [Vec<TextEntry>; 2]) -> bool {
    let set = usize::from(entry.rules.as_ref().unwrap()[0].kind == 45);
    if sets[set].try_reserve(1).is_err() {
        {
            file_oomem(ms, size_of::<TextEntry>())
        };
        return false;
    }
    sets[set].push(std::mem::take(entry));
    true
}

fn test_kind_flags(root_flags: u8, modifiers: u32, rule: &Rule) -> u8 {
    const BINARY: u8 = 0x20;
    const TEXT: u8 = 0x40;
    const STRING_TEXT: u32 = 0x20;
    const STRING_BINARY: u32 = 0x40;
    match rule.kind {
        5 | 13 | 18 | 19 => {
            if modifiers & STRING_TEXT != 0 {
                TEXT
            } else {
                BINARY
            }
        }
        17 | 20 => {
            let flags = (if modifiers & STRING_BINARY != 0 {
                BINARY
            } else {
                0
            }) | (if modifiers & STRING_TEXT != 0 {
                TEXT
            } else {
                0
            });
            if (flags | root_flags) & (BINARY | TEXT) != 0 {
                flags
            } else if super::encoding::is_utf8_text(
                &rule.operands[8..8 + usize::from(rule.value_len)],
            ) {
                TEXT
            } else {
                BINARY
            }
        }
        48 | 59 => BINARY,
        kind if numeric_width(kind) != 0 => BINARY,
        _ => 0,
    }
}

fn classify_entries(ms: &mut magic_set, entries: &mut [TextEntry]) {
    let debug = { magic_getflags(ms) } & 1 != 0;
    let mut root = 0;
    for index in 0..entries.len() {
        if entries[index].rules.as_ref().unwrap()[0].level == 0 {
            root = index;
        }
        let root_rule = &entries[root].rules.as_ref().unwrap()[0];
        let flags = root_rule.flags;
        let modifiers = u32::from_ne_bytes(root_rule.operands[4..8].try_into().unwrap());
        let added = test_kind_flags(flags, modifiers, &entries[index].rules.as_ref().unwrap()[0]);
        entries[root].rules.as_mut().unwrap()[0].flags |= added;
        if debug {
            use std::io::Write;
            let rule = &entries[index].rules.as_ref().unwrap()[0];
            let mime = c_text(&rule.mime).to_bytes();
            let desc = c_text(&rule.description).to_bytes();
            let mut stderr = std::io::stderr().lock();
            if !mime.is_empty() {
                let _ = stderr.write_all(mime);
                let _ = stderr.write_all(b"; ");
            }
            let _ = stderr.write_all(if desc.is_empty() {
                b"(no description)"
            } else {
                desc
            });
            let binary = rule.flags & 0x20 != 0;
            let _ = stderr.write_all(if binary { b": binary\n" } else { b": text\n" });
            if binary && let Some(index) = desc.windows(4).position(|part| part == b"text") {
                // libmagic tests the byte following the five-byte C literal.
                let next = rule
                    .description
                    .get(index + 5)
                    .copied()
                    .unwrap_or(rule.mime[0]);
                if (index == 0 || is_magic_space(desc[index - 1]))
                    && (next == 0 || is_magic_space(next))
                {
                    let _ = stderr.write_all(b"*** Possible binary test for text type\n");
                }
            }
        }
    }
}

// Match the native 16-byte descriptor stride, while C only moves Copy integers.
#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct SortEntry {
    rank: u32,
    unsupported_factor: u8,
    reserved: [u8; 3],
    source: usize,
}
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<SortEntry>() == size_of::<TextEntry>());

pub(super) fn compare_sort_entries(left: &SortEntry, right: &SortEntry) -> std::cmp::Ordering {
    // Match the old comparator's right-then-left strength evaluation, including
    // its diagnostic side effects; the preliminary rank computation is silent.
    warn_strength_factor(right.unsupported_factor);
    warn_strength_factor(left.unsupported_factor);
    left.rank.cmp(&right.rank)
}

fn compare_entries_silently(left: &TextEntry, right: &TextEntry) -> std::cmp::Ordering {
    let left = &left.rules.as_ref().unwrap()[0];
    let right = &right.rules.as_ref().unwrap()[0];
    strength_without_warning(right)
        .cmp(&strength_without_warning(left))
        .then_with(|| right.compare_wire(left))
}

fn sort_entries(entries: &mut [TextEntry]) -> Option<()> {
    if entries.len() < 2 {
        return Some(());
    }
    let (mut order, mut proxies): (Vec<usize>, Vec<SortEntry>) = {
        // Native sorting metadata, like libc's own scratch storage, is excluded
        // from PHP charges. No pause spans a diagnostic-producing comparison.
        let _pause = crate::mem::pause();
        (
            (0..entries.len()).collect(),
            entries
                .iter()
                .enumerate()
                .map(|(source, entry)| {
                    let root = &entry.rules.as_ref().unwrap()[0];
                    SortEntry {
                        rank: 0,
                        unsupported_factor: if root.kind == 3 { root.factor_op } else { 0 },
                        reserved: [0; 3],
                        source,
                    }
                })
                .collect(),
        )
    };
    order.sort_unstable_by(|&left, &right| {
        compare_entries_silently(&entries[left], &entries[right])
    });
    let mut rank = 0u32;
    for position in 0..order.len() {
        if position != 0
            && !compare_entries_silently(&entries[order[position - 1]], &entries[order[position]])
                .is_eq()
        {
            rank = rank.checked_add(1)?;
        }
        proxies[order[position]].rank = rank;
    }
    native::sort_entries(&mut proxies);
    // Convert target-order source indices into a destination permutation, then
    // move Rust owners only through ordinary safe swaps.
    for (destination, entry) in proxies.iter().enumerate() {
        order[entry.source] = destination;
    }
    for source in 0..order.len() {
        while order[source] != source {
            let destination = order[source];
            entries.swap(source, destination);
            order.swap(source, destination);
        }
    }
    Some(())
}

fn load_text_database(ms: &mut magic_set, path: &CStr) -> Option<MagicMap> {
    let flags = { magic_getflags(ms) };
    if flags & CHECK != 0 {
        {
            file_magwarn!(c"using regular magic file \x60%s'", &(path),)
        };
    }
    {
        super::magic_setflags(ms, flags | CHECK)
    };
    let mut sets = [Vec::new(), Vec::new()];
    let success = { visit_text_files(ms, path, &mut sets) };
    if !success {
        return None;
    }
    let mut groups = [Vec::new(), Vec::new()];
    for (index, entries) in sets.iter_mut().enumerate() {
        if entries.is_empty() {
            continue;
        }
        {
            classify_entries(ms, entries)
        };
        // PHP uses the host's qsort. Equal roots may have distinct continuations.
        sort_entries(entries)?;
        if let Some(default) = entries.iter().position(|entry| {
            entry.rules.as_ref().unwrap()[0].level == 0
                && entry.rules.as_ref().unwrap()[0].kind == 3
        }) {
            if let Some(next) = entries[default + 1..]
                .iter()
                .find(|entry| entry.rules.as_ref().unwrap()[0].level == 0)
            {
                {
                    (*ms).line = next.rules.as_ref().unwrap()[0].line as usize;
                    file_magwarn!(c"level 0 \"default\" did not sort last");
                }
            }
        }
        let count = entries
            .iter()
            .try_fold(0u32, |total, entry| total.checked_add(entry.count))?;
        let size = count as usize * RECORD_SIZE;
        if crate::mem::overflow_pending() || crate::mem::demand(size) {
            {
                file_oomem(ms, size)
            };
            return None;
        }
        let rules = &mut groups[index];
        let reserved = {
            let _pause = crate::mem::pause();
            rules.try_reserve_exact(count as usize)
        };
        if reserved.is_err() {
            {
                file_oomem(ms, size)
            };
            return None;
        }
        for entry in entries {
            rules.extend_from_slice(entry.rules.as_ref().unwrap());
        }
    }
    Some(MagicMap::owned(groups))
}

fn load_file(ms: &mut magic_set, path: &CStr, name: &CStr) -> Option<Vec<u8>> {
    let mut file = File::open(Path::new(std::ffi::OsStr::from_bytes(path.to_bytes()))).ok()?;
    let metadata = match file.metadata() {
        Ok(metadata) => metadata,
        Err(error) => {
            {
                file_error!(
                    ms,
                    error.raw_os_error().unwrap_or(0),
                    c"cannot stat `%s'",
                    &(name),
                )
            };
            return None;
        }
    };
    let len = metadata.len();
    if len < 8 || len > isize::MAX as u64 {
        let size = if len < 8 { c"small" } else { c"large" };
        {
            file_error!(ms, 0, c"file `%s' is too %s", &(name), &(size))
        };
        return None;
    }
    let len = len as usize;
    if crate::mem::overflow_pending() || crate::mem::demand(len) {
        return None;
    }
    let mut data = {
        let _pause = crate::mem::pause();
        let mut data = Vec::new();
        data.try_reserve_exact(len).ok()?;
        data.resize(len, 0);
        data
    };
    match file.read(&mut data) {
        Ok(read) if read == len => Some(data),
        result => {
            if let Err(error) = result {
                let errno = error.raw_os_error().unwrap_or(libc::EIO);
                {
                    let bytes = super::output::render!(
                        c"Read of 8192 bytes failed with errno=%d %s",
                        errno,
                        &super::format_native::error_text(errno),
                    );
                    super::capture_diagnostic(8, &bytes);
                }
            }
            {
                file_badread(ms)
            };
            None
        }
    }
}

fn report_header_error(ms: &mut magic_set, name: &CStr, len: usize, error: HeaderError) {
    {
        match error {
            HeaderError::Magic => file_error!(ms, 0, c"bad magic in `%s'", &(name)),
            HeaderError::Version(version) => file_error!(
                ms,
                0,
                c"File %d supports only version %d magic files. `%s' is version %d",
                546 as c_int,
                VERSION as c_int,
                &(name),
                version as c_int,
            ),
            HeaderError::Size => file_error!(
                ms,
                0,
                c"Size of `%s' %llu is not a multiple of %zu",
                &(name),
                len as c_ulonglong,
                RECORD_SIZE,
            ),
            HeaderError::Count(total) => file_error!(
                ms,
                0,
                c"Inconsistent entries in `%s' %u != %llu",
                &(name),
                (len / RECORD_SIZE) as u32,
                total as c_ulonglong,
            ),
        }
    }
}

/// None selects the typed embedded image; named files carry bounded diagnostic paths.
fn map_database(ms: &mut magic_set, source: Option<(&CStr, &CStr)>) -> Option<MagicMap> {
    let Some((path, name)) = source else {
        if let Some(size) = super::rule::EMBEDDED_COPY_SIZE
            && (crate::mem::overflow_pending() || crate::mem::demand(size))
        {
            return None;
        }
        return Some(MagicMap::embedded());
    };
    let bytes = load_file(ms, path, name)?;
    let (swap, counts) = match decode_header(&bytes, false) {
        Ok(header) => header,
        Err(error) => {
            report_header_error(ms, name, bytes.len(), error);
            return None;
        }
    };
    let mut groups = [Vec::new(), Vec::new()];
    let mut records = bytes[RECORD_SIZE..].chunks_exact(RECORD_SIZE);
    for (group, count) in groups.iter_mut().zip(counts) {
        let _pause = crate::mem::pause();
        group.try_reserve_exact(count as usize).ok()?;
        for record in records.by_ref().take(count as usize) {
            group.push(WireRule::decode(record, swap));
        }
    }
    Some(MagicMap::owned(groups))
}

pub(super) fn checked_pstring_width(ms: &mut magic_set, flags: u32) -> usize {
    let length_flag = flags & PASCAL_LENGTH;
    let width = pstring_width(length_flag);
    if width == 0 {
        {
            file_error!(
                ms,
                0,
                c"corrupt magic file (bad pascal string length %d)",
                length_flag as c_int,
            )
        };
    }
    width
}

#[cfg(test)]
mod header_tests {
    use super::*;

    #[test]
    fn header_errors_retain_bounded_diagnostic_names_and_native_numbers() {
        let handle = super::super::state::magic_open(0).unwrap();
        handle.with(|state| {
            for (kind, length, expected) in [
                (
                    HeaderError::Magic,
                    432,
                    b"bad magic in `sample.mgc'".as_slice(),
                ),
                (
                    HeaderError::Version(18),
                    432,
                    b"File 546 supports only version 19 magic files. `sample.mgc' is version 18"
                        .as_slice(),
                ),
                (
                    HeaderError::Size,
                    433,
                    b"Size of `sample.mgc' 433 is not a multiple of 432".as_slice(),
                ),
                (
                    HeaderError::Count(2),
                    432,
                    b"Inconsistent entries in `sample.mgc' 1 != 2".as_slice(),
                ),
            ] {
                super::super::state::file_reset(state, 0);
                report_header_error(state, c"sample.mgc", length, kind);
                assert_eq!(
                    c_text(super::super::state::magic_error(state).unwrap()).to_bytes(),
                    expected
                );
            }
        });
    }

    #[test]
    fn compiled_headers_bound_all_record_ranges_before_decoding() {
        for swap in [false, true] {
            let mut bytes = vec![0; RECORD_SIZE * 2];
            for (i, word) in [MAGIC, VERSION, 1u32, 0].into_iter().enumerate() {
                let word = if swap { word.swap_bytes() } else { word };
                bytes[i * 4..i * 4 + 4].copy_from_slice(&word.to_ne_bytes());
            }
            assert!(matches!(decode_header(&bytes, false), Ok((s, [1, 0])) if s == swap));
            let mut trailing = bytes.clone();
            trailing.push(0);
            assert!(matches!(
                decode_header(&trailing, false),
                Err(HeaderError::Size)
            ));
            assert!(matches!(
                decode_header(&bytes[..15], false),
                Err(HeaderError::Magic)
            ));
            for (first, second, expected) in
                [(2u32, 0u32, 3u64), (u32::MAX, u32::MAX, 8589934591u64)]
            {
                for (offset, word) in [(8, first), (12, second)] {
                    let word = if swap { word.swap_bytes() } else { word };
                    bytes[offset..offset + 4].copy_from_slice(&word.to_ne_bytes());
                }
                assert!(
                    matches!(decode_header(&bytes, false), Err(HeaderError::Count(n)) if n == expected)
                );
            }
        }
    }
}

#[cfg(test)]
mod cursor_tests {
    use super::*;

    #[test]
    fn offset_suffix_retains_the_last_numeric_end_for_diagnostics() {
        let handle = super::super::state::magic_open(0).unwrap();
        handle.with(|state| {
            for (input, tail, marker, offset, indirect) in [
                (c"12 string", c" string", b' ', 12, 0),
                (c"(4.l) string", c" string", b'.', 4, 0),
                (c"(4.l+(-2)) string", c" string", b')', 4, -2),
            ] {
                let mut rule = Rule::ZERO;
                let (suffix, end) = parse_offset(state, &mut rule, input).unwrap();
                assert_eq!((suffix, end), (tail, c_int::from(marker)));
                assert_eq!((rule.offset, rule.indirect_offset), (offset, indirect));
            }
        });
    }

    #[test]
    fn every_truncated_offset_and_string_prefix_stays_bounded() {
        let handle = super::super::state::magic_open(0).unwrap();
        handle.with(|state| {
            for input in [c"(4.l+(-12))", c"&(4.l+2)", c"-0x1234"] {
                for end in 0..=input.to_bytes().len() {
                    let prefix = CString::new(&input.to_bytes()[..end]).unwrap();
                    let mut rule = Rule::ZERO;
                    rule.level = 1;
                    if let Some((tail, _)) = parse_offset(state, &mut rule, &prefix) {
                        assert!(tail.to_bytes().len() <= end);
                    }
                }
            }
            let input = c"AB\\x41\\123\\";
            for end in 0..=input.to_bytes().len() {
                let prefix = CString::new(&input.to_bytes()[..end]).unwrap();
                let mut rule = Rule::ZERO;
                rule.kind = 5;
                assert!(
                    parse_string(state, &mut rule, &prefix)
                        .unwrap()
                        .to_bytes()
                        .len()
                        <= end
                );
            }
        });
    }

    #[test]
    fn numeric_erange_keeps_the_original_cursor_and_suffix_is_only_consumed_once() {
        let handle = super::super::state::magic_open(0).unwrap();
        handle.with(|state| {
            let mut rule = Rule::ZERO;
            rule.kind = 24;
            rule.relation = b'=';
            assert_eq!(
                parse_value(state, &mut rule, c"18446744073709551616 tail", c"quad"),
                Some(c"18446744073709551616 tail")
            );
            assert_eq!(
                parse_value(state, &mut rule, c"12ULH tail", c"quad"),
                Some(c"H tail")
            );
            rule.kind = 36;
            assert_eq!(
                parse_value(state, &mut rule, c"1e999 tail", c"double"),
                Some(c"1e999 tail")
            );
        });
    }
}
