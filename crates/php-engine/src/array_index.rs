//! Safe ownership of hashbrown's opaque index allocation.

#![forbid(unsafe_code)]

use hashbrown::HashTable;
use std::ops::Deref;

use crate::heap_allocation::{BufferAllocation, OpaqueAllocation};

/// The metadata box moves the table descriptor out of line, leaving room for
/// its lease in the original 32-byte index field. The table's actual buffer
/// remains hashbrown-owned. Declaration order frees it before retiring the lease.
pub(super) struct HashIndex {
    table: Box<HashTable<u32>>,
    allocation: OpaqueAllocation,
}

impl HashIndex {
    fn build(create: impl FnOnce() -> HashTable<u32>) -> Self {
        let allocation = BufferAllocation::new();
        let table = {
            let _physical = allocation.physical_scope();
            create()
        };
        let allocation = OpaqueAllocation::new(allocation, table.allocation_size());
        let table = {
            let _metadata = crate::mem::pause();
            Box::new(table)
        };
        Self { table, allocation }
    }

    pub(super) fn with_capacity(capacity: usize) -> Self {
        Self::build(|| HashTable::with_capacity(capacity))
    }

    /// The caller's hasher only reads bucket keys: it must not allocate, call
    /// PHP, or unwind. A resize is a fresh allocation in the CURRENT context,
    /// unlike Vec::reserve's reallocation of an existing tagged buffer.
    pub(super) fn insert_unique(&mut self, hash: u64, value: u32, hasher: impl Fn(&u32) -> u64) {
        // Public capacity includes growth-left after tombstones. In this
        // branch hashbrown needs no reserve, so no allocation marker or ticket
        // capture may leak into a later unrelated allocation.
        if self.table.len() < self.table.capacity() {
            self.table.insert_unique(hash, value, hasher);
            return;
        }
        struct Update<'a> {
            owner: &'a mut HashIndex,
            next: Option<BufferAllocation>,
        }
        impl Drop for Update<'_> {
            fn drop(&mut self) {
                let bytes = self.owner.table.allocation_size();
                if bytes != self.owner.allocation.bytes() {
                    // hashbrown 0.17 grows to a strictly larger buffer, then
                    // frees the old one. Rehash-in-place keeps the size/lease.
                    // Record NEW before OLD to preserve transient peaks.
                    let next = OpaqueAllocation::new(self.next.take().unwrap(), bytes);
                    self.owner.allocation = next;
                }
            }
        }
        let next = BufferAllocation::new();
        let _physical = next.physical_scope();
        let update = Update {
            owner: self,
            next: Some(next),
        };
        update.owner.table.insert_unique(hash, value, hasher);
    }

    pub(super) fn remove(&mut self, hash: u64, equal: impl FnMut(&u32) -> bool) {
        if let Ok(entry) = self.table.find_entry(hash, equal) {
            entry.remove();
        }
    }
}

impl Clone for HashIndex {
    fn clone(&self) -> Self {
        Self::build(|| (*self.table).clone())
    }
}

impl Deref for HashIndex {
    type Target = HashTable<u32>;

    fn deref(&self) -> &Self::Target {
        &self.table
    }
}

#[cfg(target_pointer_width = "64")]
const _: () = {
    assert!(size_of::<HashIndex>() == size_of::<Option<HashTable<u32>>>());
    assert!(size_of::<Option<HashIndex>>() == size_of::<Option<HashTable<u32>>>());
};

#[cfg(test)]
mod tests {
    use super::*;

    fn equal_when_observed() {
        #[cfg(feature = "heap-accounting-shadow")]
        {
            let (owned, observed) = crate::mem::accounting_comparison();
            assert_eq!(owned, observed);
        }
    }

    #[test]
    fn opaque_growth_clone_delete_and_drop_match_independent_physical_events() {
        crate::mem::reset_request();
        crate::mem::calibrate();
        let baseline = crate::mem::usage_now();
        for raw in [false, true] {
            for count in [0, 1, 17, 1024, 65537] {
                if raw {
                    crate::mem::raw_next();
                }
                let mut index = HashIndex::with_capacity(count);
                equal_when_observed();
                for n in 0..count + 8 {
                    if raw {
                        crate::mem::raw_next();
                    }
                    index.insert_unique(n as u64, n as u32, |&n| n as u64);
                }
                equal_when_observed();
                let copy = index.clone();
                equal_when_observed();
                for n in (0..count + 8).step_by(2) {
                    index.remove(n as u64, |&p| p == n as u32);
                }
                let bytes = index.allocation_size();
                for n in count + 8..count * 2 + 64 {
                    index.insert_unique(n as u64, n as u32, |&n| n as u64);
                }
                assert!(index.allocation_size() >= bytes);
                equal_when_observed();
                drop(copy);
                drop(index);
                equal_when_observed();
                assert_eq!(crate::mem::usage_now(), baseline);
            }
        }
    }

    #[test]
    fn tombstone_rehash_can_keep_the_same_allocation() {
        crate::mem::reset_request();
        crate::mem::calibrate();
        // Equal hashes make removals leave DELETED control bytes rather than
        // EMPTY, so growth-left can run out with very few live entries.
        let mut index = HashIndex::with_capacity(28);
        for n in 0..28 {
            index.insert_unique(0, n, |_| 0);
        }
        for n in 0..25 {
            index.remove(0, |&p| p == n);
        }
        let bytes = index.allocation_size();
        let mut rehashed_in_place = false;
        for n in 28..100 {
            let exhausted = index.len() == index.capacity();
            index.insert_unique(28, n, |&n| if n < 28 { 0 } else { 28 });
            if exhausted && index.allocation_size() == bytes {
                rehashed_in_place = true;
                break;
            }
        }
        assert!(rehashed_in_place);
        equal_when_observed();
        drop(index);
        equal_when_observed();
    }

    #[test]
    fn a_fresh_hash_buffer_captures_current_pause_raw_kind_and_epoch() {
        crate::mem::reset_request();
        crate::mem::calibrate();
        let mut index = {
            let _pause = crate::mem::pause();
            let mut index = HashIndex::with_capacity(3);
            for n in 0..3 {
                index.insert_unique(n as u64, n, |&n| n as u64);
            }
            index
        };
        let baseline = crate::mem::usage_now();
        crate::mem::raw_next();
        index.insert_unique(3, 3, |&n| n as u64);
        assert!(crate::mem::usage_now() > baseline);
        equal_when_observed();
        drop(index);
        assert_eq!(crate::mem::usage_now(), baseline);
        equal_when_observed();

        let mut retired = HashIndex::with_capacity(3);
        for n in 0..3 {
            retired.insert_unique(n as u64, n, |&n| n as u64);
        }
        crate::mem::reset_request();
        crate::mem::calibrate();
        let baseline = crate::mem::usage_now();
        retired.insert_unique(3, 3, |&n| n as u64);
        let live = crate::mem::usage_now();
        assert!(live > baseline);
        drop(retired);
        assert_eq!(crate::mem::usage_now(), baseline);
    }
}
