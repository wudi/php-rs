//! Checked native words for request-local object read pins.

#![forbid(unsafe_code)]

use std::cell::RefCell;

use crate::object::{ZObj, ZObject};
use crate::read_pin::ReadPin;

const TAG: i64 = 1 << 33;
const THIS_SLOT: usize = super::MAX_JIT_SLOTS;
const ENTRIES: usize = THIS_SLOT + 1;

struct State {
    objects: [Option<ReadPin<ZObj>>; ENTRIES],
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
            objects: std::array::from_fn(|_| None),
            failed: false,
        };
        let previous = {
            // First TLS destructor registration is Rust metadata.
            let _metadata = crate::mem::pause();
            CURRENT.with(|cell| cell.replace(Some(state)))
        };
        Self { previous }
    }

    pub(super) fn pin(&mut self, slot: usize, object: &ZObj) -> i64 {
        let pin = object.clone().into_read_pin();
        let retired = CURRENT.with(|cell| {
            cell.borrow_mut().as_mut().expect("object scope").objects[slot].replace(pin)
        });
        drop(retired);
        TAG + slot as i64
    }

    pub(super) fn pin_this(&mut self, object: &ZObj) -> i64 {
        self.pin(THIS_SLOT, object)
    }
}

impl Drop for Scope {
    fn drop(&mut self) {
        let retired = CURRENT.with(|cell| cell.replace(self.previous.take()));
        // Release read pins after the TLS borrow ends.
        drop(retired);
    }
}

pub(super) fn with<R>(word: i64, access: impl FnOnce(&ZObject) -> R) -> Option<R> {
    let index = usize::try_from(word.checked_sub(TAG)?).ok()?;
    CURRENT.with(|cell| {
        let state = cell.try_borrow().ok()?;
        let object = state.as_ref()?.objects.get(index)?.as_ref()?;
        Some(access(object))
    })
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jit::helpers::*;
    use crate::zval::{ZStr, Zval};

    #[test]
    fn alias_pins_share_properties_and_release_without_buffering_gc_roots() {
        let _request = crate::RequestGuard::begin();
        let object = ZObj::new(
            crate::class::class_by_id(crate::class::reserve_class_id(&ZStr::from("jit_pin"))),
            vec![Zval::Long(1)],
            crate::object::Extra::None,
        );
        let class_id = object.ce().id;
        let mut scope = Scope::enter();
        let receiver = scope.pin_this(&object);
        let parameter = scope.pin(0, &object);
        assert_eq!(phprs_jit_obj_add_int(receiver, class_id, 0, 2), 0);
        assert_eq!(phprs_jit_obj_get_int(parameter, class_id, 0), 3);
        assert_eq!(phprs_jit_obj_add_int(parameter, class_id, 0, i64::MAX), 1);
        assert_eq!(phprs_jit_obj_get_int(receiver, class_id, 0), 3);
        {
            let _nested = Scope::enter();
            assert_eq!(phprs_jit_obj_get_int(receiver, class_id, 0), 0);
            assert_eq!(phprs_jit_object_failed(), 1);
        }
        assert_eq!(phprs_jit_object_failed(), 0);
        drop(scope);
        assert_eq!(object.refcount(), 1);
        assert_eq!(crate::vm::gc::status().3, 0);
        assert_eq!(phprs_jit_obj_set_int(receiver, class_id, 0, 5), 1);
    }
}
