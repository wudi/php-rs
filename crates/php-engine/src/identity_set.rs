//! Request-owned storage for sets that hold allocation identities as integers.

#![forbid(unsafe_code)]

use hashbrown::HashSet;
use std::collections::hash_map::RandomState;

use crate::heap_allocation::{BufferAllocation, OpaqueAllocation};

#[repr(C)]
pub(crate) struct IdentitySet {
    // Free the hashbrown table before retiring its accounting. The descriptor
    // is allocated lazily and does not count as a PHP payload.
    values: Option<Box<HashSet<usize, RandomState>>>,
    allocation: Option<OpaqueAllocation>,
    hash_builder: RandomState,
}

impl IdentitySet {
    pub(crate) fn new() -> Self {
        Self {
            values: None,
            allocation: None,
            hash_builder: RandomState::new(),
        }
    }

    pub(crate) fn contains(&self, value: &usize) -> bool {
        self.values
            .as_ref()
            .is_some_and(|values| values.contains(value))
    }

    pub(crate) fn insert(&mut self, value: usize) -> bool {
        let values = self.values.get_or_insert_with(|| {
            let _metadata = crate::mem::pause();
            Box::new(HashSet::with_hasher(self.hash_builder.clone()))
        });
        if values.len() < values.capacity() {
            return values.insert(value);
        }
        let before = values.allocation_size();
        let allocation = BufferAllocation::new();
        let inserted = {
            let _physical = allocation.physical_scope();
            // Hash and equality only inspect usize values and do not allocate
            // or reenter PHP while the marker is outstanding.
            values.insert(value)
        };
        let after = values.allocation_size();
        if before != after {
            // Hashbrown allocates the replacement before releasing the old
            // buffer. Preserve that order in the request peak, too.
            self.allocation = Some(OpaqueAllocation::new(allocation, after));
        }
        inserted
    }
}

#[cfg(target_pointer_width = "64")]
const _: () = {
    use std::collections::HashSet as StdHashSet;
    assert!(size_of::<IdentitySet>() == size_of::<StdHashSet<usize>>());
    assert!(align_of::<IdentitySet>() == align_of::<StdHashSet<usize>>());
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mem;

    #[test]
    fn identity_insert_growth_and_duplicate_peaks_match_std() {
        macro_rules! trace {
            ($set:expr) => {{
                let mut trace = {
                    let _metadata = mem::pause();
                    Vec::with_capacity(5000)
                };
                mem::reset_request();
                let mut set = $set;
                mem::calibrate();
                let before = mem::usage_now();
                for value in 0..5000usize {
                    assert!(set.insert(value));
                    assert!(!set.insert(value));
                    assert!(set.contains(&value));
                    trace.push((mem::usage_now() - before, mem::peak_usage() - before));
                    #[cfg(feature = "heap-accounting-shadow")]
                    {
                        let (explicit, observed) = mem::accounting_comparison();
                        assert_eq!(explicit, observed);
                    }
                }
                drop(set);
                assert_eq!(mem::usage_now(), before);
                trace
            }};
        }
        let expected = trace!(std::collections::HashSet::new());
        let actual = trace!(IdentitySet::new());
        assert_eq!(actual, expected);
    }
}
