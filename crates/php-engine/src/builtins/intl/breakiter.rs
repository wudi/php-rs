//! ext/intl/breakiterator: `IntlBreakIterator`, `IntlRuleBasedBreakIterator`
//! and `IntlCodePointBreakIterator` (breakiterator_methods.cpp,
//! rulebasedbreakiterator_methods.cpp, codepointiterator_internal.cpp).
//!
//! ICU's rule engines do the real work through `ubrk_*`. php-src's codepoint
//! iterator is its own `BreakIterator` subclass driven by UText calls; here it
//! walks the UTF-8 bytes directly, which is what a UText over UTF-8 indexes
//! anyway (positions are byte offsets).

use std::rc::Rc;

use super::icu::{self, U_ZERO_ERROR};
use super::{error_reset, set_custom_msg, set_error_code};
use crate::builtins::BuiltinClass;
use crate::object::{Extra, ZObj};
use crate::vm::Vm;
use crate::vm::ops::to_long;
use crate::zval::Zval;

/// `UBRK_CHARACTER` / `_WORD` / `_LINE` / `_SENTENCE` / `_TITLE`.
const UBRK_CHARACTER: i32 = 0;
const UBRK_WORD: i32 = 1;
const UBRK_LINE: i32 = 2;
const UBRK_SENTENCE: i32 = 3;
const UBRK_TITLE: i32 = 4;

/// Which engine an object carries: none (unconstructed), ICU's, or the
/// codepoint walk.
const KIND_NONE: u8 = 0;
const KIND_ICU: u8 = 1;
const KIND_CP: u8 = 2;

/// `BreakIterator::DONE` / `U_SENTINEL`.
const DONE: i64 = -1;

struct GraphemeCursor {
    boundaries: Rc<[usize]>,
    index: usize,
    cached_from: usize,
    cached_through: usize,
    done: bool,
}

impl GraphemeCursor {
    fn new(text: &[u8]) -> Self {
        Self {
            boundaries: super::grapheme::byte_boundaries(text).collect(),
            index: 0,
            cached_from: 0,
            cached_through: 0,
            done: false,
        }
    }

    fn current(&self) -> i64 {
        self.boundaries[self.index] as i64
    }

    fn first(&mut self) -> i64 {
        self.seek(0);
        self.done = false;
        0
    }

    fn last(&mut self) -> i64 {
        self.seek(*self.boundaries.last().unwrap_or(&0));
        self.done = false;
        self.current()
    }

    fn next(&mut self) -> i64 {
        if self.index + 1 == self.boundaries.len() {
            self.done = true;
            return DONE;
        }
        self.index += 1;
        if self.index > self.cached_through {
            // ICU prefetches six more boundaries on a cache miss. On a cache
            // hit it preserves the DONE state from a preceding failed move.
            self.extend_cache((self.index + 6).min(self.boundaries.len() - 1));
            self.done = false;
        }
        if self.done { DONE } else { self.current() }
    }

    fn previous(&mut self) -> i64 {
        self.done = self.index == 0;
        if self.done {
            return DONE;
        }
        self.index -= 1;
        self.cached_from = self.cached_from.min(self.index);
        self.current()
    }

    fn extend_cache(&mut self, through: usize) {
        self.cached_through = through;
        // The ICU cache retains up to 128 boundaries and drops six at a time.
        if through - self.cached_from >= 128 {
            self.cached_from += (through - self.cached_from - 127).div_ceil(6) * 6;
        }
    }

    fn seek(&mut self, offset: usize) {
        let index = self.boundaries.partition_point(|&pos| pos <= offset) - 1;
        let near_start = offset.saturating_add(15) > self.boundaries[self.cached_from];
        let near_end = offset < self.boundaries[self.cached_through].saturating_add(15);
        if !near_start || !near_end {
            let backup = index.saturating_sub(2);
            if offset <= 15 {
                self.cached_from = 0;
                self.cached_through = 0;
            } else if !(index > self.cached_through
                && self.boundaries[backup]
                    < self.boundaries[self.cached_through].saturating_add(15))
            {
                self.cached_from = backup;
                self.cached_through = backup;
            }
        }
        if index < self.cached_from {
            self.cached_from = index;
        }
        if index > self.cached_through {
            let batches = (index - self.cached_through).div_ceil(7);
            self.extend_cache((self.cached_through + batches * 7).min(self.boundaries.len() - 1));
        }
        self.index = index;
    }

    fn following(&mut self, offset: i32, text: &[u8]) -> i64 {
        if offset < 0 {
            return self.first();
        }
        self.seek(utf8_codepoint_start(text, offset as usize));
        self.done = false;
        self.next()
    }

    fn preceding(&mut self, offset: i32, text: &[u8]) -> i64 {
        if i64::from(offset) > text.len() as i64 {
            return self.last();
        }
        let offset = utf8_codepoint_start(text, offset.max(0) as usize);
        self.seek(offset);
        if self.current() as usize == offset {
            self.previous()
        } else {
            self.done = false;
            self.current()
        }
    }

    fn is_boundary(&mut self, offset: i32, text: &[u8]) -> bool {
        if offset < 0 {
            self.first();
            return false;
        }
        self.seek(utf8_codepoint_start(text, offset as usize));
        self.done = false;
        if self.current() == i64::from(offset) {
            return true;
        }
        if (offset as usize) <= text.len() {
            self.next();
        }
        false
    }

    fn move_by(&mut self, count: i32) -> i64 {
        let mut current = self.current();
        for _ in 0..count.unsigned_abs() {
            current = if count > 0 {
                self.next()
            } else {
                self.previous()
            };
            if current == DONE {
                break;
            }
        }
        current
    }
}

fn utf8_codepoint_start(text: &[u8], offset: usize) -> usize {
    let offset = offset.min(text.len());
    if !text.get(offset).is_some_and(|byte| byte & 0xc0 == 0x80) {
        return offset;
    }
    for start in (offset.saturating_sub(3)..offset).rev() {
        if !matches!(text[start], 0xc2..=0xf4) {
            continue;
        }
        let end = (start + 4).min(text.len());
        let Some(chunk) = text[start..end].utf8_chunks().next() else {
            break;
        };
        let length = chunk
            .valid()
            .chars()
            .next()
            .map_or(chunk.invalid().len(), char::len_utf8);
        if start + length > offset {
            return start;
        }
        break;
    }
    offset
}

pub struct BiData {
    pub kind: u8,
    pub bi: *mut icu::UBreakIterator,
    pub error: super::IntlError,
    grapheme: Option<GraphemeCursor>,
    /// the UTF-8 text of the last `setText()`, as `BreakIterator_object.text`.
    /// Shared with clones: ICU's UText only keeps the buffer, so the buffer
    /// must outlive every iterator built from it.
    pub text: Option<Rc<Vec<u8>>>,
    /// the string ICU aliases when the object was built from compiled rules
    pub compiled: Option<Rc<Vec<u8>>>,
    /// codepoint iterator: native (byte) index and last read code point
    pub cp: usize,
    pub last_cp: i64,
}

impl Drop for BiData {
    fn drop(&mut self) {
        if !self.bi.is_null() {
            unsafe { icu::ubrk_close(self.bi) };
            self.bi = std::ptr::null_mut();
        }
    }
}

fn fresh() -> BiData {
    BiData {
        kind: KIND_NONE,
        bi: std::ptr::null_mut(),
        error: Default::default(),
        grapheme: None,
        text: None,
        compiled: None,
        cp: 0,
        last_cp: DONE,
    }
}

pub fn create(_vm: &mut Vm, _ce: &Rc<crate::class::ClassEntry>) -> Extra {
    Extra::Native(Box::new(fresh()))
}

pub fn is_breakiter(o: &ZObj) -> bool {
    o.ce().is_subclass_of_name(b"intlbreakiterator")
}

fn obj_code(o: &ZObj) -> i32 {
    o.native(|d: &mut BiData| d.error.code).unwrap_or(0)
}

fn set_obj(o: &ZObj, code: i32, msg: Option<String>) {
    o.native(|d: &mut BiData| {
        d.error.code = code;
        d.error.message = msg;
    });
}

/// `BREAKITER_METHOD_FETCH_OBJECT`: global reset, object error reset, then the
/// unconstructed check.
fn fetch(vm: &mut Vm, a: &[Zval]) -> Option<ZObj> {
    error_reset(vm);
    let o = super::common_obj(vm, a)?;
    set_obj(&o, U_ZERO_ERROR, None);
    if !o
        .native(|d: &mut BiData| d.kind != KIND_NONE)
        .unwrap_or(false)
    {
        vm.throw_error("Error", "Found unconstructed BreakIterator");
        return None;
    }
    Some(o)
}

/// `INTL_METHOD_CHECK_STATUS`: the object's code decides, and the message goes
/// to both the object and the global error.
fn check(vm: &mut Vm, o: &ZObj, msg: &str) -> bool {
    let code = obj_code(o);
    set_error_code(vm, code);
    if icu::u_failure(code) {
        set_obj(
            o,
            code,
            Some(format!("{}(): {msg}", vm.current_function_name())),
        );
        set_custom_msg(vm, msg);
        return false;
    }
    true
}

// ---- codepoint iteration (PHP::CodePointBreakIterator) ----------------------

/// Decode the code point starting at `i`; a malformed byte counts as one byte
/// holding U+FFFD, as ICU's UTF-8 UText does.
fn char_at(text: &[u8], i: usize) -> Option<(usize, u32)> {
    let b = *text.get(i)?;
    let n = match b {
        0x00..=0x7F => 1,
        0xC2..=0xDF => 2,
        0xE0..=0xEF => 3,
        0xF0..=0xF4 => 4,
        _ => return Some((i + 1, 0xFFFD)),
    };
    if n == 1 {
        return Some((i + 1, b as u32));
    }
    if i + n > text.len() {
        return Some((i + 1, 0xFFFD));
    }
    match std::str::from_utf8(&text[i..i + n]) {
        Ok(s) => Some((i + n, s.chars().next().unwrap() as u32)),
        Err(_) => Some((i + 1, 0xFFFD)),
    }
}

/// `UTEXT_PREVIOUS32`: start and value of the code point before `i`.
fn prev_boundary(text: &[u8], i: usize) -> Option<(usize, u32)> {
    if i == 0 || i > text.len() {
        return None;
    }
    let mut s = i - 1;
    while s > 0 && i - s < 4 && (text[s] & 0xC0) == 0x80 {
        s -= 1;
    }
    match char_at(text, s) {
        Some((end, c)) if end == i => Some((s, c)),
        _ => Some((i - 1, 0xFFFD)),
    }
}

/// `utext_setNativeIndex`: an offset inside a code point rounds down to its
/// start.
fn boundary_before(text: &[u8], mut i: usize) -> usize {
    if i > text.len() {
        i = text.len();
    }
    while i > 0 && i < text.len() && (text[i] & 0xC0) == 0x80 {
        i -= 1;
    }
    i
}

fn bytes(d: &BiData) -> &[u8] {
    d.text.as_ref().map(|t| t.as_slice()).unwrap_or(&[])
}

fn cp_next(d: &mut BiData) -> i64 {
    match char_at(bytes(d), d.cp) {
        Some((i, c)) => {
            d.cp = i;
            d.last_cp = c as i64;
            i as i64
        }
        None => {
            d.last_cp = DONE;
            DONE
        }
    }
}

fn cp_previous(d: &mut BiData) -> i64 {
    match prev_boundary(bytes(d), d.cp) {
        Some((i, c)) => {
            d.cp = i;
            d.last_cp = c as i64;
            i as i64
        }
        None => {
            d.last_cp = DONE;
            DONE
        }
    }
}

/// `utext_moveIndex32` + `UTEXT_CURRENT32`: `lastCodePoint` ends up being the
/// code point at the position reached, not the one consumed.
fn cp_move(d: &mut BiData, n: i32) -> i64 {
    for _ in 0..n.unsigned_abs() {
        let r = if n > 0 { cp_next(d) } else { cp_previous(d) };
        if r == DONE {
            return DONE;
        }
    }
    d.last_cp = char_at(bytes(d), d.cp)
        .map(|(_, c)| c as i64)
        .unwrap_or(DONE);
    d.cp as i64
}

// ---- navigation -------------------------------------------------------------

fn biter(o: &ZObj) -> *mut icu::UBreakIterator {
    o.native(|d: &mut BiData| {
        if d.kind == KIND_ICU {
            d.bi
        } else {
            std::ptr::null_mut()
        }
    })
    .unwrap_or(std::ptr::null_mut())
}

pub(super) fn nav_first(o: &ZObj) -> i64 {
    o.native(|d: &mut BiData| {
        if let Some(cursor) = d.grapheme.as_mut() {
            return cursor.first();
        }
        match d.kind {
            KIND_ICU => unsafe { icu::ubrk_first(d.bi) as i64 },
            _ => {
                d.cp = 0;
                d.last_cp = DONE;
                0
            }
        }
    })
    .unwrap_or(DONE)
}

fn nav_last(o: &ZObj) -> i64 {
    o.native(|d: &mut BiData| {
        if let Some(cursor) = d.grapheme.as_mut() {
            return cursor.last();
        }
        match d.kind {
            KIND_ICU => unsafe { icu::ubrk_last(d.bi) as i64 },
            _ => {
                d.cp = d.text.as_ref().map_or(0, |t| t.len());
                d.last_cp = DONE;
                d.cp as i64
            }
        }
    })
    .unwrap_or(DONE)
}

pub(super) fn nav_next(o: &ZObj) -> i64 {
    o.native(|d: &mut BiData| {
        if let Some(cursor) = d.grapheme.as_mut() {
            return cursor.next();
        }
        match d.kind {
            KIND_ICU => unsafe { icu::ubrk_next(d.bi) as i64 },
            _ => cp_next(d),
        }
    })
    .unwrap_or(DONE)
}

fn nav_previous(o: &ZObj) -> i64 {
    o.native(|d: &mut BiData| {
        if let Some(cursor) = d.grapheme.as_mut() {
            return cursor.previous();
        }
        match d.kind {
            KIND_ICU => unsafe { icu::ubrk_previous(d.bi) as i64 },
            _ => cp_previous(d),
        }
    })
    .unwrap_or(DONE)
}

pub(super) fn nav_current(o: &ZObj) -> i64 {
    o.native(|d: &mut BiData| {
        if let Some(cursor) = d.grapheme.as_mut() {
            return cursor.current();
        }
        match d.kind {
            KIND_ICU => unsafe { icu::ubrk_current(d.bi) as i64 },
            _ => d.cp as i64,
        }
    })
    .unwrap_or(DONE)
}

fn nav_following(o: &ZObj, off: i32) -> i64 {
    o.native(|d: &mut BiData| {
        if let Some(cursor) = d.grapheme.as_mut() {
            return cursor.following(off, d.text.as_deref().map_or(&[], Vec::as_slice));
        }
        match d.kind {
            KIND_ICU => unsafe { icu::ubrk_following(d.bi, off) as i64 },
            _ => {
                d.cp = boundary_before(bytes(d), off.max(0) as usize);
                cp_next(d)
            }
        }
    })
    .unwrap_or(DONE)
}

fn nav_preceding(o: &ZObj, off: i32) -> i64 {
    o.native(|d: &mut BiData| {
        if let Some(cursor) = d.grapheme.as_mut() {
            return cursor.preceding(off, d.text.as_deref().map_or(&[], Vec::as_slice));
        }
        match d.kind {
            KIND_ICU => unsafe { icu::ubrk_preceding(d.bi, off) as i64 },
            _ => {
                d.cp = boundary_before(bytes(d), off.max(0) as usize);
                cp_previous(d)
            }
        }
    })
    .unwrap_or(DONE)
}

fn nav_next_by(o: &ZObj, n: i32) -> i64 {
    o.native(|d: &mut BiData| {
        if let Some(cursor) = d.grapheme.as_mut() {
            return cursor.move_by(n);
        }
        match d.kind {
            KIND_ICU => {
                let mut r = unsafe { icu::ubrk_current(d.bi) };
                for _ in 0..n.unsigned_abs() {
                    r = unsafe {
                        if n > 0 {
                            icu::ubrk_next(d.bi)
                        } else {
                            icu::ubrk_previous(d.bi)
                        }
                    };
                    if r == DONE as i32 {
                        break;
                    }
                }
                r as i64
            }
            _ => cp_move(d, n),
        }
    })
    .unwrap_or(DONE)
}

fn nav_is_boundary(o: &ZObj, off: i32) -> bool {
    o.native(|d: &mut BiData| {
        if let Some(cursor) = d.grapheme.as_mut() {
            return cursor.is_boundary(off, d.text.as_deref().map_or(&[], Vec::as_slice));
        }
        match d.kind {
            KIND_ICU => unsafe { icu::ubrk_isBoundary(d.bi, off) != 0 },
            _ => {
                // `utext_setNativeIndex` has side effects, and the comparison is
                // against the (possibly rounded) native index
                let t = bytes(d);
                d.cp = boundary_before(t, off.max(0) as usize);
                d.cp as i64 == off as i64
            }
        }
    })
    .unwrap_or(false)
}

/// The UTF-8 text the object holds (the parts iterator slices it).
pub fn text_of(o: &ZObj) -> Option<Vec<u8>> {
    o.native(|d: &mut BiData| d.text.as_ref().map(|t| (**t).clone()))
        .flatten()
}

/// `$biter->getRuleStatus()`, for `IntlPartsIterator::getRuleStatus()`.
pub fn rule_status(o: &ZObj) -> i64 {
    let p = biter(o);
    if p.is_null() {
        return 0;
    }
    unsafe { icu::ubrk_getRuleStatus(p) as i64 }
}

// ---- factories --------------------------------------------------------------

fn factory(vm: &mut Vm, a: &mut [Zval], kind: i32) -> Zval {
    error_reset(vm);
    let loc = match a.first().map(|v| v.deref()) {
        Some(Zval::Str(s)) => String::from_utf8_lossy(s.as_bytes()).into_owned(),
        _ => super::default_locale(&vm.ext.intl),
    };
    let cl = icu::cstring(loc.as_bytes());
    let mut status: i32 = U_ZERO_ERROR;
    let p = unsafe { icu::ubrk_open(kind, cl.as_ptr(), std::ptr::null(), 0, &mut status) };
    set_error_code(vm, status);
    if icu::u_failure(status) || p.is_null() {
        set_custom_msg(vm, "error creating BreakIterator");
        return Zval::Null;
    }
    // `breakiterator_object_create` picks the class from the biter's typeid;
    // every ICU factory hands back a RuleBasedBreakIterator
    let Some(ce) = vm.find_class(b"IntlRuleBasedBreakIterator") else {
        return Zval::Null;
    };
    let o = vm.instantiate_raw(&ce);
    o.native(|d: &mut BiData| {
        d.kind = KIND_ICU;
        d.bi = p;
        if kind == UBRK_CHARACTER {
            d.grapheme = Some(GraphemeCursor::new(&[]));
        }
    });
    Zval::Obj(o)
}

fn create_word(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    factory(vm, a, UBRK_WORD)
}
fn create_line(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    factory(vm, a, UBRK_LINE)
}
fn create_character(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    factory(vm, a, UBRK_CHARACTER)
}
fn create_sentence(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    factory(vm, a, UBRK_SENTENCE)
}
fn create_title(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    factory(vm, a, UBRK_TITLE)
}

fn create_code_point(vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    error_reset(vm);
    let Some(ce) = vm.find_class(b"IntlCodePointBreakIterator") else {
        return Zval::Null;
    };
    let o = vm.instantiate_raw(&ce);
    o.native(|d: &mut BiData| d.kind = KIND_CP);
    Zval::Obj(o)
}

// ---- IntlBreakIterator methods ----------------------------------------------

fn get_text(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    match text_of(&o) {
        Some(t) => Zval::Str(crate::zval::ZStr::new(t)),
        None => Zval::Null,
    }
}

fn set_text(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let text = vm.zval_to_bytes_silent(&crate::builtins::arg(a, 0));
    let Some(o) = fetch(vm, a) else {
        return Zval::Bool(false);
    };
    if o.native(|d: &mut BiData| d.grapheme.is_some())
        .unwrap_or(false)
    {
        o.native(|d: &mut BiData| {
            d.grapheme = Some(GraphemeCursor::new(&text));
            d.text = Some(Rc::new(text));
        });
        return Zval::Bool(true);
    }
    let p = biter(&o);
    if !p.is_null() {
        let mut status: i32 = U_ZERO_ERROR;
        let ut = unsafe {
            icu::utext_openUTF8(
                std::ptr::null_mut(),
                text.as_ptr() as *const _,
                text.len() as i64,
                &mut status,
            )
        };
        set_obj(&o, status, None);
        if !check(vm, &o, "error opening UText") {
            return Zval::Bool(false);
        }
        unsafe { icu::ubrk_setUText(p, ut, &mut status) };
        // ICU shallow-clones the UText; `text` below keeps its buffer alive
        unsafe { icu::utext_close(ut) };
        set_obj(&o, status, None);
        if !check(vm, &o, "error calling BreakIterator::setText()") {
            return Zval::Bool(false);
        }
    } else {
        // codepoint iterator: the bytes are the whole state. The index resets
        // to the start; lastCodePoint is left alone, as in the C++
        // CodePointBreakIterator::setText
        o.native(|d: &mut BiData| d.cp = 0);
    }
    o.native(|d: &mut BiData| d.text = Some(Rc::new(text)));
    Zval::Bool(true)
}

fn first(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    Zval::Long(nav_first(&o))
}

fn last(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    Zval::Long(nav_last(&o))
}

fn previous(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    Zval::Long(nav_previous(&o))
}

fn next(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    // `Z_PARAM_ZVAL_OR_NULL`: a null offset means the no-argument form
    match a.first().map(|v| v.deref()) {
        None | Some(Zval::Null) => Zval::Long(nav_next(&o)),
        Some(v) => {
            let n = vm.to_long_cast(&v);
            if n < i32::MIN as i64 || n > i32::MAX as i64 {
                vm.arg_value_error(1, "must be between -2147483648 and 2147483647");
                return Zval::Null;
            }
            Zval::Long(nav_next_by(&o, n as i32))
        }
    }
}

fn current(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    Zval::Long(nav_current(&o))
}

fn int_arg(vm: &mut Vm, a: &[Zval]) -> Option<i32> {
    let v = vm.to_long_cast(&crate::builtins::arg(a, 0));
    if v < i32::MIN as i64 || v > i32::MAX as i64 {
        vm.arg_value_error(1, "must be between -2147483648 and 2147483647");
        return None;
    }
    Some(v as i32)
}

fn following(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    let Some(off) = int_arg(vm, a) else {
        return Zval::Null;
    };
    Zval::Long(nav_following(&o, off))
}

fn preceding(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    let Some(off) = int_arg(vm, a) else {
        return Zval::Null;
    };
    Zval::Long(nav_preceding(&o, off))
}

fn is_boundary(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    // the range check comes before the object fetch here (breakiterator_methods.cpp:278)
    let Some(off) = int_arg(vm, a) else {
        return Zval::Null;
    };
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    Zval::Bool(nav_is_boundary(&o, off))
}

fn get_locale(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let t = to_long(&crate::builtins::arg(a, 0));
    if t != 0 && t != 1 {
        // `intl_error_set(NULL, ...)`, not a *CHECK_STATUS: no return code
        set_error_code(vm, super::U_ILLEGAL_ARGUMENT_ERROR);
        set_custom_msg(vm, "invalid locale type");
        return Zval::Bool(false);
    }
    let Some(o) = fetch(vm, a) else {
        return Zval::Bool(false);
    };
    let p = biter(&o);
    let mut status: i32 = U_ZERO_ERROR;
    let n =
        unsafe { icu::phprs_biter_get_locale(p, t as i32, std::ptr::null_mut(), 0, &mut status) };
    set_obj(&o, status, None);
    if !check(vm, &o, "Call to ICU method has failed") {
        return Zval::Bool(false);
    }
    let mut buf = vec![0u8; n.max(0) as usize + 1];
    let mut status: i32 = U_ZERO_ERROR;
    unsafe {
        icu::phprs_biter_get_locale(
            p,
            t as i32,
            buf.as_mut_ptr().cast(),
            buf.len() as i32,
            &mut status,
        )
    };
    buf.truncate(n.max(0) as usize);
    Zval::from(buf)
}

fn get_parts_iterator(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    // the stub types $type as string, so this is the coerced text
    let key_type = match a.first() {
        Some(v) => vm.to_long_cast(&v.deref()),
        None => 0,
    };
    if !(0..=2).contains(&key_type) {
        vm.arg_value_error(
            1,
            "must be one of IntlPartsIterator::KEY_SEQUENTIAL, IntlPartsIterator::KEY_LEFT, or IntlPartsIterator::KEY_RIGHT",
        );
        return Zval::Null;
    }
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    super::iterator::parts(vm, o, key_type)
}

fn get_error_code(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    // fetched without resetting the object's last error code
    error_reset(vm);
    let Some(o) = super::common_obj(vm, a) else {
        return Zval::Bool(false);
    };
    Zval::Long(obj_code(&o) as i64)
}

fn get_error_message(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    error_reset(vm);
    let Some(o) = super::common_obj(vm, a) else {
        return Zval::Bool(false);
    };
    let (code, msg) = o
        .native(|d: &mut BiData| (d.error.code, d.error.message.clone()))
        .unwrap_or((0, None));
    let name = icu::error_name(code);
    Zval::from(match msg {
        Some(m) => format!("{m}: {name}"),
        None => name.to_string(),
    })
}

fn get_iterator(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    let mut items = Vec::new();
    let mut p = nav_first(&o);
    while p != DONE {
        items.push(Zval::Long(p));
        p = nav_next(&o);
    }
    super::iterator::make(vm, items).unwrap_or(Zval::Null)
}

// ---- IntlRuleBasedBreakIterator ---------------------------------------------

fn rbbi_construct(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    error_reset(vm);
    let Some(o) = vm.this() else {
        return Zval::Null;
    };
    if o.native(|d: &mut BiData| d.kind != KIND_NONE)
        .unwrap_or(false)
    {
        vm.throw_error(
            "Error",
            "IntlRuleBasedBreakIterator object is already constructed",
        );
        return Zval::Null;
    }
    let rules = vm.zval_to_bytes_silent(&crate::builtins::arg(a, 0));
    let compiled = match a.get(1).map(|v| v.deref()) {
        Some(v) => to_long(&v) != 0,
        None => false,
    };
    let mut status: i32 = U_ZERO_ERROR;
    let p = if compiled {
        let r = unsafe {
            icu::ubrk_openBinaryRules(
                rules.as_ptr(),
                rules.len() as i32,
                std::ptr::null(),
                0,
                &mut status,
            )
        };
        if icu::u_failure(status) || r.is_null() {
            vm.throw_error(
                "IntlException",
                "IntlRuleBasedBreakIterator::__construct(): unable to create instance from compiled rules",
            );
            return Zval::Null;
        }
        r
    } else {
        let Ok(s) = std::str::from_utf8(&rules) else {
            vm.throw_error(
                "IntlException",
                "IntlRuleBasedBreakIterator::__construct(): rules were not a valid UTF-8 string",
            );
            return Zval::Null;
        };
        let u: Vec<u16> = s.encode_utf16().collect();
        let mut pe = icu::UParseError::default();
        let r = unsafe {
            icu::ubrk_openRules(
                u.as_ptr(),
                u.len() as i32,
                std::ptr::null(),
                0,
                &mut pe as *mut _ as *mut std::ffi::c_void,
                &mut status,
            )
        };
        set_error_code(vm, status);
        if icu::u_failure(status) || r.is_null() {
            vm.throw_error(
                "IntlException",
                &format!(
                    "IntlRuleBasedBreakIterator::__construct(): unable to create RuleBasedBreakIterator from rules ({})",
                    super::msgformat::parse_error_string(&pe)
                ),
            );
            return Zval::Null;
        }
        r
    };
    o.native(|d: &mut BiData| {
        d.kind = KIND_ICU;
        d.bi = p;
        if compiled {
            d.compiled = Some(Rc::new(rules));
        }
    });
    Zval::Null
}

fn get_rules(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let Some(o) = fetch(vm, a) else {
        return Zval::Bool(false);
    };
    let p = biter(&o);
    if p.is_null() {
        return Zval::Bool(false);
    }
    let mut len = unsafe { icu::phprs_rbbi_get_rules(p, std::ptr::null_mut(), 0) };
    if len <= 0 {
        return Zval::from("");
    }
    let mut buf = vec![0u16; len as usize + 1];
    len = unsafe { icu::phprs_rbbi_get_rules(p, buf.as_mut_ptr(), buf.len() as i32) };
    buf.truncate(len.max(0) as usize);
    match String::from_utf16(&buf) {
        Ok(s) => Zval::from(s.into_bytes()),
        Err(_) => {
            // `intl_errors_set` on the object only, then false
            let code = obj_code(&o);
            set_obj(
                &o,
                code,
                Some(format!(
                    "{}(): Error converting result to UTF-8 string",
                    vm.current_function_name()
                )),
            );
            Zval::Bool(false)
        }
    }
}

fn get_binary_rules(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let Some(o) = fetch(vm, a) else {
        return Zval::Bool(false);
    };
    let p = biter(&o);
    if p.is_null() {
        return Zval::Bool(false);
    }
    // the first call only asks for the size (U_BUFFER_OVERFLOW_ERROR)
    let mut status: i32 = U_ZERO_ERROR;
    let len = unsafe { icu::ubrk_getBinaryRules(p, std::ptr::null_mut(), 0, &mut status) };
    if len <= 0 || icu::u_failure(status) {
        set_obj(&o, status, None);
        return Zval::Bool(false);
    }
    let mut buf = vec![0u8; len as usize];
    status = U_ZERO_ERROR;
    let n = unsafe { icu::ubrk_getBinaryRules(p, buf.as_mut_ptr(), len, &mut status) };
    set_obj(&o, status, None);
    if icu::u_failure(status) {
        return Zval::Bool(false);
    }
    buf.truncate(n.max(0) as usize);
    Zval::Str(crate::zval::ZStr::new(buf))
}

fn get_rule_status(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    Zval::Long(rule_status(&o))
}

fn get_rule_status_vec(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let Some(o) = fetch(vm, a) else {
        return Zval::Bool(false);
    };
    let p = biter(&o);
    if p.is_null() {
        return Zval::Bool(false);
    }
    let mut status: i32 = U_ZERO_ERROR;
    let n = unsafe { icu::ubrk_getRuleStatusVec(p, std::ptr::null_mut(), 0, &mut status) };
    let mut v = vec![0i32; n.max(0) as usize];
    status = U_ZERO_ERROR;
    let n2 = unsafe { icu::ubrk_getRuleStatusVec(p, v.as_mut_ptr(), n, &mut status) };
    set_obj(&o, status, None);
    if icu::u_failure(status) {
        // `intl_errors_set` on the object only
        set_obj(
            &o,
            status,
            Some(format!(
                "{}(): failed obtaining the status values",
                vm.current_function_name()
            )),
        );
        return Zval::Bool(false);
    }
    v.truncate(n2.max(0) as usize);
    Zval::arr(
        v.into_iter()
            .map(|x| Zval::Long(x as i64))
            .collect::<crate::array::ZArray>(),
    )
}

fn get_last_code_point(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let Some(o) = fetch(vm, a) else {
        return Zval::Null;
    };
    Zval::Long(o.native(|d: &mut BiData| d.last_cp).unwrap_or(DONE))
}

// ---- object handlers --------------------------------------------------------

/// `BreakIterator_get_debug_info`: `type` is the C++ RTTI name, not the PHP
/// class name (bug #76556).
pub fn debug_info(o: &ZObj) -> crate::array::ZArray {
    let (kind, text) = o
        .native(|d: &mut BiData| (d.kind, d.text.clone()))
        .unwrap_or((KIND_NONE, None));
    let mut out = crate::array::ZArray::new();
    out.set(
        crate::array::Key::from("valid"),
        Zval::Bool(kind != KIND_NONE),
    );
    if kind == KIND_NONE {
        return out;
    }
    out.set(
        crate::array::Key::from("text"),
        match text {
            Some(t) => Zval::Str(crate::zval::ZStr::new((*t).clone())),
            None => Zval::Null,
        },
    );
    let ty = if kind == KIND_CP {
        "N3PHP22CodePointBreakIteratorE"
    } else {
        // Match the ICU version exposed by this extension and the pinned PHP.
        "N6icu_7922RuleBasedBreakIteratorE"
    };
    out.set(crate::array::Key::from("type"), Zval::from(ty));
    out
}

/// `BreakIterator_compare_objects`: same class, and equal text (`*biter ==
/// *biter` compares the text, not the position).
pub fn compare(x: &ZObj, y: &ZObj) -> Option<i32> {
    if !is_breakiter(x) || !is_breakiter(y) {
        return None;
    }
    if x.ce().lcname.as_bytes() != y.ce().lcname.as_bytes() {
        return Some(1);
    }
    let a = x
        .native(|d: &mut BiData| (d.kind != KIND_NONE, d.text.clone()))
        .unwrap_or((false, None));
    let b = y
        .native(|d: &mut BiData| (d.kind != KIND_NONE, d.text.clone()))
        .unwrap_or((false, None));
    if !a.0 || !b.0 {
        return Some(if a.0 == b.0 { 0 } else { 1 });
    }
    Some(if a.1 == b.1 { 0 } else { 1 })
}

/// `BreakIterator_clone_obj`: `ubrk_clone` plus the shared text buffer.
pub fn clone_data(vm: &mut Vm, o: &ZObj) -> Option<Extra> {
    if !is_breakiter(o) {
        return None;
    }
    let (kind, p, text, compiled, cp, last_cp, grapheme) = match o.native(|d: &mut BiData| {
        (
            d.kind,
            d.bi,
            d.text.clone(),
            d.compiled.clone(),
            d.cp,
            d.last_cp,
            d.grapheme.as_ref().map(|cursor| GraphemeCursor {
                boundaries: cursor.boundaries.clone(),
                index: cursor.index,
                // ICU clones the position but starts with an empty break cache.
                cached_from: cursor.index,
                cached_through: cursor.index,
                done: cursor.done,
            }),
        )
    }) {
        Some(v) => v,
        None => return Some(Extra::None),
    };
    if kind == KIND_NONE {
        vm.throw_error("Error", "Cannot clone uninitialized BreakIterator");
        return Some(Extra::None);
    }
    let mut status: i32 = U_ZERO_ERROR;
    let n = if kind == KIND_ICU {
        unsafe { icu::ubrk_clone(p, &mut status) }
    } else {
        std::ptr::null_mut()
    };
    if kind == KIND_ICU && (icu::u_failure(status) || n.is_null()) {
        vm.throw_error("Error", "Failed to clone BreakIterator");
        return Some(Extra::None);
    }
    Some(Extra::Native(Box::new(BiData {
        kind,
        bi: n,
        grapheme,
        error: Default::default(),
        text,
        compiled,
        cp,
        last_cp,
    })))
}

// ---- registration -----------------------------------------------------------

pub static BREAK_ITERATOR: BuiltinClass = BuiltinClass {
    name: "intlbreakiterator",
    methods: &[
        ("createwordinstance", create_word),
        ("createlineinstance", create_line),
        ("createcharacterinstance", create_character),
        ("createsentenceinstance", create_sentence),
        ("createtitleinstance", create_title),
        ("createcodepointinstance", create_code_point),
        ("gettext", get_text),
        ("settext", set_text),
        ("first", first),
        ("last", last),
        ("previous", previous),
        ("next", next),
        ("current", current),
        ("following", following),
        ("preceding", preceding),
        ("isboundary", is_boundary),
        ("getlocale", get_locale),
        ("getpartsiterator", get_parts_iterator),
        ("geterrorcode", get_error_code),
        ("geterrormessage", get_error_message),
        ("getiterator", get_iterator),
    ],
    create: Some(create),
    no_new: false,
    no_clone: false,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

pub static RULE_BASED: BuiltinClass = BuiltinClass {
    name: "intlrulebasedbreakiterator",
    methods: &[
        ("__construct", rbbi_construct),
        ("getrules", get_rules),
        ("getbinaryrules", get_binary_rules),
        ("getrulestatus", get_rule_status),
        ("getrulestatusvec", get_rule_status_vec),
    ],
    create: Some(create),
    no_new: false,
    no_clone: false,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

pub static CODE_POINT: BuiltinClass = BuiltinClass {
    name: "intlcodepointbreakiterator",
    methods: &[("getlastcodepoint", get_last_code_point)],
    create: Some(create),
    no_new: false,
    no_clone: false,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

// Owns native handles/scalars only; no collectable PHP references.
crate::native_leaf!(
    BiData,
    BiData {
        kind: _,
        bi: _,
        error: _,
        grapheme: _,
        text: _,
        compiled: _,
        cp: _,
        last_cp: _
    }
);
