//! Weak locations in reference cells without another PHP owner or heap charge.

#![forbid(unsafe_code)]

use crate::kernel::rc::{KernelRc, KernelWeak};
use crate::zval::{Reference, ZRef};

/// The Rust header may outlive the cell; its owner ticket has already released
/// the PHP charge. Weak locations need neither PHP owners nor a registry lookup.
#[derive(Clone)]
pub(crate) struct ReferenceIdentity(KernelWeak<Reference>);

impl ReferenceIdentity {
    pub(crate) fn capture(reference: &ZRef) -> Self {
        Self(KernelRc::downgrade(&reference.0))
    }

    fn resolve(&self) -> Option<KernelRc<Reference>> {
        self.0.upgrade()
    }

    /// A temporary Rc lease is a borrow, not a PHP ZRef owner. Releasing it
    /// directly avoids an owning Drop hook and needs no GC suppression scope.
    /// If the last owning handle disappeared, Reference::drop still runs.
    pub(crate) fn query<R>(&self, read: impl FnOnce(&crate::zval::Zval) -> R) -> Option<R> {
        let reference = self.resolve();
        let value = reference.as_ref().map(|reference| reference.val.borrow());
        let mut read = Some(read);
        let result = value.as_ref().map(|value| read.take().unwrap()(value));
        drop(value);
        drop(reference);
        drop(read);
        result
    }

    pub(crate) fn update<R>(&self, update: impl FnOnce(&mut crate::zval::Zval) -> R) -> Option<R> {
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

    pub(crate) fn points_to(&self, reference: &ZRef) -> bool {
        std::ptr::eq(self.0.as_ptr(), KernelRc::as_ptr(&reference.0))
    }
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
    fn old_descriptors_do_not_redirect_to_new_cells() {
        let old = ZRef::new(Zval::Long(1));
        let identity = ReferenceIdentity::capture(&old);
        assert!(ReferenceIdentity::capture(&old).points_to(&old));
        drop(old);
        let new = ZRef::new(Zval::Long(2));
        let replacement = ReferenceIdentity::capture(&new);
        assert!(!identity.points_to(&new));
        assert!(identity.resolve().is_none());
        assert!(matches!(
            replacement.query(Zval::clone).unwrap(),
            Zval::Long(2)
        ));
    }

    #[test]
    fn many_weak_locations_do_not_retain_php_reference_charges() {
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
    fn weak_locations_preserve_reference_layout() {
        assert_eq!(std::mem::size_of::<Reference>(), 64);
        assert_eq!(std::mem::size_of::<ZRef>(), 8);
        assert_eq!(std::mem::size_of::<ReferenceIdentity>(), 8);
    }
}
