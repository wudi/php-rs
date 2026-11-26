//! Fileinfo request state and output buffers.

#![forbid(unsafe_code)]

use super::output::{error, file_oomem};
use std::cell::RefCell;
use std::ffi::c_int;
use std::rc::Rc;

use super::offset::Search;

const HAD_ERROR: c_int = 1;
const RAW: c_int = 0x100;

pub(super) use super::storage::SavedOutput;
use super::storage::{Continuations, Level, Output};

#[allow(non_camel_case_types)]
pub(super) struct magic_set {
    pub(super) database: Option<Rc<super::rule_database::RuleMaps>>,
    continuations: Continuations,
    output: Output,
    pub(super) offset: u32,
    pub(super) end_offset: u32,
    error: c_int,
    pub(super) flags: c_int,
    event_flags: c_int,
    pub(super) line: usize,
    pub(super) mode: libc::mode_t,
    pub(super) search: Search,
    pub(super) value: [u8; 128],
    pub(super) indirect_max: u16,
    pub(super) name_max: u16,
    pub(super) regex_max: u16,
    pub(super) bytes_max: usize,
    pub(super) encoding_max: usize,
}

#[derive(Clone)]
pub(super) struct MagicHandle(Rc<RefCell<magic_set>>);

impl MagicHandle {
    /// Only the synchronous rule engine runs inside this borrow. PHP stream,
    /// diagnostic and conversion callbacks must run before/after it.
    pub(super) fn with<R>(&self, f: impl FnOnce(&mut magic_set) -> R) -> R {
        f(&mut self.0.borrow_mut())
    }
}

pub(super) fn magic_open(flags: c_int) -> Option<MagicHandle> {
    let continuations = Continuations::new()?;
    let _pause = crate::mem::pause();
    Some(MagicHandle(Rc::new(RefCell::new(magic_set {
        database: None,
        continuations,
        output: Output::default(),
        offset: 0,
        end_offset: 0,
        error: -1,
        flags,
        event_flags: 0,
        line: 0,
        mode: 0,
        search: Search::default(),
        value: [0; 128],
        indirect_max: 50,
        name_max: 100,
        regex_max: 8192,
        bytes_max: 7 * 1024 * 1024,
        encoding_max: 64 * 1024,
    }))))
}

pub(super) fn magic_getflags(ms: &magic_set) -> c_int {
    ms.flags
}
pub(super) fn magic_setflags(ms: &mut magic_set, flags: c_int) -> c_int {
    ms.flags = flags;
    0
}

pub(super) fn magic_error(ms: &magic_set) -> Option<&[u8]> {
    if has_error(ms) {
        ms.output.bytes()
    } else {
        None
    }
}

pub(super) fn magic_errno(ms: &magic_set) -> c_int {
    if has_error(ms) { ms.error } else { 0 }
}

pub(super) fn file_reset(ms: &mut magic_set, check_loaded: c_int) -> c_int {
    if check_loaded != 0 && ms.database.is_none() {
        error(ms, 0, 0, b"no magic files loaded");
        return -1;
    }
    ms.output = Output::default();
    ms.event_flags &= !HAD_ERROR;
    ms.error = -1;
    0
}

pub(super) fn file_getbuffer(ms: &mut magic_set) -> Option<&[u8]> {
    if has_error(ms) {
        return None;
    }
    if ms.flags & RAW != 0 || ms.output.bytes().is_none() {
        return ms.output.bytes();
    }
    if let Err(size) = ms.output.prepare_printable(super::format_native::is_print) {
        file_oomem(ms, size);
        return None;
    }
    Some(ms.output.printable_bytes())
}

pub(super) fn file_check_mem(ms: &mut magic_set, level: u32) -> c_int {
    match ms.continuations.check(level) {
        Ok(()) => 0,
        Err(size) => {
            file_oomem(ms, size);
            -1
        }
    }
}

pub(super) fn level(ms: &mut magic_set, level: u32) -> &mut Level {
    ms.continuations.level(level)
}

pub(super) fn enter_named(ms: &mut magic_set) -> Option<(Continuations, u32)> {
    let state = ms;
    let Some(levels) = state.continuations.copy() else {
        let errno = std::io::Error::last_os_error()
            .raw_os_error()
            .unwrap_or(libc::ENOMEM);
        error(state, errno, 0, b"can't allocate continuation");
        return None;
    };
    let saved = std::mem::replace(&mut state.continuations, levels);
    Some((saved, state.end_offset))
}

pub(super) fn leave_named(
    ms: &mut magic_set,
    saved: Continuations,
    offset: u32,
    end_offset: u32,
    matched: c_int,
) {
    let state = ms;
    state.value[..8].copy_from_slice(&(matched as u64).to_ne_bytes());
    state.continuations = saved;
    state.offset = offset;
    state.end_offset = end_offset;
}

pub(super) fn has_error(ms: &magic_set) -> bool {
    ms.event_flags & HAD_ERROR != 0
}
pub(super) fn clear_output(ms: &mut magic_set) {
    ms.output.clear();
}
pub(super) fn append_output(ms: &mut magic_set, bytes: &[u8]) -> bool {
    ms.output.append(bytes)
}
pub(super) fn set_error(ms: &mut magic_set, errno: c_int) {
    ms.event_flags |= HAD_ERROR;
    ms.error = errno;
}
pub(super) fn printed_len(ms: &magic_set) -> usize {
    ms.output.printed_len()
}
pub(super) fn output(ms: &magic_set) -> Option<&[u8]> {
    ms.output.bytes()
}

pub(super) fn output_mut(ms: &mut magic_set) -> Option<&mut [u8]> {
    ms.output.visible_mut()
}

pub(super) fn trim_separator(ms: &mut magic_set) {
    ms.output.trim_separator();
}

pub(super) fn push_buffer(ms: &mut magic_set) -> Option<SavedOutput> {
    let state = ms;
    if state.event_flags & HAD_ERROR != 0 {
        return None;
    }
    Some(state.output.push(std::mem::take(&mut state.offset)))
}

pub(super) fn pop_buffer(ms: &mut magic_set, saved: SavedOutput) -> Option<Vec<u8>> {
    let state = ms;
    if state.event_flags & HAD_ERROR != 0 {
        return None;
    }
    state.offset = saved.offset;
    state.output.pop(saved)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reset_checks_database_before_clearing_first_error() {
        let handle = magic_open(0).unwrap();
        handle.with(|state| {
            error(state, 0, 7, b"bad rule");
            assert_eq!(file_reset(state, 1), -1);
            assert_eq!(magic_error(state), Some(b"line 7: bad rule\0".as_slice()));
            assert_eq!(file_reset(state, 0), 0);
            assert_eq!(magic_error(state), None);
            assert_eq!(magic_errno(state), 0);
            assert_eq!(file_getbuffer(state), None);
        });
    }

    #[test]
    fn output_views_preserve_raw_bytes_and_rebuild_printable_text() {
        let handle = magic_open(0).unwrap();
        handle.with(|state| {
            assert!(append_output(state, b"a\x01z"));
            assert_eq!(file_getbuffer(state), Some(b"a\\001z\0".as_slice()));
            assert_eq!(magic_setflags(state, RAW), 0);
            assert_eq!(file_getbuffer(state), Some(b"a\x01z\0".as_slice()));
            assert_eq!(file_reset(state, 0), 0);
            assert!(append_output(state, b""));
            assert_eq!(file_getbuffer(state), Some(b"\0".as_slice()));
        });
    }

    #[test]
    fn first_error_retains_non_utf8_message_and_errno() {
        let handle = magic_open(0).unwrap();
        handle.with(|state| {
            assert!(append_output(state, b"previous"));
            error(state, 0, 12, b"bad \xff rule");
            error(state, libc::ENOENT, 99, b"second");
            assert_eq!(
                magic_error(state),
                Some(b"line 12: bad \xff rule\0".as_slice())
            );
            assert_eq!(magic_errno(state), 0);
            assert_eq!(file_getbuffer(state), None);
        });
    }

    #[test]
    fn formatted_output_rejects_reported_overflow_before_reading_bytes() {
        let handle = magic_open(0).unwrap();
        handle.with(|state| {
            assert_eq!(super::super::output::append_formatted(state, &[], 1025), -1);
            assert_eq!(
                magic_error(state),
                Some(b"Output buffer space exceeded 1025+0\0".as_slice())
            );
            assert_eq!(file_reset(state, 0), 0);
            let block = [b'x'; 1024];
            for _ in 0..1024 {
                assert_eq!(
                    super::super::output::append_formatted(state, &block, 1024),
                    0
                );
            }
            assert_eq!(super::super::output::append_formatted(state, b"x", 1), -1);
            assert_eq!(
                magic_error(state),
                Some(b"Output buffer space exceeded 1+1048576\0".as_slice())
            );
        });
    }
}
