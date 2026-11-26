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

use super::output::{RuleArgument, file_error, file_magerror, file_printf, print_rule};
use std::ffi::{c_char, c_int};

use super::{
    buffer::Buffer,
    detectors::{APPLE, CONTINUE, EXTENSION, MIME_ENCODING, MIME_TYPE},
    magic_set,
    storage::MatchState,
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

pub(super) use super::rule::Rule;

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

fn debug_hex(value: u32) -> String {
    if value == 0 {
        "0".to_owned()
    } else {
        format!("{value:#x}")
    }
}

fn copy_rule_input(
    ms: &mut magic_set,
    rule: &Rule,
    input: Option<&[u8]>,
    len: usize,
    offset: u32,
    indirect: c_int,
    range: u32,
    string_flags: u32,
) {
    super::offset::copy_input(
        &mut ms.search,
        &mut ms.value,
        rule.kind,
        indirect,
        input.map(|bytes| &bytes[..len]),
        offset,
        range,
        string_flags,
        usize::from(ms.regex_max),
    );
}

unsafe fn read_rule(
    ms: &mut magic_set,
    rule: &Rule,
    buffer: &Buffer<'_>,
    input: Option<&[u8]>,
    base: usize,
    level: u32,
    mode: c_int,
    text: c_int,
    flip: c_int,
    state: &mut MatchState,
    result: &mut c_int,
    found: &mut c_int,
    flags: c_int,
) -> c_int {
    use super::operand::{convert, flip_type};

    let m = rule;
    let (indir_max, name_max) = (ms.indirect_max, ms.name_max);
    if state.indirect >= indir_max {
        unsafe {
            file_error!(
                &mut *ms,
                0,
                c"indirect count (%hu) exceeded".as_ptr(),
                c_int::from(state.indirect),
            )
        };
        return -1;
    }
    if state.named >= name_max {
        unsafe {
            file_error!(
                &mut *ms,
                0,
                c"name use count (%hu) exceeded".as_ptr(),
                c_int::from(state.named),
            )
        };
        return -1;
    }
    let data = input.unwrap_or_default();
    let len = data.len();
    let mut offset = ms.offset;
    let range = u32::from_ne_bytes(m.operands[..4].try_into().unwrap());
    let string_flags = u32::from_ne_bytes(m.operands[4..8].try_into().unwrap());
    let indirect_flag = m.flags & 1;
    copy_rule_input(
        ms,
        m,
        input,
        len as u32 as usize,
        offset.wrapping_add(base as u32),
        c_int::from(indirect_flag),
        range,
        string_flags,
    );
    if flags & DEBUG != 0 {
        eprintln!(
            "mget(type={}, flag={}, offset={offset}, o={base}, nbytes={len}, il={}, nc={})",
            m.kind,
            debug_hex(u32::from(m.flags)),
            state.indirect,
            state.named,
        );
        unsafe { super::format::debug_rule(ms, rule, offset) };
    }

    if indirect_flag != 0 {
        let kind = flip_type(m.indirect_kind, flip);
        let Some(resolved) = super::offset::indirect_offset(
            data,
            &ms.value,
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
            offset = offset.wrapping_add(super::state::level(ms, level - 1).offset as u32);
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
        copy_rule_input(ms, m, input, len, offset, 0, range, string_flags);
        ms.offset = offset;
        if flags & DEBUG != 0 {
            unsafe { super::format::debug_rule(ms, rule, offset) };
        }
    }

    if m.kind == INDIRECT {
        if string_flags & 1 != 0 {
            offset = offset.wrapping_add(base as u32);
        }
        if offset == 0 || offset as usize > len {
            return 0;
        }
        let Some(saved) = super::state::push_buffer(ms) else {
            return -1;
        };
        let data = &data[offset as usize..];
        let sub = buffer.with_contents(data);
        state.indirect += 1;
        let status = unsafe { super::groups::match_indirect(ms, &sub, text, state) };
        drop(sub);
        if flags & DEBUG != 0 {
            eprintln!("indirect @offs={offset}[{status}]");
        }
        let output = super::state::pop_buffer(ms, saved);
        if output.is_none() && unsafe { super::state::has_error(ms) } {
            return -1;
        }
        let mut outcome = status;
        if status == 1 {
            let description = m.description.as_ptr().cast::<c_char>();
            if (flags & NO_DESCRIPTION == 0
                && unsafe { print_rule(ms, description, RuleArgument::Word(offset)) } < 0)
                || unsafe {
                    file_printf!(
                        &mut *ms,
                        c"%s".as_ptr(),
                        output
                            .as_ref()
                            .map_or(c"(null)".as_ptr(), |bytes| bytes.as_ptr().cast())
                    )
                } < 0
            {
                outcome = -1;
            }
        }
        drop(output);
        return outcome;
    }
    if m.kind == NAME {
        if flags & NO_DESCRIPTION == 0
            && unsafe {
                file_printf!(
                    &mut *ms,
                    c"%s".as_ptr(),
                    m.description.as_ptr().cast::<c_char>()
                )
            } < 0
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
            super::groups::match_named(
                ms, rule, buffer, offset, base, mode, text, flip, state, result, found,
            )
        };
    }
    let mask = u64::from_ne_bytes(m.operands[..8].try_into().unwrap());
    let converted = convert(&mut ms.value, m.kind, mask, string_flags, m.mask_op, flip);
    if converted < 0 {
        unsafe {
            match converted {
                -1 => file_magerror!(&mut *ms, c"zerodivide in mconvert()".as_ptr()),
                -2 => {
                    super::database::checked_pstring_width(ms, string_flags);
                }
                -3 => file_magerror!(
                    &mut *ms,
                    c"invalid type %d in mconvert()".as_ptr(),
                    c_int::from(m.kind),
                ),
                _ => {}
            }
        }
        return 0;
    }
    converted
}

const RELATIVE: u8 = 0x02;
const INDIRECT_RELATIVE: u8 = 0x04;
const FROM_END: u8 = 0x80;

unsafe fn prepare_rule<'a>(
    ms: &mut magic_set,
    rule: &Rule,
    view: &mut Option<&'a [u8]>,
    source: &'a Buffer<'_>,
    base: usize,
    level: u32,
    flags: c_int,
) -> bool {
    let relative = rule.flags & (RELATIVE | INDIRECT_RELATIVE) != 0;
    let from_end = rule.flags & FROM_END != 0;
    let offset = if from_end {
        rule.offset.wrapping_neg()
    } else {
        rule.offset
    };
    if from_end && (level == 0 || !relative) {
        if !source.fill() {
            return false;
        }
        if base != 0 {
            unsafe {
                file_magerror!(
                    &mut *ms,
                    c"non zero offset %zu at level %u".as_ptr(),
                    base,
                    level
                )
            };
            return false;
        }
        let Some((input, start)) = source.tail_view(rule.offset as usize) else {
            return false;
        };

        *view = input;
        ms.end_offset = start as u32;
        ms.offset = start as u32;
    } else if level == 0 || from_end {
        *view = source.input();
        ms.end_offset = 0;
        ms.offset = offset as u32;
    } else {
        ms.offset = ms.end_offset.wrapping_add(offset as u32);
    }
    if flags & 1 != 0 {
        let front = view.map_or(std::ptr::null(), |bytes| bytes.as_ptr());
        let len = view.unwrap_or_default().len();
        let tail = 0;
        let (source_front, source_len, source_tail) = source.debug_parts();
        eprintln!(
            "bb=[{front:p},{len},{tail}], {} [b={source_front:p},{source_len},{source_tail}], [o={}, c={level}]",
            ms.offset as i32,
            debug_hex(offset as u32)
        );
    }
    if level != 0 && rule.flags & RELATIVE != 0 {
        let parent = super::state::level(ms, level - 1).offset;
        ms.offset = ms.offset.wrapping_add(parent as u32);
    }
    true
}

fn finish_rule(
    ms: &mut magic_set,
    rule: &Rule,
    current_input: &[u8],
    offset: usize,
    level: u32,
) -> c_int {
    let previous_level = rule.level.checked_sub(1).map(u32::from);
    let mut previous = previous_level.map(|level| super::state::level(ms, level).offset);
    let mut next = super::state::level(ms, level).offset;
    let search = &ms.search;
    let input = if rule.kind == 48 {
        search.region(current_input).unwrap_or_default()
    } else {
        &[]
    };
    let status = super::offset::continuation_offset(
        rule,
        current_input.len(),
        offset,
        ms.offset,
        &mut ms.value,
        input,
        search.offset,
        search.match_len,
        previous.as_mut(),
        &mut next,
    );
    // DER may update its parent before the current-level write. Commit in that
    // order, without simultaneously borrowing potentially coincident levels.
    if let Some((level, previous)) = previous_level.zip(previous) {
        super::state::level(ms, level).offset = previous;
    }
    if status >= 0 {
        super::state::level(ms, level).offset = next;
    }
    status
}

/// Legacy formatting contracts remain inside the synchronous engine.
pub(super) unsafe fn match_group(
    ms: &mut magic_set,
    rules: &[Rule],
    buffer: &Buffer<'_>,
    offset: usize,
    mode: c_int,
    text: c_int,
    flip: c_int,
    state: &mut MatchState,
    result: &mut c_int,
    found: &mut c_int,
) -> c_int {
    let flags = ms.flags;
    let print = flags & (MIME_TYPE | MIME_ENCODING | APPLE | EXTENSION) == 0;
    if super::state::file_check_mem(ms, 0) == -1 {
        return -1;
    }

    let mut view = None;
    let mut index = 0;
    'groups: while index < rules.len() {
        let root = index;
        index += 1;
        while index < rules.len() && rules[index].level != 0 {
            index += 1;
        }
        let mut level = 0;
        for position in root..index {
            let rule = &rules[position];
            let top = position == root;
            if top {
                if !rule.eligible(mode, text != 0) {
                    continue 'groups;
                }
            } else {
                ms.line = rule.line as usize;
                let rule_level = u32::from(rule.level);
                if level < rule_level {
                    continue;
                }
                level = rule_level;
            }
            if !unsafe { prepare_rule(ms, rule, &mut view, buffer, offset, level, flags) } {
                continue 'groups;
            }
            if top {
                ms.line = rule.line as usize;
            } else if matches!(rule.conditional, 2 | 3)
                && super::state::level(ms, level).last_match == 1
            {
                continue;
            }

            let input = view;
            let read = unsafe {
                read_rule(
                    ms, rule, buffer, input, offset, level, mode, text, flip, state, result, found,
                    flags,
                )
            };
            let matched = match read {
                -1 => return -1,
                0 if rule.relation != b'!' => {
                    if top {
                        continue 'groups;
                    }
                    continue;
                }
                0 => 1,
                _ => {
                    if rule.kind == INDIRECT {
                        *found = 1;
                        *result = 1;
                    }
                    unsafe {
                        super::matching::check_rule(ms, rule, flags, input.unwrap_or_default())
                    }
                }
            };
            if matched == -1 {
                return -1;
            }
            if matched == 0 {
                if top {
                    continue 'groups;
                }
                super::state::level(ms, level).last_match = 0;
                continue;
            }
            if !top {
                let continuation = super::state::level(ms, level);
                continuation.last_match = 1;
                match rule.kind {
                    CLEAR => continuation.matched = 0,
                    DEFAULT if continuation.matched != 0 => continue,
                    _ => continuation.matched = 1,
                }
            }
            let annotation =
                unsafe { super::format::annotation(ms, rule, flags, state.first_line) };
            if annotation != 0 {
                *found = 1;
                state.separator = 1;
                state.printed = 1;
                *result = 1;
                if top {
                    state.first_line = 0;
                }

                return annotation;
            }

            if rule.description[0] != 0 {
                *found = 1;
                if print {
                    *result = 1;
                    if top || state.printed == 0 {
                        state.printed = 1;
                        if unsafe { super::format::print_separator(ms, state.first_line) } == -1 {
                            return -1;
                        }
                    }
                    if !top
                        && state.separator != 0
                        && rule.flags & NO_SPACE == 0
                        && unsafe { file_printf!(&mut *ms, c" ".as_ptr()) } == -1
                    {
                        return -1;
                    }
                    if unsafe { super::format::description(ms, rule, input.unwrap_or_default()) }
                        == -1
                    {
                        return -1;
                    }
                    state.separator = 1;
                }
            }

            if finish_rule(ms, rule, input.unwrap_or_default(), offset, level) <= 0 {
                if top {
                    continue 'groups;
                }
            } else {
                level += 1;
            }
            if super::state::file_check_mem(ms, level) == -1 {
                return -1;
            }
        }
        if state.printed != 0 {
            state.first_line = 0;
        }
        if *found != 0 {
            if flags & CONTINUE == 0 {
                return *result;
            }

            state.printed = 0;
            state.first_line = 0;
        }
    }
    *result
}

#[cfg(test)]
mod traversal_tests {
    use super::super::{
        rule_database::{MagicMap, RuleMaps},
        state::{level, magic_open},
    };
    use super::*;
    use std::rc::Rc;

    #[test]
    fn continuation_offsets_commit_parent_before_current_and_preserve_failed_results() {
        let magic = magic_open(0).unwrap();
        magic.with(|ms| {
            let mut rule = Rule::ZERO;
            rule.kind = 48;
            rule.level = 1;
            let data = [0x30, 3, 2, 1, 0, 0];
            copy_rule_input(ms, &rule, Some(&data), data.len(), 0, 0, 0, 0);
            level(ms, 0).offset = 11;
            level(ms, 1).offset = 17;
            assert_eq!(finish_rule(ms, &rule, &data, 0, 1), 1);
            assert_eq!(level(ms, 0).offset, 5);
            assert_eq!(level(ms, 1).offset, 2);
            // Malformed compiled input can make parent/current identify one
            // level. The current write still follows the parent write.
            level(ms, 0).offset = 11;
            assert_eq!(finish_rule(ms, &rule, &data, 0, 0), 1);
            assert_eq!(level(ms, 0).offset, 2);
            rule.kind = 1;
            ms.offset = 10;
            level(ms, 0).offset = 11;
            level(ms, 1).offset = 17;
            assert_eq!(finish_rule(ms, &rule, &data, 0, 1), -1);
            assert_eq!(level(ms, 0).offset, 11);
            assert_eq!(level(ms, 1).offset, 17);
        });
    }

    #[test]
    fn empty_groups_keep_shared_results_and_indirect_empty_database_returns_minus_one() {
        let magic = magic_open(0).unwrap();
        magic.with(|ms| {
            let buffer = Buffer::new(None, b"abc");
            let mut state = MatchState {
                indirect: 7,
                named: 3,
                printed: 1,
                separator: 9,
                first_line: 0,
            };
            let (mut result, mut found) = (7, 1);
            assert_eq!(
                unsafe {
                    match_group(
                        ms,
                        &[],
                        &buffer,
                        0,
                        0x20,
                        0,
                        0,
                        &mut state,
                        &mut result,
                        &mut found,
                    )
                },
                7
            );
            assert_eq!((result, found), (7, 1));
            assert_eq!(
                unsafe { super::super::groups::match_indirect(ms, &buffer, 0, &mut state) },
                -1
            );
            assert_eq!(
                unsafe { super::super::groups::file_softmagic(ms, &buffer, 0x20, 0) },
                0
            );
            assert_eq!(
                (
                    state.indirect,
                    state.named,
                    state.separator,
                    state.first_line
                ),
                (7, 3, 9, 0)
            );
        });
    }

    #[test]
    fn named_calls_restore_depth_and_keep_shared_result_and_prior_found() {
        for (initial_result, initial_found, name_max, expected, separator) in [
            (7, 1, 100, 1, 9),
            (0, 1, 100, 1, 9),
            (1, 0, 100, 1, 0),
            (0, 0, 4, 1, 9),
        ] {
            let magic = magic_open(0).unwrap();
            magic.with(|ms| {
                let mut definition = Rule::ZERO;
                definition.kind = NAME;
                definition.operands[8..13].copy_from_slice(b"noop\0");
                ms.database = Some(Rc::new(RuleMaps(vec![MagicMap::owned([
                    vec![],
                    vec![definition],
                ])])));
                ms.name_max = name_max;
                ms.end_offset = 19;
                let mut caller = definition;
                caller.kind = 46;
                caller.flags = NO_SPACE;
                let buffer = Buffer::new(None, b"abc");
                let mut state = MatchState {
                    named: 3,
                    separator: 9,
                    ..MatchState::default()
                };
                let (mut result, mut found) = (initial_result, initial_found);
                assert_eq!(
                    unsafe {
                        super::super::groups::match_named(
                            ms,
                            &caller,
                            &buffer,
                            2,
                            0,
                            0x20,
                            0,
                            0,
                            &mut state,
                            &mut result,
                            &mut found,
                        )
                    },
                    expected
                );
                assert_eq!((state.named, state.separator), (3, separator));
                assert_eq!((result, found), (initial_result, initial_found));
                assert_eq!((ms.offset, ms.end_offset), (2, 19));
                assert_eq!(u64::from_ne_bytes(ms.value[..8].try_into().unwrap()), 0);
                assert_eq!(unsafe { super::super::state::has_error(ms) }, name_max == 4);
            });
        }
    }
}
