//! Traversal of the loaded magic rule groups.

use std::ffi::{c_int, c_void};
use std::{mem::MaybeUninit, ptr};

use super::{
    buffer::Buffer,
    evaluator::{Rule, php_rs_magic_match_group},
    magic_set,
};

const CONTINUE: c_int = 0x20;
const BINARY_RULE: c_int = 0x20;

// libmagic/file.h. The C loader still owns the list and its rule arrays.
#[repr(C)]
struct RuleGroup {
    rules: *mut Rule,
    count: usize,
    map: *mut c_void,
    next: *mut Self,
    previous: *mut Self,
}

unsafe extern "C" {
    fn php_rs_magic_groups(ms: *mut magic_set, named: c_int) -> *mut RuleGroup;
    fn php_rs_magic_enter_named(
        ms: *mut magic_set,
        saved: *mut Continuations,
        end_offset: *mut u32,
    ) -> c_int;
    fn php_rs_magic_leave_named(
        ms: *mut magic_set,
        saved: *const Continuations,
        offset: u32,
        end_offset: u32,
        matched: c_int,
    );
    fn php_rs_magic_missing_name(ms: *mut magic_set, name: *const u8, length: c_int);
}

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
    let head = unsafe { php_rs_magic_groups(ms, 0) };
    let mut group = unsafe { (*head).next };
    let mut result = no_match;
    while group != head {
        let status = unsafe {
            php_rs_magic_match_group(
                ms,
                (*group).rules,
                (*group).count,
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
        group = unsafe { (*group).next };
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

// The continuation storage remains owned by the C evaluator until its
// offset and value readers move to Rust.
#[repr(C)]
struct Continuations {
    len: usize,
    levels: *mut c_void,
}

unsafe fn find_named(ms: *mut magic_set, name: &[u8]) -> Option<(*mut Rule, usize)> {
    let head = unsafe { php_rs_magic_groups(ms, 1) };
    let mut group = unsafe { (*head).next };
    while group != head {
        let rules = unsafe { (*group).rules };
        let count = unsafe { (*group).count };
        for index in 0..count {
            let rule = unsafe { rules.add(index) };
            if unsafe { (*rule).defines_name(name) } {
                let continuations = (index + 1..count)
                    .take_while(|&next| unsafe { (*rules.add(next)).level() } != 0)
                    .count();
                return Some((rule, continuations + 1));
            }
        }
        group = unsafe { (*group).next };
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
    let (rules, count, flip) = {
        let rule = unsafe { &*caller };
        let mut name = rule.name();
        let mut flip = flip;
        if let Some(rest) = name.strip_prefix(b"^") {
            name = rest;
            flip = c_int::from(flip == 0);
        }
        let Some((rules, count)) = (unsafe { find_named(ms, name) }) else {
            unsafe { php_rs_magic_missing_name(ms, name.as_ptr(), name.len() as c_int) };
            return -1;
        };
        (rules, count, flip)
    };
    let mut saved = MaybeUninit::<Continuations>::uninit();
    let mut end_offset = 0;
    if unsafe { php_rs_magic_enter_named(ms, saved.as_mut_ptr(), &raw mut end_offset) } == -1 {
        return -1;
    }
    let old_separator = unsafe { *separator };
    if unsafe { (*caller).suppresses_space() } {
        unsafe { *separator = 0 };
    }
    let mut named_match = 0;
    unsafe { *named += 1 };
    let status = unsafe {
        php_rs_magic_match_group(
            ms,
            rules,
            count,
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
        php_rs_magic_leave_named(ms, saved.as_ptr(), offset, end_offset, named_match);
        if status != 1 {
            *separator = old_separator;
        }
        c_int::from(status != 0 || *found != 0)
    }
}
