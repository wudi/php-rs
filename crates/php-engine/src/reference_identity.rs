//! Locations in reference cells without another PHP owner or retained header.

#![forbid(unsafe_code)]

use std::cell::RefCell;
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::zval::{Reference, ZRef};

#[derive(Clone, Copy)]
pub(crate) struct ReferenceIdentity {
    serial: u64,
    index: u32,
}

struct Entry {
    serial: u64,
    value: Option<Weak<Reference>>,
}

struct Registry {
    entries: Vec<Entry>,
    free: Vec<u32>,
}

thread_local! {
    static REGISTRY: RefCell<Registry> = const {
        RefCell::new(Registry { entries: Vec::new(), free: Vec::new() })
    };
}

static NEXT_SERIAL: AtomicU64 = AtomicU64::new(1);

impl ReferenceIdentity {
    pub(crate) fn capture(reference: &ZRef) -> Self {
        REGISTRY.with(|registry| {
            let mut registry = registry.borrow_mut();
            let index = reference.0.location_index.get();
            if index != 0 {
                let entry = &registry.entries[index as usize - 1];
                assert!(
                    entry.value.as_ref().is_some_and(|weak| {
                        std::ptr::eq(weak.as_ptr(), Rc::as_ptr(&reference.0))
                    })
                );
                return Self {
                    index,
                    serial: entry.serial,
                };
            }
            let serial = NEXT_SERIAL
                .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
                .expect("reference identity exhausted");
            let _metadata = crate::mem::pause();
            let entry = Entry {
                serial,
                value: Some(Rc::downgrade(&reference.0)),
            };
            let index = match registry.free.pop() {
                Some(index) => {
                    registry.entries[index as usize - 1] = entry;
                    index
                }
                None => {
                    let index = u32::try_from(registry.entries.len() + 1)
                        .expect("reference registry exhausted");
                    registry.entries.push(entry);
                    index
                }
            };
            reference.0.location_index.set(index);
            Self { index, serial }
        })
    }

    fn resolve(self) -> Option<Rc<Reference>> {
        REGISTRY.with(|registry| {
            let registry = registry.borrow();
            let entry = registry.entries.get(self.index as usize - 1)?;
            if entry.serial != self.serial {
                return None;
            }
            entry.value.as_ref()?.upgrade()
        })
    }

    /// A temporary Rc lease is a borrow, not a PHP ZRef owner. Releasing it
    /// directly avoids an owning Drop hook and needs no GC suppression scope.
    /// If the last owning handle disappeared, Reference::drop still runs.
    pub(crate) fn query<R>(self, read: impl FnOnce(&crate::zval::Zval) -> R) -> Option<R> {
        let reference = self.resolve();
        let value = reference.as_ref().map(|reference| reference.val.borrow());
        let mut read = Some(read);
        let result = value.as_ref().map(|value| read.take().unwrap()(value));
        drop(value);
        drop(reference);
        drop(read);
        result
    }

    pub(crate) fn update<R>(self, update: impl FnOnce(&mut crate::zval::Zval) -> R) -> Option<R> {
        let reference = self.resolve();
        let mut value = reference
            .as_ref()
            .map(|reference| reference.val.borrow_mut());
        let mut update = Some(update);
        let result = value.as_mut().map(|value| update.take().unwrap()(value));
        drop(value);
        drop(reference);
        drop(update);
        result
    }

    pub(crate) fn points_to(self, reference: &ZRef) -> bool {
        REGISTRY.with(|registry| {
            let registry = registry.borrow();
            registry
                .entries
                .get(self.index as usize - 1)
                .is_some_and(|entry| {
                    entry.serial == self.serial
                        && entry.value.as_ref().is_some_and(|weak| {
                            std::ptr::eq(weak.as_ptr(), Rc::as_ptr(&reference.0))
                        })
                })
        })
    }
}

/// Called before the Rc drops its implicit weak owner. Descriptors contain
/// integers only, so removing this Weak permits the charged allocation to die.
pub(crate) fn retire(reference: &Reference) {
    let index = reference.location_index.get();
    if index == 0 {
        return;
    }
    // If this TLS has already been destroyed, its weak entries are gone too.
    let _ = REGISTRY.try_with(|registry| {
        let mut registry = registry.borrow_mut();
        let entry = &mut registry.entries[index as usize - 1];
        assert!(
            entry
                .value
                .as_ref()
                .is_some_and(|weak| std::ptr::eq(weak.as_ptr(), reference))
        );
        entry.value = None;
        let _metadata = crate::mem::pause();
        registry.free.push(index);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::zval::Zval;

    #[test]
    fn descriptors_do_not_own_values_or_retain_charged_reference_headers() {
        crate::mem::calibrate();
        let before = crate::mem::usage_now();
        let reference = ZRef::new(Zval::str(vec![b'x'; 8192]));
        let charged = crate::mem::usage_now();
        let identity = ReferenceIdentity::capture(&reference);
        assert_eq!(reference.refcount(), 1);
        assert_eq!(crate::mem::usage_now(), charged);
        assert!(identity.points_to(&reference));
        assert!(matches!(identity.query(Zval::clone).unwrap(), Zval::Str(_)));
        assert_eq!(reference.refcount(), 1);
        drop(reference);
        assert!(identity.resolve().is_none());
        assert_eq!(crate::mem::usage_now(), before);
    }

    #[test]
    fn reused_registry_slots_do_not_redirect_old_descriptors() {
        let old = ZRef::new(Zval::Long(1));
        let identity = ReferenceIdentity::capture(&old);
        assert_eq!(ReferenceIdentity::capture(&old).serial, identity.serial);
        drop(old);
        let new = ZRef::new(Zval::Long(2));
        let replacement = ReferenceIdentity::capture(&new);
        assert_eq!(replacement.index, identity.index);
        assert_ne!(replacement.serial, identity.serial);
        assert!(!identity.points_to(&new));
        assert!(identity.resolve().is_none());
        assert!(matches!(
            replacement.query(Zval::clone).unwrap(),
            Zval::Long(2)
        ));
    }

    #[test]
    fn retiring_many_references_does_not_charge_registry_free_storage() {
        crate::mem::calibrate();
        let before = crate::mem::usage_now();
        let references: Vec<_> = (0..512).map(|i| ZRef::new(Zval::Long(i))).collect();
        let charged = crate::mem::usage_now();
        let identities = {
            let _metadata = crate::mem::pause();
            references
                .iter()
                .map(ReferenceIdentity::capture)
                .collect::<Vec<_>>()
        };
        assert_eq!(crate::mem::usage_now(), charged);
        drop(references);
        assert_eq!(crate::mem::usage_now(), before);
        assert!(
            identities
                .iter()
                .all(|identity| identity.resolve().is_none())
        );
    }

    #[test]
    fn host_references_keep_their_identity_across_request_reset() {
        let request = crate::RequestGuard::begin();
        let reference = ZRef::new(Zval::Long(1));
        let identity = ReferenceIdentity::capture(&reference);
        drop(request);
        let request = crate::RequestGuard::begin();
        assert!(identity.points_to(&reference));
        assert!(matches!(
            identity.query(Zval::clone).unwrap(),
            Zval::Long(1)
        ));
        drop(reference);
        assert!(identity.resolve().is_none());
        drop(request);
    }

    #[test]
    fn pure_cell_leases_do_not_generate_gc_roots() {
        let _request = crate::RequestGuard::begin();
        let reference = ZRef::new(Zval::new_arr());
        let identity = ReferenceIdentity::capture(&reference);
        let roots = crate::vm::gc::status().3;
        for _ in 0..16 {
            assert_eq!(
                identity.query(|value| matches!(value, Zval::Arr(_))),
                Some(true)
            );
            assert_eq!(
                identity.update(|value| matches!(value, Zval::Arr(_))),
                Some(true)
            );
        }
        assert_eq!(reference.refcount(), 1);
        assert_eq!(crate::vm::gc::status().3, roots);
    }

    #[test]
    fn metadata_fills_existing_reference_padding() {
        assert_eq!(std::mem::size_of::<Reference>(), 64);
        assert_eq!(std::mem::size_of::<ZRef>(), 8);
        assert_eq!(std::mem::size_of::<ReferenceIdentity>(), 16);
    }
}
