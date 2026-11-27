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
    literals: Vec<i64>,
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
    fn value(&self, word: i64) -> Option<&ZStr> {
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
    pub(super) fn enter(literals: &[Zval]) -> Option<Self> {
        let mut state = {
            let _metadata = crate::mem::pause();
            State {
                literals: vec![0; literals.len()],
                ..State::default()
            }
        };
        // Admit all literals before native execution or array COW. Literal
        // resolution then cannot discover an unsupported length mid-region.
        for (index, value) in literals.iter().enumerate() {
            if let Zval::Str(value) = value {
                let mut pending = Some(value.clone());
                state.literals[index] = state.pin(&mut pending)?;
            }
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
            cell.try_borrow()
                .ok()?
                .as_ref()?
                .literals
                .get(index as usize)
                .copied()
                .filter(|&word| word != 0)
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
            let word = *state.literals.get(index as usize)?;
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

#[cfg(test)]
mod tests {
    use super::*;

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
