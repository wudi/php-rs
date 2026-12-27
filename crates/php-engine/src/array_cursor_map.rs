//! Compact cursor bookkeeping, preserving the original Vec buffer behavior.

#![forbid(unsafe_code)]

use std::ops::Deref;

use crate::owned_vec::OwnedVec;

/// Only a shift, unshift or splice needs this history. Keep it off the
/// common array header, alongside the optional cursor remapping buffer.
#[derive(Default)]
pub(super) struct CursorMap(Option<Box<Adjustments>>);

#[derive(Default)]
struct Adjustments {
    offset: i64,
    epoch: u32,
    splice_gen: u32,
    positions: OwnedVec<u32>,
}

impl CursorMap {
    fn new(state: Adjustments) -> Self {
        // Only the wrapper is metadata. The positions buffer retains its
        // own request, allocation kind and capacity.
        let _metadata = crate::mem::pause();
        Self(Some(Box::new(state)))
    }

    pub(super) fn offset(&self) -> i64 {
        self.0.as_ref().map_or(0, |s| s.offset)
    }

    pub(super) fn epoch(&self) -> u32 {
        self.0.as_ref().map_or(0, |s| s.epoch)
    }

    pub(super) fn splice_gen(&self) -> u32 {
        self.0.as_ref().map_or(0, |s| s.splice_gen)
    }

    fn ensure(&mut self) -> &mut Adjustments {
        self.0.get_or_insert_with(|| {
            let _metadata = crate::mem::pause();
            Box::default()
        })
    }

    pub(super) fn shift(&mut self, delta: i64) {
        let state = self.ensure();
        state.offset += delta;
        state.epoch = state.epoch.wrapping_add(1);
    }

    pub(super) fn after_splice(&self, positions: OwnedVec<u32>) -> Self {
        Self::new(Adjustments {
            offset: self.offset(),
            epoch: self.epoch(),
            splice_gen: self.splice_gen().wrapping_add(1),
            positions,
        })
    }
}

impl Clone for CursorMap {
    #[inline]
    fn clone(&self) -> Self {
        match &self.0 {
            Some(state) => Self::new(Adjustments {
                positions: state.positions.copy(),
                ..**state
            }),
            None => Self::default(),
        }
    }

    fn clone_from(&mut self, source: &Self) {
        if let Some(src) = &source.0 {
            let state = self.ensure();
            state.offset = src.offset;
            state.epoch = src.epoch;
            state.splice_gen = src.splice_gen;
            // Preserve the destination buffer and its growth policy, even
            // when copying into a previously empty map.
            state.positions.copy_from(&src.positions);
        } else if let Some(state) = &mut self.0 {
            state.offset = 0;
            state.epoch = 0;
            state.splice_gen = 0;
            state.positions.clear();
        }
    }
}

impl Deref for CursorMap {
    type Target = [u32];

    fn deref(&self) -> &[u32] {
        self.0.as_deref().map_or(&[], |state| &*state.positions)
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
        map.0.as_ref().map_or(0, |state| state.positions.capacity())
    }

    #[test]
    fn adjustment_history_is_lazy_and_independent_after_copy() {
        let mut original = CursorMap::default();
        assert!(original.clone().0.is_none());
        original.shift(-1);
        let mut shifted = original.clone();
        shifted.shift(3);
        let spliced = shifted.after_splice(owned_values(0, 0));
        assert_eq!((original.offset(), original.epoch()), (-1, 1));
        assert_eq!((shifted.offset(), shifted.splice_gen()), (2, 0));
        assert_eq!(
            (spliced.offset(), spliced.epoch(), spliced.splice_gen()),
            (2, 2, 1)
        );
        original.clone_from(&spliced);
        assert_eq!(
            (original.offset(), original.epoch(), original.splice_gen()),
            (2, 2, 1)
        );
        original.clone_from(&CursorMap::default());
        assert_eq!(
            (original.offset(), original.epoch(), original.splice_gen()),
            (0, 0, 0)
        );
    }

    #[test]
    fn boxing_preserves_the_buffer_and_php_charge() {
        crate::mem::calibrate();
        let values = owned_values(32, 5);
        let address = values.as_ptr();
        let charged = crate::mem::usage_now();
        let map = CursorMap::default().after_splice(values);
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
                let source_map = CursorMap::default().after_splice(owned_values(96, source_len));
                let mut destination = values(destination_capacity, 0);
                let mut destination_map =
                    CursorMap::default().after_splice(owned_values(destination_capacity, 0));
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
                let source_map = CursorMap::default().after_splice(owned_values(len + 96, len));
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
                assert_eq!(copy.splice_gen(), 1);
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
