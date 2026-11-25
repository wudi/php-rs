//! Compact cursor bookkeeping, preserving the original Vec buffer behavior.

#![forbid(unsafe_code)]

use std::ops::Deref;

#[derive(Default)]
pub(super) struct CursorMap(Option<Box<Vec<u32>>>);

impl From<Vec<u32>> for CursorMap {
    fn from(values: Vec<u32>) -> Self {
        if values.capacity() == 0 {
            return Self::default();
        }
        // Only the Rust wrapper is metadata. The incoming Vec and all future
        // Vec growth keep their original allocation tags and capacities.
        let _metadata = crate::mem::pause();
        Self(Some(Box::new(values)))
    }
}

impl Clone for CursorMap {
    fn clone(&self) -> Self {
        match &self.0 {
            Some(values) => Self::from((**values).clone()),
            None => Self::default(),
        }
    }

    fn clone_from(&mut self, source: &Self) {
        match (&mut self.0, &source.0) {
            (Some(values), Some(source)) => (**values).clone_from(source),
            (Some(values), None) => values.clear(),
            (None, Some(source)) => {
                // Vec::clone_from on an empty destination may reserve a
                // different minimum capacity than Vec::clone. Preserve it.
                let mut values = Vec::new();
                values.clone_from(source);
                *self = Self::from(values);
            }
            (None, None) => {}
        }
    }
}

impl Deref for CursorMap {
    type Target = [u32];

    fn deref(&self) -> &[u32] {
        self.0.as_deref().map_or(&[], Vec::as_slice)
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

    fn capacity(map: &CursorMap) -> usize {
        map.0.as_ref().map_or(0, |values| values.capacity())
    }

    #[test]
    fn boxing_preserves_the_buffer_and_php_charge() {
        crate::mem::calibrate();
        let values = values(32, 5);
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
        for destination_capacity in [0, 8, 64] {
            for source_len in [0, 3, 70] {
                let source = values(96, source_len);
                let source_map = CursorMap::from(source.clone());
                let mut destination = values(destination_capacity, 0);
                let mut destination_map = CursorMap::from(values(destination_capacity, 0));
                let before = crate::mem::usage_now() as isize;
                destination.clone_from(&source);
                let expected = crate::mem::usage_now() as isize - before;
                let before = crate::mem::usage_now() as isize;
                destination_map.clone_from(&source_map);
                assert_eq!(crate::mem::usage_now() as isize - before, expected);
                assert_eq!(&*destination_map, destination.as_slice());
                assert_eq!(capacity(&destination_map), destination.capacity());

                // An empty source must clear without discarding a destination
                // allocation, just as Vec::clone_from does.
                destination.clone_from(&Vec::new());
                let charged = crate::mem::usage_now();
                destination_map.clone_from(&CursorMap::default());
                assert_eq!(crate::mem::usage_now(), charged);
                assert_eq!(capacity(&destination_map), destination.capacity());
            }
        }
    }
}
