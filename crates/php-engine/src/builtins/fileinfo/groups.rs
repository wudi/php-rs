//! Traversal of the loaded magic rule groups.

use super::output::file_error;
use std::ffi::{c_char, c_int};

use super::{
    buffer::Buffer,
    evaluator::{Rule, match_group},
    magic_set,
    state::{enter_named, leave_named},
    storage::MatchState,
};

const CONTINUE: c_int = 0x20;
const BINARY_RULE: c_int = 0x20;

unsafe fn match_groups(
    ms: &mut magic_set,
    buffer: &Buffer<'_>,
    mode: c_int,
    text: c_int,
    state: &mut MatchState,
    keep_going: bool,
    no_match: c_int,
) -> c_int {
    let mut result = no_match;
    for group in super::database::rule_groups(ms, 0) {
        // Each database group starts with fresh match results, while traversal
        // counters and output flags carry through to subsequent groups.
        let (mut value, mut found) = (0, 0);
        let status = unsafe {
            match_group(
                ms,
                group.rules(),
                buffer,
                0,
                mode,
                text,
                0,
                state,
                &mut value,
                &mut found,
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

/// Legacy formatting contracts remain inside the synchronous engine.
pub(super) unsafe fn file_softmagic(
    ms: &mut magic_set,
    buffer: &Buffer<'_>,
    mode: c_int,
    text: c_int,
) -> c_int {
    let mut state = MatchState::default();
    let keep_going = ms.flags & CONTINUE != 0;
    unsafe { match_groups(ms, buffer, mode, text, &mut state, keep_going, 0) }
}

pub(super) unsafe fn match_indirect(
    ms: &mut magic_set,
    buffer: &Buffer<'_>,
    text: c_int,
    state: &mut MatchState,
) -> c_int {
    // An indirect lookup stops at its first matching group, even with
    // MAGIC_CONTINUE. An empty group list returns -1 on this path.
    unsafe { match_groups(ms, buffer, BINARY_RULE, text, state, false, -1) }
}

fn find_named(ms: &magic_set, name: &[u8]) -> Option<super::rule_database::RuleGroup> {
    for group in super::database::rule_groups(ms, 1) {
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

pub(super) unsafe fn match_named(
    ms: &mut magic_set,
    caller: &Rule,
    buffer: &Buffer<'_>,
    offset: u32,
    base: usize,
    mode: c_int,
    text: c_int,
    flip: c_int,
    state: &mut MatchState,
    result: &mut c_int,
    found: &mut c_int,
) -> c_int {
    let (group, flip) = {
        let mut name = caller.name();
        let mut flip = flip;
        if let Some(rest) = name.strip_prefix(b"^") {
            name = rest;
            flip = c_int::from(flip == 0);
        }
        let Some(group) = find_named(ms, name) else {
            let mut terminated = [0u8; 129];
            terminated[..name.len()].copy_from_slice(name);
            unsafe {
                file_error!(
                    &mut *ms,
                    0,
                    c"cannot find entry `%s'".as_ptr(),
                    terminated.as_ptr().cast::<c_char>()
                );
            }
            return -1;
        };
        (group, flip)
    };
    let Some((saved, end_offset)) = enter_named(ms) else {
        return -1;
    };
    let old_separator = state.separator;
    if caller.suppresses_space() {
        state.separator = 0;
    }
    let mut named_match = 0;
    state.named += 1;
    let status = unsafe {
        match_group(
            ms,
            group.rules(),
            buffer,
            base.wrapping_add(offset as usize),
            mode,
            text,
            flip,
            state,
            result,
            &mut named_match,
        )
    };
    state.named -= 1;
    *found |= named_match;
    leave_named(ms, saved, offset, end_offset, named_match);
    if status != 1 {
        state.separator = old_separator;
    }
    c_int::from(status != 0 || *found != 0)
}
