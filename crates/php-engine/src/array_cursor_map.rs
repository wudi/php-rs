//! Compact cursor bookkeeping, preserving the original Vec buffer behavior.

#![forbid(unsafe_code)]

use std::ops::Deref;

use crate::owned_vec::OwnedVec;

#[derive(Default)]
pub(super) struct CursorMap(Option<Box<OwnedVec<u32>>>);

impl From<OwnedVec<u32>> for CursorMap {
    fn from(values: OwnedVec<u32>) -> Self {
        if values.capacity() == 0 {
            return Self::default();
        }
        // Only the Rust wrapper is metadata. Its owned buffer keeps the
        // producer's original provenance, pointer and capacity.
        let _metadata = crate::mem::pause();
        Self(Some(Box::new(values)))
    }
}

impl Clone for CursorMap {
    fn clone(&self) -> Self {
        match &self.0 {
            Some(values) => Self::from((**values).copy()),
            None => Self::default(),
        }
    }

    fn clone_from(&mut self, source: &Self) {
        match (&mut self.0, &source.0) {
            (Some(values), Some(source)) => (**values).copy_from(source),
            (Some(values), None) => values.clear(),
            (None, Some(source)) => {
                // Vec::clone_from on an empty destination may reserve a
                // different minimum capacity than Vec::clone. Preserve it.
                let mut values = OwnedVec::new();
                values.copy_from(source);
                *self = Self::from(values);
            }
            (None, None) => {}
        }
    }
}

impl Deref for CursorMap {
    type Target = [u32];

    fn deref(&self) -> &[u32] {
        self.0.as_deref().map_or(&[], |values| &**values)
    }
}

const _: () = assert!(size_of::<CursorMap>() == size_of::<usize>());

#[cfg(test)]
mod tests {
    use super::*;

    fn values(capacity: usize, len: usize) -> Vec<u32> {
        let mut values = Vec::with_capacity(capacity);
        values.extend((0..len).map(|i| i as u32));
        values
    }

    fn owned_values(capacity: usize, len: usize) -> OwnedVec<u32> {
        let mut values = OwnedVec::with_capacity(capacity);
        for n in 0..len {
            values.push(n as u32);
        }
        values
    }

    fn equal_when_observed() {
        #[cfg(feature = "heap-accounting-shadow")]
        {
            let (owned, observed) = crate::mem::accounting_comparison();
            assert_eq!(owned, observed);
        }
    }

    fn capacity(map: &CursorMap) -> usize {
        map.0.as_ref().map_or(0, |values| values.capacity())
    }

    #[test]
    fn boxing_preserves_the_buffer_and_php_charge() {
        crate::mem::calibrate();
        let values = owned_values(32, 5);
        let address = values.as_ptr();
        let charged = crate::mem::usage_now();
        let map = CursorMap::from(values);
        assert_eq!(map.as_ptr(), address);
        assert_eq!(capacity(&map), 32);
        assert_eq!(crate::mem::usage_now(), charged);
    }

    #[test]
    fn copying_matches_vec_capacity_and_allocation_charges() {
        crate::mem::calibrate();
        for destination_capacity in [0, 1, 8, 64, 4096] {
            for source_len in [0, 1, 3, 70, 8193] {
                let source = values(96, source_len);
                let source_map = CursorMap::from(owned_values(96, source_len));
                let mut destination = values(destination_capacity, 0);
                let mut destination_map = CursorMap::from(owned_values(destination_capacity, 0));
                let before = crate::mem::usage_now() as isize;
                destination.clone_from(&source);
                let expected = crate::mem::usage_now() as isize - before;
                let before = crate::mem::usage_now() as isize;
                destination_map.clone_from(&source_map);
                assert_eq!(crate::mem::usage_now() as isize - before, expected);
                assert_eq!(&*destination_map, destination.as_slice());
                assert_eq!(capacity(&destination_map), destination.capacity());
                equal_when_observed();

                // An empty source must clear without discarding a destination
                // allocation, just as Vec::clone_from does.
                destination.clone_from(&Vec::new());
                let charged = crate::mem::usage_now();
                destination_map.clone_from(&CursorMap::default());
                assert_eq!(crate::mem::usage_now(), charged);
                assert_eq!(capacity(&destination_map), destination.capacity());
                equal_when_observed();
            }
        }
    }
    #[test]
    fn fresh_copy_matches_vec_length_capacity_and_current_allocation_kind() {
        crate::mem::reset_request();
        crate::mem::calibrate();
        for raw in [false, true] {
            for len in [1, 3, 70, 8193, 0] {
                let source = values(len + 96, len);
                let source_map = CursorMap::from(owned_values(len + 96, len));
                if raw {
                    crate::mem::raw_next();
                }
                let before = crate::mem::usage_now();
                let expected = source.clone();
                let charge = crate::mem::usage_now() - before;
                if raw {
                    crate::mem::raw_next();
                }
                let before = crate::mem::usage_now();
                let copy = source_map.clone();
                assert_eq!(crate::mem::usage_now() - before, charge);
                assert_eq!(&*copy, expected.as_slice());
                assert_eq!(capacity(&copy), expected.capacity());
                assert_eq!(copy.0.is_none(), len == 0);
                if len != 0 {
                    assert_ne!(copy.as_ptr(), source_map.as_ptr());
                }
                equal_when_observed();
                drop(copy);
                drop(expected);
                equal_when_observed();
            }
        }
    }
}
