//! Compiled magic database decoding and rule value conversion.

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

// Layout shared with the custom text parser in apprentice.c.
#[repr(C)]
struct MagicMap {
    data: *mut u8,
    len: usize,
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

#[unsafe(no_mangle)]
unsafe extern "C" fn php_rs_magic_free_text_map(map: *mut MagicMap) {
    if !map.is_null() {
        unsafe {
            map.drop_in_place();
            libc::free(map.cast());
        }
    }
}

struct RuleMaps(Vec<MagicMap>);

#[unsafe(no_mangle)]
unsafe extern "C" fn php_rs_magic_clear_database(ms: *mut magic_set) {
    let slot = unsafe { php_rs_magic_database_slot(ms) };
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
    let maps = unsafe { (*php_rs_magic_database_slot(ms)).cast::<RuleMaps>() };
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

unsafe extern "C" {
    fn file_error(ms: *mut magic_set, error: c_int, format: *const c_char, ...);
    fn file_badread(ms: *mut magic_set);
    fn php_error_docref(docref: *const c_char, kind: c_int, format: *const c_char, ...);
}

unsafe extern "C" {
    fn php_rs_magic_reset_database(ms: *mut magic_set);
    fn php_rs_magic_database_slot(ms: *mut magic_set) -> *mut *mut c_void;
    fn php_rs_magic_embedded_database(len: *mut usize) -> *const u8;
    fn php_rs_magic_load_text(ms: *mut magic_set, path: *const c_char) -> *mut MagicMap;
    fn file_oomem(ms: *mut magic_set, size: usize);
    fn php_rs_magic_database_mime_only(ms: *mut magic_set);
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
    let mut len = 0;
    let embedded = unsafe { php_rs_magic_embedded_database(&mut len) };
    let map = match unsafe { map_database(ms, path, name, embedded, len) } {
        Some(map) => map,
        None if path.is_null() => return -1,
        None => {
            let raw = unsafe { php_rs_magic_load_text(ms, path) };
            if raw.is_null() {
                return -1;
            }
            let map = unsafe { raw.read() };
            unsafe { libc::free(raw.cast()) };
            map
        }
    };
    let slot = unsafe { php_rs_magic_database_slot(ms) };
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
            unsafe { php_rs_magic_database_mime_only(ms) };
            return unsafe { load_one(ms, path.as_ptr(), mime.as_ptr()) };
        }
    }
    if bytes.windows(5).any(|part| part == b".mime") {
        unsafe { php_rs_magic_database_mime_only(ms) };
    }
    let name = database_name(bytes, b".mgc");
    unsafe { load_one(ms, path.as_ptr(), name.as_ptr()) }
}

pub(super) unsafe fn load(ms: *mut magic_set, paths: *const c_char) -> c_int {
    if ms.is_null() {
        return -1;
    }
    unsafe { php_rs_magic_reset_database(ms) };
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
        php_rs_magic_clear_database(ms);
        file_error(ms, 0, c"could not find any valid magic files!".as_ptr());
    }
    -1
}

// The remaining C grammar initializes and fills these entry records.
#[repr(C)]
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

unsafe extern "C" {
    fn php_rs_magic_parse_rule(
        ms: *mut magic_set,
        entry: *mut TextEntry,
        path: *const c_char,
        line: *const c_char,
        newline_count: usize,
        action: c_int,
    ) -> c_int;
    fn file_magwarn(ms: *mut magic_set, format: *const c_char, ...);
    fn file_magerror(ms: *mut magic_set, format: *const c_char, ...);
    fn php_rs_magic_add_entry(
        ms: *mut magic_set,
        entry: *mut TextEntry,
        sets: *mut c_void,
    ) -> c_int;
    fn php_rs_magic_text_location(ms: *mut magic_set, path: *const c_char, line: u32) -> c_int;
}

const DIRECTIVES: [&CStr; 4] = [c"mime", c"apple", c"ext", c"strength"];

unsafe extern "C" {
    fn file_signextend(ms: *mut magic_set, rule: *const Rule, value: u64) -> u64;
    fn file_parse_guid(input: *const c_char, value: *mut u64) -> c_int;
    fn php_rs_magic_numeric_width(kind: c_int) -> usize;
}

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
                        file_magwarn(
                            ms,
                            c"coding error: m->type=%d\n".as_ptr(),
                            c_int::from(kind),
                        )
                    };
                    return false;
                }
            }
        };
    unsafe { file_magwarn(ms, c"%s".as_ptr(), warning.as_ptr()) };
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
                unsafe { file_magwarn(ms, c"multiple ranges".as_ptr()) };
            }
            have_range = true;
            let mut end = ptr::null_mut();
            *range = unsafe { libc::strtoul(cursor, &mut end, 0) } as u32;
            if *range == 0 {
                unsafe { file_magwarn(ms, c"zero range".as_ptr()) };
            }
            cursor = end;
        } else {
            let bit = match (kind, byte) {
                (41, b'r') => 0,
                (41, _) => {
                    if check {
                        unsafe {
                            file_magwarn(
                                ms,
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
                            file_magwarn(
                                ms,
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

#[unsafe(no_mangle)]
unsafe extern "C" fn php_rs_magic_parse_offset(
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
            unsafe { file_magwarn(ms, c"relative offset at level 0".as_ptr()) };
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
            unsafe { file_magwarn(ms, c"offset `%s' invalid".as_ptr(), cursor) };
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
                        file_magwarn(
                            ms,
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
                unsafe { file_magwarn(ms, c"in_offset `%s' invalid".as_ptr(), cursor) };
            }
            return ptr::null();
        }
        cursor = unsafe { end.read() };
    }
    if unsafe { cursor.read() as u8 != b')' || (nested && cursor.add(1).read() as u8 != b')') } {
        if check {
            unsafe { file_magwarn(ms, c"missing ')' in indirect offset".as_ptr()) };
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

#[unsafe(no_mangle)]
unsafe extern "C" fn php_rs_magic_parse_modifiers(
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
            unsafe { file_magwarn(ms, c"'~' invalid for string types".as_ptr()) };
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
        let mask = unsafe { file_signextend(ms, rule, value) };
        rule.operands[..8].copy_from_slice(&mask.to_ne_bytes());
        return unsafe { skip_numeric_suffix(end) };
    }
    if byte != b'/' {
        if check {
            unsafe { file_magwarn(ms, c"invalid string/indirect op: `%c'".as_ptr(), type_start) };
        }
        return ptr::null();
    }
    let next = unsafe { parse_string_modifiers(ms, rule.kind, cursor, &mut flags, &mut range) };
    rule.operands[..4].copy_from_slice(&range.to_ne_bytes());
    rule.operands[4..8].copy_from_slice(&flags.to_ne_bytes());
    next
}

// The input is a NUL-terminated token and the rule is writable parser state.
#[unsafe(no_mangle)]
unsafe extern "C" fn php_rs_magic_parse_value(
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
                    file_magwarn(
                        ms,
                        c"cannot get string from `%s'".as_ptr(),
                        pattern.as_ptr(),
                    )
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
        let mut guid = [0u64; 2];
        if unsafe { file_parse_guid(input, guid.as_mut_ptr()) } < 0
            || unsafe { CStr::from_ptr(input) }.to_bytes().len() < 36
        {
            return ptr::null();
        }
        rule.operands[8..16].copy_from_slice(&guid[0].to_ne_bytes());
        rule.operands[16..24].copy_from_slice(&guid[1].to_ne_bytes());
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
            let value = unsafe { file_signextend(ms, rule, raw) };
            rule.operands[8..16].copy_from_slice(&value.to_ne_bytes());
            if ptr::eq(input, end) {
                unsafe { file_magwarn(ms, c"Unparsable number `%s'".as_ptr(), input) };
                return ptr::null();
            }
            let width = unsafe { php_rs_magic_numeric_width(c_int::from(rule.kind)) };
            if !matches!(width, 1 | 2 | 4 | 8) {
                unsafe { file_magwarn(ms, c"Expected numeric type got `%s'".as_ptr(), type_name) };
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
                        file_magwarn(
                            ms,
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
            unsafe { file_error(ms, 0, c"string too long: `%s'".as_ptr(), input) };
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
        let width = php_rs_magic_pstring_length_size(flag);
        if width == 0 {
            unsafe {
                file_error(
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

fn skip_space(bytes: &[u8]) -> &[u8] {
    let start = bytes
        .iter()
        .position(|&byte| !matches!(byte, b' ' | b'\t'..=b'\r'))
        .unwrap_or(bytes.len());
    &bytes[start..]
}

unsafe fn parse_strength(ms: *mut magic_set, rule: &mut Rule, line: &CStr) -> bool {
    if rule.factor_op != 0 {
        unsafe {
            file_magwarn(
                ms,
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
            file_magwarn(
                ms,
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
        unsafe { file_magwarn(ms, c"Unknown factor op `%c'".as_ptr(), c_int::from(op)) };
        return false;
    }
    // A suffix of the C string shares its terminator even when empty.
    let start = number.as_ptr().cast::<c_char>();
    let mut end = ptr::null_mut();
    let factor = unsafe { libc::strtoul(start, &mut end, 0) };
    if factor > 255 {
        unsafe { file_magwarn(ms, c"Too large factor `%lu'".as_ptr(), factor) };
    } else if unsafe { *end != 0 && libc::isspace(c_int::from(*end as u8)) == 0 } {
        unsafe { file_magwarn(ms, c"Bad factor `%s'".as_ptr(), start) };
    } else if factor == 0 && op == b'/' {
        unsafe {
            file_magwarn(
                ms,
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
            file_magwarn(
                ms,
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
            file_magwarn(
                ms,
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
                    file_magwarn(
                        ms,
                        c"%s type `%s' truncated %zu".as_ptr(),
                        name.as_ptr(),
                        line.as_ptr(),
                        copied,
                    )
                };
            }
        } else if unsafe { libc::isspace(c_int::from(next)) } == 0 && !good(next) {
            unsafe {
                file_magwarn(
                    ms,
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
        unsafe { file_magerror(ms, c"Bad magic entry '%s'".as_ptr(), line.as_ptr()) };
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

unsafe fn parse_text_file(
    ms: *mut magic_set,
    action: c_int,
    path: &CStr,
    sets: *mut c_void,
    capacity: usize,
) -> bool {
    let name = Path::new(std::ffi::OsStr::from_bytes(path.to_bytes()));
    let file = match File::open(name) {
        Ok(file) => file,
        Err(error) => {
            let errno = error.raw_os_error().unwrap_or(libc::EIO);
            if errno != libc::ENOENT {
                unsafe {
                    file_error(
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
    let mut line = vec![0u8; capacity];
    let mut entry = TextEntry {
        rules: ptr::null_mut(),
        count: 0,
        capacity: 0,
    };
    let mut newline_count = 0;
    let mut chunk = 1u32;
    let mut success = true;
    while let Some(len) = read_text_line(&mut source, &mut line) {
        if unsafe { php_rs_magic_text_location(ms, path.as_ptr(), chunk) } == 0 {
            break;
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
                        file_error(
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
                        file_error(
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
                    php_rs_magic_parse_rule(
                        ms,
                        &mut entry,
                        path.as_ptr(),
                        line.as_ptr().cast(),
                        newline_count,
                        action,
                    )
                } {
                    0 => break,
                    1 if unsafe { php_rs_magic_add_entry(ms, &mut entry, sets) } == 0 => continue,
                    _ => {
                        success = false;
                        break;
                    }
                }
            },
        }
    }
    unsafe { php_rs_magic_text_location(ms, path.as_ptr(), chunk) };
    if !entry.rules.is_null() {
        success &= unsafe { php_rs_magic_add_entry(ms, &mut entry, sets) } == 0;
    }
    success
}

#[unsafe(no_mangle)]
unsafe extern "C" fn php_rs_magic_visit_text_files(
    ms: *mut magic_set,
    action: c_int,
    path: *const c_char,
    errors: *mut c_int,
    sets: *mut c_void,
    max_path: usize,
    line_capacity: usize,
) {
    let bytes = unsafe { CStr::from_ptr(path) }.to_bytes();
    let directory = Path::new(std::ffi::OsStr::from_bytes(bytes));
    if !directory.is_dir() {
        if !unsafe { parse_text_file(ms, action, CStr::from_ptr(path), sets, line_capacity) } {
            unsafe { *errors += 1 };
        }
        return;
    }
    let Ok(entries) = std::fs::read_dir(directory) else {
        unsafe { *errors += 1 };
        return;
    };
    let mut paths = Vec::new();
    for entry in entries.map_while(Result::ok) {
        let mut candidate = bytes.to_vec();
        candidate.push(b'/');
        candidate.extend_from_slice(entry.file_name().as_bytes());
        candidate.truncate(max_path - 1);
        if Path::new(std::ffi::OsStr::from_bytes(&candidate)).is_file() {
            paths.push(candidate);
        }
    }
    paths.sort_unstable();
    for path in paths {
        if let Ok(path) = CString::new(path) {
            if !unsafe { parse_text_file(ms, action, &path, sets, line_capacity) } {
                unsafe { *errors += 1 };
            }
        }
    }
}

fn load_file(ms: *mut magic_set, path: &CStr, name: *const c_char) -> Option<(Allocation, usize)> {
    let mut file = File::open(Path::new(std::ffi::OsStr::from_bytes(path.to_bytes()))).ok()?;
    let metadata = match file.metadata() {
        Ok(metadata) => metadata,
        Err(error) => {
            unsafe {
                file_error(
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
        unsafe { file_error(ms, 0, c"file `%s' is too %s".as_ptr(), name, size.as_ptr()) };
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
                    php_error_docref(
                        ptr::null(),
                        8,
                        c"Read of 8192 bytes failed with errno=%d %s".as_ptr(),
                        errno,
                        libc::strerror(errno),
                    );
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
            HeaderError::Magic => file_error(ms, 0, c"bad magic in `%s'".as_ptr(), name),
            HeaderError::Version(version) => file_error(
                ms,
                0,
                c"File %d supports only version %d magic files. `%s' is version %d".as_ptr(),
                546 as c_int,
                VERSION as c_int,
                name,
                version as c_int,
            ),
            HeaderError::Size => file_error(
                ms,
                0,
                c"Size of `%s' %llu is not a multiple of %zu".as_ptr(),
                name,
                len as c_ulonglong,
                RECORD_SIZE,
            ),
            HeaderError::Count(total) => file_error(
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
    embedded_data: *const u8,
    embedded_len: usize,
) -> Option<MagicMap> {
    let embedded = path.is_null();
    let (mut owned, data, len) = if embedded {
        (None, embedded_data, embedded_len)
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
        len: if embedded { 0 } else { len },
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

#[unsafe(no_mangle)]
pub(super) extern "C" fn php_rs_magic_pstring_length_size(length_flag: u32) -> usize {
    match length_flag {
        0x080 => 1,
        0x100 | 0x200 => 2,
        0x400 | 0x800 => 4,
        _ => 0,
    }
}

fn unpack_pstring(bytes: &mut [u8; 128], length_flag: u32, includes_prefix: bool) -> c_int {
    let len = bytes.len();
    let width = php_rs_magic_pstring_length_size(length_flag);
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
            if php_rs_magic_pstring_length_size(length_flag) == 0 {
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
