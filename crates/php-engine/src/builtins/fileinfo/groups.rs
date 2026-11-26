//! Traversal of the loaded magic rule groups.

use super::output::file_error;
use std::ffi::{c_char, c_int};
use std::ptr;

use super::{
    buffer::Buffer,
    evaluator::{Rule, php_rs_magic_match_group},
    magic_set,
    state::{enter_named, leave_named},
};

const CONTINUE: c_int = 0x20;
const BINARY_RULE: c_int = 0x20;

struct MatchState {
    indirect_count: *mut u16,
    name_count: *mut u16,
    printed: *mut c_int,
    separator: *mut c_int,
    first_line: *mut c_int,
}

unsafe fn match_groups(
    ms: *mut magic_set,
    buffer: *const Buffer,
    mode: c_int,
    text: c_int,
    state: MatchState,
    keep_going: bool,
    no_match: c_int,
) -> c_int {
    let mut result = no_match;
    for group in unsafe { super::database::rule_groups(ms, 0) } {
        let rules = group.rules();
        let status = unsafe {
            php_rs_magic_match_group(
                ms,
                rules.as_ptr(),
                rules.len(),
                buffer,
                0,
                mode,
                text,
                0,
                state.indirect_count,
                state.name_count,
                state.printed,
                state.separator,
                state.first_line,
                ptr::null_mut(),
                ptr::null_mut(),
            )
        };
        if status != 0 {
            if status == -1 || !keep_going {
                return status;
            }
            result = status;
        } else if !keep_going {
            result = 0;
        }
    }
    result
}

/// # Safety
/// The magic set and buffer must be valid throughout evaluation. Non-null
/// counters must point to writable storage.
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn file_softmagic(
    ms: *mut magic_set,
    buffer: *const Buffer,
    mut indirect_count: *mut u16,
    mut name_count: *mut u16,
    mode: c_int,
    text: c_int,
) -> c_int {
    let mut indirect = 0;
    let mut named = 0;
    if indirect_count.is_null() {
        indirect_count = &raw mut indirect;
    }
    if name_count.is_null() {
        name_count = &raw mut named;
    }
    let mut printed = 0;
    let mut separator = 0;
    let mut first_line = 1;
    let state = MatchState {
        indirect_count,
        name_count,
        printed: &raw mut printed,
        separator: &raw mut separator,
        first_line: &raw mut first_line,
    };
    let keep_going = unsafe { super::magic_getflags(ms) } & CONTINUE != 0;
    unsafe { match_groups(ms, buffer, mode, text, state, keep_going, 0) }
}

/// # Safety
/// The magic set and buffer must be valid throughout evaluation. Counters
/// and output flags must point to writable storage owned by the caller.
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn php_rs_magic_match_indirect(
    ms: *mut magic_set,
    buffer: *const Buffer,
    text: c_int,
    indirect_count: *mut u16,
    name_count: *mut u16,
    printed: *mut c_int,
    separator: *mut c_int,
    first_line: *mut c_int,
) -> c_int {
    let state = MatchState {
        indirect_count,
        name_count,
        printed,
        separator,
        first_line,
    };
    // An indirect lookup stops at its first matching group, even with
    // MAGIC_CONTINUE. An empty group list returns -1 on this path.
    unsafe { match_groups(ms, buffer, BINARY_RULE, text, state, false, -1) }
}

unsafe fn find_named(ms: *mut magic_set, name: &[u8]) -> Option<super::rule_database::RuleGroup> {
    for group in unsafe { super::database::rule_groups(ms, 1) } {
        let rules = group.rules();
        for (index, rule) in rules.iter().enumerate() {
            if rule.defines_name(name) {
                let end = rules[index + 1..]
                    .iter()
                    .position(|rule| rule.level() == 0)
                    .map_or(rules.len(), |next| index + 1 + next);
                return Some(group.subgroup(index..end));
            }
        }
    }
    None
}

/// # Safety
/// The magic set, caller rule, and buffer must be valid throughout lookup.
/// Counters and output flags must point to distinct writable storage.
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn php_rs_magic_match_named(
    ms: *mut magic_set,
    caller: *const Rule,
    buffer: *const Buffer,
    offset: u32,
    base: usize,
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
) -> c_int {
    let (group, flip) = {
        let rule = unsafe { &*caller };
        let mut name = rule.name();
        let mut flip = flip;
        if let Some(rest) = name.strip_prefix(b"^") {
            name = rest;
            flip = c_int::from(flip == 0);
        }
        let Some(group) = (unsafe { find_named(ms, name) }) else {
            let mut terminated = [0u8; 129];
            terminated[..name.len()].copy_from_slice(name);
            unsafe {
                file_error!(
                    ms,
                    0,
                    c"cannot find entry `%s'".as_ptr(),
                    terminated.as_ptr().cast::<c_char>(),
                );
            }
            return -1;
        };
        (group, flip)
    };
    let Some((saved, end_offset)) = (unsafe { enter_named(ms) }) else {
        return -1;
    };
    let old_separator = unsafe { *separator };
    if unsafe { (*caller).suppresses_space() } {
        unsafe { *separator = 0 };
    }
    let mut named_match = 0;
    unsafe { *named += 1 };
    let status = unsafe {
        php_rs_magic_match_group(
            ms,
            group.rules().as_ptr(),
            group.rules().len(),
            buffer,
            base.wrapping_add(offset as usize),
            mode,
            text,
            flip,
            indirect,
            named,
            printed,
            separator,
            first_line,
            result,
            &raw mut named_match,
        )
    };
    unsafe {
        *named -= 1;
        *found |= named_match;
        leave_named(ms, saved, offset, end_offset, named_match);
        if status != 1 {
            *separator = old_separator;
        }
        c_int::from(status != 0 || *found != 0)
    }
}
