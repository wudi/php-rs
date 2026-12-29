//! ext/json: `json_encoder.c`, `json_scanner.re`, `json_parser.y`, `json.c`.

use crate::args::Arguments as CallArgs;
use crate::array::{ArrayHandle, BoxArray};
use std::ops::Deref;

use super::{arg, has_arg};
use crate::array::{ArraySnapshot, Key, ZArray};
use crate::byte_buffer::{ByteBuffer, ByteOutput};
use crate::object::ZObj;
use crate::vm::Vm;
use crate::vm::fmt;
use crate::vm::ops::{Num, is_numeric_str};
use crate::zval::{ZStr, Zval};

// ---- options / error codes (php_json.h) ---------------------------------------------------------

pub const OBJECT_AS_ARRAY: i64 = 1 << 0;
pub const BIGINT_AS_STRING: i64 = 1 << 1;

pub const HEX_TAG: i64 = 1 << 0;
pub const HEX_AMP: i64 = 1 << 1;
pub const HEX_APOS: i64 = 1 << 2;
pub const HEX_QUOT: i64 = 1 << 3;
pub const FORCE_OBJECT: i64 = 1 << 4;
pub const NUMERIC_CHECK: i64 = 1 << 5;
pub const UNESCAPED_SLASHES: i64 = 1 << 6;
pub const PRETTY_PRINT: i64 = 1 << 7;
pub const UNESCAPED_UNICODE: i64 = 1 << 8;
pub const PARTIAL_OUTPUT_ON_ERROR: i64 = 1 << 9;
pub const PRESERVE_ZERO_FRACTION: i64 = 1 << 10;
pub const UNESCAPED_LINE_TERMINATORS: i64 = 1 << 11;
pub const INVALID_UTF8_IGNORE: i64 = 1 << 20;
pub const INVALID_UTF8_SUBSTITUTE: i64 = 1 << 21;
pub const THROW_ON_ERROR: i64 = 1 << 22;

pub const ERROR_NONE: i64 = 0;
pub const ERROR_DEPTH: i64 = 1;
pub const ERROR_STATE_MISMATCH: i64 = 2;
pub const ERROR_CTRL_CHAR: i64 = 3;
pub const ERROR_SYNTAX: i64 = 4;
pub const ERROR_UTF8: i64 = 5;
pub const ERROR_RECURSION: i64 = 6;
pub const ERROR_INF_OR_NAN: i64 = 7;
pub const ERROR_UNSUPPORTED_TYPE: i64 = 8;
pub const ERROR_INVALID_PROPERTY_NAME: i64 = 9;
pub const ERROR_UTF16: i64 = 10;
pub const ERROR_NON_BACKED_ENUM: i64 = 11;

const DEFAULT_DEPTH: i64 = 512;

/// `php_json_get_error_msg`
pub fn error_msg(code: i64) -> &'static str {
    match code {
        ERROR_NONE => "No error",
        ERROR_DEPTH => "Maximum stack depth exceeded",
        ERROR_STATE_MISMATCH => "State mismatch (invalid or malformed JSON)",
        ERROR_CTRL_CHAR => "Control character error, possibly incorrectly encoded",
        ERROR_SYNTAX => "Syntax error",
        ERROR_UTF8 => "Malformed UTF-8 characters, possibly incorrectly encoded",
        ERROR_RECURSION => "Recursion detected",
        ERROR_INF_OR_NAN => "Inf and NaN cannot be JSON encoded",
        ERROR_UNSUPPORTED_TYPE => "Type is not supported",
        ERROR_INVALID_PROPERTY_NAME => "The decoded property name is invalid",
        ERROR_UTF16 => "Single unpaired UTF-16 surrogate in unicode escape",
        ERROR_NON_BACKED_ENUM => "Non-backed enums have no default serialization",
        _ => "Unknown error",
    }
}

fn throw_json_exception(vm: &mut Vm, code: i64) {
    let ex = vm.new_exception(b"JsonException", error_msg(code).as_bytes(), code);
    vm.throw(ex);
}

// ---- encoder ----------------------------------------------------------------------------------------

struct Encoder {
    depth: i32,
    max_depth: i32,
    error_code: i64,
}

const DIGITS: &[u8; 16] = b"0123456789abcdef";

fn pretty_char(buf: &mut impl ByteOutput, options: i64, c: u8) {
    if options & PRETTY_PRINT != 0 {
        buf.push(c);
    }
}

fn pretty_indent(buf: &mut impl ByteOutput, options: i64, enc: &Encoder) {
    if options & PRETTY_PRINT != 0 {
        for _ in 0..enc.depth.max(0) {
            buf.extend_from_slice(b"    ");
        }
    }
}

fn encode_double(vm: &Vm, buf: &mut impl ByteOutput, d: f64, options: i64) {
    let mut s = fmt::gcvt(d, vm.serialize_precision, 'e');
    if options & PRESERVE_ZERO_FRACTION != 0 && !s.contains('.') {
        s.push_str(".0");
    }
    buf.extend_from_slice(s.as_bytes());
}

/// `php_next_utf8_char`: (code point, bytes consumed, ok).
fn next_utf8_char(s: &[u8]) -> (u32, usize, bool) {
    let len = s.len();
    let lead = |c: u8| c < 0x80 || (0xc2..=0xf4).contains(&c);
    let trail = |c: u8| (0x80..=0xbf).contains(&c);
    let c = s[0];
    if c < 0x80 {
        return (c as u32, 1, true);
    }
    if c < 0xc2 {
        return (0, 1, false);
    }
    if c < 0xe0 {
        if len < 2 {
            return (0, 1, false);
        }
        if !trail(s[1]) {
            return (0, if lead(s[1]) { 1 } else { 2 }, false);
        }
        let ch = ((c as u32 & 0x1f) << 6) | (s[1] as u32 & 0x3f);
        if ch < 0x80 {
            return (0, 2, false);
        }
        return (ch, 2, true);
    }
    if c < 0xf0 {
        let avail = len;
        if avail < 3 || !trail(s[1]) || !trail(s[2]) {
            let adv = if avail < 2 || lead(s[1]) {
                1
            } else if avail < 3 || lead(s[2]) {
                2
            } else {
                3
            };
            return (0, adv, false);
        }
        let ch = ((c as u32 & 0x0f) << 12) | ((s[1] as u32 & 0x3f) << 6) | (s[2] as u32 & 0x3f);
        if ch < 0x800 || (0xd800..=0xdfff).contains(&ch) {
            return (0, 3, false);
        }
        return (ch, 3, true);
    }
    if c < 0xf5 {
        let avail = len;
        if avail < 4 || !trail(s[1]) || !trail(s[2]) || !trail(s[3]) {
            let adv = if avail < 2 || lead(s[1]) {
                1
            } else if avail < 3 || lead(s[2]) {
                2
            } else if avail < 4 || lead(s[3]) {
                3
            } else {
                4
            };
            return (0, adv, false);
        }
        let ch = ((c as u32 & 0x07) << 18)
            | ((s[1] as u32 & 0x3f) << 12)
            | ((s[2] as u32 & 0x3f) << 6)
            | (s[3] as u32 & 0x3f);
        if !(0x10000..=0x10ffff).contains(&ch) {
            return (0, 4, false);
        }
        return (ch, 4, true);
    }
    (0, 1, false)
}

// PHP's string header and terminator count toward the smart_str capacity.
const STRING_OVERHEAD: usize = 25;

#[derive(Default)]
struct JsonOutput(ByteBuffer);

impl Deref for JsonOutput {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        &self.0
    }
}

impl ByteOutput for JsonOutput {
    fn push(&mut self, byte: u8) {
        self.reserve(1);
        if !crate::mem::overflow_pending() {
            self.0.push(byte);
        }
    }

    fn extend_from_slice(&mut self, bytes: &[u8]) {
        self.reserve(bytes.len());
        if !crate::mem::overflow_pending() {
            self.0.extend_from_slice(bytes);
        }
    }

    fn reserve(&mut self, additional: usize) {
        let required = self.len() + additional;
        let capacity = self.0.capacity();
        if required < capacity || crate::mem::overflow_pending() {
            return;
        }
        // smart_str.c starts with a small allocation, then grows in
        // 4096-byte steps including the string header and terminator.
        let request = if capacity == 0 && required <= 256 - STRING_OVERHEAD {
            256
        } else {
            (required + STRING_OVERHEAD).next_multiple_of(4096)
        };
        if capacity == 0 && crate::mem::demand_string(request) {
            return;
        }
        self.0.reserve_exact(request - STRING_OVERHEAD - self.len());
    }

    fn truncate(&mut self, len: usize) {
        self.0.truncate(len);
    }
}

fn push_u(buf: &mut impl ByteOutput, us: u32) {
    buf.extend_from_slice(&unicode_escape(us));
}

fn unicode_escape(us: u32) -> [u8; 6] {
    [
        b'\\',
        b'u',
        DIGITS[((us >> 12) & 0xf) as usize],
        DIGITS[((us >> 8) & 0xf) as usize],
        DIGITS[((us >> 4) & 0xf) as usize],
        DIGITS[(us & 0xf) as usize],
    ]
}

// Shared by the bounded and general encoders. Other control bytes use
// unicode_escape, whose hexadecimal digits are lowercase even with HEX_TAG.
#[inline]
fn ascii_escape(c: u8, options: i64) -> Option<&'static [u8]> {
    Some(match c {
        b'"' if options & HEX_QUOT != 0 => b"\\u0022",
        b'"' => b"\\\"",
        b'\\' => b"\\\\",
        b'/' if options & UNESCAPED_SLASHES == 0 => b"\\/",
        0x08 => b"\\b",
        0x0c => b"\\f",
        b'\n' => b"\\n",
        b'\r' => b"\\r",
        b'\t' => b"\\t",
        b'<' if options & HEX_TAG != 0 => b"\\u003C",
        b'>' if options & HEX_TAG != 0 => b"\\u003E",
        b'&' if options & HEX_AMP != 0 => b"\\u0026",
        b'\'' if options & HEX_APOS != 0 => b"\\u0027",
        _ => return None,
    })
}

// Only these option bits can make an otherwise plain ASCII byte need
// escaping. Quotes always need escaping, regardless of HEX_QUOT.
const CHECK_UTF8: u8 = 0x10;
const CHECK_LINE: u8 = 0x20;
const ALWAYS_ESCAPE: u8 = 0x80;
const ESCAPE_BYTES: [u8; 256] = {
    let mut table = [CHECK_UTF8; 256];
    let mut i = 0;
    while i < 0x20 {
        table[i] = ALWAYS_ESCAPE;
        i += 1;
    }
    // Keep surrogate encodings on the validating path. U+2028 and U+2029
    // must also reach the decoder unless line terminators are allowed.
    table[0xed] = ALWAYS_ESCAPE;
    table[0xe2] = CHECK_UTF8 | CHECK_LINE;
    while i < 0x80 {
        table[i] = 0;
        i += 1;
    }
    table[b'"' as usize] = ALWAYS_ESCAPE;
    table[b'\\' as usize] = ALWAYS_ESCAPE;
    table[b'/' as usize] = UNESCAPED_SLASHES as u8;
    table[b'<' as usize] = HEX_TAG as u8;
    table[b'>' as usize] = HEX_TAG as u8;
    table[b'&' as usize] = HEX_AMP as u8;
    table[b'\'' as usize] = HEX_APOS as u8;
    table
};

#[inline]
fn escape_mask(options: i64, text: &ZStr) -> u8 {
    let ascii = (options ^ UNESCAPED_SLASHES) & (HEX_TAG | HEX_AMP | HEX_APOS | UNESCAPED_SLASHES);
    let mut mask = ALWAYS_ESCAPE | ascii as u8;
    if options & (UNESCAPED_UNICODE | PARTIAL_OUTPUT_ON_ERROR) != UNESCAPED_UNICODE
        || !text.known_utf8()
    {
        mask |= CHECK_UTF8;
    } else if options & UNESCAPED_LINE_TERMINATORS == 0 {
        mask |= CHECK_LINE;
    }
    mask
}

#[inline]
fn plain_ascii_word(word: u64) -> bool {
    // All ASCII escapes except '<', '>' and '\' are below '0'. Fold
    // the angle brackets together by setting bit 1. Any high bit or
    // subtraction borrow sends the whole word to the exact mask check.
    const ONES: u64 = u64::from_ne_bytes([1; 8]);
    let low = word.wrapping_sub(u64::from_ne_bytes([b'0'; 8]));
    let backslash = (word ^ u64::from_ne_bytes([b'\\'; 8])).wrapping_sub(ONES);
    let angle = ((word | (2 * ONES)) ^ u64::from_ne_bytes([b'>'; 8])).wrapping_sub(ONES);
    (word | low | backslash | angle) & (128 * ONES) == 0
}

#[inline]
fn unescaped_prefix(bytes: &[u8], mask: u8) -> usize {
    let mut skipped = 0;
    if bytes.len() >= 12 {
        for &chunk in bytes.as_chunks::<8>().0 {
            let word = u64::from_ne_bytes(chunk);
            if !plain_ascii_word(word) {
                break;
            }
            skipped += 8;
        }
    }
    // Four independent table reads share a branch. Inspect individual
    // bytes only in the first exceptional group and the final partial one.
    let escape = |b: u8| ESCAPE_BYTES[usize::from(b)];
    let (groups, tail) = bytes[skipped..].as_chunks::<4>();
    let start = match groups
        .iter()
        .position(|&[a, b, c, d]| (escape(a) | escape(b) | escape(c) | escape(d)) & mask != 0)
    {
        Some(i) => skipped + i * 4,
        None => bytes.len() - tail.len(),
    };
    bytes[start..]
        .iter()
        .position(|&b| escape(b) & mask != 0)
        .map_or(bytes.len(), |i| start + i)
}

/// `php_json_escape_string`. Returns false on failure.
fn escape_string(
    vm: &Vm,
    buf: &mut impl ByteOutput,
    s: &ZStr,
    options: i64,
    enc: &mut Encoder,
) -> bool {
    if s.is_empty() {
        buf.extend_from_slice(b"\"\"");
        return true;
    }
    if options & NUMERIC_CHECK != 0
        && let Some(info) = is_numeric_str(s, false)
    {
        match info.num {
            Num::Long(l) => {
                buf.extend_from_slice(itoa::Buffer::new().format(l).as_bytes());
                return true;
            }
            Num::Double(d) if d.is_finite() => {
                encode_double(vm, buf, d, options);
                return true;
            }
            _ => {}
        }
    }
    let checkpoint = buf.len();
    buf.reserve(s.len() + 2);
    if crate::mem::overflow_pending() {
        return false;
    }
    buf.push(b'"');
    let copy_runs = options & (HEX_TAG | HEX_AMP | HEX_APOS) == 0;
    let mask = escape_mask(options, s);
    let mut i = 0;
    while i < s.len() {
        if crate::mem::overflow_pending() {
            buf.truncate(checkpoint);
            return false;
        }
        // The initial reservation covers the entire unescaped string.
        // With hex flags, batch the ordinary prefix too. After an escape,
        // keep the bytewise growth points of the hex-encoding path.
        if copy_runs || i == 0 {
            let tail = &s[i..];
            let ordinary = unescaped_prefix(tail, mask);
            if ordinary != 0 {
                buf.extend_from_slice(&tail[..ordinary]);
            }
            i += ordinary;
            if i == s.len() {
                break;
            }
        }
        let c = s[i];
        if c >= 0x80 {
            let (us, pos, ok) = next_utf8_char(&s[i..]);
            if !ok {
                if options & INVALID_UTF8_IGNORE != 0 {
                    // dropped
                } else if options & INVALID_UTF8_SUBSTITUTE != 0 {
                    if options & UNESCAPED_UNICODE != 0 {
                        buf.extend_from_slice(b"\xef\xbf\xbd");
                    } else {
                        buf.extend_from_slice(b"\\ufffd");
                    }
                } else {
                    buf.truncate(checkpoint);
                    enc.error_code = ERROR_UTF8;
                    if options & PARTIAL_OUTPUT_ON_ERROR != 0 {
                        buf.extend_from_slice(b"null");
                    }
                    return false;
                }
            } else if options & UNESCAPED_UNICODE != 0
                && (options & UNESCAPED_LINE_TERMINATORS != 0 || !(0x2028..=0x2029).contains(&us))
            {
                buf.extend_from_slice(&s[i..i + pos]);
            } else if us >= 0x10000 {
                let u = us - 0x10000;
                push_u(buf, (u >> 10) | 0xd800);
                push_u(buf, (u & 0x3ff) | 0xdc00);
            } else {
                push_u(buf, us);
            }
            i += pos;
            continue;
        }
        i += 1;
        if let Some(bytes) = ascii_escape(c, options) {
            buf.extend_from_slice(bytes);
        } else if c < b' ' {
            push_u(buf, u32::from(c));
        } else {
            buf.push(c);
        }
    }
    buf.push(b'"');
    true
}

fn encode_key(
    vm: &Vm,
    buf: &mut impl ByteOutput,
    key: &ZStr,
    options: i64,
    enc: &mut Encoder,
) -> bool {
    let checkpoint = buf.len();
    if escape_string(vm, buf, key, options & !NUMERIC_CHECK, enc) {
        return true;
    }
    if options & PARTIAL_OUTPUT_ON_ERROR == 0 || crate::mem::overflow_pending() {
        return false;
    }
    buf.truncate(checkpoint);
    buf.extend_from_slice(b"\"\"");
    true
}

fn is_protected(vm: &Vm, p: usize) -> bool {
    vm.ext.json_protect.contains(&p)
}

fn unprotect(vm: &mut Vm, p: usize) {
    if let Some(i) = vm.ext.json_protect.iter().rposition(|x| *x == p) {
        vm.ext.json_protect.remove(i);
    }
}

/// Entries of an object for encoding: (key, value); `None` value = skip.
fn object_entries(vm: &mut Vm, o: &ZObj) -> Option<ArraySnapshot<(Key, Zval)>> {
    // PROP_PURPOSE_JSON initializes a lazy object first
    let o = if crate::builtins::lazy::must_init(o) {
        &crate::builtins::lazy::init_lazy(vm, o)?
    } else {
        o
    };
    let ce = o.ce().clone();
    let mut out = ArraySnapshot::default();
    // `get_properties_for(PROP_PURPOSE_JSON)`: a class with hooked
    // properties builds its table from the property info (the encoder then
    // drops the mangled keys). Any other `get_properties` handler still owns
    // the table.
    if crate::builtins::classes::hooked_props(o) {
        for (k, v) in vm
            .hooked_object_props(o, crate::vm::objects::HookedProps::Json)
            .iter()
        {
            out.push((k.clone(), v.clone()));
        }
        return Some(out);
    }
    if let Some(a) = super::classes::object_properties_hook(vm, o, false, false) {
        #[cfg(all(unix, feature = "ext-ev"))]
        let ev_object = super::ev::has_object_properties(o);
        for (k, v) in a.iter() {
            #[cfg(all(unix, feature = "ext-ev"))]
            if ev_object && matches!(&*k, Key::Str(name) if name.first() == Some(&0)) {
                continue;
            }
            out.push((k.clone(), v.clone()));
        }
        return Some(out);
    }
    for info in ce.slots.iter() {
        if info.flags & (crate::func::acc::PRIVATE | crate::func::acc::PROTECTED) != 0 {
            continue;
        }
        if info.has_hooks() {
            if info.is_virtual() && info.hooks[0].is_none() {
                continue;
            }
            let scope = crate::class::class_by_id(info.ce);
            let v = vm.read_property(o, &info.name, Some(&scope), true);
            if vm.exception.is_some() {
                return None;
            }
            out.push((Key::Str(info.name.clone()), v));
            continue;
        }
        let v = o.props.borrow()[info.slot as usize].clone();
        if v.is_undef() {
            continue;
        }
        out.push((Key::Str(info.name.clone()), v));
    }
    if let Some(d) = o.dyn_props.borrow().as_ref() {
        for (k, v) in d.iter() {
            if let Key::Str(s) = &*k
                && s.first() == Some(&0)
                && !s.is_empty()
            {
                continue;
            }
            out.push((k.clone(), v.clone()));
        }
    }
    o.order_props(&mut out);
    Some(out)
}

/// `php_json_encode_array`
fn encode_array(
    vm: &mut Vm,
    buf: &mut impl ByteOutput,
    val: &Zval,
    options: i64,
    enc: &mut Encoder,
) -> bool {
    // json_encoder.c:116: a C stack overflow is reported as JSON_ERROR_DEPTH
    if vm.stack_overflowed() {
        enc.error_code = ERROR_DEPTH;
        if options & PARTIAL_OUTPUT_ON_ERROR != 0 {
            buf.extend_from_slice(b"null");
        }
        return false;
    }
    match val {
        Zval::Arr(a) => {
            let entries = (0..a.used())
                .filter_map(|position| a.query_entry_at(position, |k, v| (k.clone(), v.clone())));
            encode_entries(
                vm,
                buf,
                options,
                enc,
                options & FORCE_OBJECT != 0 || !a.is_list(),
                ArrayHandle::as_ptr(a) as usize,
                entries,
            )
        }
        Zval::Obj(o) => {
            let object_id = o.as_ptr() as usize;
            let separate_properties = super::datetime::interval_rebuilds_properties(o)
                && !super::classes::hooked_props(o);
            if !separate_properties && is_protected(vm, object_id) {
                enc.error_code = ERROR_RECURSION;
                buf.extend_from_slice(b"null");
                return false;
            }
            // An interval cycle can keep producing new tables even when the
            // configured native stack check is off. Bound that walk as well.
            if separate_properties && vm.stack_limit == 0 && enc.depth >= 512 {
                enc.error_code = ERROR_DEPTH;
                if options & PARTIAL_OUTPUT_ON_ERROR != 0 {
                    buf.extend_from_slice(b"null");
                }
                return false;
            }
            match object_entries(vm, o) {
                Some(e) => {
                    // PHP's interval handler separates its property table
                    // whenever an outer JSON frame still holds that table.
                    let id = if separate_properties {
                        e.as_ptr() as usize
                    } else {
                        object_id
                    };
                    encode_entries(vm, buf, options, enc, true, id, e)
                }
                None => false,
            }
        }
        _ => unreachable!(),
    }
}

fn encode_entries(
    vm: &mut Vm,
    buf: &mut impl ByteOutput,
    options: i64,
    enc: &mut Encoder,
    encode_as_object: bool,
    rc: usize,
    entries: impl IntoIterator<Item = (Key, Zval)>,
) -> bool {
    if is_protected(vm, rc) {
        enc.error_code = ERROR_RECURSION;
        buf.extend_from_slice(b"null");
        return false;
    }
    vm.ext.json_protect.push(rc);
    buf.push(if encode_as_object { b'{' } else { b'[' });
    enc.depth += 1;
    let mut need_comma = false;
    for (k, data) in entries {
        if need_comma {
            buf.push(b',');
        } else {
            need_comma = true;
        }
        pretty_char(buf, options, b'\n');
        pretty_indent(buf, options, enc);
        if encode_as_object {
            match &k {
                Key::Str(s) => {
                    if !encode_key(vm, buf, s, options, enc) {
                        unprotect(vm, rc);
                        return false;
                    }
                }
                Key::Int(i) => {
                    buf.push(b'"');
                    buf.extend_from_slice(itoa::Buffer::new().format(*i).as_bytes());
                    buf.push(b'"');
                }
            }
            buf.push(b':');
            pretty_char(buf, options, b' ');
        }
        if !encode_zval(vm, buf, &data, options, enc)
            && (options & PARTIAL_OUTPUT_ON_ERROR == 0 || crate::mem::overflow_pending())
        {
            unprotect(vm, rc);
            return false;
        }
    }
    unprotect(vm, rc);
    if enc.depth > enc.max_depth {
        enc.error_code = ERROR_DEPTH;
        if options & PARTIAL_OUTPUT_ON_ERROR == 0 {
            return false;
        }
    }
    enc.depth -= 1;
    if need_comma {
        pretty_char(buf, options, b'\n');
        pretty_indent(buf, options, enc);
    }
    buf.push(if encode_as_object { b'}' } else { b']' });
    true
}

fn encode_serializable_object(
    vm: &mut Vm,
    buf: &mut impl ByteOutput,
    o: &ZObj,
    options: i64,
    enc: &mut Encoder,
) -> bool {
    let p = o.as_ptr() as usize;
    if vm.ext.json_guard.contains(&p) {
        enc.error_code = ERROR_RECURSION;
        if options & PARTIAL_OUTPUT_ON_ERROR != 0 {
            buf.extend_from_slice(b"null");
        }
        return false;
    }
    vm.ext.json_guard.push(p);
    let unguard = |vm: &mut Vm| {
        if let Some(i) = vm.ext.json_guard.iter().rposition(|x| *x == p) {
            vm.ext.json_guard.remove(i);
        }
    };
    let f = o.ce().find_method(b"jsonserialize").cloned();
    let r = match f {
        Some(f) => vm.call_method_func(o.clone(), f, vec![]),
        None => None,
    };
    let retval = match r {
        Some(v) if vm.exception.is_none() => v,
        _ => {
            if options & PARTIAL_OUTPUT_ON_ERROR != 0 {
                buf.extend_from_slice(b"null");
            }
            unguard(vm);
            return false;
        }
    };
    let retval = retval.unref();
    if let Zval::Obj(r) = &retval
        && ZObj::ptr_eq(r, o)
    {
        unguard(vm);
        return encode_array(vm, buf, &retval, options, enc);
    }
    let rc = encode_zval(vm, buf, &retval, options, enc);
    unguard(vm);
    rc
}

/// `php_json_encode_zval`
fn encode_zval(
    vm: &mut Vm,
    buf: &mut impl ByteOutput,
    val: &Zval,
    options: i64,
    enc: &mut Encoder,
) -> bool {
    if crate::mem::overflow_pending() {
        return false;
    }
    match val {
        Zval::Undef | Zval::Null => buf.extend_from_slice(b"null"),
        Zval::Bool(true) => buf.extend_from_slice(b"true"),
        Zval::Bool(false) => buf.extend_from_slice(b"false"),
        Zval::Long(l) => buf.extend_from_slice(itoa::Buffer::new().format(*l).as_bytes()),
        Zval::Double(d) => {
            if d.is_finite() {
                encode_double(vm, buf, *d, options);
            } else {
                enc.error_code = ERROR_INF_OR_NAN;
                buf.push(b'0');
            }
        }
        Zval::Str(s) => return escape_string(vm, buf, s, options, enc),
        Zval::Obj(o) => {
            if o.ce().is_subclass_of_name(b"jsonserializable") {
                return encode_serializable_object(vm, buf, o, options, enc);
            }
            if o.ce().is_enum() {
                if o.ce().enum_backing == 0 {
                    enc.error_code = ERROR_NON_BACKED_ENUM;
                    buf.push(b'0');
                    return false;
                }
                let v = super::enums::case_value(o);
                return encode_zval(vm, buf, &v, options, enc);
            }
            return encode_array(vm, buf, val, options, enc);
        }
        Zval::Arr(_) => return encode_array(vm, buf, val, options, enc),
        Zval::Ref(r) => {
            let v = r.get();
            return encode_zval(vm, buf, &v, options, enc);
        }
        Zval::Resource(_) | Zval::Indirect(_) => {
            // json_encoder.c:682: no partial flag means nothing is written
            enc.error_code = ERROR_UNSUPPORTED_TYPE;
            if options & PARTIAL_OUTPUT_ON_ERROR != 0 {
                buf.extend_from_slice(b"null");
            }
            return false;
        }
    }
    true
}

/// `php_json_encode_ex` for other extensions (no error reporting).
pub fn encode_value(vm: &mut Vm, val: &Zval, options: i64) -> Option<Vec<u8>> {
    let mut enc = Encoder {
        depth: 0,
        max_depth: DEFAULT_DEPTH as i32,
        error_code: 0,
    };
    let mut buf = Vec::new();
    encode_zval(vm, &mut buf, val, options, &mut enc);
    vm.ext.json_last_error = enc.error_code;
    if enc.error_code != 0 { None } else { Some(buf) }
}

// Overlap is harmless for both the conservative check and copy.
#[inline]
fn copy_plain_short(dest: &mut [u8], text: &[u8]) -> bool {
    if !(4..=8).contains(&text.len()) {
        return false;
    }
    let left = *text.first_chunk::<4>().unwrap();
    let right = *text.last_chunk::<4>().unwrap();
    let word = u64::from(u32::from_ne_bytes(left)) | (u64::from(u32::from_ne_bytes(right)) << 32);
    if !plain_ascii_word(word) {
        return false;
    }
    *dest.first_chunk_mut().unwrap() = left;
    *dest.last_chunk_mut().unwrap() = right;
    true
}

/// Stage a string or flat array within the first smart_str allocation.
/// A failed attempt has neither written to the real buffer nor visited PHP.
/// Keep the last byte free because reaching capacity grows the buffer.
struct SmallJson {
    bytes: [u8; 256 - STRING_OVERHEAD - 1],
    len: usize,
}

impl SmallJson {
    #[inline]
    fn put(&mut self, bytes: &[u8]) -> Result<(), ()> {
        let end = self.len + bytes.len();
        self.bytes
            .get_mut(self.len..end)
            .ok_or(())?
            .copy_from_slice(bytes);
        self.len = end;
        Ok(())
    }

    #[inline]
    fn write_string<const KEY: bool>(&mut self, text: &ZStr, options: i64) -> Result<(), ()> {
        let end = self.len + text.len() + 2 + usize::from(KEY);
        let dest = self.bytes.get_mut(self.len..end).ok_or(())?;
        dest[0] = b'"';
        let body = &mut dest[1..=text.len()];
        if !copy_plain_short(body, text) {
            let mask = escape_mask(options, text);
            let ordinary = unescaped_prefix(text, mask);
            if ordinary != text.len() {
                return self.escaped(text, ordinary, mask, options, KEY);
            }
            super::string::copy_short_span(body, text);
        }
        dest[text.len() + 1] = b'"';
        if KEY {
            dest[text.len() + 2] = b':';
        }
        self.len = end;
        Ok(())
    }

    // Keep the common plain-string path small. Resume at the first escape
    // instead of discarding earlier fields and scanning them again.
    #[inline(never)]
    fn escaped(
        &mut self,
        mut text: &[u8],
        mut ordinary: usize,
        mask: u8,
        options: i64,
        key: bool,
    ) -> Result<(), ()> {
        self.put(b"\"")?;
        loop {
            self.put(&text[..ordinary])?;
            let Some((&c, rest)) = text[ordinary..].split_first() else {
                break;
            };
            if let Some(bytes) = ascii_escape(c, options) {
                self.put(bytes)?;
            } else if c < b' ' {
                self.put(&unicode_escape(u32::from(c)))?;
            } else {
                // Validation, Unicode escapes and line terminators need
                // the full encoder and its error handling.
                return Err(());
            }
            text = rest;
            ordinary = unescaped_prefix(text, mask);
        }
        self.put(if key { b"\":" } else { b"\"" })
    }

    fn array(&mut self, array: &ZArray, options: i64) -> Result<(), ()> {
        let object = options & FORCE_OBJECT != 0 || !array.is_list();
        self.len = 1;
        self.bytes[0] = if object { b'{' } else { b'[' };
        array.try_for_each_entry(|key, value| {
            if self.len > 1 {
                self.put(b",")?;
            }
            if object {
                match key {
                    Key::Str(s) => self.write_string::<true>(s, options)?,
                    Key::Int(i) => {
                        // Decimal keys contain only digits and an optional sign.
                        self.put(b"\"")?;
                        self.put(itoa::Buffer::new().format(*i).as_bytes())?;
                        self.put(b"\":")?;
                    }
                }
            }
            match value {
                Zval::Null => self.put(b"null"),
                Zval::Bool(true) => self.put(b"true"),
                Zval::Bool(false) => self.put(b"false"),
                Zval::Long(n @ 0..=9) => self.put(&[b'0' + *n as u8]),
                Zval::Long(n) => self.put(itoa::Buffer::new().format(*n).as_bytes()),
                Zval::Str(s) => self.write_string::<false>(s, options),
                _ => Err(()),
            }
        })?;
        self.put(if object { b"}" } else { b"]" })
    }

    fn encode(value: &Zval, options: i64) -> Option<ZStr> {
        let mut buf = Self {
            bytes: [0; 256 - STRING_OVERHEAD - 1],
            len: 0,
        };
        match value {
            Zval::Str(s) => buf.write_string::<false>(s, options),
            Zval::Arr(a) => buf.array(a, options),
            _ => return None,
        }
        .ok()?;
        // The exact length is known. Copy directly into the string owner,
        // leaving tight budgets to the normal smart_str growth checks.
        crate::mem::has_string_result_headroom(buf.len)
            .then(|| ZStr::from_slice(&buf.bytes[..buf.len]))
    }
}

fn json_encode(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let val = args.copy_value(0).unwrap_or(Zval::Null);
    let options = if has_arg(args, 1) {
        crate::vm::ops::to_long(&arg(args, 1))
    } else {
        0
    };
    let depth = if has_arg(args, 2) {
        crate::vm::ops::to_long(&arg(args, 2))
    } else {
        DEFAULT_DEPTH
    };
    let Ok(max_depth) = i32::try_from(depth) else {
        vm.arg_value_error(3, "must be between -2147483648 and 2147483647");
        return Zval::Null;
    };
    // No references or nested containers are followed under the table
    // borrow. On any unsupported value, restart with the reentrant encoder.
    let report_error = options & THROW_ON_ERROR == 0 || options & PARTIAL_OUTPUT_ON_ERROR != 0;
    if options & (PRETTY_PRINT | NUMERIC_CHECK) == 0
        && match &val {
            Zval::Str(s) => s.len() <= 256 - STRING_OVERHEAD - 3,
            Zval::Arr(a) => {
                max_depth > 0
                    && a.len() <= (256 - STRING_OVERHEAD) / 2
                    && !vm.stack_overflowed()
                    && !is_protected(vm, ArrayHandle::as_ptr(a) as usize)
            }
            _ => false,
        }
        && !crate::mem::overflow_pending()
        && let Some(text) = SmallJson::encode(&val, options)
    {
        if report_error {
            vm.ext.json_last_error = ERROR_NONE;
        }
        return Zval::Str(text);
    }
    let mut enc = Encoder {
        depth: 0,
        max_depth,
        error_code: 0,
    };
    let mut buf = JsonOutput::default();
    encode_zval(vm, &mut buf, &val, options, &mut enc);
    if crate::mem::overflow_pending() {
        return Zval::Null;
    }
    if report_error {
        vm.ext.json_last_error = enc.error_code;
        if enc.error_code != ERROR_NONE && options & PARTIAL_OUTPUT_ON_ERROR == 0 {
            return Zval::Bool(false);
        }
    } else if enc.error_code != ERROR_NONE {
        if vm.exception.is_none() {
            throw_json_exception(vm, enc.error_code);
        }
        return Zval::Null;
    }
    Zval::Str(ZStr::from_buffer(buf.0))
}

// ---- scanner (json_scanner.re) ------------------------------------------------------------------

enum Tok {
    LBrace,
    RBrace,
    LBracket,
    RBracket,
    Colon,
    Comma,
    Value(Zval),
    /// T_STRING / T_ESTRING (usable as a key)
    Str(ZStr),
    Eoi,
    Error,
}

// Test whole words for control bytes, high bytes, quotes and backslashes.
// If a word has any of them, the scalar loop locates the first one.
fn plain_ascii_prefix(bytes: &[u8]) -> usize {
    const HIGH_BITS: u64 = u64::from_ne_bytes([0x80; 8]);

    fn contains_zero(word: u64) -> bool {
        const LOW_BITS: u64 = u64::from_ne_bytes([1; 8]);
        word.wrapping_sub(LOW_BITS) & !word & HIGH_BITS != 0
    }

    let mut remaining = bytes;
    while let Some((chunk, tail)) = remaining.split_first_chunk::<8>() {
        let word = u64::from_ne_bytes(*chunk);
        // If every input byte is ASCII, the first byte below 0x20
        // sets a high bit on subtraction. Later borrows cannot clear it.
        let controls = word.wrapping_sub(u64::from_ne_bytes([0x20; 8]));
        if (word | controls) & HIGH_BITS != 0
            || contains_zero(word ^ u64::from_ne_bytes([b'"'; 8]))
            || contains_zero(word ^ u64::from_ne_bytes([b'\\'; 8]))
        {
            break;
        }
        remaining = tail;
    }
    bytes.len() - remaining.len()
        + remaining
            .iter()
            .position(|&c| !(0x20..0x80).contains(&c) || matches!(c, b'"' | b'\\'))
            .unwrap_or(remaining.len())
}

struct Parser<'a, 'stack> {
    vm: &'a mut Vm<'stack>,
    s: &'a [u8],
    pos: usize,
    options: i64,
    errcode: i64,
    depth: i32,
    max_depth: i32,
    build: bool,
}

/// Length of one well-formed UTF-8 sequence at `s[i..]` (the scanner's
/// `UTF8` class, which includes ASCII), or None.
fn utf8_seq(s: &[u8], i: usize) -> Option<usize> {
    let b = |k: usize| s.get(i + k).copied();
    let t = |k: usize| b(k).is_some_and(|c| (0x80..=0xbf).contains(&c));
    let c = b(0)?;
    match c {
        0x00..=0x7f => Some(1),
        0xc2..=0xdf if t(1) => Some(2),
        0xe0 if b(1).is_some_and(|c| (0xa0..=0xbf).contains(&c)) && t(2) => Some(3),
        0xe1..=0xec | 0xee..=0xef if t(1) && t(2) => Some(3),
        0xed if b(1).is_some_and(|c| (0x80..=0x9f).contains(&c)) && t(2) => Some(3),
        0xf0 if b(1).is_some_and(|c| (0x90..=0xbf).contains(&c)) && t(2) && t(3) => Some(4),
        0xf1..=0xf3 if t(1) && t(2) && t(3) => Some(4),
        0xf4 if b(1).is_some_and(|c| (0x80..=0x8f).contains(&c)) && t(2) && t(3) => Some(4),
        _ => None,
    }
}

fn hex_val(c: u8) -> Option<u32> {
    (c as char).to_digit(16)
}

impl<'a, 'stack> Parser<'a, 'stack> {
    /// Byte at `i`, with the terminating NUL past the end.
    fn at(&self, i: usize) -> u8 {
        self.s.get(i).copied().unwrap_or(0)
    }

    fn err(&mut self, code: i64) -> Tok {
        self.errcode = code;
        Tok::Error
    }

    fn hex4(&self, i: usize) -> Option<u32> {
        let mut v = 0;
        for k in 0..4 {
            if i + k >= self.s.len() {
                return None;
            }
            v = (v << 4) | hex_val(self.s[i + k])?;
        }
        Some(v)
    }

    fn scan(&mut self) -> Tok {
        loop {
            let c = self.at(self.pos);
            match c {
                b' ' | b'\t' | b'\r' | b'\n' => {
                    self.pos += 1;
                    continue;
                }
                _ => break,
            }
        }
        let start = self.pos;
        let s = self.s;
        if start >= s.len() {
            self.pos = start + 1;
            return Tok::Eoi;
        }
        let c = s[start];
        self.pos = start + 1;
        match c {
            b'{' => return Tok::LBrace,
            b'}' => return Tok::RBrace,
            b'[' => return Tok::LBracket,
            b']' => return Tok::RBracket,
            b':' => return Tok::Colon,
            b',' => return Tok::Comma,
            b'"' => return self.scan_string(),
            _ => {}
        }
        for (lit, v) in [
            (&b"null"[..], Zval::Null),
            (b"true", Zval::Bool(true)),
            (b"false", Zval::Bool(false)),
        ] {
            if s[start..].starts_with(lit) {
                self.pos = start + lit.len();
                return Tok::Value(v);
            }
        }
        if c == b'-' || c.is_ascii_digit() {
            let neg = c == b'-';
            let mut p = start + neg as usize;
            let d0 = self.at(p);
            if d0.is_ascii_digit() {
                if d0 == b'0' {
                    p += 1;
                } else {
                    while self.at(p).is_ascii_digit() {
                        p += 1;
                    }
                }
                let int_end = p;
                let mut is_float = false;
                if self.at(p) == b'.' && self.at(p + 1).is_ascii_digit() {
                    p += 1;
                    while self.at(p).is_ascii_digit() {
                        p += 1;
                    }
                    is_float = true;
                }
                if matches!(self.at(p), b'e' | b'E') {
                    let mut q = p + 1;
                    if matches!(self.at(q), b'+' | b'-') {
                        q += 1;
                    }
                    if self.at(q).is_ascii_digit() {
                        while self.at(q).is_ascii_digit() {
                            q += 1;
                        }
                        p = q;
                        is_float = true;
                    }
                }
                let text = &s[start..p];
                self.pos = p;
                let txt = std::str::from_utf8(text).unwrap();
                if is_float {
                    return Tok::Value(Zval::Double(txt.parse::<f64>().unwrap_or(0.0)));
                }
                debug_assert_eq!(int_end, p);
                let digits = text.len() - neg as usize;
                let mut bigint = false;
                if digits >= 19 {
                    if digits == 19 {
                        let cmp = text[neg as usize..].cmp(b"9223372036854775808");
                        if !(cmp == std::cmp::Ordering::Less
                            || (cmp == std::cmp::Ordering::Equal && neg))
                        {
                            bigint = true;
                        }
                    } else {
                        bigint = true;
                    }
                }
                if !bigint {
                    return Tok::Value(Zval::Long(txt.parse::<i64>().unwrap_or(0)));
                } else if self.options & BIGINT_AS_STRING != 0 {
                    return Tok::Str(ZStr::from_slice(text));
                } else {
                    return Tok::Value(Zval::Double(txt.parse::<f64>().unwrap_or(0.0)));
                }
            }
        }
        if c == 0 {
            return self.err(ERROR_CTRL_CHAR);
        }
        if c < 0x20 {
            return self.err(ERROR_CTRL_CHAR);
        }
        match utf8_seq(s, start) {
            Some(n) => {
                self.pos = start + n;
                self.err(ERROR_SYNTAX)
            }
            None => self.err(ERROR_UTF8),
        }
    }

    fn scan_string(&mut self) -> Tok {
        let tail = &self.s[self.pos..];
        let ascii = plain_ascii_prefix(tail);
        if tail.get(ascii) == Some(&b'"') {
            if crate::mem::demand_string(ascii + STRING_OVERHEAD) {
                return Tok::Error;
            }
            self.pos += ascii + 1;
            return Tok::Str(if ascii == 0 {
                ZStr::empty()
            } else {
                ZStr::from_slice(&tail[..ascii])
            });
        }

        // The scanner validates and measures first, then performs one fallible
        // string allocation, even when replacement bytes expand the input.
        let mut length = 0;
        let end = match self.scan_string_parts(|bytes| length += bytes.len()) {
            Ok(end) => end,
            Err(code) => return self.err(code),
        };
        if crate::mem::demand_string(length + STRING_OVERHEAD) {
            return Tok::Error;
        }
        let string = if length == 0 {
            ZStr::empty()
        } else {
            let mut bytes = ByteBuffer::with_capacity(length);
            if crate::mem::overflow_pending() {
                return Tok::Error;
            }
            self.scan_string_parts(|part| bytes.extend_from_slice(part))
                .expect("string already validated");
            ZStr::from_buffer(bytes)
        };
        self.pos = end;
        Tok::Str(string)
    }

    fn scan_string_parts(&self, mut emit: impl FnMut(&[u8])) -> Result<usize, i64> {
        let s = self.s;
        let mut p = self.pos;
        loop {
            let tail = &s[p..];
            let ascii = plain_ascii_prefix(tail);
            emit(&tail[..ascii]);
            p += ascii;
            match self.at(p) {
                0..=0x1f => return Err(ERROR_CTRL_CHAR),
                b'"' => return Ok(p + 1),
                b'\\' if self.at(p + 1) == b'u' => {
                    let mut cp = self.hex4(p + 2).ok_or(ERROR_SYNTAX)?;
                    p += 6;
                    if (0xd800..=0xdbff).contains(&cp)
                        && self.at(p) == b'\\'
                        && self.at(p + 1) == b'u'
                        && let Some(lo @ 0xdc00..=0xdfff) = self.hex4(p + 2)
                    {
                        cp = ((cp & 0x3ff) << 10) + (lo & 0x3ff) + 0x10000;
                        p += 6;
                    }
                    let ch = char::from_u32(cp).ok_or(ERROR_UTF16)?;
                    emit(ch.encode_utf8(&mut [0; 4]).as_bytes());
                }
                b'\\' => {
                    let byte = match self.at(p + 1) {
                        e @ (b'"' | b'\\' | b'/') => e,
                        b'b' => 0x08,
                        b'f' => 0x0c,
                        b'n' => b'\n',
                        b'r' => b'\r',
                        b't' => b'\t',
                        _ => return Err(ERROR_SYNTAX),
                    };
                    emit(&[byte]);
                    p += 2;
                }
                _ => match utf8_seq(s, p) {
                    Some(n) => {
                        emit(&s[p..p + n]);
                        p += n;
                    }
                    None if self.options & INVALID_UTF8_SUBSTITUTE != 0 => {
                        emit(b"\xef\xbf\xbd");
                        p += 1;
                    }
                    None if self.options & INVALID_UTF8_IGNORE != 0 => p += 1,
                    None => return Err(ERROR_UTF8),
                },
            }
        }
    }

    // ---- parser (json_parser.y) -------------------------------------------------------------

    fn fail(&mut self) -> Option<Zval> {
        if self.errcode == 0 {
            self.errcode = ERROR_SYNTAX;
        }
        None
    }

    fn depth_inc(&mut self) -> bool {
        if self.max_depth != 0 && self.depth >= self.max_depth {
            self.errcode = ERROR_DEPTH;
            return false;
        }
        self.depth += 1;
        true
    }

    fn parse(&mut self) -> Option<Zval> {
        let t = self.scan();
        let v = self.value(t)?;
        match self.scan() {
            Tok::Eoi => Some(v),
            _ => self.fail(),
        }
    }

    fn value(&mut self, t: Tok) -> Option<Zval> {
        match t {
            Tok::LBrace => self.object(),
            Tok::LBracket => self.array(),
            Tok::Value(v) => Some(v),
            Tok::Str(s) => Some(Zval::Str(s)),
            _ => self.fail(),
        }
    }

    fn new_object(&mut self) -> Zval {
        if !self.build {
            return Zval::Null;
        }
        if self.options & OBJECT_AS_ARRAY != 0 {
            Zval::new_arr()
        } else {
            Zval::Obj(self.vm.new_stdclass())
        }
    }

    fn object(&mut self) -> Option<Zval> {
        if !self.depth_inc() {
            return None;
        }
        let mut t = self.scan();
        let obj = match t {
            Tok::RBrace => {
                self.depth -= 1;
                return Some(self.new_object());
            }
            Tok::RBracket => {
                self.errcode = ERROR_STATE_MISMATCH;
                return None;
            }
            _ => {
                let mut obj: Option<Zval> = None;
                loop {
                    let key = match t {
                        Tok::Str(k) => k,
                        _ => return self.fail(),
                    };
                    match self.scan() {
                        Tok::Colon => {}
                        _ => return self.fail(),
                    }
                    let vt = self.scan();
                    let v = self.value(vt)?;
                    if obj.is_none() {
                        obj = Some(self.new_object());
                    }
                    if self.build {
                        match obj.as_mut().unwrap() {
                            Zval::Arr(a) => {
                                ArrayHandle::make_mut(a).set(Key::from_zstr(&key), v);
                            }
                            Zval::Obj(o) => {
                                if !key.is_empty() && key[0] == 0 {
                                    self.errcode = ERROR_INVALID_PROPERTY_NAME;
                                    return None;
                                }
                                let mut d = o.dyn_props.borrow_mut();
                                d.get_or_insert_with(|| BoxArray::new(ZArray::new()))
                                    .set(Key::Str(key), v);
                            }
                            _ => {}
                        }
                    }
                    match self.scan() {
                        Tok::Comma => {
                            t = self.scan();
                        }
                        Tok::RBrace => break,
                        Tok::RBracket => {
                            self.errcode = ERROR_STATE_MISMATCH;
                            return None;
                        }
                        _ => return self.fail(),
                    }
                }
                obj.unwrap()
            }
        };
        self.depth -= 1;
        Some(obj)
    }

    fn array(&mut self) -> Option<Zval> {
        if !self.depth_inc() {
            return None;
        }
        let mut t = self.scan();
        let mut arr = ZArray::new();
        match t {
            Tok::RBracket => {
                self.depth -= 1;
                return Some(if self.build {
                    Zval::arr(arr)
                } else {
                    Zval::Null
                });
            }
            Tok::RBrace => {
                self.errcode = ERROR_STATE_MISMATCH;
                return None;
            }
            _ => loop {
                let v = self.value(t)?;
                if self.build {
                    arr.push(v);
                }
                match self.scan() {
                    Tok::Comma => t = self.scan(),
                    Tok::RBracket => break,
                    Tok::RBrace => {
                        self.errcode = ERROR_STATE_MISMATCH;
                        return None;
                    }
                    _ => return self.fail(),
                }
            },
        }
        self.depth -= 1;
        Some(if self.build {
            Zval::arr(arr)
        } else {
            Zval::Null
        })
    }
}

/// Parse `s`; Err(error code) on failure.
pub fn decode(vm: &mut Vm, s: &[u8], options: i64, depth: i32, build: bool) -> Result<Zval, i64> {
    let mut p = Parser {
        vm,
        s,
        pos: 0,
        options,
        errcode: 0,
        depth: 1,
        max_depth: depth,
        build,
    };
    let r = p.parse();
    match r {
        Some(v) => Ok(v),
        None => Err(if p.errcode == 0 {
            ERROR_SYNTAX
        } else {
            p.errcode
        }),
    }
}

fn json_decode(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let s = match arg(args, 0) {
        Zval::Str(s) => s,
        _ => ZStr::empty(),
    };
    let assoc = arg(args, 1);
    let depth = if has_arg(args, 2) {
        crate::vm::ops::to_long(&arg(args, 2))
    } else {
        DEFAULT_DEPTH
    };
    let mut options = if has_arg(args, 3) {
        crate::vm::ops::to_long(&arg(args, 3))
    } else {
        0
    };
    let throw = options & THROW_ON_ERROR != 0;
    if !throw {
        vm.ext.json_last_error = ERROR_NONE;
    }
    if s.is_empty() {
        if !throw {
            vm.ext.json_last_error = ERROR_SYNTAX;
        } else {
            throw_json_exception(vm, ERROR_SYNTAX);
        }
        return Zval::Null;
    }
    if depth <= 0 {
        vm.arg_value_error(3, "must be greater than 0");
        return Zval::Null;
    }
    if depth > i32::MAX as i64 {
        vm.arg_value_error(3, &format!("must be less than {}", i32::MAX));
        return Zval::Null;
    }
    match assoc {
        Zval::Bool(true) => options |= OBJECT_AS_ARRAY,
        Zval::Bool(false) => options &= !OBJECT_AS_ARRAY,
        _ => {}
    }
    let result = decode(vm, &s, options, depth as i32, true);
    if crate::mem::overflow_pending() {
        return Zval::Null;
    }
    match result {
        Ok(v) => v,
        Err(code) => {
            if !throw {
                vm.ext.json_last_error = code;
            } else {
                throw_json_exception(vm, code);
            }
            Zval::Null
        }
    }
}

fn json_validate(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let s = match arg(args, 0) {
        Zval::Str(s) => s,
        _ => ZStr::empty(),
    };
    let depth = if has_arg(args, 1) {
        crate::vm::ops::to_long(&arg(args, 1))
    } else {
        DEFAULT_DEPTH
    };
    let options = if has_arg(args, 2) {
        crate::vm::ops::to_long(&arg(args, 2))
    } else {
        0
    };
    if options != 0 && options != INVALID_UTF8_IGNORE {
        vm.arg_value_error(
            3,
            "must be a valid flag (allowed flags: JSON_INVALID_UTF8_IGNORE)",
        );
        return Zval::Null;
    }
    if s.is_empty() {
        vm.ext.json_last_error = ERROR_SYNTAX;
        return Zval::Bool(false);
    }
    vm.ext.json_last_error = ERROR_NONE;
    if depth <= 0 {
        vm.arg_value_error(2, "must be greater than 0");
        return Zval::Null;
    }
    if depth > i32::MAX as i64 {
        vm.arg_value_error(2, &format!("must be less than {}", i32::MAX));
        return Zval::Null;
    }
    match decode(vm, &s, options, depth as i32, false) {
        Ok(_) => Zval::Bool(true),
        Err(code) => {
            vm.ext.json_last_error = code;
            Zval::Bool(false)
        }
    }
}

fn json_last_error(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    Zval::Long(vm.ext.json_last_error)
}

fn json_last_error_msg(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    Zval::from(error_msg(vm.ext.json_last_error))
}

pub(super) static RUST_FUNCTIONS: &[super::signatures::Function] = &[
    php_function!("json", json_encode(
        php_param!(value: mixed), php_param!(flags: int = php_default!(0)),
        php_param!(depth: int = php_default!(512))
    ) -> (string|false)),
    php_function!("json", json_decode(
        php_param!(json: string), php_param!(associative: (bool|null) = php_default!(null)),
        php_param!(depth: int = php_default!(512)), php_param!(flags: int = php_default!(0))
    ) -> mixed),
    php_function!("json", json_validate(
        php_param!(json: string), php_param!(depth: int = php_default!(512)),
        php_param!(flags: int = php_default!(0))
    ) -> bool),
    php_function!("json", json_last_error() -> int),
    php_function!("json", json_last_error_msg() -> string),
];

#[cfg(test)]
mod small_json_tests {
    use super::*;

    #[test]
    fn overlapping_words_preserve_short_strings_and_escapes() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        for len in 4..=8 {
            let mut text = b"abcdefgh"[..len].to_vec();
            for i in 0..len {
                for byte in [b'Z', b'/', b'\\', b'"', b'<', b'>', 0, 0xff] {
                    text[i] = byte;
                    let input = Zval::Str(ZStr::from_slice(&text));
                    let result = SmallJson::encode(&input, HEX_TAG);
                    let expected = encode_value(&mut vm, &input, HEX_TAG);
                    assert_eq!(result.as_deref(), expected.as_deref());
                }
                text[i] = b'a';
            }
        }
    }

    #[test]
    fn word_scan_agrees_with_the_escape_table_in_every_lane() {
        let mut text = [b'a'; 19];
        for i in 0..text.len() {
            for byte in 0..=u8::MAX {
                text[i] = byte;
                for mask in [ALWAYS_ESCAPE, ALWAYS_ESCAPE | CHECK_LINE, u8::MAX] {
                    let expected = if ESCAPE_BYTES[usize::from(byte)] & mask != 0 {
                        i
                    } else {
                        text.len()
                    };
                    assert_eq!(unescaped_prefix(&text, mask), expected);
                }
            }
            text[i] = b'a';
        }
    }

    #[test]
    fn escaped_keys_values_and_single_digits_stay_in_the_small_buffer() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        let mut fields = ZArray::new();
        fields.set(
            Key::Str(ZStr::from("<&'\"")),
            Zval::str("a/b\\c\n\x0b\x1f>"),
        );
        fields.set(Key::Str(ZStr::from("n")), Zval::Long(7));
        fields.set(Key::Int(-1), Zval::Long(-10));
        let input = Zval::arr(fields);
        let hex = HEX_TAG | HEX_APOS | HEX_AMP | HEX_QUOT;
        for (options, expected) in [
            (0, r#"{"<&'\"":"a\/b\\c\n\u000b\u001f>","n":7,"-1":-10}"#),
            (
                hex | UNESCAPED_SLASHES,
                r#"{"\u003C\u0026\u0027\u0022":"a/b\\c\n\u000b\u001f\u003E","n":7,"-1":-10}"#,
            ),
        ] {
            let small = SmallJson::encode(&input, options).unwrap();
            assert_eq!(small.as_bytes(), expected.as_bytes());
            assert_eq!(
                encode_value(&mut vm, &input, options).unwrap(),
                expected.as_bytes()
            );
        }
    }

    #[test]
    fn escaped_size_and_utf8_validation_can_fall_back() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        let slash = |n| Zval::Str(ZStr::from_slice(&vec![b'/'; n]));
        let limit = (256 - STRING_OVERHEAD - 3) / 2;
        assert_eq!(
            SmallJson::encode(&slash(limit), 0).unwrap().len(),
            2 * limit + 2
        );
        assert!(SmallJson::encode(&slash(limit + 1), 0).is_none());
        assert!(SmallJson::encode(&slash(limit + 1), UNESCAPED_SLASHES).is_some());
        for (input, options, expected) in [
            (
                b"/\xff".as_slice(),
                INVALID_UTF8_SUBSTITUTE,
                r#""\/\ufffd""#,
            ),
            ("/é".as_bytes(), 0, r#""\/\u00e9""#),
            ("/\u{2028}".as_bytes(), UNESCAPED_UNICODE, r#""\/\u2028""#),
        ] {
            let value = Zval::Str(ZStr::from_slice(input));
            assert!(SmallJson::encode(&value, options).is_none());
            let mut args = CallArgs::from([value, Zval::Long(options)]);
            let output = json_encode(&mut vm, &mut args);
            assert_eq!(output.as_zstr().unwrap().as_bytes(), expected.as_bytes());
        }
    }
}
