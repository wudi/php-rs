/*
 * Copyright (c) Ian F. Darwin 1986-1995.
 * Software written by Ian F. Darwin and others;
 * maintained 1995-present by Christos Zoulas and others.
 *
 * Redistribution and use in source and binary forms, with or without
 * modification, are permitted provided that the following conditions
 * are met:
 * 1. Redistributions of source code must retain the above copyright
 *    notice immediately at the beginning of the file, without modification,
 *    this list of conditions, and the following disclaimer.
 * 2. Redistributions in binary form must reproduce the above copyright
 *    notice, this list of conditions and the following disclaimer in the
 *    documentation and/or other materials provided with the distribution.
 *
 * THIS SOFTWARE IS PROVIDED BY THE AUTHOR AND CONTRIBUTORS ``AS IS'' AND
 * ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE
 * IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE
 * ARE DISCLAIMED. IN NO EVENT SHALL THE AUTHOR OR CONTRIBUTORS BE LIABLE FOR
 * ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL
 * DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS
 * OR SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION)
 * HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT
 * LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY
 * OUT OF THE USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF
 * SUCH DAMAGE.
 */

//! Rule and continuation traversal for the v19 magic database.

use std::ffi::{c_char, c_int, c_void};
use std::mem::MaybeUninit;

use super::{
    buffer::Buffer,
    detectors::{APPLE, CONTINUE, EXTENSION, MIME_ENCODING, MIME_TYPE, file_printf},
    magic_set,
};

const DEBUG: c_int = 1;
const NO_DESCRIPTION: c_int = APPLE | EXTENSION | MIME_TYPE | MIME_ENCODING;

const NAME: u8 = 45;
const INDIRECT: u8 = 41;
const DEFAULT: u8 = 3;
const CLEAR: u8 = 47;
const NO_SPACE: u8 = 0x10;
const STRING_TEXT: u8 = 0x20;
const STRING_BINARY: u8 = 0x40;

#[repr(C, align(8))]
pub(super) struct Rule {
    level: u16,
    pub(super) flags: u8,
    pub(super) factor: u8,
    pub(super) relation: u8,
    pub(super) value_len: u8,
    pub(super) kind: u8,
    pub(super) indirect_kind: u8,
    pub(super) indirect_op: u8,
    pub(super) mask_op: u8,
    conditional: u8,
    pub(super) factor_op: u8,
    pub(super) offset: i32,
    pub(super) indirect_offset: i32,
    line: u32,
    pub(super) operands: [u8; 136],
    pub(super) description: [u8; 64],
    pub(super) mime: [u8; 80],
    pub(super) apple: [u8; 8],
    pub(super) extension: [u8; 120],
}

const _: () = assert!(size_of::<Rule>() == 432);

#[repr(C)]
struct Level {
    offset: i32,
    matched: c_int,
    last_match: c_int,
    last_condition: c_int,
}

unsafe extern "C" {
    fn file_check_mem(ms: *mut magic_set, level: u32) -> c_int;
    fn php_rs_magic_rule_line(ms: *mut magic_set, rule: *const Rule);
    fn php_rs_magic_offset_fields(ms: *mut magic_set, current: *mut *mut u32, end: *mut *mut u32);
    fn php_rs_magic_offset_error(ms: *mut magic_set, base: usize, level: u32);
    fn php_rs_magic_offset_debug(
        ms: *mut magic_set,
        view: *const Buffer,
        source: *const Buffer,
        offset: i32,
        level: u32,
    );
    fn php_rs_magic_rule_limits(
        ms: *mut magic_set,
        indirect: *mut u16,
        named: *mut u16,
        regex: *mut usize,
    );
    fn php_rs_magic_read_debug(
        ms: *mut magic_set,
        rule: *const Rule,
        offset: u32,
        base: usize,
        len: usize,
        indirect: u16,
        named: u16,
    );
    fn php_rs_magic_read_dump(ms: *mut magic_set, rule: *const Rule, offset: u32);
    fn php_rs_magic_has_error(ms: *mut magic_set) -> c_int;
    fn php_rs_magic_conversion_error(ms: *mut magic_set, rule: *mut Rule, status: c_int);
    fn file_error(ms: *mut magic_set, error: c_int, format: *const c_char, ...);
    fn file_push_buffer(ms: *mut magic_set) -> *mut c_void;
    fn file_pop_buffer(ms: *mut magic_set, saved: *mut c_void) -> *mut c_char;
    fn php_rs_magic_level(ms: *mut magic_set, level: u32) -> *mut Level;
    fn php_rs_magic_rule_end(
        ms: *mut magic_set,
        rule: *mut Rule,
        view: *const Buffer,
        offset: usize,
        level: u32,
    ) -> c_int;
}

impl Rule {
    pub(super) fn level(&self) -> u16 {
        self.level
    }

    pub(super) fn name(&self) -> &[u8] {
        self.operands[8..]
            .split(|&byte| byte == 0)
            .next()
            .unwrap_or_default()
    }

    pub(super) fn defines_name(&self, name: &[u8]) -> bool {
        self.kind == NAME && self.name() == name
    }

    pub(super) fn suppresses_space(&self) -> bool {
        self.flags & NO_SPACE != 0
    }

    fn eligible(&self, mode: c_int, text: bool) -> bool {
        if self.kind == NAME {
            return true;
        }
        if c_int::from(self.flags) & mode != mode {
            return false;
        }
        if matches!(self.kind, 5 | 13 | 17..=20 | 41 | 46 | 59) {
            let flags = u32::from_ne_bytes(self.operands[4..8].try_into().unwrap()) as u8;
            let flags = flags & (STRING_BINARY | STRING_TEXT);
            if flags == if text { STRING_BINARY } else { STRING_TEXT } {
                return false;
            }
        }
        true
    }
}

unsafe fn rule_limits(ms: *mut magic_set) -> (u16, u16, usize) {
    let (mut indirect, mut named, mut regex) = (0, 0, 0);
    unsafe { php_rs_magic_rule_limits(ms, &mut indirect, &mut named, &mut regex) };
    (indirect, named, regex)
}

unsafe fn read_rule(
    ms: *mut magic_set,
    rule: *mut Rule,
    buffer: *const Buffer,
    view: *const Buffer,
    base: usize,
    level: u32,
    mode: c_int,
    text: c_int,
    flip: c_int,
    indirect: *mut u16,
    named: *mut u16,
    printed: *mut c_int,
    separator: *mut c_int,
    first_line: *mut c_int,
    result: *mut c_int,
    found: *mut c_int,
    flags: c_int,
) -> c_int {
    use super::database::{php_rs_magic_convert, php_rs_magic_flip_type};
    use super::offset::php_rs_magic_copy_input;

    let m = unsafe { &*rule };
    let (indir_max, name_max, regex_max) = unsafe { rule_limits(ms) };
    if unsafe { *indirect } >= indir_max {
        unsafe {
            file_error(
                ms,
                0,
                c"indirect count (%hu) exceeded".as_ptr(),
                c_int::from(*indirect),
            )
        };
        return -1;
    }
    if unsafe { *named } >= name_max {
        unsafe {
            file_error(
                ms,
                0,
                c"name use count (%hu) exceeded".as_ptr(),
                c_int::from(*named),
            )
        };
        return -1;
    }
    let mut value = std::ptr::null_mut();
    let mut search = std::ptr::null_mut();
    let mut current = std::ptr::null_mut();
    let mut end = std::ptr::null_mut();
    unsafe {
        super::matching::php_rs_magic_check_fields(ms, &mut value, &mut search);
        php_rs_magic_offset_fields(ms, &mut current, &mut end);
    }
    let (_, input, len) = unsafe { (*view).input_parts() };
    let mut offset = unsafe { *current };
    let range = u32::from_ne_bytes(m.operands[..4].try_into().unwrap());
    let string_flags = u32::from_ne_bytes(m.operands[4..8].try_into().unwrap());
    let copy = |indirect, len, offset| unsafe {
        php_rs_magic_copy_input(
            search,
            value,
            m.kind,
            indirect,
            input,
            len,
            offset,
            range,
            string_flags,
            regex_max,
        )
    };
    let indirect_flag = m.flags & 1;
    copy(
        c_int::from(indirect_flag),
        len as u32 as usize,
        offset.wrapping_add(base as u32),
    );
    if flags & DEBUG != 0 {
        unsafe { php_rs_magic_read_debug(ms, rule, offset, base, len, *indirect, *named) };
    }

    if indirect_flag != 0 {
        let kind = php_rs_magic_flip_type(m.indirect_kind, flip);
        let data = if len == 0 {
            &[]
        } else {
            unsafe { std::slice::from_raw_parts(input, len) }
        };
        let Some(resolved) = super::offset::indirect_offset(
            data,
            unsafe { &*value },
            offset,
            kind,
            m.indirect_op,
            m.indirect_offset,
            m.value_len,
        ) else {
            if flags & DEBUG != 0 {
                eprintln!("invalid indirect offset (type={kind})");
            }
            return 0;
        };
        offset = resolved;
        if m.flags & INDIRECT_RELATIVE != 0 {
            if level == 0 {
                if flags & DEBUG != 0 {
                    eprintln!("indirect *zero* cont_level");
                }
                return 0;
            }
            offset =
                offset.wrapping_add(unsafe { (*php_rs_magic_level(ms, level - 1)).offset } as u32);
            if offset == 0 {
                if flags & DEBUG != 0 {
                    eprintln!("indirect *zero* offset");
                }
                return 0;
            }
            if flags & DEBUG != 0 {
                eprintln!("indirect +offs={offset}");
            }
        }
        copy(0, len, offset);
        unsafe { *current = offset };
        if flags & DEBUG != 0 {
            unsafe { php_rs_magic_read_dump(ms, rule, offset) };
        }
    }

    if m.kind == INDIRECT {
        if string_flags & 1 != 0 {
            offset = offset.wrapping_add(base as u32);
        }
        if offset == 0 || offset as usize > len {
            return 0;
        }
        let saved = unsafe { file_push_buffer(ms) };
        if saved.is_null() {
            return -1;
        }
        let data = unsafe {
            std::slice::from_raw_parts(input.add(offset as usize), len - offset as usize)
        };
        let mut sub = unsafe { Buffer::with_contents(buffer, data) };
        unsafe { *indirect += 1 };
        let status = unsafe {
            super::groups::php_rs_magic_match_indirect(
                ms, &sub, text, indirect, named, printed, separator, first_line,
            )
        };
        unsafe { super::buffer::buffer_fini(&mut sub) };
        if flags & DEBUG != 0 {
            eprintln!("indirect @offs={offset}[{status}]");
        }
        let output = unsafe { file_pop_buffer(ms, saved) };
        if output.is_null() && unsafe { php_rs_magic_has_error(ms) } != 0 {
            return -1;
        }
        let mut outcome = status;
        if status == 1 {
            let description = m.description.as_ptr().cast::<c_char>();
            if (flags & NO_DESCRIPTION == 0 && unsafe { file_printf(ms, description, offset) } < 0)
                || unsafe { file_printf(ms, c"%s".as_ptr(), output) } < 0
            {
                outcome = -1;
            }
        }
        unsafe { libc::free(output.cast()) };
        return outcome;
    }
    if m.kind == NAME {
        if flags & NO_DESCRIPTION == 0
            && unsafe { file_printf(ms, c"%s".as_ptr(), m.description.as_ptr().cast::<c_char>()) }
                < 0
        {
            return -1;
        }
        return 1;
    }

    let width = match m.kind {
        1 => Some(1),
        2 | 7 | 10 => Some(2),
        4 | 6 | 8 | 9 | 11 | 12 | 14..=16 | 21..=23 | 33..=35 => Some(4),
        36..=38 => Some(8),
        49 => Some(16),
        5 | 13 | 20 | 59 => Some(usize::from(m.value_len)),
        17 | 46 => Some(0),
        _ => None,
    };
    if width.is_some_and(|width| {
        len.checked_sub(offset as usize)
            .is_none_or(|remaining| remaining < width)
    }) {
        return 0;
    }
    if m.kind == 46 {
        return unsafe {
            super::groups::php_rs_magic_match_named(
                ms, rule, buffer, offset, base, mode, text, flip, indirect, named, printed,
                separator, first_line, result, found,
            )
        };
    }
    let mask = u64::from_ne_bytes(m.operands[..8].try_into().unwrap());
    let converted =
        unsafe { php_rs_magic_convert(value, m.kind, mask, string_flags, m.mask_op, flip) };
    if converted < 0 {
        unsafe { php_rs_magic_conversion_error(ms, rule, converted) };
        return 0;
    }
    converted
}

const RELATIVE: u8 = 0x02;
const INDIRECT_RELATIVE: u8 = 0x04;
const FROM_END: u8 = 0x80;

unsafe fn prepare_rule(
    ms: *mut magic_set,
    rule: &Rule,
    view: *mut Buffer,
    source: *const Buffer,
    base: usize,
    level: u32,
    flags: c_int,
) -> bool {
    let mut current = std::ptr::null_mut();
    let mut end = std::ptr::null_mut();
    unsafe { php_rs_magic_offset_fields(ms, &raw mut current, &raw mut end) };
    let relative = rule.flags & (RELATIVE | INDIRECT_RELATIVE) != 0;
    let from_end = rule.flags & FROM_END != 0;
    let offset = if from_end {
        rule.offset.wrapping_neg()
    } else {
        rule.offset
    };
    if from_end && (level == 0 || !relative) {
        if unsafe { super::buffer::buffer_fill(source.cast_mut()) } == -1 {
            return false;
        }
        if base != 0 {
            unsafe { php_rs_magic_offset_error(ms, base, level) };
            return false;
        }
        let Some((view_buffer, start)) =
            (unsafe { Buffer::tail_view(source, rule.offset as usize) })
        else {
            return false;
        };
        unsafe {
            view.write(view_buffer);
            end.write(start as u32);
            current.write(start as u32);
        }
    } else if level == 0 || from_end {
        unsafe {
            view.write(Buffer::front_view(source));
            end.write(0);
            current.write(offset as u32);
        }
    } else {
        unsafe { current.write((*end).wrapping_add(offset as u32)) };
    }
    if flags & 1 != 0 {
        unsafe { php_rs_magic_offset_debug(ms, view, source, offset, level) };
    }
    if level != 0 && rule.flags & RELATIVE != 0 {
        let parent = unsafe { (*php_rs_magic_level(ms, level - 1)).offset };
        unsafe { *current = (*current).wrapping_add(parent as u32) };
    }
    true
}

/// # Safety
/// The magic set, rule array and buffer must remain valid throughout matching.
/// The counters and output flags must point to distinct writable storage.
/// Result and found may be null to start a new match.
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn php_rs_magic_match_group(
    ms: *mut magic_set,
    rules: *mut Rule,
    count: usize,
    buffer: *const Buffer,
    offset: usize,
    mode: c_int,
    text: c_int,
    flip: c_int,
    indirect: *mut u16,
    named: *mut u16,
    printed: *mut c_int,
    separator: *mut c_int,
    first_line: *mut c_int,
    mut result: *mut c_int,
    mut found: *mut c_int,
) -> c_int {
    let (mut local_result, mut local_found) = (0, 0);
    if result.is_null() {
        result = &raw mut local_result;
    }
    if found.is_null() {
        found = &raw mut local_found;
    }
    let flags = unsafe { super::magic_getflags(ms) };
    let print = flags & (MIME_TYPE | MIME_ENCODING | APPLE | EXTENSION) == 0;
    if unsafe { file_check_mem(ms, 0) } == -1 {
        return -1;
    }

    let mut view = MaybeUninit::<Buffer>::uninit();
    let view = view.as_mut_ptr();
    let mut index = 0;
    'groups: while index < count {
        let root = index;
        index += 1;
        while index < count && unsafe { (*rules.add(index)).level } != 0 {
            index += 1;
        }
        let mut level = 0;
        for position in root..index {
            let rule = unsafe { rules.add(position) };
            let top = position == root;
            if top {
                if !unsafe { (*rule).eligible(mode, text != 0) } {
                    continue 'groups;
                }
            } else {
                unsafe { php_rs_magic_rule_line(ms, rule) };
                let rule_level = u32::from(unsafe { (*rule).level });
                if level < rule_level {
                    continue;
                }
                level = rule_level;
            }
            if !unsafe { prepare_rule(ms, &*rule, view, buffer, offset, level, flags) } {
                continue 'groups;
            }
            if top {
                unsafe { php_rs_magic_rule_line(ms, rule) };
            } else if matches!(unsafe { (*rule).conditional }, 2 | 3)
                && unsafe { (*php_rs_magic_level(ms, level)).last_match } == 1
            {
                continue;
            }

            let read = unsafe {
                read_rule(
                    ms, rule, buffer, view, offset, level, mode, text, flip, indirect, named,
                    printed, separator, first_line, result, found, flags,
                )
            };
            let matched = match read {
                -1 => return -1,
                0 if unsafe { (*rule).relation } != b'!' => {
                    if top {
                        continue 'groups;
                    }
                    continue;
                }
                0 => 1,
                _ => {
                    if unsafe { (*rule).kind } == INDIRECT {
                        unsafe {
                            *found = 1;
                            *result = 1
                        };
                    }
                    unsafe { super::matching::check_rule(ms, rule, flags) }
                }
            };
            if matched == -1 {
                return -1;
            }
            if matched == 0 {
                if top {
                    continue 'groups;
                }
                unsafe { (*php_rs_magic_level(ms, level)).last_match = 0 };
                continue;
            }
            if !top {
                let state = unsafe { &mut *php_rs_magic_level(ms, level) };
                state.last_match = 1;
                match unsafe { (*rule).kind } {
                    CLEAR => state.matched = 0,
                    DEFAULT if state.matched != 0 => continue,
                    _ => state.matched = 1,
                }
            }
            let annotation = unsafe { super::format::annotation(ms, &*rule, flags, *first_line) };
            if annotation != 0 {
                unsafe {
                    *found = 1;
                    *separator = 1;
                    *printed = 1;
                    *result = 1;
                    if top {
                        *first_line = 0;
                    }
                }
                return annotation;
            }

            if unsafe { (*rule).description[0] } != 0 {
                unsafe { *found = 1 };
                if print {
                    unsafe { *result = 1 };
                    if top || unsafe { *printed } == 0 {
                        unsafe { *printed = 1 };
                        if unsafe { super::format::print_separator(ms, *first_line) } == -1 {
                            return -1;
                        }
                    }
                    if !top
                        && unsafe { *separator != 0 && (*rule).flags & NO_SPACE == 0 }
                        && unsafe { file_printf(ms, c" ".as_ptr()) } == -1
                    {
                        return -1;
                    }
                    if unsafe { super::format::description(ms, rule) } == -1 {
                        return -1;
                    }
                    unsafe { *separator = 1 };
                }
            }

            if unsafe { php_rs_magic_rule_end(ms, rule, view, offset, level) } <= 0 {
                if top {
                    continue 'groups;
                }
            } else {
                level += 1;
            }
            if unsafe { file_check_mem(ms, level) } == -1 {
                return -1;
            }
        }
        if unsafe { *printed } != 0 {
            unsafe { *first_line = 0 };
        }
        if unsafe { *found } != 0 {
            if flags & CONTINUE == 0 {
                return unsafe { *result };
            }
            unsafe {
                *printed = 0;
                *first_line = 0
            };
        }
    }
    unsafe { *result }
}
