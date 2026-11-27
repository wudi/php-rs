//! Execution-local array owners. Native code carries checked words, never
//! addresses of Rust arrays. Input owners move in and back out without cloning;
//! foreach entries alone retain the PHP snapshot required by FE_RESET_R.
#![forbid(unsafe_code)]

use crate::array::{ArrayHandle, ZArray};
use crate::zval::Zval;
use std::cell::RefCell;

const TAG: i64 = 1 << 32;
const INPUTS: usize = super::MAX_JIT_SLOTS;
const ENTRIES: usize = INPUTS + super::MAX_JIT_ITERS;
struct State {
    owners: [Option<ArrayHandle>; ENTRIES],
    failed: bool,
}
thread_local! {
    static CURRENT: RefCell<Option<State>> = const { RefCell::new(None) };
}

pub(super) struct Scope {
    previous: Option<State>,
}
impl Scope {
    pub(super) fn enter() -> Self {
        let state = State {
            owners: std::array::from_fn(|_| None),
            failed: false,
        };
        let previous = {
            // First TLS destructor registration is excluded Rust metadata.
            let _metadata = crate::mem::pause();
            CURRENT.with(|cell| cell.replace(Some(state)))
        };
        Self { previous }
    }
}
impl Drop for Scope {
    fn drop(&mut self) {
        let retired = CURRENT.with(|cell| cell.replace(self.previous.take()));
        // PHP owners retire outside the TLS borrow and outside a metadata pause.
        drop(retired);
    }
}
fn index(word: i64) -> Option<usize> {
    let index = usize::try_from(word.checked_sub(TAG)?).ok()?;
    (index < ENTRIES).then_some(index)
}
pub(super) fn word(index: usize) -> i64 {
    assert!(index < ENTRIES);
    TAG + index as i64
}
pub(super) fn iter_word(index: usize) -> i64 {
    assert!(index < super::MAX_JIT_ITERS);
    word(INPUTS + index)
}
pub(super) fn seed(index: usize, value: ArrayHandle) -> i64 {
    assert!(index < ENTRIES);
    let old = CURRENT
        .with(|cell| cell.borrow_mut().as_mut().expect("array scope").owners[index].replace(value));
    drop(old);
    word(index)
}
pub(super) fn take(word: i64) -> Option<ArrayHandle> {
    let index = index(word)?;
    CURRENT.with(|cell| cell.try_borrow_mut().ok()?.as_mut()?.owners[index].take())
}
pub(super) fn with<R>(word: i64, f: impl FnOnce(&ZArray) -> R) -> Option<R> {
    let index = index(word)?;
    CURRENT.with(|cell| {
        let state = cell.try_borrow().ok()?;
        Some(f(state.as_ref()?.owners[index].as_ref()?))
    })
}
fn update(word: i64, guard: impl FnOnce(&ZArray) -> bool, f: impl FnOnce(&ZArray) -> bool) -> bool {
    let Some(index) = index(word) else {
        return false;
    };
    CURRENT.with(|cell| {
        let Ok(mut state) = cell.try_borrow_mut() else {
            return false;
        };
        let Some(owner) = state.as_mut().and_then(|s| s.owners[index].as_mut()) else {
            return false;
        };
        // A unique owner can validate and overwrite in one table borrow. A
        // shared/weak owner must reject before COW, preserving sharing when
        // the target is missing, a reference, or another non-plain value.
        if let Some(array) = ArrayHandle::get_mut(owner) {
            f(array)
        } else {
            guard(owner) && f(ArrayHandle::make_mut(owner))
        }
    })
}
fn plain(v: &Zval) -> bool {
    matches!(
        v,
        Zval::Long(_) | Zval::Double(_) | Zval::Bool(_) | Zval::Null
    )
}
pub(super) fn packed_set(word: i64, index: i64, value: Zval) -> bool {
    let Ok(index) = usize::try_from(index) else {
        return false;
    };
    update(
        word,
        |array| array.is_packed() && array.query_int(index as i64, plain) == Some(true),
        |array| array.jit_packed_set_scalar(index, value),
    )
}
pub(super) fn assoc_set(word: i64, key: &[u8], hash: u64, value: Zval) -> bool {
    update(
        word,
        |array| array.query_str(key, plain) == Some(true),
        |array| array.jit_assoc_set_scalar(key, hash, value),
    )
}
pub(super) fn fail() {
    CURRENT.with(|cell| {
        if let Some(state) = cell.borrow_mut().as_mut() {
            state.failed = true;
        }
    });
}
pub(super) fn failed() -> bool {
    CURRENT.with(|cell| cell.borrow().as_ref().is_none_or(|state| state.failed))
}
pub(super) fn reset_iter(word: i64, iid: u32) -> Option<i64> {
    let iid = usize::try_from(iid).ok()?;
    if iid >= super::MAX_JIT_ITERS {
        return None;
    }
    let index = index(word)?;
    let (result, retired) = CURRENT.with(|cell| {
        let mut state = cell.try_borrow_mut().ok()?;
        let state = state.as_mut()?;
        let owner = state.owners[index].as_ref()?;
        if !owner.is_dense_packed() {
            return None;
        }
        let snapshot = owner.clone();
        let retired = state.owners[INPUTS + iid].replace(snapshot);
        Some((iter_word(iid), retired))
    })?;
    drop(retired);
    Some(result)
}
pub(super) fn free_iter(word: i64) -> bool {
    let Some(index) = index(word) else {
        return word == 0;
    };
    if index < INPUTS {
        return false;
    }
    drop(take(word));
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn moved_inputs_and_foreach_snapshots_keep_cow_and_release_points() {
        let _request = crate::RequestGuard::begin();
        let baseline = crate::mem::usage_now();
        {
            let original = ArrayHandle::new(ZArray::from_list(vec![Zval::Long(1)]));
            let identity = ArrayHandle::as_ptr(&original);
            let scope = Scope::enter();
            let input = seed(0, original);
            assert_eq!(with(input, |a| a.len()), Some(1));
            let snapshot = reset_iter(input, 0).unwrap();
            assert!(packed_set(input, 0, Zval::Long(2)));
            assert!(matches!(
                with(snapshot, |a| a.jit_packed_get(0)),
                Some(Some(Zval::Long(1)))
            ));
            assert!(matches!(
                with(input, |a| a.jit_packed_get(0)),
                Some(Some(Zval::Long(2)))
            ));
            assert!(free_iter(snapshot));
            assert!(with(snapshot, ZArray::len).is_none());
            let owner = take(input).unwrap();
            assert_ne!(ArrayHandle::as_ptr(&owner), identity);
            assert_eq!(ArrayHandle::strong_count(&owner), 1);
            drop(scope);
            drop(owner);
        }
        assert_eq!(crate::mem::usage_now(), baseline);
    }
    #[test]
    fn invalid_words_nested_scopes_and_failed_writes_do_not_change_owners() {
        let _request = crate::RequestGuard::begin();
        let outer = Scope::enter();
        let owner = ArrayHandle::new(ZArray::from_list(vec![Zval::Null]));
        let alias = owner.clone();
        let input = seed(0, owner);
        assert!(!packed_set(input, -1, Zval::Long(1)));
        assert!(!packed_set(input, 2, Zval::Long(1)));
        assert!(ArrayHandle::ptr_eq(&alias, &take(input).unwrap()));
        seed(0, alias);
        for bad in [0, 1, TAG - 1, TAG + ENTRIES as i64, i64::MIN, i64::MAX] {
            assert!(with(bad, ZArray::len).is_none());
        }
        {
            let _inner = Scope::enter();
            assert!(with(input, ZArray::len).is_none());
            fail();
            assert!(failed());
        }
        assert!(!failed());
        assert_eq!(with(input, ZArray::len), Some(1));
        assert!(packed_set(input, 0, Zval::Long(3)));
        drop(outer);
    }
}
