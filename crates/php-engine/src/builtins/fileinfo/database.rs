//! Compiled magic database decoding and rule value conversion.

use super::output::{file_badread, file_error, file_magerror, file_magwarn, file_oomem};
use std::ffi::{CStr, CString, c_char, c_int, c_uint, c_ulonglong, c_void};
use std::fs::File;
use std::io::Read;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::ptr::{self, NonNull};

use super::{
    detectors::{MIME_ENCODING, MIME_TYPE},
    evaluator::Rule,
    magic_getflags, magic_set,
};

const EMBEDDED_BYTES: &[u8; 10_355_712] = include_bytes!("../../../third_party/fileinfo/magic.mgc");

#[repr(align(8))]
struct AlignedDatabase([u8; EMBEDDED_BYTES.len()]);

static EMBEDDED_DATABASE: AlignedDatabase = AlignedDatabase(*EMBEDDED_BYTES);

const RECORD_SIZE: usize = size_of::<Rule>();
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

fn swap_records(records: &mut [u8]) {
    for record in records.chunks_exact_mut(RECORD_SIZE) {
        record[0..2].reverse(); // Continuation level.
        for word in record[12..24].chunks_exact_mut(4) {
            word.reverse(); // Offset, indirect offset, source line.
        }
        // IS_LIBMAGIC_STRING in libmagic/file.h. String values are byte
        // sequences, while numeric records hold an eight-byte mask and value.
        if matches!(record[6], 5 | 13 | 17..=20 | 41 | 45 | 46 | 59) {
            record[24..28].reverse();
            record[28..32].reverse();
        } else {
            record[24..32].reverse();
            record[32..40].reverse();
        }
    }
}

struct MagicMap {
    data: *mut u8,
    allocation_type: c_int,
    rules: [*mut Rule; 2],
    counts: [u32; 2],
}

impl Drop for MagicMap {
    fn drop(&mut self) {
        unsafe {
            if self.data.is_null() {
                for rules in self.rules {
                    libc::free(rules.cast());
                }
            } else if self.allocation_type != 0 {
                libc::free(self.data.cast());
            }
        }
    }
}

struct RuleMaps(Vec<MagicMap>);

pub(super) unsafe fn clear_database(ms: *mut magic_set) {
    let slot = unsafe { &raw mut (*ms).database };
    let maps = unsafe { slot.replace(ptr::null_mut()).cast::<RuleMaps>() };
    if !maps.is_null() {
        unsafe {
            maps.drop_in_place();
            libc::free(maps.cast());
        }
    }
}

pub(super) unsafe fn rule_groups(
    ms: *mut magic_set,
    set: usize,
) -> impl Iterator<Item = (*mut Rule, usize)> {
    let maps = unsafe { (*ms).database.cast::<RuleMaps>() };
    unsafe { maps.as_ref() }.into_iter().flat_map(move |maps| {
        maps.0
            .iter()
            .map(move |map| (map.rules[set], map.counts[set] as usize))
    })
}

struct Allocation(NonNull<u8>);

impl Allocation {
    fn new(size: usize) -> Option<Self> {
        if crate::mem::overflow_pending() || crate::mem::demand(size) {
            return None;
        }
        NonNull::new(unsafe { libc::calloc(1, size) }.cast()).map(Self)
    }

    fn release(self) -> *mut u8 {
        let ptr = self.0.as_ptr();
        std::mem::forget(self);
        ptr
    }
}

impl Drop for Allocation {
    fn drop(&mut self) {
        unsafe { libc::free(self.0.as_ptr().cast()) };
    }
}

fn database_name(path: &[u8], suffix: &[u8]) -> CString {
    // The libmagic compatibility layer truncates diagnostic filenames at MAXPATHLEN.
    let mut name = path.strip_suffix(b".mgc").unwrap_or(path).to_vec();
    name.extend_from_slice(suffix);
    name.truncate(libc::PATH_MAX as usize);
    // The source path has already been read as a C string.
    CString::new(name).expect("database name contains no interior NUL")
}

unsafe fn load_one(ms: *mut magic_set, path: *const c_char, name: *const c_char) -> c_int {
    let map = match unsafe { map_database(ms, path, name) } {
        Some(map) => map,
        None if path.is_null() => return -1,
        None => {
            let Some(map) = (unsafe { load_text_database(ms, CStr::from_ptr(path)) }) else {
                return -1;
            };
            map
        }
    };
    let slot = unsafe { &raw mut (*ms).database };
    if unsafe { (*slot).is_null() } {
        let mut maps = Vec::new();
        if maps.try_reserve(1).is_err() {
            unsafe { file_oomem(ms, size_of::<MagicMap>()) };
            return -1;
        }
        let Some(storage) = Allocation::new(size_of::<RuleMaps>()) else {
            unsafe { file_oomem(ms, size_of::<RuleMaps>()) };
            return -1;
        };
        maps.push(map);
        let storage = storage.release().cast::<RuleMaps>();
        unsafe {
            storage.write(RuleMaps(maps));
            slot.write(storage.cast());
        }
        return 0;
    }
    let maps = unsafe { &mut *(*slot).cast::<RuleMaps>() };
    if maps.0.try_reserve(1).is_err() {
        unsafe { file_oomem(ms, size_of::<MagicMap>()) };
        return -1;
    }
    maps.0.push(map);
    0
}

unsafe fn load_named(ms: *mut magic_set, path: &CStr) -> c_int {
    let bytes = path.to_bytes();
    let flags = unsafe { magic_getflags(ms) };
    if flags & (MIME_TYPE | MIME_ENCODING) != 0 {
        let mime = database_name(bytes, b".mime.mgc");
        if unsafe { libc::access(mime.as_ptr(), libc::R_OK) } == 0 {
            unsafe { (*ms).flags &= MIME_TYPE };
            return unsafe { load_one(ms, path.as_ptr(), mime.as_ptr()) };
        }
    }
    if bytes.windows(5).any(|part| part == b".mime") {
        unsafe { (*ms).flags &= MIME_TYPE };
    }
    let name = database_name(bytes, b".mgc");
    unsafe { load_one(ms, path.as_ptr(), name.as_ptr()) }
}

pub(super) unsafe fn load(ms: *mut magic_set, paths: *const c_char) -> c_int {
    if ms.is_null() {
        return -1;
    }
    unsafe {
        super::file_reset(ms, 0);
        clear_database(ms);
    }
    let env = paths.is_null().then(|| std::env::var_os("MAGIC")).flatten();
    let paths = if paths.is_null() {
        let Some(env) = env.as_deref() else {
            return unsafe { load_one(ms, ptr::null(), ptr::null()) };
        };
        env.as_bytes()
    } else {
        unsafe { CStr::from_ptr(paths) }.to_bytes()
    };

    let mut loaded = false;
    for path in paths
        .split(|&byte| byte == b':')
        .take_while(|path| !path.is_empty())
    {
        let Ok(path) = CString::new(path) else { break };
        loaded |= unsafe { load_named(ms, &path) } == 0;
    }
    if loaded {
        return 0;
    }
    unsafe {
        clear_database(ms);
        file_error!(ms, 0, c"could not find any valid magic files!".as_ptr());
    }
    -1
}

#[derive(Default)]
struct TextEntry {
    rules: *mut Rule,
    count: u32,
    capacity: u32,
}

impl Drop for TextEntry {
    fn drop(&mut self) {
        unsafe { libc::free(self.rules.cast()) };
    }
}

const DIRECTIVES: [&CStr; 4] = [c"mime", c"apple", c"ext", c"strength"];

unsafe extern "C" {}

unsafe fn skip_numeric_suffix(input: *const c_char) -> *const c_char {
    let mut cursor = input;
    if unsafe { cursor.read() as u8 }.eq_ignore_ascii_case(&b'u') {
        cursor = unsafe { cursor.add(1) };
    }
    if matches!(
        unsafe { cursor.read() as u8 }.to_ascii_lowercase(),
        b'l' | b's' | b'h' | b'b' | b'c'
    ) {
        cursor = unsafe { cursor.add(1) };
    }
    cursor
}

unsafe fn sign_extend_rule(ms: *mut magic_set, rule: &Rule, value: u64) -> u64 {
    if rule.flags & 8 != 0 {
        return value;
    }
    if let Some(extended) = super::matching::sign_extend(rule.kind, value) {
        return extended;
    }
    if unsafe { magic_getflags(ms) } & CHECK != 0 {
        unsafe {
            file_magwarn!(
                c"cannot happen: m->type=%d\n".as_ptr(),
                c_int::from(rule.kind),
            )
        };
    }
    libc::c_ulong::MAX as u64
}

const PASCAL_LENGTH: u32 = 0xf80;
const CHECK: c_int = 0x40;

unsafe fn validate_string_modifiers(ms: *mut magic_set, kind: u8, range: u32, flags: u32) -> bool {
    if unsafe { magic_getflags(ms) } & CHECK == 0 {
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
                    unsafe {
                        file_magwarn!(c"coding error: m->type=%d\n".as_ptr(), c_int::from(kind),)
                    };
                    return false;
                }
            }
        };
    unsafe { file_magwarn!(c"%s".as_ptr(), warning.as_ptr()) };
    false
}

unsafe fn parse_string_modifiers(
    ms: *mut magic_set,
    kind: u8,
    mut cursor: *const c_char,
    flags: &mut u32,
    range: &mut u32,
) -> *const c_char {
    let check = unsafe { magic_getflags(ms) } & CHECK != 0;
    let mut have_range = false;
    loop {
        let byte = unsafe { cursor.read() as u8 };
        if unsafe { libc::isspace(c_int::from(byte)) } != 0 {
            break;
        }
        if byte.is_ascii_digit() && kind != 41 {
            if have_range && check {
                unsafe { file_magwarn!(c"multiple ranges".as_ptr()) };
            }
            have_range = true;
            let mut end = ptr::null_mut();
            *range = unsafe { libc::strtoul(cursor, &mut end, 0) } as u32;
            if *range == 0 {
                unsafe { file_magwarn!(c"zero range".as_ptr()) };
            }
            cursor = end;
        } else {
            let bit = match (kind, byte) {
                (41, b'r') => 0,
                (41, _) => {
                    if check {
                        unsafe {
                            file_magwarn!(
                                c"indirect modifier `%c' invalid".as_ptr(),
                                c_int::from(byte),
                            )
                        };
                    }
                    return ptr::null();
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
                        unsafe {
                            file_magwarn!(
                                c"string modifier `%c' invalid".as_ptr(),
                                c_int::from(byte),
                            )
                        };
                    }
                    return ptr::null();
                }
            };
            if (7..=11).contains(&bit) {
                *flags &= !PASCAL_LENGTH;
            }
            *flags |= 1 << bit;
            cursor = unsafe { cursor.add(1) };
        }
        // Slashes between string flags are allowed for readability.
        if kind != 41
            && unsafe {
                cursor.read() == b'/' as c_char
                    && libc::isspace(c_int::from(cursor.add(1).read() as u8)) == 0
            }
        {
            cursor = unsafe { cursor.add(1) };
        }
    }
    if kind != 41 && !unsafe { validate_string_modifiers(ms, kind, *range, *flags) } {
        return ptr::null();
    }
    cursor
}

unsafe fn parse_offset(
    ms: *mut magic_set,
    rule: &mut Rule,
    mut cursor: *const c_char,
    end: *mut *mut c_char,
) -> *const c_char {
    let check = unsafe { magic_getflags(ms) } & CHECK != 0;
    const INDIRECT: u8 = 1;
    const RELATIVE: u8 = 2;
    const RELATIVE_RESULT: u8 = 4;
    const FROM_END: u8 = 0x80;

    if unsafe { cursor.read() as u8 } == b'&' {
        rule.flags |= RELATIVE;
        cursor = unsafe { cursor.add(1) };
    }
    if unsafe { cursor.read() as u8 } == b'(' {
        rule.flags |= INDIRECT;
        cursor = unsafe { cursor.add(1) };
        if rule.flags & RELATIVE != 0 {
            rule.flags = (rule.flags & !RELATIVE) | RELATIVE_RESULT;
        }
        if unsafe { cursor.read() as u8 } == b'&' {
            rule.flags |= RELATIVE;
            cursor = unsafe { cursor.add(1) };
        }
    }
    if rule.level() == 0 && rule.flags & (RELATIVE | RELATIVE_RESULT) != 0 {
        if check {
            unsafe { file_magwarn!(c"relative offset at level 0".as_ptr()) };
        }
        return ptr::null();
    }
    if unsafe { cursor.read() as u8 } == b'-' {
        rule.flags |= FROM_END;
        cursor = unsafe { cursor.add(1) };
    }
    rule.offset = unsafe { libc::strtol(cursor, end, 0) } as i32;
    if ptr::eq(cursor, unsafe { end.read() }) {
        if check {
            unsafe { file_magwarn!(c"offset `%s' invalid".as_ptr(), cursor) };
        }
        return ptr::null();
    }
    cursor = unsafe { end.read() };
    if rule.flags & INDIRECT == 0 {
        return cursor;
    }

    rule.indirect_kind = 4; // Native long.
    let marker = unsafe { cursor.read() as u8 };
    if matches!(marker, b'.' | b',') {
        if marker == b',' {
            rule.indirect_op |= 0x20;
        }
        cursor = unsafe { cursor.add(1) };
        let byte = unsafe { cursor.read() as u8 };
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
                    unsafe {
                        file_magwarn!(
                            c"indirect offset type `%c' invalid".as_ptr(),
                            c_int::from(byte),
                        );
                    }
                }
                return ptr::null();
            }
        };
        cursor = unsafe { cursor.add(1) };
    }

    if unsafe { cursor.read() as u8 } == b'~' {
        rule.indirect_op |= 0x40;
        cursor = unsafe { cursor.add(1) };
    }
    if let Some(op) = magic_operator(unsafe { cursor.read() as u8 }) {
        rule.indirect_op |= op;
        cursor = unsafe { cursor.add(1) };
    }
    let nested = unsafe { cursor.read() as u8 } == b'(';
    if nested {
        rule.indirect_op |= 0x80;
        cursor = unsafe { cursor.add(1) };
    }
    let byte = unsafe { cursor.read() as u8 };
    if byte.is_ascii_digit() || byte == b'-' {
        rule.indirect_offset = unsafe { libc::strtol(cursor, end, 0) } as i32;
        if ptr::eq(cursor, unsafe { end.read() }) {
            if check {
                unsafe { file_magwarn!(c"in_offset `%s' invalid".as_ptr(), cursor) };
            }
            return ptr::null();
        }
        cursor = unsafe { end.read() };
    }
    if unsafe { cursor.read() as u8 != b')' || (nested && cursor.add(1).read() as u8 != b')') } {
        if check {
            unsafe { file_magwarn!(c"missing ')' in indirect offset".as_ptr()) };
        }
        return ptr::null();
    }
    unsafe { cursor.add(1 + usize::from(nested)) }
}

fn magic_operator(byte: u8) -> Option<u8> {
    b"&|^+-*/%"
        .iter()
        .position(|&candidate| candidate == byte)
        .map(|op| op as u8)
}

unsafe fn parse_modifiers(
    ms: *mut magic_set,
    rule: &mut Rule,
    mut cursor: *const c_char,
    type_start: c_int,
) -> *const c_char {
    let string = matches!(rule.kind, 5 | 13 | 17..=20 | 41 | 45 | 46 | 59);
    let check = unsafe { magic_getflags(ms) } & CHECK != 0;
    rule.mask_op = 0;
    if unsafe { cursor.read() as u8 } == b'~' {
        if !string {
            rule.mask_op = 0x40;
        } else if check {
            unsafe { file_magwarn!(c"'~' invalid for string types".as_ptr()) };
        }
        cursor = unsafe { cursor.add(1) };
    }
    let mut range = 0u32;
    let mut flags: u32 = if rule.kind == 13 { 1 << 7 } else { 0 };
    rule.operands[..4].copy_from_slice(&range.to_ne_bytes());
    rule.operands[4..8].copy_from_slice(&flags.to_ne_bytes());
    let byte = unsafe { cursor.read() as u8 };
    let Some(op) = magic_operator(byte) else {
        return cursor;
    };
    cursor = unsafe { cursor.add(1) };
    if !string {
        rule.mask_op |= op;
        let mut end = ptr::null_mut();
        let value = unsafe { libc::strtoull(cursor, &mut end, 0) };
        let mask = unsafe { sign_extend_rule(ms, rule, value) };
        rule.operands[..8].copy_from_slice(&mask.to_ne_bytes());
        return unsafe { skip_numeric_suffix(end) };
    }
    if byte != b'/' {
        if check {
            unsafe { file_magwarn!(c"invalid string/indirect op: `%c'".as_ptr(), type_start) };
        }
        return ptr::null();
    }
    let next = unsafe { parse_string_modifiers(ms, rule.kind, cursor, &mut flags, &mut range) };
    rule.operands[..4].copy_from_slice(&range.to_ne_bytes());
    rule.operands[4..8].copy_from_slice(&flags.to_ne_bytes());
    next
}

// The input is a NUL-terminated token and the rule is writable parser state.
// Keep scanf's field widths and native integer byte order for GUID rules.
unsafe fn parse_guid(input: *const c_char) -> Option<[u8; 16]> {
    let mut first = 0u32;
    let mut second = 0u16;
    let mut third = 0u16;
    let mut tail = [0u8; 8];
    let bytes = tail.as_mut_ptr();
    let fields = unsafe {
        libc::sscanf(
            input,
            c"%8x-%4hx-%4hx-%2hhx%2hhx-%2hhx%2hhx%2hhx%2hhx%2hhx%2hhx".as_ptr(),
            &raw mut first,
            &raw mut second,
            &raw mut third,
            bytes,
            bytes.add(1),
            bytes.add(2),
            bytes.add(3),
            bytes.add(4),
            bytes.add(5),
            bytes.add(6),
            bytes.add(7),
        )
    };
    if fields != 11 {
        return None;
    }
    let mut guid = [0; 16];
    guid[..4].copy_from_slice(&first.to_ne_bytes());
    guid[4..6].copy_from_slice(&second.to_ne_bytes());
    guid[6..8].copy_from_slice(&third.to_ne_bytes());
    guid[8..].copy_from_slice(&tail);
    Some(guid)
}

unsafe fn parse_value(
    ms: *mut magic_set,
    rule: &mut Rule,
    input: *const c_char,
    type_name: *const c_char,
) -> *const c_char {
    if matches!(rule.kind, 5 | 13 | 17..=20 | 45 | 46 | 48 | 59) {
        let next = unsafe { parse_string(ms, rule, input) };
        let pattern = unsafe { CStr::from_ptr(rule.operands[8..].as_ptr().cast()) };
        if next.is_null() {
            if unsafe { magic_getflags(ms) } & 0x40 != 0 {
                unsafe {
                    file_magwarn!(c"cannot get string from `%s'".as_ptr(), pattern.as_ptr(),)
                };
            }
        } else if rule.kind == 17 && !super::regex::validate(pattern.to_bytes()) {
            return ptr::null();
        }
        return next;
    }
    if rule.relation == b'x' {
        return input;
    }
    if rule.kind == 49 {
        // Keep the GUID scanner's accepted syntax and the fixed-width cursor.
        if unsafe { CStr::from_ptr(input) }.to_bytes().len() < 36 {
            return ptr::null();
        }
        let Some(guid) = (unsafe { parse_guid(input) }) else {
            return ptr::null();
        };
        rule.operands[8..24].copy_from_slice(&guid);
        return unsafe { input.add(36) };
    }

    #[cfg(target_os = "macos")]
    let errno = unsafe { libc::__error() };
    #[cfg(target_os = "linux")]
    let errno = unsafe { libc::__errno_location() };
    unsafe { errno.write(0) };
    let mut end = ptr::null_mut();
    match rule.kind {
        33..=35 => {
            // The compatibility build uses strtod followed by a float cast.
            let value = unsafe { libc::strtod(input, &mut end) } as f32;
            rule.operands[8..12].copy_from_slice(&value.to_ne_bytes());
        }
        36..=38 => {
            let value = unsafe { libc::strtod(input, &mut end) };
            rule.operands[8..16].copy_from_slice(&value.to_ne_bytes());
        }
        _ => {
            let raw = unsafe { libc::strtoull(input, &mut end, 0) };
            let value = unsafe { sign_extend_rule(ms, rule, raw) };
            rule.operands[8..16].copy_from_slice(&value.to_ne_bytes());
            if ptr::eq(input, end) {
                unsafe { file_magwarn!(c"Unparsable number `%s'".as_ptr(), input) };
                return ptr::null();
            }
            let width = numeric_width(rule.kind);
            if !matches!(width, 1 | 2 | 4 | 8) {
                unsafe { file_magwarn!(c"Expected numeric type got `%s'".as_ptr(), type_name) };
                return ptr::null();
            }
            let bytes = unsafe { CStr::from_ptr(input) }.to_bytes();
            let magnitude = if skip_space(bytes).first() == Some(&b'-') && raw != u64::MAX {
                raw.wrapping_neg()
            } else {
                raw
            };
            if width < 8 {
                let high_bits = u64::MAX << (width * 8);
                let high = magnitude & high_bits;
                if high != 0 && high != high_bits {
                    unsafe {
                        file_magwarn!(
                            c"Overflow for numeric type `%s' value %#llx".as_ptr(),
                            type_name,
                            magnitude as c_ulonglong,
                        );
                    }
                    return ptr::null();
                }
            }
            if unsafe { errno.read() } == 0 {
                return unsafe { skip_numeric_suffix(end) };
            }
        }
    }
    if unsafe { errno.read() } == 0 {
        end
    } else {
        input
    }
}

// Decode the string token in a custom rule. Whitespace ends the token
// unless escaped, and a trailing backslash consumes no output byte.
unsafe fn parse_string(ms: *mut magic_set, rule: &mut Rule, input: *const c_char) -> *const c_char {
    let bytes = unsafe { CStr::from_ptr(input) }.to_bytes();
    let (flags, value) = rule.operands.split_at_mut(8);
    let mut cursor = 0;
    let mut written = 0;
    while let Some(&byte) = bytes.get(cursor) {
        if unsafe { libc::isspace(c_int::from(byte)) } != 0 {
            break;
        }
        if written == value.len() - 1 {
            unsafe { file_error!(ms, 0, c"string too long: `%s'".as_ptr(), input) };
            return ptr::null();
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
            unsafe {
                file_error!(
                    ms,
                    0,
                    c"corrupt magic file (bad pascal string length %d)".as_ptr(),
                    flag as c_int,
                );
            }
            return ptr::null();
        }
        rule.value_len += width as u8;
    }
    unsafe { input.add(cursor) }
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

unsafe fn parse_rule_body(
    ms: *mut magic_set,
    rule: &mut Rule,
    input: *const c_char,
    path: *const c_char,
    type_start: c_int,
) -> c_int {
    let check = unsafe { magic_getflags(ms) } & CHECK != 0;
    let original = unsafe { CStr::from_ptr(input) }.to_bytes();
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
    let mut cursor = unsafe { input.add(consumed) };
    if kind == 0 {
        if check {
            unsafe { file_magwarn!(c"type `%s' invalid".as_ptr(), cursor) };
        }
        return -1;
    }
    if kind == 45 && rule.level != 0 {
        if check {
            unsafe {
                file_magwarn!(
                    c"`name%s' entries can only be declared at top level".as_ptr(),
                    cursor,
                );
            }
        }
        return -1;
    }
    rule.kind = kind;
    if unsigned {
        rule.flags |= 0x08;
    }
    cursor = unsafe { parse_modifiers(ms, rule, cursor, type_start) };
    if cursor.is_null() {
        return -1;
    }
    let token = skip_space(unsafe { CStr::from_ptr(cursor) }.to_bytes());
    let next = token.get(1).copied().unwrap_or(0);
    let (relation, len) = match token.first().copied() {
        Some(op @ (b'>' | b'<')) if check && next == b'=' => {
            unsafe { file_magwarn!(c"%c= not supported".as_ptr(), c_int::from(op)) };
            return -1;
        }
        Some(op @ (b'>' | b'<' | b'&' | b'^' | b'=')) => (op, 1 + usize::from(next == b'=')),
        Some(b'!') => (b'!', 1),
        Some(b'x') if next == 0 || is_magic_space(next) => (b'x', 1),
        _ => (b'=', 0),
    };
    rule.relation = relation;
    cursor = unsafe { token.as_ptr().cast::<c_char>().add(len) };
    if relation != b'x' {
        // The source table places leid3 before beid3 despite their numeric IDs.
        let type_index = match kind {
            39 => 40,
            40 => 39,
            _ => kind,
        };
        cursor = unsafe {
            parse_value(
                ms,
                rule,
                cursor,
                RULE_TYPES[usize::from(type_index)].0.as_ptr(),
            )
        };
        if cursor.is_null() {
            return -1;
        }
    }

    let mut description = skip_space(unsafe { CStr::from_ptr(cursor) }.to_bytes());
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
        let bytes = unsafe { CStr::from_ptr(path) }.to_bytes();
        let len = bytes.len().min(max - 1);
        rule.description[1..1 + len].copy_from_slice(&bytes[..len]);
    }
    if check && description.len() >= max {
        unsafe {
            file_magwarn!(
                c"description `%s' truncated".as_ptr(),
                rule.description.as_ptr(),
            )
        };
    }
    0
}

unsafe fn parse_strength(ms: *mut magic_set, rule: &mut Rule, line: &CStr) -> bool {
    if rule.factor_op != 0 {
        unsafe {
            file_magwarn!(
                c"Current entry already has a strength type: %c %d".as_ptr(),
                c_int::from(rule.factor_op),
                c_int::from(rule.factor),
            );
        }
        return false;
    }
    if rule.kind == 45 {
        let mut text = [0; 512];
        let value = &rule.operands[8..];
        unsafe {
            let name = super::format::file_printable(
                ms,
                text.as_mut_ptr(),
                text.len(),
                value.as_ptr(),
                value.len(),
            );
            file_magwarn!(
                c"%s: Strength setting is not supported in \"name\" magic entries".as_ptr(),
                name,
            );
        }
        return false;
    }
    let mut number = skip_space(line.to_bytes());
    let op = number.first().copied().unwrap_or(0);
    if matches!(op, b'+' | b'-' | b'*' | b'/') {
        number = skip_space(&number[1..]);
    } else if op != 0 {
        unsafe { file_magwarn!(c"Unknown factor op `%c'".as_ptr(), c_int::from(op)) };
        return false;
    }
    // A suffix of the C string shares its terminator even when empty.
    let start = number.as_ptr().cast::<c_char>();
    let mut end = ptr::null_mut();
    let factor = unsafe { libc::strtoul(start, &mut end, 0) };
    if factor > 255 {
        unsafe { file_magwarn!(c"Too large factor `%lu'".as_ptr(), factor) };
    } else if unsafe { *end != 0 && libc::isspace(c_int::from(*end as u8)) == 0 } {
        unsafe { file_magwarn!(c"Bad factor `%s'".as_ptr(), start) };
    } else if factor == 0 && op == b'/' {
        unsafe {
            file_magwarn!(
                c"Cannot have factor op `%c' and factor %u".as_ptr(),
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

unsafe fn parse_annotation(
    ms: *mut magic_set,
    entry: &mut TextEntry,
    index: usize,
    line: &CStr,
    len: usize,
) -> bool {
    if index == 3 {
        return unsafe { parse_strength(ms, &mut *entry.rules, line) };
    }
    let rule = unsafe { &mut *entry.rules.add(entry.count.saturating_sub(1) as usize) };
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
        unsafe {
            file_magwarn!(
                c"Current entry already has a %s type `%.*s', new type `%s'".as_ptr(),
                name.as_ptr(),
                old_len as c_int,
                field.as_ptr().cast::<c_char>(),
                line.as_ptr(),
            );
        }
        return false;
    }
    if rule.description[0] == 0 {
        unsafe {
            file_magwarn!(
                c"Current entry does not yet have a description for adding a %s type".as_ptr(),
                name.as_ptr(),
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
            if unsafe { magic_getflags(ms) } & 0x40 != 0 {
                unsafe {
                    file_magwarn!(
                        c"%s type `%s' truncated %zu".as_ptr(),
                        name.as_ptr(),
                        line.as_ptr(),
                        copied,
                    )
                };
            }
        } else if unsafe { libc::isspace(c_int::from(next)) } == 0 && !good(next) {
            unsafe {
                file_magwarn!(
                    c"%s type `%s' has bad char '%c'".as_ptr(),
                    name.as_ptr(),
                    line.as_ptr(),
                    c_int::from(next),
                )
            };
        }
    }
    if terminate && copied < field.len() {
        field[copied] = 0;
    }
    if copied == 0 {
        unsafe { file_magerror!(ms, c"Bad magic entry '%s'".as_ptr(), line.as_ptr()) };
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

unsafe fn check_description_format(rule: &Rule) -> bool {
    let desc = unsafe { CStr::from_ptr(rule.description.as_ptr().cast()) };
    let Some(start) = desc.to_bytes().iter().position(|&byte| byte == b'%') else {
        return true;
    };
    let (name, format) = RULE_TYPES[usize::from(rule.kind)];
    let spec = &desc.to_bytes()[start + 1..];
    unsafe {
        if matches!(format, DescriptionFormat::None) {
            file_magwarn!(
                c"No format string for `%s' with description `%s'".as_ptr(),
                desc.as_ptr(),
                name.as_ptr(),
            );
        } else if let Err(reason) = check_conversion(spec, rule.kind, format) {
            file_magwarn!(
                c"Printf format is %s for type `%s' in description `%s'".as_ptr(),
                reason.as_ptr(),
                name.as_ptr(),
                desc.as_ptr(),
            );
        } else if spec.contains(&b'%') {
            file_magwarn!(
                c"Too many format strings (should have at most one) for `%s' with description `%s'"
                    .as_ptr(),
                name.as_ptr(),
                desc.as_ptr(),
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

unsafe fn parse_rule(
    ms: *mut magic_set,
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
    if level == 0 && !entry.rules.is_null() {
        return 1;
    }
    if level != 0 {
        if entry.rules.is_null() {
            unsafe { file_magerror!(ms, c"No current entry for continuation".as_ptr()) };
            return -1;
        }
        let Some(previous) = entry.count.checked_sub(1) else {
            unsafe { file_magerror!(ms, c"Continuations present with 0 count".as_ptr()) };
            return -1;
        };
        let previous_level = unsafe { (*entry.rules.add(previous as usize)).level };
        if level > usize::from(previous_level) + 1 {
            unsafe {
                file_magwarn!(
                    c"New continuation level %u is more than one larger than current level %u"
                        .as_ptr(),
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
        let rules = unsafe { libc::realloc(entry.rules.cast(), size) }.cast::<Rule>();
        if rules.is_null() {
            unsafe { file_oomem(ms, size) };
            return -1;
        }
        entry.rules = rules;
        entry.capacity = capacity as u32;
    }
    let rule = unsafe { entry.rules.add(entry.count as usize) };
    entry.count += 1;
    unsafe { rule.write_bytes(0, 1) };
    let rule = unsafe { &mut *rule };
    rule.level = level as u16;
    rule.line = newline_count as u32;

    let mut end = ptr::null_mut();
    let cursor = unsafe { parse_offset(ms, rule, line.as_ptr().add(level), &mut end) };
    if cursor.is_null() {
        return -1;
    }
    let input = skip_space(unsafe { CStr::from_ptr(cursor) }.to_bytes());
    let (condition, body) = match conditions.parse(level, input) {
        Ok(parsed) => parsed,
        Err(name) => {
            if unsafe { magic_getflags(ms) } & CHECK != 0 {
                unsafe { file_magwarn!(c"syntax error: `%s'".as_ptr(), name.as_ptr()) };
            }
            return -1;
        }
    };
    rule.conditional = condition;
    if unsafe {
        parse_rule_body(
            ms,
            rule,
            body.as_ptr().cast(),
            path.as_ptr(),
            c_int::from(*end),
        )
    } == -1
    {
        return -1;
    }
    if unsafe { magic_getflags(ms) } & CHECK != 0 && !unsafe { check_description_format(rule) } {
        return -1;
    }
    0
}

unsafe fn parse_text_file(
    ms: *mut magic_set,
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
                unsafe {
                    file_error!(
                        ms,
                        errno,
                        c"cannot read magic file `%s'".as_ptr(),
                        path.as_ptr(),
                    )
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
        unsafe {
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
                    unsafe {
                        file_error!(
                            ms,
                            0,
                            c"Unknown !: entry `%s'".as_ptr(),
                            line.as_ptr().cast::<c_char>(),
                        )
                    };
                    success = false;
                    continue;
                };
                if entry.rules.is_null() {
                    unsafe {
                        file_error!(
                            ms,
                            0,
                            c"No current entry for :!%s type".as_ptr(),
                            name.as_ptr(),
                        )
                    };
                    success = false;
                    continue;
                }
                let start = 2 + name.to_bytes().len();
                success &= unsafe {
                    let args = CStr::from_ptr(line.as_ptr().add(start).cast());
                    parse_annotation(ms, &mut entry, index, args, len - start)
                };
            }
            _ => loop {
                match unsafe {
                    parse_rule(
                        ms,
                        &mut entry,
                        conditions,
                        path,
                        CStr::from_ptr(line.as_ptr().cast()),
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
    unsafe { (*ms).line = chunk as usize };
    if !entry.rules.is_null() {
        success &= add_entry(ms, &mut entry, sets);
    }
    success
}

unsafe fn visit_text_files(
    ms: *mut magic_set,
    path: &CStr,
    sets: &mut [Vec<TextEntry>; 2],
) -> bool {
    let mut conditions = RuleConditions::default();
    let bytes = path.to_bytes();
    let directory = Path::new(std::ffi::OsStr::from_bytes(bytes));
    if !directory.is_dir() {
        return unsafe { parse_text_file(ms, path, sets, &mut conditions) };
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
            success &= unsafe { parse_text_file(ms, &candidate, sets, &mut conditions) };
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

pub(super) fn rule_strength(rule: &Rule) -> usize {
    const MULTIPLIER: usize = 10;
    let length = usize::from(rule.value_len);
    let weight = |len: usize| len * (MULTIPLIER / len.max(1)).max(1);
    let mut strength = if rule.kind == 3 {
        if rule.factor_op != 0 {
            unsafe {
                file_magwarn!(
                    c"Unsupported factor_op in default %d".as_ptr(),
                    c_int::from(rule.factor_op),
                )
            };
        }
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

fn add_entry(ms: *mut magic_set, entry: &mut TextEntry, sets: &mut [Vec<TextEntry>; 2]) -> bool {
    let set = usize::from(unsafe { (*entry.rules).kind } == 45);
    if sets[set].try_reserve(1).is_err() {
        unsafe { file_oomem(ms, size_of::<TextEntry>()) };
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

unsafe fn classify_entries(ms: *mut magic_set, entries: &mut [TextEntry]) {
    let debug = unsafe { magic_getflags(ms) } & 1 != 0;
    let mut root = ptr::null_mut::<Rule>();
    for entry in entries {
        if root.is_null() || unsafe { (*entry.rules).level } == 0 {
            root = entry.rules;
        }
        let root_rule = unsafe { &*root };
        let flags = root_rule.flags;
        let modifiers = u32::from_ne_bytes(root_rule.operands[4..8].try_into().unwrap());
        let added = test_kind_flags(flags, modifiers, unsafe { &*entry.rules });
        unsafe { (*root).flags |= added };
        if debug {
            use std::io::Write;
            let rule = unsafe { &*entry.rules };
            let mime = unsafe { CStr::from_ptr(rule.mime.as_ptr().cast()) }.to_bytes();
            let desc = unsafe { CStr::from_ptr(rule.description.as_ptr().cast()) }.to_bytes();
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

fn compare_rule_records(left: &Rule, right: &Rule) -> std::cmp::Ordering {
    // Rule has the 432-byte compiled record layout with no padding.
    // libmagic compares all bytes in host order except the source line.
    let bytes = |rule: &Rule| rule as *const Rule as *const u8;
    let left = unsafe { std::slice::from_raw_parts(bytes(left), RECORD_SIZE) };
    let right = unsafe { std::slice::from_raw_parts(bytes(right), RECORD_SIZE) };
    let line = std::mem::offset_of!(Rule, line);
    left[..line]
        .cmp(&right[..line])
        .then_with(|| left[line + 4..].cmp(&right[line + 4..]))
}

unsafe extern "C" fn compare_entries(left: *const c_void, right: *const c_void) -> c_int {
    let left = unsafe { &*(*left.cast::<TextEntry>()).rules };
    let right = unsafe { &*(*right.cast::<TextEntry>()).rules };
    rule_strength(right)
        .cmp(&rule_strength(left))
        .then_with(|| compare_rule_records(right, left)) as c_int
}

unsafe fn load_text_database(ms: *mut magic_set, path: &CStr) -> Option<MagicMap> {
    let flags = unsafe { magic_getflags(ms) };
    if flags & CHECK != 0 {
        unsafe { file_magwarn!(c"using regular magic file \x60%s'".as_ptr(), path.as_ptr(),) };
    }
    unsafe { super::magic_setflags(ms, flags | CHECK) };
    let mut sets = [Vec::new(), Vec::new()];
    let success = unsafe { visit_text_files(ms, path, &mut sets) };
    if !success {
        return None;
    }
    let mut map = MagicMap {
        data: ptr::null_mut(),
        allocation_type: 1,
        rules: [ptr::null_mut(); 2],
        counts: [0; 2],
    };
    for (index, entries) in sets.iter_mut().enumerate() {
        if entries.is_empty() {
            continue;
        }
        unsafe { classify_entries(ms, entries) };
        // PHP uses the host's qsort. Equal roots may have distinct continuations.
        unsafe {
            libc::qsort(
                entries.as_mut_ptr().cast(),
                entries.len(),
                size_of::<TextEntry>(),
                Some(compare_entries),
            );
        }
        if let Some(default) = entries
            .iter()
            .position(|entry| unsafe { (*entry.rules).level == 0 && (*entry.rules).kind == 3 })
        {
            if let Some(next) = entries[default + 1..]
                .iter()
                .find(|entry| unsafe { (*entry.rules).level == 0 })
            {
                unsafe {
                    (*ms).line = (*next.rules).line as usize;
                    file_magwarn!(c"level 0 \"default\" did not sort last".as_ptr());
                }
            }
        }
        let count = entries
            .iter()
            .try_fold(0u32, |total, entry| total.checked_add(entry.count))?;
        let size = count as usize * RECORD_SIZE;
        let Some(allocation) = Allocation::new(size) else {
            unsafe { file_oomem(ms, size) };
            return None;
        };
        let rules = allocation.release().cast::<Rule>();
        let mut offset = 0;
        for entry in entries {
            let count = entry.count as usize;
            unsafe { ptr::copy_nonoverlapping(entry.rules, rules.add(offset), count) };
            offset += count;
        }
        map.rules[index] = rules;
        map.counts[index] = count;
    }
    Some(map)
}

fn load_file(ms: *mut magic_set, path: &CStr, name: *const c_char) -> Option<(Allocation, usize)> {
    let mut file = File::open(Path::new(std::ffi::OsStr::from_bytes(path.to_bytes()))).ok()?;
    let metadata = match file.metadata() {
        Ok(metadata) => metadata,
        Err(error) => {
            unsafe {
                file_error!(
                    ms,
                    error.raw_os_error().unwrap_or(0),
                    c"cannot stat `%s'".as_ptr(),
                    name,
                )
            };
            return None;
        }
    };
    let len = metadata.len();
    if len < 8 || len > isize::MAX as u64 {
        let size = if len < 8 { c"small" } else { c"large" };
        unsafe { file_error!(ms, 0, c"file `%s' is too %s".as_ptr(), name, size.as_ptr()) };
        return None;
    }
    let len = len as usize;
    let allocation = Allocation::new(len)?;
    let data = unsafe { std::slice::from_raw_parts_mut(allocation.0.as_ptr(), len) };
    match file.read(data) {
        Ok(read) if read == len => Some((allocation, len)),
        result => {
            if let Err(error) = result {
                let errno = error.raw_os_error().unwrap_or(libc::EIO);
                unsafe {
                    let bytes = super::output::render!(
                        c"Read of 8192 bytes failed with errno=%d %s".as_ptr(),
                        errno,
                        libc::strerror(errno),
                    );
                    super::capture_diagnostic(8, &bytes);
                }
            }
            unsafe { file_badread(ms) };
            None
        }
    }
}

fn report_header_error(ms: *mut magic_set, name: *const c_char, len: usize, error: HeaderError) {
    unsafe {
        match error {
            HeaderError::Magic => file_error!(ms, 0, c"bad magic in `%s'".as_ptr(), name),
            HeaderError::Version(version) => file_error!(
                ms,
                0,
                c"File %d supports only version %d magic files. `%s' is version %d".as_ptr(),
                546 as c_int,
                VERSION as c_int,
                name,
                version as c_int,
            ),
            HeaderError::Size => file_error!(
                ms,
                0,
                c"Size of `%s' %llu is not a multiple of %zu".as_ptr(),
                name,
                len as c_ulonglong,
                RECORD_SIZE,
            ),
            HeaderError::Count(total) => file_error!(
                ms,
                0,
                c"Inconsistent entries in `%s' %u != %llu".as_ptr(),
                name,
                (len / RECORD_SIZE) as u32,
                total as c_ulonglong,
            ),
        }
    }
}

/// The caller supplies either a live path or the static, aligned embedded database.
unsafe fn map_database(
    ms: *mut magic_set,
    path: *const c_char,
    name: *const c_char,
) -> Option<MagicMap> {
    let embedded = path.is_null();
    let (mut owned, data, len) = if embedded {
        (
            None,
            EMBEDDED_DATABASE.0.as_ptr(),
            EMBEDDED_DATABASE.0.len(),
        )
    } else {
        let Some((file, len)) = load_file(ms, unsafe { CStr::from_ptr(path) }, name) else {
            return None;
        };
        let data = file.0.as_ptr();
        (Some(file), data.cast_const(), len)
    };
    let bytes = unsafe { std::slice::from_raw_parts(data, len) };
    let (swap, counts) = match decode_header(bytes, embedded) {
        Ok(header) => header,
        Err(error) => {
            report_header_error(ms, name, len, error);
            return None;
        }
    };
    if swap || !data.cast::<Rule>().is_aligned() {
        if owned.is_none() {
            let Some(copy) = Allocation::new(len) else {
                return None;
            };
            unsafe { ptr::copy_nonoverlapping(data, copy.0.as_ptr(), len) };
            owned = Some(copy);
        }
    }
    if swap {
        let count = counts[0] as usize + counts[1] as usize;
        let Some(allocation) = &owned else {
            return None;
        };
        let rules = unsafe {
            std::slice::from_raw_parts_mut(
                allocation.0.as_ptr().add(RECORD_SIZE),
                count * RECORD_SIZE,
            )
        };
        swap_records(rules);
    }

    let allocation_type = c_int::from(owned.is_some());
    let data = owned.map_or(data.cast_mut(), Allocation::release);
    let rules = unsafe { data.cast::<Rule>().add(1) };
    Some(MagicMap {
        data,
        allocation_type,
        rules: [rules, unsafe { rules.add(counts[0] as usize) }],
        counts,
    })
}

/// # Safety
/// The input must point to `len` readable bytes.
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn php_rs_magic_decode_varint(
    input: *const u8,
    len: usize,
    little_endian: c_int,
) -> u64 {
    if input.is_null() || len == 0 {
        return 0;
    }
    let bytes = unsafe { std::slice::from_raw_parts(input, len) };
    let continuation = bytes.iter().take_while(|&&byte| byte & 0x80 != 0).count();
    if little_endian != 0 {
        let end = (continuation + 1).min(bytes.len());
        // The magic rule printer shifts after each digit, including the last.
        bytes[..end]
            .iter()
            .rev()
            .fold(0, |value, byte| (value | u64::from(byte & 0x7f)) << 7)
    } else {
        let prefix = bytes[..continuation]
            .iter()
            .fold(0, |value, byte| (value | u64::from(byte & 0x7f)) << 7);
        prefix
            | bytes
                .get(continuation)
                .map_or(0, |byte| u64::from(byte & 0x7f))
    }
}

pub(super) fn pstring_width(length_flag: u32) -> usize {
    match length_flag {
        0x080 => 1,
        0x100 | 0x200 => 2,
        0x400 | 0x800 => 4,
        _ => 0,
    }
}

pub(super) unsafe fn checked_pstring_width(ms: *mut magic_set, flags: u32) -> usize {
    let length_flag = flags & PASCAL_LENGTH;
    let width = pstring_width(length_flag);
    if width == 0 {
        unsafe {
            file_error!(
                ms,
                0,
                c"corrupt magic file (bad pascal string length %d)".as_ptr(),
                length_flag as c_int,
            )
        };
    }
    width
}

fn unpack_pstring(bytes: &mut [u8; 128], length_flag: u32, includes_prefix: bool) -> c_int {
    let len = bytes.len();
    let width = pstring_width(length_flag);
    let length = match &bytes[..width] {
        [byte] => usize::from(*byte),
        [a, b] if length_flag == 0x100 => usize::from(u16::from_be_bytes([*a, *b])),
        [a, b] => usize::from(u16::from_le_bytes([*a, *b])),
        [a, b, c, d] if length_flag == 0x400 => u32::from_be_bytes([*a, *b, *c, *d]) as usize,
        [a, b, c, d] => u32::from_le_bytes([*a, *b, *c, *d]) as usize,
        _ => return 0,
    };
    let length = if includes_prefix {
        length.wrapping_sub(width)
    } else {
        length
    };
    if length == usize::MAX {
        return 0;
    }
    let copied = length.min(len - width);
    bytes.copy_within(width..width + copied, 0);
    bytes[copied] = 0;
    1
}

pub(super) fn copy_string16(input: &[u8], output: &mut [u8; 128], big_endian: bool) {
    let low_byte_index = usize::from(big_endian);
    let high_byte_index = 1 - low_byte_index;
    let capacity = output.len() - 1;
    let mut copied = 0;
    // Magic string16 compares the low byte of each code unit. A nonzero
    // high byte prevents a zero low byte from terminating the string.
    for pair in input.chunks(2).take(capacity) {
        let Some(&low) = pair.get(low_byte_index) else {
            break;
        };
        let high = pair.get(high_byte_index).copied().unwrap_or_default();
        output[copied] = if low == 0 && high != 0 { b' ' } else { low };
        copied += 1;
    }
    output[copied] = 0;
    output[capacity] = 0;
}

fn integer_mask(mut result: u64, mask: u64, op: u8, width_mask: u64) -> Option<u64> {
    if mask != 0 {
        let operand = mask & width_mask;
        result = match op & 7 {
            0 => result & operand,
            1 => result | operand,
            2 => result ^ operand,
            3 => result.wrapping_add(operand),
            4 => result.wrapping_sub(operand),
            5 => result.wrapping_mul(operand),
            6 if operand != 0 => result / operand,
            7 if operand != 0 => result % operand,
            _ => return None,
        };
    }
    if op & 0x40 != 0 {
        result = !result;
    }
    Some(result & width_mask)
}

macro_rules! float_mask {
    ($name:ident, $float:ty) => {
        fn $name(value: $float, mask: u64, op: u8) -> $float {
            if mask == 0 {
                return value;
            }
            let operand = mask as $float;
            match op & 7 {
                3 => value + operand,
                4 => value - operand,
                5 => value * operand,
                6 => value / operand,
                _ => value,
            }
        }
    };
}

float_mask!(mask_float, f32);
float_mask!(mask_double, f64);

#[unsafe(no_mangle)]
pub(super) extern "C" fn php_rs_magic_flip_type(kind: u8, flip: c_int) -> u8 {
    if flip == 0 {
        return kind;
    }
    match kind {
        7 => 10,
        10 => 7,
        8 | 9 => kind + 3,
        11 | 12 => kind - 3,
        15 | 25 | 28 | 31 | 34 | 37 | 43 => kind + 1,
        16 | 26 | 29 | 32 | 35 | 38 | 44 => kind - 1,
        _ => kind,
    }
}

#[derive(Clone, Copy)]
enum Endian {
    Native,
    Little,
    Big,
    Middle,
}

fn read_operand(bytes: &[u8; 128], width: usize, endian: Endian) -> u64 {
    let bytes = &bytes[..width];
    match endian {
        Endian::Native if cfg!(target_endian = "little") => {
            read_ordered(bytes.iter().rev().copied())
        }
        Endian::Little => read_ordered(bytes.iter().rev().copied()),
        Endian::Native | Endian::Big => read_ordered(bytes.iter().copied()),
        Endian::Middle => read_ordered([bytes[1], bytes[0], bytes[3], bytes[2]]),
    }
}

fn read_ordered(bytes: impl IntoIterator<Item = u8>) -> u64 {
    bytes
        .into_iter()
        .fold(0, |number, byte| (number << 8) | u64::from(byte))
}

/// # Safety
/// Value must point to an initialized, writable 128-byte operand.
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn php_rs_magic_convert(
    value: *mut [u8; 128],
    kind: u8,
    mask: u64,
    flags: u32,
    op: u8,
    flip: c_int,
) -> c_int {
    let value = unsafe { &mut *value };
    let kind = php_rs_magic_flip_type(kind, flip);
    use Endian::{Big, Little, Middle, Native};
    let (width, endian) = match kind {
        1 => (1, Native),
        // The DOS variants use the host-order operand in PHP's evaluator.
        2 | 53..=58 => (2, Native),
        7 => (2, Big),
        10 => (2, Little),
        4 | 6 | 14 | 33 => (4, Native),
        8 | 9 | 15 | 34 => (4, Big),
        11 | 12 | 16 | 35 => (4, Little),
        21..=23 => (4, Middle),
        24 | 27 | 30 | 36 | 42 | 50 => (8, Native),
        26 | 29 | 32 | 37 | 44 => (8, Big),
        25 | 28 | 31 | 38 | 43 => (8, Little),
        5 | 18 | 19 | 59 => {
            value[127] = 0;
            return 1;
        }
        13 => {
            let length_flag = flags & 0xf80;
            if pstring_width(length_flag) == 0 {
                return -2;
            }
            return unpack_pstring(value, length_flag, flags & 0x1000 != 0);
        }
        3 | 17 | 20 | 45..=49 => return 1,
        _ => return -3,
    };

    let raw = read_operand(value, width, endian);
    let converted = match kind {
        33..=35 => u64::from(mask_float(f32::from_bits(raw as u32), mask, op).to_bits()),
        36..=38 => mask_double(f64::from_bits(raw), mask, op).to_bits(),
        _ => {
            let width_mask = u64::MAX >> (64 - width * 8);
            let Some(result) = integer_mask(raw, mask, op, width_mask) else {
                return -1;
            };
            result
        }
    };
    let native = converted.to_ne_bytes();
    let start = if cfg!(target_endian = "little") {
        0
    } else {
        8 - width
    };
    value[..width].copy_from_slice(&native[start..start + width]);
    1
}
