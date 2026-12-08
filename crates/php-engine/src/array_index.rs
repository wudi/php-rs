//! Inline hash index for associative PHP arrays (zero `Box` indirection, zero
//! TLS opaque-ledger overhead).

#![forbid(unsafe_code)]

use hashbrown::HashTable;
use std::ops::Deref;

#[derive(Clone)]
pub(super) struct HashIndex {
    table: HashTable<u32>,
}

impl HashIndex {
    #[inline]
    pub(super) fn with_capacity(capacity: usize) -> Self {
        Self {
            table: HashTable::with_capacity(capacity),
        }
    }

    #[inline]
    pub(super) fn insert_unique(&mut self, hash: u64, value: u32, hasher: impl Fn(&u32) -> u64) {
        self.table.insert_unique(hash, value, hasher);
    }

    #[inline]
    pub(super) fn remove(&mut self, hash: u64, equal: impl FnMut(&u32) -> bool) {
        if let Ok(entry) = self.table.find_entry(hash, equal) {
            entry.remove();
        }
    }
}

impl Deref for HashIndex {
    type Target = HashTable<u32>;

    #[inline(always)]
    fn deref(&self) -> &Self::Target {
        &self.table
    }
}
