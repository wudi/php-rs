//! PHP grapheme functions. ICU4X supplies Unicode cluster boundaries for
//! slicing, extraction and edit distance. ICU4C still supplies collated
//! substring searching.

use icu_properties::{CodePointMapData, props::IndicConjunctBreak};
use icu_segmenter::GraphemeClusterSegmenter;

use super::icu::{self, U_ZERO_ERROR};
use crate::func::BuiltinFn;
use crate::vm::Vm;
use crate::vm::ops::to_long;
use crate::zval::{ZStr, Zval};

use super::super::{arg, has_arg};

/// `GRAPHEME_EXTRACT_TYPE_*` (grapheme.h:24).
const EXTR_COUNT: i64 = 0;
const EXTR_MAXBYTES: i64 = 1;
const EXTR_MAXCHARS: i64 = 2;

const UBRK_CHARACTER: i32 = 0;
const USEARCH_DONE: i32 = -1;
const UCOL_SECONDARY: i32 = 1;
/// `UCOL_STRENGTH`
const UCOL_ATTRIBUTE_STRENGTH: i32 = 5;

// ---- shared conversions ---------------------------------------------------------------

fn utf16_of(bytes: &[u8]) -> Option<Vec<u16>> {
    Some(std::str::from_utf8(bytes).ok()?.encode_utf16().collect())
}

fn get_bi() -> Option<*mut icu::UBreakIterator> {
    thread_local! {
        // `INTL_G(grapheme_iterator)`: one shared reader, cloned per call
        static GLOBAL: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }
    GLOBAL.with(|g| {
        let mut p = g.get() as *mut icu::UBreakIterator;
        if p.is_null() {
            let mut status: i32 = U_ZERO_ERROR;
            p = unsafe {
                icu::ubrk_open(
                    UBRK_CHARACTER,
                    std::ptr::null(),
                    std::ptr::null(),
                    0,
                    &mut status,
                )
            };
            if icu::u_failure(status) || p.is_null() {
                return None;
            }
            // the global reader is never closed (it lives for the process)
            g.set(p as usize);
        }
        let mut status: i32 = U_ZERO_ERROR;
        let c = unsafe { icu::ubrk_clone(p, &mut status) };
        if icu::u_failure(status) || c.is_null() {
            None
        } else {
            Some(c)
        }
    })
}

pub(super) fn byte_boundaries(bytes: &[u8]) -> impl Iterator<Item = usize> + '_ {
    let properties = CodePointMapData::<IndicConjunctBreak>::new();
    let mut previous = 0;
    GraphemeClusterSegmenter::new()
        .segment_utf8(bytes)
        .filter(move |&offset| {
            let preceding = &bytes[previous..offset];
            previous = offset;
            // ICU 79's GB9c joins Linker Extend* Consonant even if
            // no consonant precedes the linker.
            let next_bytes = &bytes[offset..];
            let Some(next) = next_bytes[..next_bytes.len().min(4)]
                .utf8_chunks()
                .next()
                .and_then(|chunk| chunk.valid().chars().next())
            else {
                return true;
            };
            if properties.get(next) != IndicConjunctBreak::Consonant {
                return true;
            }
            let tail = preceding
                .utf8_chunks()
                .last()
                .filter(|chunk| chunk.invalid().is_empty());
            !tail.is_some_and(|chunk| {
                chunk
                    .valid()
                    .chars()
                    .rev()
                    .map(|ch| properties.get(ch))
                    .find(|&property| property != IndicConjunctBreak::Extend)
                    == Some(IndicConjunctBreak::Linker)
            })
        })
}

fn utf16_boundaries(text: &str) -> impl Iterator<Item = usize> + '_ {
    let mut byte_offset = 0;
    let mut units = 0;
    byte_boundaries(text.as_bytes()).map(move |end| {
        units += text[byte_offset..end].encode_utf16().count();
        byte_offset = end;
        units
    })
}

/// `grapheme_ascii_check`: `None` when a byte is above 0x7f or a CR/LF pair
/// appears (a lone `\n` at the start is fine).
fn ascii_check(b: &[u8]) -> Option<usize> {
    for i in 0..b.len() {
        if b[i] > 0x7f {
            return None;
        }
        if b[i] == b'\n' && i > 0 && b[i - 1] == b'\r' {
            return None;
        }
    }
    Some(b.len())
}

fn haystack_offset(boundaries: &[(i32, usize)], offset: i32) -> Option<(usize, i32)> {
    let clusters = boundaries.len() - 1;
    let index = if offset < 0 {
        clusters.checked_sub(offset.unsigned_abs() as usize)?
    } else {
        offset as usize
    };
    boundaries.get(index).map(|&(units, _)| (index, units))
}

fn search_boundaries(text: &str) -> Vec<(i32, usize)> {
    let mut bytes = 0;
    let mut units = 0;
    byte_boundaries(text.as_bytes())
        .map(|end| {
            units += text[bytes..end].encode_utf16().count() as i32;
            bytes = end;
            (units, end)
        })
        .collect()
}

fn set_error(vm: &mut Vm, msg: &str) {
    super::set_custom_msg(vm, msg);
}

// ---- strlen ---------------------------------------------------------------------------

fn strlen(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let s = vm.zval_to_bytes_silent(&arg(a, 0));
    if ascii_check(&s).is_some() {
        return Zval::Long(s.len() as i64);
    }
    if std::str::from_utf8(&s).is_err() {
        super::error_set(
            vm,
            icu::U_INVALID_CHAR_FOUND,
            "Error converting input string to UTF-16",
        );
        return Zval::Null;
    }
    let count = byte_boundaries(&s).skip(1).count();
    Zval::Long(count as i64)
}

// ---- strpos family --------------------------------------------------------------------

/// `OUTSIDE_STRING(v, len)`: the offset is a byte offset guard even though the
/// search offset counts graphemes.
fn outside_string(v: i64, len: usize) -> bool {
    v > len as i64 || (v < 0 && (-v) as usize > len) || v == i64::MIN
}

/// `grapheme_strpos_utf16` (grapheme_util.c:95). `last` searches backwards,
/// `ignore_case` lowers the collator strength. `byte_pos` receives the
/// byte offset of the match in the original UTF-8 input.
fn strpos_utf16(
    vm: &mut Vm,
    haystack: &[u8],
    needle: &[u8],
    offset: i32,
    ignore_case: bool,
    last: bool,
    locale: &[u8],
    byte_pos: Option<&mut usize>,
) -> i32 {
    if haystack.is_empty() && !needle.is_empty() {
        return -1;
    }
    let Ok(haystack_text) = std::str::from_utf8(haystack) else {
        super::set_error_code(vm, 0);
        set_error(vm, "Error converting input string to UTF-16");
        return -1;
    };
    let Some(un) = utf16_of(needle) else {
        super::set_error_code(vm, 0);
        set_error(vm, "Error converting needle string to UTF-16");
        return -1;
    };
    let boundaries = search_boundaries(haystack_text);
    let offset_info = haystack_offset(&boundaries, offset);
    if un.is_empty() {
        let Some((index, _)) = offset_info else {
            vm.arg_value_error(3, "must be contained in argument #1 ($haystack)");
            return -1;
        };
        return if last && offset >= 0 {
            (boundaries.len() - 1) as i32
        } else {
            index as i32
        };
    }
    let uh: Vec<_> = haystack_text.encode_utf16().collect();
    let Some(bi) = get_bi() else {
        set_error(vm, "Failed to get iterator");
        return -1;
    };
    let mut status: i32 = U_ZERO_ERROR;
    unsafe { icu::ubrk_setText(bi, uh.as_ptr(), uh.len() as i32, &mut status) };
    if icu::u_failure(status) {
        super::set_error_code(vm, status);
        set_error(vm, "Failed to set up iterator");
        unsafe { icu::ubrk_close(bi) };
        return -1;
    }
    status = U_ZERO_ERROR;
    let cl = icu::cstring(locale);
    let src = unsafe {
        icu::usearch_open(
            un.as_ptr(),
            un.len() as i32,
            uh.as_ptr(),
            uh.len() as i32,
            cl.as_ptr(),
            bi,
            &mut status,
        )
    };
    if icu::u_failure(status) || src.is_null() {
        super::set_error_code(vm, status);
        set_error(vm, "Error creating search object");
        unsafe { icu::ubrk_close(bi) };
        return -1;
    }
    if ignore_case {
        let coll = unsafe { icu::usearch_getCollator(src) };
        status = U_ZERO_ERROR;
        unsafe {
            icu::ucol_setAttribute(coll, UCOL_ATTRIBUTE_STRENGTH, UCOL_SECONDARY, &mut status)
        };
        if icu::u_failure(status) {
            super::set_error_code(vm, status);
            set_error(vm, "Error setting collation strength");
            unsafe {
                icu::usearch_close(src);
                icu::ubrk_close(bi);
            }
            return -1;
        }
        unsafe { icu::usearch_reset(src) };
    }
    let Some((_, offset_pos)) = offset_info else {
        vm.arg_value_error(3, "must be contained in argument #1 ($haystack)");
        unsafe {
            icu::usearch_close(src);
            icu::ubrk_close(bi);
        }
        return -1;
    };
    let boundary = |offset| boundaries.binary_search_by_key(&offset, |&(units, _)| units);
    let valid_match = |start| {
        start != USEARCH_DONE
            && boundary(start).is_ok()
            && boundary(start + unsafe { icu::usearch_getMatchedLength(src) }).is_ok()
    };
    if offset != 0 {
        status = U_ZERO_ERROR;
        unsafe { icu::usearch_setOffset(src, if last { 0 } else { offset_pos }, &mut status) };
        if icu::u_failure(status) {
            super::set_error_code(vm, status);
            set_error(vm, "Invalid search offset");
            unsafe {
                icu::usearch_close(src);
                icu::ubrk_close(bi);
            }
            return -1;
        }
    }
    let mut char_pos;
    if last {
        if offset >= 0 {
            char_pos = unsafe { icu::usearch_last(src, &mut status) };
            while !icu::u_failure(status) && char_pos >= offset_pos && !valid_match(char_pos) {
                // ICU reports an ignorable needle as a zero-length match.
                // PHP rejects it when that position is inside a cluster.
                if unsafe { icu::usearch_getMatchedLength(src) } == 0 {
                    char_pos = USEARCH_DONE;
                    break;
                }
                char_pos = unsafe { icu::usearch_previous(src, &mut status) };
            }
            if char_pos < offset_pos {
                char_pos = USEARCH_DONE;
            }
        } else {
            // searching backwards is unreliable, so walk forwards
            let mut prev = USEARCH_DONE;
            let mut search_from = 0;
            loop {
                char_pos = unsafe { icu::usearch_next(src, &mut status) };
                if char_pos == USEARCH_DONE || char_pos > offset_pos {
                    char_pos = prev;
                    break;
                }
                if valid_match(char_pos) {
                    prev = char_pos;
                }
                let index = boundaries.partition_point(|&(units, _)| units <= char_pos);
                let Some(&(next, _)) = boundaries.get(index) else {
                    char_pos = prev;
                    break;
                };
                if next <= search_from {
                    char_pos = prev;
                    break;
                }
                search_from = next;
                unsafe { icu::usearch_setOffset(src, next, &mut status) };
                if icu::u_failure(status) {
                    super::set_error_code(vm, status);
                    set_error(vm, "Invalid search offset");
                    unsafe {
                        icu::usearch_close(src);
                        icu::ubrk_close(bi);
                    }
                    return -1;
                }
            }
        }
    } else {
        char_pos = unsafe { icu::usearch_next(src, &mut status) };
        let mut search_from = offset_pos;
        while !icu::u_failure(status) && char_pos != USEARCH_DONE && !valid_match(char_pos) {
            if unsafe { icu::usearch_getMatchedLength(src) } == 0 {
                char_pos = USEARCH_DONE;
                break;
            }
            let index =
                boundaries.partition_point(|&(units, _)| units <= char_pos.max(search_from));
            let Some(&(next, _)) = boundaries.get(index) else {
                char_pos = USEARCH_DONE;
                break;
            };
            search_from = next;
            unsafe { icu::usearch_setOffset(src, next, &mut status) };
            char_pos = unsafe { icu::usearch_next(src, &mut status) };
        }
    }
    if icu::u_failure(status) {
        super::set_error_code(vm, status);
        set_error(vm, "Error looking up string");
        unsafe {
            icu::usearch_close(src);
            icu::ubrk_close(bi);
        }
        return -1;
    }
    let ret = boundary(char_pos).map_or(-1, |index| {
        if let Some(position) = byte_pos {
            *position = boundaries[index].1;
        }
        index as i32
    });
    unsafe {
        icu::usearch_close(src);
        icu::ubrk_close(bi);
    }
    ret
}

fn lower(b: &[u8]) -> Vec<u8> {
    b.to_ascii_lowercase()
}

/// `php_memnstr`: byte search from `from`. An empty needle matches at `from`
/// (Rust's `windows(0)` yields nothing, so it needs its own arm).
fn find(haystack: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if from > haystack.len() || needle.len() > haystack.len() {
        return None;
    }
    if needle.is_empty() {
        return Some(from);
    }
    haystack[from..]
        .windows(needle.len())
        .position(|w| w == needle)
        .map(|p| p + from)
}

fn parse_offset(vm: &mut Vm, a: &[Zval], haystack_len: usize) -> Option<i64> {
    let l = if has_arg(a, 2) {
        to_long(&arg(a, 2))
    } else {
        0
    };
    if outside_string(l, haystack_len) {
        vm.arg_value_error(3, "must be contained in argument #1 ($haystack)");
        return None;
    }
    Some(l)
}

/// The `?string $locale` parameter both families end with; it sits at a
/// different index in each signature.
fn locale_arg_at(vm: &Vm, a: &[Zval], i: usize) -> Vec<u8> {
    if has_arg(a, i) {
        vm.zval_to_bytes_silent(&arg(a, i))
    } else {
        Vec::new()
    }
}

fn locale_arg(vm: &Vm, a: &[Zval]) -> Vec<u8> {
    locale_arg_at(vm, a, 3)
}

fn strpos(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    do_strpos(vm, a, false, false)
}
fn stripos(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    do_strpos(vm, a, true, false)
}
fn strrpos(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    do_strpos(vm, a, false, true)
}
fn strripos(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    do_strpos(vm, a, true, true)
}

fn do_strpos(vm: &mut Vm, a: &mut [Zval], ignore_case: bool, last: bool) -> Zval {
    let haystack = vm.zval_to_bytes_silent(&arg(a, 0));
    let needle = vm.zval_to_bytes_silent(&arg(a, 1));
    let Some(l) = parse_offset(vm, a, haystack.len()) else {
        return Zval::Null;
    };
    let offset = l as i32;
    let locale = locale_arg(vm, a);
    let hay_ascii = ascii_check(&haystack).is_some();
    let needle_ascii = ascii_check(&needle).is_some();
    let noffset = if offset >= 0 {
        offset as usize
    } else {
        (haystack.len() as i32 + offset) as usize
    };
    if !last {
        // `grapheme_stripos` checks its case-insensitive ASCII path first; the
        // case-sensitive search has to wait for that path to fail
        if ignore_case && hay_ascii {
            let hd = lower(&haystack);
            let nd = lower(&needle);
            if let Some(p) = find(&hd, &nd, noffset) {
                return Zval::Long(p as i64);
            }
            if needle_ascii {
                return Zval::Bool(false);
            }
        }
        if offset >= 0 && hay_ascii {
            if let Some(p) = find(&haystack, &needle, noffset) {
                return Zval::Long(p as i64);
            }
            if needle_ascii {
                return Zval::Bool(false);
            }
        }
    } else if hay_ascii {
        let hd = if ignore_case {
            lower(&haystack)
        } else {
            haystack.clone()
        };
        let nd = if ignore_case {
            lower(&needle)
        } else {
            needle.clone()
        };
        let r = strrpos_ascii(&hd, &nd, offset);
        if r >= 0 {
            return Zval::Long(r);
        }
        if needle_ascii {
            return Zval::Bool(false);
        }
    }
    let r = strpos_utf16(
        vm,
        &haystack,
        &needle,
        offset,
        ignore_case,
        last,
        &locale,
        None,
    );
    if r >= 0 {
        Zval::Long(r as i64)
    } else {
        Zval::Bool(false)
    }
}

/// `grapheme_strrpos_ascii` (grapheme_util.c:347).
fn strrpos_ascii(haystack: &[u8], needle: &[u8], offset: i32) -> i64 {
    let hl = haystack.len();
    let nl = needle.len();
    if nl > hl {
        return -1;
    }
    let (p, e): (usize, i64) = if offset >= 0 {
        (offset as usize, (hl - nl) as i64)
    } else if nl > (-offset) as usize {
        (0, (hl - nl) as i64)
    } else {
        (0, hl as i64 + offset as i64)
    };
    let mut e = e;
    let extra = if offset > 0 { offset as i64 } else { 0 };
    while e >= p as i64 {
        let s = e as usize;
        if &haystack[s..s + nl] == needle {
            return e - p as i64 + extra;
        }
        e -= 1;
    }
    -1
}

// ---- substr ---------------------------------------------------------------------------

fn substr(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let s = vm.zval_to_bytes_silent(&arg(a, 0));
    let lstart = to_long(&arg(a, 1));
    let no_length = !has_arg(a, 2) || arg(a, 2).is_null();
    let length = if no_length {
        s.len() as i64
    } else {
        to_long(&arg(a, 2))
    };
    if !(i32::MIN as i64..=i32::MAX as i64).contains(&lstart) {
        vm.arg_value_error(2, "is too large");
        return Zval::Null;
    }
    let start = lstart as i32;
    if !(i32::MIN as i64..=i32::MAX as i64).contains(&length) {
        vm.arg_value_error(3, "is too large");
        return Zval::Null;
    }
    if ascii_check(&s).is_some() {
        let (sub, _sub_len) = substr_ascii(&s, start, length as i32);
        return match sub {
            Some(r) => Zval::Str(ZStr::new(r)),
            None => {
                super::error_set(vm, super::U_ILLEGAL_ARGUMENT_ERROR, "invalid parameters");
                Zval::Bool(false)
            }
        };
    }
    if std::str::from_utf8(&s).is_err() {
        super::error_set(
            vm,
            icu::U_INVALID_CHAR_FOUND,
            "Error converting input string to UTF-16",
        );
        return Zval::Bool(false);
    }
    let count = if start < 0 || length < 0 {
        byte_boundaries(&s).skip(1).count() as i64
    } else {
        0
    };
    let first = if start < 0 {
        (count + i64::from(start)).max(0)
    } else {
        i64::from(start)
    };
    let mut boundaries = byte_boundaries(&s);
    let Some(begin) = boundaries.nth(first as usize) else {
        return Zval::Str(ZStr::empty());
    };
    let clusters = if length < 0 {
        (count + length - first).max(0)
    } else {
        length
    };
    let end = if clusters == 0 {
        begin
    } else {
        boundaries.nth(clusters as usize - 1).unwrap_or(s.len())
    };
    Zval::Str(ZStr::from_slice(&s[begin..end]))
}

/// `grapheme_substr_ascii` (grapheme_util.c:47): the byte-slice fast path.
/// `None` when the string is longer than `INT32_MAX`.
fn substr_ascii(s: &[u8], f: i32, l: i32) -> (Option<Vec<u8>>, usize) {
    if s.len() > i32::MAX as usize {
        return (None, 0);
    }
    let n = s.len() as i32;
    let mut f = f;
    if f < 0 {
        f = n + f;
        if f < 0 {
            f = 0;
        }
    } else if f > n {
        f = n;
    }
    let mut l = l;
    if l < 0 {
        l = (n - f) + l;
        if l < 0 {
            l = 0;
        }
    } else if l > n - f {
        l = n - f;
    }
    let start = f as usize;
    let end = (f + l) as usize;
    (Some(s[start..end].to_vec()), l as usize)
}

// ---- strstr family --------------------------------------------------------------------

fn strstr(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    do_strstr(vm, a, false)
}
fn stristr(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    do_strstr(vm, a, true)
}

fn do_strstr(vm: &mut Vm, a: &mut [Zval], ignore_case: bool) -> Zval {
    let haystack = vm.zval_to_bytes_silent(&arg(a, 0));
    let needle = vm.zval_to_bytes_silent(&arg(a, 1));
    let part = crate::vm::ops::truthy(&arg(a, 2));
    let locale = locale_arg(vm, a);
    if !ignore_case && ascii_check(&haystack).is_some() && ascii_check(&needle).is_some() {
        return match find(&haystack, &needle, 0) {
            Some(off) => {
                if part {
                    Zval::Str(ZStr::new(haystack[..off].to_vec()))
                } else {
                    Zval::Str(ZStr::new(haystack[off..].to_vec()))
                }
            }
            None => Zval::Bool(false),
        };
    }
    let mut p = 0;
    let ret = strpos_utf16(
        vm,
        &haystack,
        &needle,
        0,
        ignore_case,
        false,
        &locale,
        Some(&mut p),
    );
    if ret < 0 {
        return Zval::Bool(false);
    }
    if part {
        Zval::Str(ZStr::new(haystack[..p].to_vec()))
    } else {
        Zval::Str(ZStr::new(haystack[p..].to_vec()))
    }
}

// ---- extract / str_split --------------------------------------------------------------

fn extract(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let s = vm.zval_to_bytes_silent(&arg(a, 0));
    let size = to_long(&arg(a, 1));
    let etype = if has_arg(a, 2) {
        to_long(&arg(a, 2))
    } else {
        EXTR_COUNT
    };
    let mut lstart = if has_arg(a, 3) {
        to_long(&arg(a, 3))
    } else {
        0
    };
    if lstart < 0 {
        lstart += s.len() as i64;
    }
    // the by-ref parameter must be read without dereferencing
    let next_ref = match a.get(4) {
        Some(Zval::Ref(r)) if !a[4].is_undef() => Some(r.clone()),
        _ => None,
    };
    if let Some(r) = &next_ref {
        vm.assign_to_typed_ref(r, Zval::Long(lstart));
    }
    if !(EXTR_COUNT..=EXTR_MAXCHARS).contains(&etype) {
        vm.arg_value_error(
            3,
            "must be one of GRAPHEME_EXTR_COUNT, GRAPHEME_EXTR_MAXBYTES, or GRAPHEME_EXTR_MAXCHARS",
        );
        return Zval::Null;
    }
    if lstart > i32::MAX as i64 || lstart < 0 || lstart as usize >= s.len() {
        super::error_set(
            vm,
            super::U_ILLEGAL_ARGUMENT_ERROR,
            "start not contained in string",
        );
        return Zval::Bool(false);
    }
    if size < 0 {
        vm.arg_value_error(2, "must be greater than or equal to 0");
        return Zval::Null;
    }
    if size > i32::MAX as i64 {
        vm.arg_value_error(2, "is too large");
        return Zval::Null;
    }
    if size == 0 {
        return Zval::Str(ZStr::empty());
    }
    let mut start = lstart as usize;
    // move to the next character boundary when the offset splits one
    while start < s.len() && !matches!(s[start], 0..=0x7f | 0xc2..=0xf4) {
        start += 1;
    }
    if start >= s.len() {
        super::error_set(
            vm,
            super::U_ILLEGAL_ARGUMENT_ERROR,
            "grapheme_extract: invalid input string",
        );
        return Zval::Bool(false);
    }
    let pstr = &s[start..];
    let remaining = pstr.len();
    let probe = (size as usize + 1).min(remaining);
    if ascii_check(&pstr[..probe]).is_some() {
        let n = (size as usize).min(remaining);
        if let Some(r) = &next_ref {
            vm.assign_to_typed_ref(r, Zval::Long((start + n) as i64));
        }
        return Zval::Str(ZStr::new(pstr[..n].to_vec()));
    }
    let ret = extract_end(etype, size as usize, pstr);
    if let Some(r) = &next_ref {
        vm.assign_to_typed_ref(r, Zval::Long((start + ret) as i64));
    }
    Zval::Str(ZStr::from_slice(&pstr[..ret]))
}

fn extract_end(etype: i64, size: usize, bytes: &[u8]) -> usize {
    let boundaries = byte_boundaries(bytes).skip(1);
    if etype == EXTR_COUNT {
        return boundaries.take(size).last().unwrap_or(0);
    }
    if etype == EXTR_MAXBYTES {
        return boundaries
            .take_while(|&end| end <= size)
            .last()
            .unwrap_or(0);
    }
    let mut count = 0;
    let mut previous = 0;
    for end in boundaries {
        count += bytes[previous..end]
            .utf8_chunks()
            .map(|chunk| chunk.valid().chars().count() + usize::from(!chunk.invalid().is_empty()))
            .sum::<usize>();
        if count > size {
            break;
        }
        previous = end;
    }
    previous
}

fn str_split(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let s = vm.zval_to_bytes_silent(&arg(a, 0));
    let split_len = if has_arg(a, 1) {
        to_long(&arg(a, 1))
    } else {
        1
    };
    if split_len <= 0 || split_len > (u32::MAX / 4) as i64 {
        vm.arg_value_error(
            2,
            &format!(
                "must be greater than 0 and less than or equal to {}",
                u32::MAX / 4
            ),
        );
        return Zval::Null;
    }
    let mut out = crate::array::ZArray::new();
    let boundaries = byte_boundaries(&s).skip(1);
    let mut start = 0;
    for (index, end) in boundaries.enumerate() {
        if (index + 1) % split_len as usize == 0 {
            out.push(Zval::Str(ZStr::from_slice(&s[start..end])));
            start = end;
        }
    }
    if start < s.len() {
        out.push(Zval::Str(ZStr::from_slice(&s[start..])));
    }
    Zval::arr(out)
}

// ---- levenshtein ----------------------------------------------------------------------

fn levenshtein(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let Some(mut s1) = vm.to_zstr(&arg(a, 0)) else {
        return Zval::Null;
    };
    let Some(mut s2) = vm.to_zstr(&arg(a, 1)) else {
        return Zval::Null;
    };
    let cost_ins = if has_arg(a, 2) {
        to_long(&arg(a, 2))
    } else {
        1
    };
    let cost_rep = if has_arg(a, 3) {
        to_long(&arg(a, 3))
    } else {
        1
    };
    let cost_del = if has_arg(a, 4) {
        to_long(&arg(a, 4))
    } else {
        1
    };
    // grapheme_levenshtein's $locale is the sixth parameter
    let locale = locale_arg_at(vm, a, 5);
    let max = (u32::MAX / 4) as i64;
    for (i, c) in [cost_ins, cost_rep, cost_del].iter().enumerate() {
        if *c <= 0 || *c > max {
            vm.arg_value_error(
                i + 3,
                &format!("must be greater than 0 and less than or equal to {max}"),
            );
            return Zval::Null;
        }
    }
    // symmetric costs allow the shorter string to be the column
    if s1.len() < s2.len() && cost_ins == cost_rep && cost_rep == cost_del {
        std::mem::swap(&mut s1, &mut s2);
    }

    let Ok(text1) = std::str::from_utf8(s1.as_bytes()) else {
        super::set_error_code(vm, 0);
        set_error(vm, "Error converting input string to UTF-16");
        return Zval::Bool(false);
    };
    let Some(u1) = levenshtein_utf16(text1) else {
        return Zval::Null;
    };
    // `ZEND_HAS_OOM()`: the conversion's allocation tripped memory_limit, and
    // the O(n^2) loop below would run to completion before the VM noticed.
    if crate::mem::overflow_pending() {
        return Zval::Null;
    }
    let Ok(text2) = std::str::from_utf8(s2.as_bytes()) else {
        super::set_error_code(vm, 0);
        set_error(vm, "Error converting input string to UTF-16");
        return Zval::Bool(false);
    };
    let Some(u2) = levenshtein_utf16(text2) else {
        return Zval::Null;
    };
    if crate::mem::overflow_pending() {
        return Zval::Null;
    }
    let len1 = utf16_boundaries(text1).skip(1).count();
    let len2 = utf16_boundaries(text2).skip(1).count();
    if len1 == 0 {
        return Zval::Long(len2 as i64 * cost_ins);
    }
    if len2 == 0 {
        return Zval::Long(len1 as i64 * cost_del);
    }

    let collator = match super::native_collation::GraphemeCollator::open(&locale) {
        Ok(collator) => collator,
        Err(code) => {
            super::error_set(vm, code, "Error on ucol_open");
            return Zval::Bool(false);
        }
    };
    let Some(mut p1) = levenshtein_row(len2 + 1) else {
        return Zval::Null;
    };
    let Some(mut p2) = levenshtein_row(len2 + 1) else {
        return Zval::Null;
    };
    p1.extend((0..=len2 as i64).map(|i| i * cost_ins));
    p2.resize(len2 + 1, 0);

    let mut start1 = 0;
    for end1 in utf16_boundaries(text1).skip(1) {
        let cluster1 = &u1[start1..end1];
        p2[0] = p1[0] + cost_del;
        let mut start2 = 0;
        for (i, end2) in utf16_boundaries(text2).skip(1).enumerate() {
            let cluster2 = &u2[start2..end2];
            let eq = collator.equal(cluster1, cluster2);
            let replace = p1[i] + if eq { 0 } else { cost_rep };
            p2[i + 1] = replace.min(p1[i + 1] + cost_del).min(p2[i] + cost_ins);
            start2 = end2;
        }
        start1 = end1;
        std::mem::swap(&mut p1, &mut p2);
    }
    Zval::Long(p1[len2])
}

fn levenshtein_utf16(text: &str) -> Option<Vec<u16>> {
    let capacity = text.encode_utf16().count().checked_add(1)?;
    let mut units = Vec::new();
    if crate::mem::demand_raw(capacity.checked_mul(2)?) {
        return None;
    }
    crate::mem::raw_next();
    units.try_reserve_exact(capacity).ok()?;
    units.extend(text.encode_utf16());
    Some(units)
}

fn levenshtein_row(capacity: usize) -> Option<Vec<i64>> {
    let mut row = Vec::new();
    if crate::mem::demand_raw(capacity.checked_mul(size_of::<i64>())?) {
        return None;
    }
    crate::mem::raw_next();
    row.try_reserve_exact(capacity).ok()?;
    (!crate::mem::overflow_pending()).then_some(row)
}

pub static FUNCS: &[(&str, BuiltinFn)] = &[
    ("grapheme_strlen", strlen),
    ("grapheme_strpos", strpos),
    ("grapheme_stripos", stripos),
    ("grapheme_strrpos", strrpos),
    ("grapheme_strripos", strripos),
    ("grapheme_substr", substr),
    ("grapheme_strstr", strstr),
    ("grapheme_stristr", stristr),
    ("grapheme_str_split", str_split),
    ("grapheme_levenshtein", levenshtein),
    ("grapheme_extract", extract),
];
