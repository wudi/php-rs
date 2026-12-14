//! ext/intl/grapheme: the `grapheme_*` functions (grapheme_string.c and
//! grapheme_util.c). ICU's character break iterator defines the clusters and
//! `usearch_*` (over a collator) does the searching; this is PHP's ASCII fast
//! paths, offset bookkeeping and the returned byte ranges.

use super::icu::{self, U_ZERO_ERROR};
use crate::args::Arguments as CallArgs;
use crate::vm::Vm;
use crate::vm::ops::to_long;
use crate::zval::{ZStr, Zval};

use super::super::{arg, has_arg};

/// `GRAPHEME_EXTRACT_TYPE_*` (grapheme.h:24).
const EXTR_COUNT: i64 = 0;
const EXTR_MAXBYTES: i64 = 1;
const EXTR_MAXCHARS: i64 = 2;

const UBRK_CHARACTER: i32 = 0;
const UBRK_DONE: i32 = -1;
const USEARCH_DONE: i32 = -1;
const UCOL_EQUAL: i32 = 0;
const UCOL_SECONDARY: i32 = 1;
/// `UCOL_STRENGTH`
const UCOL_ATTRIBUTE_STRENGTH: i32 = 5;
const UCOL_NUMERIC_COLLATION: i32 = 7;
const UCOL_OFF: i32 = 16;

// ---- shared conversions ---------------------------------------------------------------

fn utf16_of(b: &[u8]) -> Option<Vec<u16>> {
    let mut status: i32 = U_ZERO_ERROR;
    let mut len = 0i32;
    unsafe {
        icu::u_strFromUTF8(
            std::ptr::null_mut(),
            0,
            &mut len,
            b.as_ptr() as *const _,
            b.len() as i32,
            &mut status,
        );
    }
    if status != super::U_BUFFER_OVERFLOW_ERROR && status != super::U_STRING_NOT_TERMINATED_WARNING
    {
        if !icu::u_failure(status) && len == 0 {
            return Some(Vec::new());
        }
        return None;
    }
    let bytes = (len as usize).saturating_add(1).saturating_mul(2);
    if crate::mem::demand_raw(bytes) {
        return Some(Vec::new());
    }
    let mut out = vec![0u16; len as usize + 1];
    status = U_ZERO_ERROR;
    let mut got = 0i32;
    unsafe {
        icu::u_strFromUTF8(
            out.as_mut_ptr(),
            out.len() as i32,
            &mut got,
            b.as_ptr() as *const _,
            b.len() as i32,
            &mut status,
        );
    }
    if icu::u_failure(status) {
        return None;
    }
    out.truncate(got.max(0) as usize);
    Some(out)
}

pub(super) fn utf8_of(s: &[u16]) -> Option<Vec<u8>> {
    let mut status: i32 = U_ZERO_ERROR;
    let mut len = 0i32;
    unsafe {
        icu::u_strToUTF8(
            std::ptr::null_mut(),
            0,
            &mut len,
            s.as_ptr(),
            s.len() as i32,
            &mut status,
        );
    }
    if status != super::U_BUFFER_OVERFLOW_ERROR && status != super::U_STRING_NOT_TERMINATED_WARNING
    {
        if !icu::u_failure(status) && len == 0 {
            return Some(Vec::new());
        }
        return None;
    }
    let mut out = vec![0u8; len as usize + 1];
    status = U_ZERO_ERROR;
    let mut got = 0i32;
    unsafe {
        icu::u_strToUTF8(
            out.as_mut_ptr() as *mut _,
            len + 1,
            &mut got,
            s.as_ptr(),
            s.len() as i32,
            &mut status,
        );
    }
    if icu::u_failure(status) {
        return None;
    }
    out.truncate(got.max(0) as usize);
    Some(out)
}

/// `grapheme_get_break_iterator`: a clone of the shared character iterator.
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

fn count_graphemes(bi: *mut icu::UBreakIterator, s: &[u16]) -> i32 {
    let mut status: i32 = U_ZERO_ERROR;
    unsafe { icu::ubrk_setText(bi, s.as_ptr(), s.len() as i32, &mut status) };
    let mut n = 0;
    loop {
        let pos = unsafe { icu::ubrk_next(bi) };
        if pos == UBRK_DONE {
            break;
        }
        n += 1;
    }
    n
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

/// `grapheme_get_haystack_offset`: turn a grapheme index into a UTF-16 offset.
fn haystack_offset(bi: *mut icu::UBreakIterator, offset: i32) -> i32 {
    if offset == 0 {
        return 0;
    }
    let forward = offset > 0;
    let mut off = offset;
    if forward {
        unsafe { icu::ubrk_first(bi) };
    } else {
        unsafe { icu::ubrk_last(bi) };
    }
    let mut pos = 0;
    while pos != UBRK_DONE && off != 0 {
        pos = unsafe {
            if forward {
                icu::ubrk_next(bi)
            } else {
                icu::ubrk_previous(bi)
            }
        };
        if pos != UBRK_DONE {
            off += if forward { -1 } else { 1 };
        }
    }
    if off != 0 { -1 } else { pos }
}

fn set_error(vm: &mut Vm, msg: &str) {
    super::set_custom_msg(vm, msg);
}

// ---- strlen ---------------------------------------------------------------------------

fn strlen(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    super::error_reset(vm);
    let s = vm.zval_to_bytes_silent(&arg(a, 0));
    if ascii_check(&s).is_some() {
        return Zval::Long(s.len() as i64);
    }
    let Some(u) = utf16_of(&s) else {
        super::set_error_code(vm, icu::U_INVALID_CHAR_FOUND);
        set_error(vm, "Error converting input string to UTF-16");
        return Zval::Null;
    };
    let Some(bi) = get_bi() else {
        return Zval::Bool(false);
    };
    let n = count_graphemes(bi, &u);
    unsafe { icu::ubrk_close(bi) };
    if n >= 0 {
        Zval::Long(n as i64)
    } else {
        Zval::Bool(false)
    }
}

// ---- strpos family --------------------------------------------------------------------

/// `OUTSIDE_STRING(v, len)`: the offset is a byte offset guard even though the
/// search offset counts graphemes.
fn outside_string(v: i64, len: usize) -> bool {
    v > len as i64 || (v < 0 && (-v) as usize > len) || v == i64::MIN
}

/// Find the next match that starts at or after `from`. When `from` falls inside
/// a contraction (such as a Thai prevowel and its consonant), ICU returns the
/// match that starts at the contraction before `from`. Advance across grapheme
/// boundaries so overlapping matches are not missed and negative-offset loops
/// cannot stall.
fn usearch_next_from(
    src: *mut icu::UStringSearch,
    bi: *mut icu::UBreakIterator,
    from: i32,
    status: &mut i32,
) -> i32 {
    let mut pos = unsafe { icu::usearch_next(src, status) };
    let mut boundary = from;
    while !icu::u_failure(*status) && pos != USEARCH_DONE && pos < from {
        boundary = unsafe { icu::ubrk_following(bi, boundary) };
        if boundary == UBRK_DONE {
            return USEARCH_DONE;
        }
        unsafe { icu::usearch_setOffset(src, boundary, status) };
        pos = unsafe { icu::usearch_next(src, status) };
    }
    pos
}

/// `grapheme_strpos_utf16` (grapheme_util.c:95). `last` searches backwards,
/// `ignore_case` lowers the collator strength; `uchar_pos` receives the UTF-16
/// index the match starts at.
#[allow(
    clippy::too_many_arguments,
    reason = "The ICU search receives the converted strings, offsets and comparison mode"
)]
fn strpos_utf16(
    vm: &mut Vm,
    haystack: &[u8],
    needle: &[u8],
    offset: i32,
    ignore_case: bool,
    last: bool,
    locale: &[u8],
    uchar_pos: Option<&mut i32>,
) -> i32 {
    if haystack.is_empty() && !needle.is_empty() {
        return -1;
    }
    let Some(uh) = utf16_of(haystack) else {
        super::set_error_code(vm, icu::U_INVALID_CHAR_FOUND);
        set_error(vm, "Error converting input string to UTF-16");
        return -1;
    };
    let Some(un) = utf16_of(needle) else {
        super::set_error_code(vm, icu::U_INVALID_CHAR_FOUND);
        set_error(vm, "Error converting needle string to UTF-16");
        return -1;
    };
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
    let mut offset_pos = 0;
    if un.is_empty() {
        offset_pos = haystack_offset(bi, offset);
        if offset_pos == -1 {
            vm.arg_value_error(3, "must be contained in argument #1 ($haystack)");
            unsafe { icu::ubrk_close(bi) };
            return -1;
        }
        let ret = if last && offset >= 0 {
            count_graphemes(bi, &uh)
        } else {
            count_graphemes(bi, &uh[..offset_pos.max(0) as usize])
        };
        unsafe { icu::ubrk_close(bi) };
        return ret;
    }
    status = U_ZERO_ERROR;
    let cl = icu::cstring(locale);
    let coll = unsafe { icu::ucol_open(cl.as_ptr(), &mut status) };
    if icu::u_failure(status) || coll.is_null() {
        super::set_error_code(vm, status);
        set_error(vm, "Error creating search object");
        unsafe { icu::ubrk_close(bi) };
        return -1;
    }
    // ICU string search does not support numeric collation (e.g. en-u-kn-true).
    unsafe { icu::ucol_setAttribute(coll, UCOL_NUMERIC_COLLATION, UCOL_OFF, &mut status) };
    if icu::u_failure(status) {
        super::set_error_code(vm, status);
        set_error(vm, "Error creating search object");
        unsafe {
            icu::ucol_close(coll);
            icu::ubrk_close(bi);
        }
        return -1;
    }
    if ignore_case {
        unsafe {
            icu::ucol_setAttribute(coll, UCOL_ATTRIBUTE_STRENGTH, UCOL_SECONDARY, &mut status)
        };
        if icu::u_failure(status) {
            super::set_error_code(vm, status);
            set_error(vm, "Error setting collation strength");
            unsafe {
                icu::ucol_close(coll);
                icu::ubrk_close(bi);
            }
            return -1;
        }
    }
    let src = unsafe {
        icu::usearch_openFromCollator(
            un.as_ptr(),
            un.len() as i32,
            uh.as_ptr(),
            uh.len() as i32,
            coll,
            bi,
            &mut status,
        )
    };
    if icu::u_failure(status) || src.is_null() {
        super::set_error_code(vm, status);
        set_error(vm, "Error creating search object");
        unsafe {
            if !src.is_null() {
                icu::usearch_close(src);
            }
            icu::ucol_close(coll);
            icu::ubrk_close(bi);
        }
        return -1;
    }
    if offset != 0 {
        offset_pos = haystack_offset(bi, offset);
        if offset_pos == -1 {
            vm.arg_value_error(3, "must be contained in argument #1 ($haystack)");
            unsafe {
                icu::usearch_close(src);
                icu::ucol_close(coll);
                icu::ubrk_close(bi);
            }
            return -1;
        }
        status = U_ZERO_ERROR;
        unsafe { icu::usearch_setOffset(src, if last { 0 } else { offset_pos }, &mut status) };
        if icu::u_failure(status) {
            super::set_error_code(vm, status);
            set_error(vm, "Invalid search offset");
            unsafe {
                icu::usearch_close(src);
                icu::ucol_close(coll);
                icu::ubrk_close(bi);
            }
            return -1;
        }
    }
    let mut char_pos;
    if last {
        if offset >= 0 {
            char_pos = unsafe { icu::usearch_last(src, &mut status) };
            if char_pos < offset_pos {
                char_pos = USEARCH_DONE;
            }
        } else {
            // searching backwards is unreliable, so walk forwards
            let mut prev = USEARCH_DONE;
            let mut next = 0;
            loop {
                char_pos = usearch_next_from(src, bi, next, &mut status);
                if char_pos == USEARCH_DONE || char_pos > offset_pos {
                    char_pos = prev;
                    break;
                }
                prev = char_pos;
                next = unsafe { icu::ubrk_following(bi, char_pos) };
                if next == UBRK_DONE {
                    break;
                }
                unsafe { icu::usearch_setOffset(src, next, &mut status) };
                if icu::u_failure(status) {
                    super::set_error_code(vm, status);
                    set_error(vm, "Invalid search offset");
                    unsafe {
                        icu::usearch_close(src);
                        icu::ucol_close(coll);
                        icu::ubrk_close(bi);
                    }
                    return -1;
                }
            }
        }
    } else {
        char_pos = usearch_next_from(src, bi, offset_pos, &mut status);
    }
    if icu::u_failure(status) {
        super::set_error_code(vm, status);
        set_error(vm, "Error looking up string");
        unsafe {
            icu::usearch_close(src);
            icu::ucol_close(coll);
            icu::ubrk_close(bi);
        }
        return -1;
    }
    let ret = if char_pos != USEARCH_DONE && unsafe { icu::ubrk_isBoundary(bi, char_pos) } != 0 {
        if let Some(p) = uchar_pos {
            *p = unsafe { icu::u_countChar32(uh.as_ptr(), char_pos) };
        }
        count_graphemes(bi, &uh[..char_pos.max(0) as usize])
    } else {
        -1
    };
    unsafe {
        icu::usearch_close(src);
        icu::ucol_close(coll);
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

fn parse_offset(vm: &mut Vm, a: &CallArgs, haystack_len: usize) -> Option<i64> {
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
fn locale_arg_at(vm: &Vm, a: &CallArgs, i: usize) -> Vec<u8> {
    if has_arg(a, i) {
        vm.zval_to_bytes_silent(&arg(a, i))
    } else {
        Vec::new()
    }
}

fn locale_arg(vm: &Vm, a: &CallArgs) -> Vec<u8> {
    locale_arg_at(vm, a, 3)
}

fn strpos(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    do_strpos(vm, a, false, false)
}
fn stripos(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    do_strpos(vm, a, true, false)
}
fn strrpos(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    do_strpos(vm, a, false, true)
}
fn strripos(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    do_strpos(vm, a, true, true)
}

fn do_strpos(vm: &mut Vm, a: &mut CallArgs, ignore_case: bool, last: bool) -> Zval {
    super::error_reset(vm);
    let haystack = vm.zval_to_bytes_silent(&arg(a, 0));
    let needle = vm.zval_to_bytes_silent(&arg(a, 1));
    let Some(l) = parse_offset(vm, a, haystack.len()) else {
        return Zval::Null;
    };
    let offset = l as i32;
    let explicit_locale =
        has_arg(a, 3) && !arg(a, 3).is_null() && !vm.zval_to_bytes_silent(&arg(a, 3)).is_empty();
    let locale = locale_arg(vm, a);
    let hay_ascii = !explicit_locale && ascii_check(&haystack).is_some();
    let needle_ascii = !explicit_locale && ascii_check(&needle).is_some();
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

fn substr(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    super::error_reset(vm);
    let s = vm.zval_to_bytes_silent(&arg(a, 0));
    let lstart = to_long(&arg(a, 1));
    let no_length = !has_arg(a, 2) || arg(a, 2).is_null();
    let mut length = if no_length {
        s.len() as i64
    } else {
        to_long(&arg(a, 2))
    };
    if !(i32::MIN as i64..=i32::MAX as i64).contains(&lstart) {
        vm.arg_value_error(2, "is too large");
        return Zval::Null;
    }
    let mut start = lstart as i32;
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
    let Some(u) = utf16_of(&s) else {
        super::set_error_code(vm, icu::U_INVALID_CHAR_FOUND);
        set_error(vm, "Error converting input string to UTF-16");
        return Zval::Bool(false);
    };
    let Some(bi) = get_bi() else {
        return Zval::Bool(false);
    };
    let mut status: i32 = U_ZERO_ERROR;
    unsafe { icu::ubrk_setText(bi, u.as_ptr(), u.len() as i32, &mut status) };
    let forward = start >= 0;
    if forward {
        unsafe { icu::ubrk_first(bi) };
    } else {
        unsafe { icu::ubrk_last(bi) };
    }
    let mut sub_start = 0i32;
    while start != 0 {
        sub_start = unsafe {
            if forward {
                icu::ubrk_next(bi)
            } else {
                icu::ubrk_previous(bi)
            }
        };
        if sub_start == UBRK_DONE {
            break;
        }
        start += if forward { -1 } else { 1 };
    }
    if start != 0 {
        if start > 0 {
            unsafe { icu::ubrk_close(bi) };
            return Zval::Str(ZStr::empty());
        }
        sub_start = 0;
        unsafe { icu::ubrk_first(bi) };
    }
    if length >= s.len() as i64 {
        let r = utf8_of(&u[sub_start.max(0) as usize..]);
        unsafe { icu::ubrk_close(bi) };
        return match r {
            Some(v) => Zval::Str(ZStr::new(v)),
            None => {
                set_error(vm, "Error converting output string to UTF-8");
                Zval::Bool(false)
            }
        };
    }
    if length == 0 {
        unsafe { icu::ubrk_close(bi) };
        return Zval::Str(ZStr::empty());
    }
    let fwd = length >= 0;
    if !fwd {
        unsafe { icu::ubrk_last(bi) };
    }
    let mut sub_end = 0i32;
    while length != 0 {
        sub_end = unsafe {
            if fwd {
                icu::ubrk_next(bi)
            } else {
                icu::ubrk_previous(bi)
            }
        };
        if sub_end == UBRK_DONE {
            break;
        }
        length += if fwd { -1 } else { 1 };
    }
    unsafe { icu::ubrk_close(bi) };
    if sub_end == UBRK_DONE {
        if length < 0 {
            return Zval::Str(ZStr::empty());
        }
        sub_end = u.len() as i32;
    }
    if sub_start > sub_end {
        return Zval::Str(ZStr::empty());
    }
    match utf8_of(&u[sub_start as usize..sub_end as usize]) {
        Some(v) => Zval::Str(ZStr::new(v)),
        None => {
            set_error(vm, "Error converting output string to UTF-8");
            Zval::Bool(false)
        }
    }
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
        f += n;
        if f < 0 {
            f = 0;
        }
    } else if f > n {
        f = n;
    }
    let mut l = l;
    if l < 0 {
        l += n - f;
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

fn strstr(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    do_strstr(vm, a, false)
}
fn stristr(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    do_strstr(vm, a, true)
}

fn do_strstr(vm: &mut Vm, a: &mut CallArgs, ignore_case: bool) -> Zval {
    super::error_reset(vm);
    let haystack = vm.zval_to_bytes_silent(&arg(a, 0));
    let needle = vm.zval_to_bytes_silent(&arg(a, 1));
    let part = crate::vm::ops::truthy(&arg(a, 2));
    let explicit_locale =
        has_arg(a, 3) && !arg(a, 3).is_null() && !vm.zval_to_bytes_silent(&arg(a, 3)).is_empty();
    let locale = locale_arg(vm, a);
    if !explicit_locale
        && !ignore_case
        && ascii_check(&haystack).is_some()
        && ascii_check(&needle).is_some()
    {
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
    let mut uchar_pos = 0i32;
    let ret = strpos_utf16(
        vm,
        &haystack,
        &needle,
        0,
        ignore_case,
        false,
        &locale,
        Some(&mut uchar_pos),
    );
    if ret < 0 {
        return Zval::Bool(false);
    }
    // `U8_FWD_N`: advance that many code points
    let mut p = 0usize;
    for _ in 0..uchar_pos {
        let rest = &haystack[p..];
        match std::str::from_utf8(rest)
            .ok()
            .and_then(|s| s.chars().next())
        {
            Some(c) => p += c.len_utf8(),
            None => {
                p += 1;
            }
        }
    }
    if part {
        Zval::Str(ZStr::new(haystack[..p].to_vec()))
    } else {
        Zval::Str(ZStr::new(haystack[p..].to_vec()))
    }
}

// ---- extract / str_split --------------------------------------------------------------

fn extract(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    super::error_reset(vm);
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
    let next_ref = match a.get(4).as_deref() {
        Some(Zval::Ref(r)) if !(*a.at(4)).is_undef() => Some(r.clone()),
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
    // a heap UText (null argument) lets the iterator see the byte offsets
    let mut status: i32 = U_ZERO_ERROR;
    let utp = unsafe {
        icu::utext_openUTF8(
            std::ptr::null_mut(),
            pstr.as_ptr() as *const _,
            pstr.len() as i64,
            &mut status,
        )
    };
    if icu::u_failure(status) {
        super::set_error_code(vm, status);
        set_error(vm, "Error opening UTF-8 text");
        return Zval::Bool(false);
    }
    let Some(bi) = get_bi() else {
        return Zval::Bool(false);
    };
    status = U_ZERO_ERROR;
    unsafe { icu::ubrk_setUText(bi, utp, &mut status) };
    let ret = extract_iter(etype, bi, size as i32, pstr);
    unsafe {
        icu::utext_close(utp);
        icu::ubrk_close(bi);
    }
    if let Some(r) = &next_ref {
        vm.assign_to_typed_ref(r, Zval::Long((start + ret as usize) as i64));
    }
    Zval::Str(ZStr::new(pstr[..ret.max(0) as usize].to_vec()))
}

/// `grapheme_extract_{count,bytecount,charcount}_iter`.
fn extract_iter(etype: i64, bi: *mut icu::UBreakIterator, size: i32, pstr: &[u8]) -> i32 {
    match etype {
        EXTR_COUNT => {
            let mut ret = 0;
            let mut left = size;
            while left != 0 {
                let p = unsafe { icu::ubrk_next(bi) };
                if p == UBRK_DONE {
                    break;
                }
                ret = p;
                left -= 1;
            }
            ret
        }
        EXTR_MAXBYTES => {
            let mut ret = 0;
            loop {
                let p = unsafe { icu::ubrk_next(bi) };
                if p == UBRK_DONE || p > size {
                    break;
                }
                ret = p;
            }
            ret
        }
        _ => {
            // MAXCHARS: the code-point count is cumulative over the whole walk,
            // so it must live outside the per-cluster loop
            let mut ret = 0usize;
            let mut count: i32 = 0;
            let mut csize = size;
            loop {
                let pos = unsafe { icu::ubrk_next(bi) };
                if pos == UBRK_DONE {
                    break;
                }
                let mut bp = ret;
                while (bp as i32) < pos {
                    count += 1;
                    let prev = bp;
                    // U8_FWD_1: skip one code point's bytes
                    let c = pstr[bp];
                    bp += if c < 0x80 {
                        1
                    } else if c & 0xE0 == 0xC0 {
                        2
                    } else if c & 0xF0 == 0xE0 {
                        3
                    } else if c & 0xF8 == 0xF0 {
                        4
                    } else {
                        1
                    };
                    bp = bp.min(pstr.len());
                    if prev == bp {
                        csize = 0;
                        break;
                    }
                }
                if count > csize {
                    break;
                }
                ret = bp;
            }
            ret as i32
        }
    }
}

fn str_split(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    super::error_reset(vm);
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
    if s.is_empty() {
        return Zval::arr(crate::array::ZArray::new());
    }
    let mut status: i32 = U_ZERO_ERROR;
    let utp = unsafe {
        icu::utext_openUTF8(
            std::ptr::null_mut(),
            s.as_ptr() as *const _,
            s.len() as i64,
            &mut status,
        )
    };
    if icu::u_failure(status) {
        super::set_error_code(vm, status);
        set_error(vm, "Error opening UTF-8 text");
        return Zval::Bool(false);
    }
    let Some(bi) = get_bi() else {
        return Zval::Bool(false);
    };
    status = U_ZERO_ERROR;
    unsafe { icu::ubrk_setUText(bi, utp, &mut status) };
    let mut out = crate::array::ZArray::new();
    let mut pos = 0i32;
    let mut current = 0i32;
    let mut i: i64 = 0;
    let mut end = 0usize;
    let mut end_len;
    loop {
        end_len = pos - current;
        pos = unsafe { icu::ubrk_next(bi) };
        if pos == UBRK_DONE {
            break;
        }
        if i == split_len - 1 {
            out.push(Zval::Str(ZStr::from_slice(
                &s[current as usize..pos as usize],
            )));
            end = pos as usize;
            i = 0;
            current = pos;
        } else {
            i += 1;
        }
    }
    if i != 0 && end_len != 0 {
        out.push(Zval::Str(ZStr::new(
            s[end..end + end_len as usize].to_vec(),
        )));
    }
    unsafe {
        icu::utext_close(utp);
        icu::ubrk_close(bi);
    }
    Zval::arr(out)
}

// ---- levenshtein ----------------------------------------------------------------------

fn levenshtein(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let mut s1 = vm.zval_to_bytes_silent(&arg(a, 0));
    let mut s2 = vm.zval_to_bytes_silent(&arg(a, 1));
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

    let Some(u1) = utf16_of(&s1) else {
        super::set_error_code(vm, icu::U_INVALID_CHAR_FOUND);
        set_error(vm, "Error converting input string to UTF-16");
        return Zval::Bool(false);
    };
    // `ZEND_HAS_OOM()`: the conversion's allocation tripped memory_limit, and
    // the O(n^2) loop below would run to completion before the VM noticed.
    if crate::mem::overflow_pending() {
        return Zval::Null;
    }
    let Some(u2) = utf16_of(&s2) else {
        super::set_error_code(vm, icu::U_INVALID_CHAR_FOUND);
        set_error(vm, "Error converting input string to UTF-16");
        return Zval::Bool(false);
    };
    if crate::mem::overflow_pending() {
        return Zval::Null;
    }
    let Some(bi1) = get_bi() else {
        return Zval::Bool(false);
    };
    let Some(bi2) = get_bi() else {
        unsafe { icu::ubrk_close(bi1) };
        return Zval::Bool(false);
    };
    let len1 = count_graphemes(bi1, &u1);
    let len2 = count_graphemes(bi2, &u2);
    let mut st: i32 = U_ZERO_ERROR;
    unsafe { icu::ubrk_setText(bi1, u1.as_ptr(), u1.len() as i32, &mut st) };
    if icu::u_failure(st) {
        unsafe {
            icu::ubrk_close(bi1);
            icu::ubrk_close(bi2);
        }
        super::set_error_code(vm, st);
        set_error(vm, "Error on ubrk_setText for argument #1 ($string1)");
        return Zval::Bool(false);
    }
    unsafe { icu::ubrk_setText(bi2, u2.as_ptr(), u2.len() as i32, &mut st) };
    if icu::u_failure(st) {
        unsafe {
            icu::ubrk_close(bi1);
            icu::ubrk_close(bi2);
        }
        super::set_error_code(vm, st);
        set_error(vm, "Error on ubrk_setText for argument #2 ($string2)");
        return Zval::Bool(false);
    }
    let cl = icu::cstring(&locale);
    let coll = unsafe { icu::ucol_open(cl.as_ptr(), &mut st) };
    if icu::u_failure(st) {
        unsafe {
            icu::ubrk_close(bi1);
            icu::ubrk_close(bi2);
        }
        super::set_error_code(vm, st);
        set_error(vm, "Error on ucol_open");
        return Zval::Bool(false);
    }
    if len1 == 0 {
        unsafe {
            icu::ucol_close(coll);
            icu::ubrk_close(bi1);
            icu::ubrk_close(bi2);
        }
        return Zval::Long(len2 as i64 * cost_ins);
    }
    if len2 == 0 {
        unsafe {
            icu::ucol_close(coll);
            icu::ubrk_close(bi1);
            icu::ubrk_close(bi2);
        }
        return Zval::Long(len1 as i64 * cost_del);
    }
    let row_bytes = (len2 as usize)
        .saturating_add(1)
        .saturating_mul(std::mem::size_of::<i64>());
    if crate::mem::demand_raw(row_bytes.saturating_mul(2)) {
        unsafe {
            icu::ucol_close(coll);
            icu::ubrk_close(bi1);
            icu::ubrk_close(bi2);
        }
        return Zval::Null;
    }
    let mut p1: Vec<i64> = (0..=len2 as i64).map(|i| i * cost_ins).collect();
    let mut p2: Vec<i64> = vec![0; len2 as usize + 1];
    loop {
        let current1 = unsafe { icu::ubrk_current(bi1) };
        let pos1 = unsafe { icu::ubrk_next(bi1) };
        if pos1 == UBRK_DONE {
            break;
        }
        p2[0] = p1[0] + cost_del;
        let mut pos2 = 0i32;
        let mut i2 = 0usize;
        while pos2 != UBRK_DONE {
            let current2 = unsafe { icu::ubrk_current(bi2) };
            pos2 = unsafe { icu::ubrk_next(bi2) };
            if pos2 == UBRK_DONE {
                break;
            }
            let eq = unsafe {
                icu::ucol_strcoll(
                    coll,
                    u1.as_ptr().add(current1.max(0) as usize),
                    pos1 - current1,
                    u2.as_ptr().add(current2.max(0) as usize),
                    pos2 - current2,
                )
            } == UCOL_EQUAL;
            let mut c0 = if eq { p1[i2] } else { p1[i2] + cost_rep };
            let c1 = p1[i2 + 1] + cost_del;
            if c1 < c0 {
                c0 = c1;
            }
            let c2 = p2[i2] + cost_ins;
            if c2 < c0 {
                c0 = c2;
            }
            p2[i2 + 1] = c0;
            i2 += 1;
        }
        unsafe { icu::ubrk_first(bi2) };
        std::mem::swap(&mut p1, &mut p2);
    }
    let ret = p1[len2 as usize];
    unsafe {
        icu::ucol_close(coll);
        icu::ubrk_close(bi1);
        icu::ubrk_close(bi2);
    }
    Zval::Long(ret)
}

pub static FUNCS: &[crate::builtins::signatures::Function] = &[
    php_function!("intl", "grapheme_strlen" => strlen(php_param!(string: string)) -> (null|false|int)),
    php_function!("intl", "grapheme_strpos" => strpos(
        php_param!(haystack: string),
        php_param!(needle: string),
        php_param!(offset: int = php_default!(0)),
        php_param!(locale: string = ("''", crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"")))))
    ) -> (false|int)),
    php_function!("intl", "grapheme_stripos" => stripos(
        php_param!(haystack: string),
        php_param!(needle: string),
        php_param!(offset: int = php_default!(0)),
        php_param!(locale: string = ("''", crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"")))))
    ) -> (false|int)),
    php_function!("intl", "grapheme_strrpos" => strrpos(
        php_param!(haystack: string),
        php_param!(needle: string),
        php_param!(offset: int = php_default!(0)),
        php_param!(locale: string = ("''", crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"")))))
    ) -> (false|int)),
    php_function!("intl", "grapheme_strripos" => strripos(
        php_param!(haystack: string),
        php_param!(needle: string),
        php_param!(offset: int = php_default!(0)),
        php_param!(locale: string = ("''", crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"")))))
    ) -> (false|int)),
    php_function!("intl", "grapheme_substr" => substr(
        php_param!(string: string),
        php_param!(offset: int),
        php_param!(length: (null|int) = php_default!(null)),
        php_param!(locale: string = ("''", crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"")))))
    ) -> (false|string)),
    php_function!("intl", "grapheme_strstr" => strstr(
        php_param!(haystack: string),
        php_param!(needle: string),
        php_param!(beforeNeedle: bool = php_default!(false)),
        php_param!(locale: string = ("''", crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"")))))
    ) -> (false|string)),
    php_function!("intl", "grapheme_stristr" => stristr(
        php_param!(haystack: string),
        php_param!(needle: string),
        php_param!(beforeNeedle: bool = php_default!(false)),
        php_param!(locale: string = ("''", crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"")))))
    ) -> (false|string)),
    php_function!("intl", "grapheme_str_split" => str_split(
        php_param!(string: string),
        php_param!(length: int = php_default!(1))
    ) -> (false|array)),
    php_function!("intl", "grapheme_levenshtein" => levenshtein(
        php_param!(string1: string),
        php_param!(string2: string),
        php_param!(insertion_cost: int = php_default!(1)),
        php_param!(replacement_cost: int = php_default!(1)),
        php_param!(deletion_cost: int = php_default!(1)),
        php_param!(locale: string = ("''", crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"")))))
    ) -> (false|int)),
    php_function!("intl", "grapheme_extract" => extract(
        php_param!(haystack: string),
        php_param!(size: int),
        php_param!("type": int = php_constant_default!(GRAPHEME_EXTR_COUNT)),
        php_param!(offset: int = php_default!(0)),
        php_param!(&next: none = php_default!(null))
    ) -> (false|string)),
];
