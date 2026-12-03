//! Execution-local string owners addressed by checked native integer words.
//! Native code never receives a Rust container or payload pointer. The copied
//! length/first byte keep scalar inspections allocation-free inside loops.

#![forbid(unsafe_code)]

use super::string_summary;
use crate::zval::{ZStr, Zval};
use std::cell::RefCell;
use std::collections::HashMap;

#[derive(Default)]
struct State {
    owners: Vec<ZStr>,
    identities: HashMap<(usize, bool, bool), i64>,
    literals: Vec<Vec<i64>>,
    active_literals: usize,
    buffers: [Option<ZStr>; super::MAX_JIT_STR_BUFS],
    buffer_count: usize,
    precision: i32,
}
impl State {
    fn pin(&mut self, pending: &mut Option<ZStr>) -> Option<i64> {
        let value = pending.as_ref()?;
        let identity = (
            value.buffer_identity(),
            value.is_valid_utf8(),
            value.is_interned(),
        );
        if let Some(&word) = self.identities.get(&identity) {
            return Some(word);
        }
        let word = string_summary::encode(value.as_bytes(), self.owners.len().checked_add(1)?)?;
        {
            // Only descriptors and identity keys, never PHP cloning/cleanup.
            let _metadata = crate::mem::pause();
            self.owners.reserve(1);
            self.identities.reserve(1);
        }
        self.owners.push(pending.take().unwrap());
        self.identities.insert(identity, word);
        Some(word)
    }
    fn buffer_index(&self, word: i64) -> Option<usize> {
        let index = usize::try_from(word).ok()?.checked_sub(1)?;
        (index < self.buffer_count).then_some(index)
    }
    fn value(&self, word: i64) -> Option<&ZStr> {
        // Mutable words use the otherwise-invalid zero immutable-owner field.
        if let Some(index) = self.buffer_index(word) {
            return self.buffers[index].as_ref();
        }
        let index = string_summary::owner(word)?;
        let value = self.owners.get(index)?;
        (string_summary::encode(value.as_bytes(), index + 1)? == word).then_some(value)
    }
}
thread_local! {
    static CURRENT: RefCell<Option<State>> = const { RefCell::new(None) };
}

pub(super) struct Scope {
    previous: Option<State>,
}
impl Scope {
    #[cfg(test)]
    pub(super) fn enter(literals: &[Zval]) -> Option<Self> {
        Self::enter_mutable(literals, 0, 14)
    }
    #[cfg(test)]
    pub(super) fn enter_mutable(literals: &[Zval], count: usize, precision: i32) -> Option<Self> {
        Self::enter_with_inlines(literals, &[], count, precision)
    }
    pub(super) fn enter_with_inlines(
        literals: &[Zval],
        inlined: &[crate::opcode::OpArrayRef],
        count: usize,
        precision: i32,
    ) -> Option<Self> {
        if count > super::MAX_JIT_STR_BUFS || inlined.len() > super::MAX_JIT_INLINED_LITS {
            return None;
        }
        let mut state = {
            let _metadata = crate::mem::pause();
            State {
                literals: Vec::with_capacity(inlined.len() + 1),
                buffer_count: count,
                precision,
                ..State::default()
            }
        };
        // Admit caller and callee literal owners before any native mutation.
        for values in std::iter::once(literals).chain(inlined.iter().map(|oa| &*oa.literals)) {
            let mut words = {
                let _metadata = crate::mem::pause();
                vec![0; values.len()]
            };
            for (index, value) in values.iter().enumerate() {
                if let Zval::Str(value) = value {
                    let mut pending = Some(value.clone());
                    words[index] = state.pin(&mut pending)?;
                }
            }
            state.literals.push(words);
        }
        let mut pending = Some(state);
        let previous = {
            // First TLS destructor registration is Rust metadata as well.
            let _metadata = crate::mem::pause();
            CURRENT
                .try_with(|cell| {
                    let mut current = cell.try_borrow_mut().ok()?;
                    Some(current.replace(pending.take()?))
                })
                .ok()
                .flatten()?
        };
        Some(Self { previous })
    }
}
impl Drop for Scope {
    fn drop(&mut self) {
        let previous = self.previous.take();
        let retired = CURRENT.try_with(|cell| cell.replace(previous)).ok();
        // No state borrow or accounting pause spans any last-owner release.
        drop(retired);
    }
}

/// Read-only inspection regions never recover bytes or write string slots.
/// Their nonzero marker is metadata only, not an index into CURRENT.
pub(super) fn entry_word(value: &ZStr, owns_strings: bool) -> Option<i64> {
    if owns_strings {
        pin(value.clone())
    } else {
        string_summary::encode(value.as_bytes(), 1)
    }
}

pub(super) fn pin(value: ZStr) -> Option<i64> {
    let mut pending = Some(value);
    let result = CURRENT
        .try_with(|cell| cell.try_borrow_mut().ok()?.as_mut()?.pin(&mut pending))
        .ok()
        .flatten();
    drop(pending);
    result
}
pub(super) fn value(word: i64) -> Option<ZStr> {
    CURRENT
        .try_with(|cell| cell.try_borrow().ok()?.as_ref()?.value(word).cloned())
        .ok()
        .flatten()
}
pub(super) fn literal(index: u32) -> Option<i64> {
    CURRENT
        .try_with(|cell| {
            let current = cell.try_borrow().ok()?;
            let state = current.as_ref()?;
            state
                .literals
                .get(state.active_literals)?
                .get(index as usize)
                .copied()
                .filter(|&word| word != 0)
        })
        .ok()
        .flatten()
}
pub(super) fn switch_literals(table: u32) -> Option<u32> {
    CURRENT
        .try_with(|cell| {
            let mut current = cell.try_borrow_mut().ok()?;
            let state = current.as_mut()?;
            let table = table as usize;
            state.literals.get(table)?;
            Some(std::mem::replace(&mut state.active_literals, table) as u32)
        })
        .ok()
        .flatten()
}
pub(super) fn with_literal<R>(index: u32, query: impl FnOnce(&[u8]) -> R) -> Option<R> {
    let mut query = Some(query);
    let result = CURRENT
        .try_with(|cell| {
            let current = cell.try_borrow().ok()?;
            let state = current.as_ref()?;
            let word = *state
                .literals
                .get(state.active_literals)?
                .get(index as usize)?;
            let value = state.value(word)?;
            Some(query.take().unwrap()(value.as_bytes()))
        })
        .ok()
        .flatten();
    drop(query);
    result
}
pub(super) fn with_pair<R>(
    left: i64,
    right: i64,
    query: impl FnOnce(&[u8], &[u8]) -> R,
) -> Option<R> {
    let mut query = Some(query);
    let result = CURRENT
        .try_with(|cell| {
            let current = cell.try_borrow().ok()?;
            let state = current.as_ref()?;
            let left = state.value(left)?;
            let right = state.value(right)?;
            Some(query.take().unwrap()(left.as_bytes(), right.as_bytes()))
        })
        .ok()
        .flatten();
    drop(query);
    result
}

/// Buffer handles never expose a Rust address or a cached mutable length.
pub(super) fn buffer_word(index: usize) -> Option<i64> {
    CURRENT
        .try_with(|cell| {
            let state = cell.try_borrow().ok()?;
            let state = state.as_ref()?;
            (index < state.buffer_count).then_some((index + 1) as i64)
        })
        .ok()
        .flatten()
}
pub(super) fn seed_buffer(index: usize, value: ZStr) -> Result<i64, ZStr> {
    let mut pending = Some(value);
    let word = CURRENT
        .try_with(|cell| {
            let mut current = cell.try_borrow_mut().ok()?;
            let state = current.as_mut()?;
            if index >= state.buffer_count || state.buffers[index].is_some() {
                return None;
            }
            state.buffers[index] = pending.take();
            Some((index + 1) as i64)
        })
        .ok()
        .flatten();
    match word {
        Some(word) => Ok(word),
        None => Err(pending.unwrap()),
    }
}
pub(super) fn with_bytes<R>(word: i64, query: impl FnOnce(&[u8]) -> R) -> Option<R> {
    with_value(word, |value| query(value.as_bytes()))
}

pub(super) fn with_value<R>(word: i64, query: impl FnOnce(&ZStr) -> R) -> Option<R> {
    CURRENT
        .try_with(|cell| {
            let state = cell.try_borrow().ok()?;
            Some(query(state.as_ref()?.value(word)?))
        })
        .ok()
        .flatten()
}
pub(super) fn precision() -> Option<i32> {
    CURRENT
        .try_with(|cell| Some(cell.try_borrow().ok()?.as_ref()?.precision))
        .ok()
        .flatten()
}
/// PHP assignment copies an owner, preserving flags until an actual mutation.
pub(super) fn assign(dst: i64, src: i64) -> Option<()> {
    let mut retired = None;
    let result = CURRENT
        .try_with(|cell| {
            let mut current = cell.try_borrow_mut().ok()?;
            let state = current.as_mut()?;
            let index = state.buffer_index(dst)?;
            let value = state.value(src)?.clone();
            retired = state.buffers[index].replace(value);
            Some(())
        })
        .ok()
        .flatten();
    drop(retired);
    result
}
fn buffer_for_write<'a>(
    slot: &'a mut Option<ZStr>,
    reset: bool,
    retired: &mut Option<ZStr>,
) -> &'a mut crate::byte_buffer::ByteBuffer {
    // Rebuilding a shared temporary must not copy its discarded old payload.
    if reset && slot.as_ref().is_some_and(|value| value.rc_count() > 1) {
        *retired = slot.take();
    }
    let value = slot.get_or_insert_with(|| ZStr::new(Vec::new()));
    let buffer = value.make_mut();
    if reset {
        buffer.clear();
    }
    buffer
}
pub(super) fn write_bytes(dst: i64, bytes: &[u8], reset: bool) -> Option<()> {
    write_parts(dst, &[bytes], reset)
}

pub(super) fn write_parts(dst: i64, parts: &[&[u8]], reset: bool) -> Option<()> {
    let mut retired = None;
    let result = CURRENT
        .try_with(|cell| {
            let mut current = cell.try_borrow_mut().ok()?;
            let state = current.as_mut()?;
            let index = state.buffer_index(dst)?;
            if !reset && parts.iter().all(|part| part.is_empty()) {
                state.buffers[index].as_ref()?;
                return Some(());
            }
            let buffer = buffer_for_write(&mut state.buffers[index], reset, &mut retired);
            for part in parts {
                buffer.extend_from_slice(part);
            }
            Some(())
        })
        .ok()
        .flatten();
    drop(retired);
    result
}
pub(super) fn write_string(dst: i64, src: i64, reset: bool) -> Option<()> {
    let mut retired = None;
    let result = CURRENT
        .try_with(|cell| {
            let mut current = cell.try_borrow_mut().ok()?;
            let state = current.as_mut()?;
            let index = state.buffer_index(dst)?;
            if dst == src {
                let value = state.buffers[index].as_mut()?;
                if !reset && !value.is_empty() {
                    value.make_mut().append_self();
                }
            } else {
                let source = state.value(src)?.clone();
                if !reset && source.is_empty() {
                    state.buffers[index].as_ref()?;
                    return Some(());
                }
                buffer_for_write(&mut state.buffers[index], reset, &mut retired)
                    .extend_from_slice(source.as_bytes());
            }
            Some(())
        })
        .ok()
        .flatten();
    drop(retired);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inlined_literal_tables_restore_without_transferring_php_owners() {
        let _request = crate::RequestGuard::begin();
        let caller = ZStr::from("root");
        let callee = ZStr::from("leaf");
        let code = {
            let _metadata = crate::mem::pause();
            crate::opcode::OpArrayRef::new(crate::opcode::OpArray {
                literals: [Zval::Str(callee.clone())].into(),
                ..Default::default()
            })
        };
        {
            let _scope = Scope::enter_with_inlines(
                &[Zval::Str(caller.clone())],
                std::slice::from_ref(&code),
                0,
                14,
            )
            .unwrap();
            let root = literal(0).unwrap();
            switch_literals(1).unwrap();
            let leaf = literal(0).unwrap();
            assert_ne!(root, leaf);
            assert!(ZStr::ptr_eq(&value(leaf).unwrap(), &callee));
            assert_eq!(switch_literals(2), None);
            assert_eq!(literal(0), Some(leaf));
            {
                let _nested = Scope::enter(&[]).unwrap();
                assert!(literal(0).is_none());
            }
            assert_eq!(literal(0), Some(leaf));
            switch_literals(0).unwrap();
            assert!(ZStr::ptr_eq(&value(literal(0).unwrap()).unwrap(), &caller));
        }
        assert_eq!(caller.rc_count(), 1);
        drop(code);
        assert_eq!(callee.rc_count(), 1);
        #[cfg(feature = "heap-accounting-shadow")]
        assert_eq!(
            crate::mem::accounting_comparison().0,
            crate::mem::accounting_comparison().1
        );
    }

    #[test]
    fn mutable_words_preserve_cow_self_append_and_payload_accounting() {
        let _request = crate::RequestGuard::begin();
        let original = ZStr::new(vec![0, 0xff, b'0']);
        let snapshot = original.clone();
        {
            let _scope = Scope::enter_mutable(&[], 2, 6).unwrap();
            let word = seed_buffer(0, original).unwrap();
            assert_eq!(word, 1);
            assert_eq!(buffer_word(2), None);
            let other = buffer_word(1).unwrap();
            assert!(value(other).is_none());
            write_string(word, word, false).unwrap();
            assert_eq!(
                with_bytes(word, |s| s.to_vec()),
                Some(vec![0, 0xff, b'0', 0, 0xff, b'0'])
            );
            assert_eq!(snapshot.as_bytes(), &[0, 0xff, b'0']);
            write_string(other, word, true).unwrap();
            let returned = value(other).unwrap();
            write_bytes(other, b"new", true).unwrap();
            assert_eq!(returned.as_bytes(), &[0, 0xff, b'0', 0, 0xff, b'0']);
            assert_eq!(with_bytes(other, |s| s.to_vec()), Some(b"new".to_vec()));
            assert_eq!(write_string(3, word, false), None);
            assert_eq!(write_string(word, 0, false), None);
            assert_eq!(precision(), Some(6));
        }
        assert_eq!(snapshot.rc_count(), 1);
        assert!(value(1).is_none());
        #[cfg(feature = "heap-accounting-shadow")]
        {
            let (owned, observed) = crate::mem::accounting_comparison();
            assert_eq!(owned, observed);
        }
    }

    #[test]
    fn owners_preserve_identity_flags_and_release_at_scope_exit() {
        let _request = crate::RequestGuard::begin();
        let original = ZStr::from("shared bytes");
        let interned = ZStr::interned(original.rc());
        assert_eq!(original.rc_count(), 2);
        {
            let _scope = Scope::enter(&[]).unwrap();
            let word = pin(original.clone()).unwrap();
            assert_eq!(pin(original.clone()), Some(word));
            let interned_word = pin(interned.clone()).unwrap();
            assert_ne!(word, interned_word);
            assert_eq!(original.rc_count(), 4);
            let copy = value(word).unwrap();
            assert!(ZStr::ptr_eq(&copy, &original));
            assert_eq!(copy.is_valid_utf8(), original.is_valid_utf8());
            assert_eq!(copy.is_interned(), original.is_interned());
            let copy = value(interned_word).unwrap();
            assert!(copy.is_interned());
            assert!(ZStr::ptr_eq(&copy, &original));
            assert!(value(word ^ (1 << 8)).is_none());
            assert!(value(0).is_none());
            assert!(value(string_summary::encode(b"x", 100).unwrap()).is_none());
        }
        assert_eq!(original.rc_count(), 2);
        assert!(pin(original.clone()).is_none());
        assert_eq!(original.rc_count(), 2);
        #[cfg(feature = "heap-accounting-shadow")]
        {
            let (owned, observed) = crate::mem::accounting_comparison();
            assert_eq!(owned, observed);
        }
    }

    #[test]
    fn nested_active_literals_restore_after_unwind_without_retaining_pins() {
        let _request = crate::RequestGuard::begin();
        let outer = ZStr::new(vec![0, 0xff, b'a']);
        let inner = ZStr::from("different literal");
        let _scope = Scope::enter(&[Zval::Str(outer.clone()), Zval::Long(1)]).unwrap();
        let word = literal(0).unwrap();
        assert_eq!(
            with_literal(0, |bytes| bytes.to_vec()),
            Some(vec![0, 0xff, b'a'])
        );
        assert!(literal(1).is_none());
        assert!(with_literal(1, |_| panic!("invalid literal queried")).is_none());
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _nested = Scope::enter(&[Zval::Str(inner.clone())]).unwrap();
            assert_eq!(
                with_literal(0, |bytes| bytes.to_vec()),
                Some(inner.as_bytes().to_vec())
            );
            assert!(value(word).is_none());
            panic!("leave native execution");
        }));
        assert!(result.is_err());
        assert_eq!(inner.rc_count(), 1);
        assert!(ZStr::ptr_eq(&value(word).unwrap(), &outer));
        assert_eq!(with_pair(word, word, |a, b| a == b), Some(true));
    }
}
