//! Slab-backed open-addressing hash index for associative PHP arrays.
//!
//! Uses [`KernelU64Buf`] (16 bytes, `RequestHeap` slabs, zero OS `malloc`/`free`)
//! with each slot packing `(hash32 << 32) | bucket_pos`. Because `hash32`
//! retains the low 32 bits of the key hash, rehashing needs no key re-hashing,
//! and lookups filter collisions in a single register compare before touching
//! `buckets[pos]`.

#![forbid(unsafe_code)]

use super::CopyPurpose;
use crate::kernel::vec::KernelU64Buf;

const EMPTY: u32 = u32::MAX;
const TOMBSTONE: u32 = u32::MAX - 1;
const EMPTY_ENTRY: u64 = u64::MAX;
const TOMBSTONE_ENTRY: u64 = ((u32::MAX as u64) << 32) | (TOMBSTONE as u64);

#[inline(always)]
const fn pack(hash: u64, pos: u32) -> u64 {
    ((hash as u32 as u64) << 32) | (pos as u64)
}

pub(super) struct HashIndex {
    slots: KernelU64Buf,
    live: u32,
    used: u32,
}

/// The slot is valid until the next mutation. The tag survives compaction.
pub(super) struct Vacancy {
    // Both the probe capacity and the stored hash tag fit in 32 bits.
    // Carry the occupancy change through COW along with the position.
    slot: u32,
    tag: u32,
    empty: bool,
}

#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<HashIndex>() == 24);

impl HashIndex {
    /// An insertion at the load limit will rehash into a new buffer.
    /// Removal always writes the existing chain, even at that limit.
    #[inline]
    pub(super) fn duplicate(&self, purpose: CopyPurpose) -> Self {
        Self {
            slots: match purpose {
                CopyPurpose::PreserveKeys => self.slots.clone_buf(),
                CopyPurpose::Insert if self.needs_rehash() => self.slots.clone_buf(),
                _ => self.slots.copy_buf(),
            },
            live: self.live,
            used: self.used,
        }
    }

    /// A first insertion has no collisions, tombstones or previous buckets.
    #[inline]
    pub(super) fn singleton(hash: u64) -> Self {
        let mut index = Self::with_capacity(4);
        let slots = index.slots.as_mut_slice();
        let home = hash as usize & (slots.len() - 1);
        slots[home] = pack(hash, 0);
        index.live = 1;
        index.used = 1;
        index
    }

    #[inline]
    pub(super) fn with_capacity(capacity: usize) -> Self {
        // Up to six live entries fit at 3/4 load. Keep the allocation and
        // empty fill constant-sized for the smallest probe table.
        let slots = if capacity <= 6 {
            KernelU64Buf::new_filled(8, EMPTY_ENTRY)
        } else {
            // The last insertion may reach exactly 3/4 load. Rounding up
            // only the remainder avoids doubling a fresh 12, 24, ... table.
            let cap = capacity.saturating_mul(4).div_ceil(3).next_power_of_two();
            let cap = u32::try_from(cap).expect("array hash index capacity overflow");
            KernelU64Buf::new_filled(cap, EMPTY_ENTRY)
        };
        Self {
            slots,
            live: 0,
            used: 0,
        }
    }

    #[inline(always)]
    pub(super) fn slab_heap(&self) -> Option<crate::kernel::vec::IndexHeap> {
        self.slots.slab_heap()
    }

    pub(super) fn slot_count(&self) -> usize {
        self.slots.len()
    }

    pub(super) fn clear(&mut self) -> &mut [u64] {
        let slots = self.slots.as_mut_slice();
        slots.fill(EMPTY_ENTRY);
        self.live = 0;
        self.used = 0;
        slots
    }

    #[inline]
    pub(super) fn find(&self, hash: u64, eq: impl FnMut(&u32) -> bool) -> Option<u32> {
        self.find_entry(hash, eq).map(|(_, pos)| pos)
    }

    #[inline(always)]
    pub(super) fn find_entry(
        &self,
        hash: u64,
        mut eq: impl FnMut(&u32) -> bool,
    ) -> Option<(usize, u32)> {
        self.find_from(hash, hash as usize, |pos| eq(&pos))
    }

    /// A string read normally hits its home slot or an empty slot.
    /// Continue from the loaded slot on collision without a separate call
    /// or spilling the optional slot/position pair to the stack.
    #[inline(always)]
    pub(super) fn first_candidate(&self, hash: u64) -> Option<(usize, u32)> {
        let slots = self.slots.as_slice();
        let slot = hash as usize & (slots.len() - 1);
        let entry = slots[slot];
        let pos = entry as u32;
        if ((entry >> 32) as u32 == hash as u32) & (pos < TOMBSTONE) {
            Some((slot, pos))
        } else if pos == EMPTY {
            None
        } else {
            self.find_from(hash, slot + 1, |_| true)
        }
    }

    #[inline(always)]
    pub(super) fn find_from(
        &self,
        hash: u64,
        mut probe: usize,
        mut equal: impl FnMut(u32) -> bool,
    ) -> Option<(usize, u32)> {
        let slots = self.slots.as_slice();
        let mask = slots.len() - 1;
        loop {
            let slot = probe & mask;
            let entry = slots[slot];
            let pos = entry as u32;
            if ((entry >> 32) as u32 == hash as u32) & (pos < TOMBSTONE) && equal(pos) {
                return Some((slot, pos));
            }
            if pos == EMPTY {
                return None;
            }
            probe = slot + 1;
        }
    }

    /// A write must look past deleted entries for an existing key, but can
    /// reuse the first deletion if it reaches the end of the probe chain.
    #[inline]
    pub(super) fn find_or_vacant(
        &self,
        hash: u64,
        mut equal: impl FnMut(u32) -> bool,
    ) -> Result<u32, Vacancy> {
        let slots = self.slots.as_slice();
        let mask = slots.len() - 1;
        let mut probe = hash as usize;
        loop {
            let slot = probe & mask;
            let entry = slots[slot];
            let pos = entry as u32;
            if pos >= TOMBSTONE {
                // The first deletion is the insertion point unless a
                // later bucket contains the key. Stop tracking vacancies.
                if pos == TOMBSTONE
                    && let Some((_, found)) = self.find_from(hash, slot + 1, equal)
                {
                    return Ok(found);
                }
                return Err(Vacancy {
                    slot: slot as u32,
                    tag: hash as u32,
                    empty: pos == EMPTY,
                });
            }
            if (entry >> 32) as u32 == hash as u32 && equal(pos) {
                return Ok(pos);
            }
            probe = slot + 1;
        }
    }

    #[inline]
    pub(super) fn insert_probed(&mut self, vacant: Vacancy, value: u32, compacted: bool) {
        // Compaction and growth invalidate the slot. Both can reuse the
        // low 32 bits of the original hash for the new probe.
        let hash = u64::from(vacant.tag);
        if compacted || self.needs_rehash() {
            self.insert_after_resize(hash, value);
            return;
        }
        let entry = &mut self.slots.as_mut_slice()[vacant.slot as usize];
        debug_assert!(*entry as u32 >= TOMBSTONE);
        debug_assert_eq!(*entry == EMPTY_ENTRY, vacant.empty);
        self.used += u32::from(vacant.empty);
        self.live += 1;
        *entry = pack(hash, value);
    }

    // Compaction invalidates the saved probe, and a full index needs
    // a fresh one after rehashing. Keep both off the vacant-slot path.
    #[cold]
    #[inline(never)]
    fn insert_after_resize(&mut self, hash: u64, value: u32) {
        self.insert_unique(hash, value);
    }

    #[inline]
    fn needs_rehash(&self) -> bool {
        self.used as usize >= self.slots.len() / 4 * 3
    }

    #[inline]
    pub(super) fn insert_unique(&mut self, hash: u64, value: u32) {
        if self.needs_rehash() {
            self.rehash_for_insert();
        }
        let slice = self.slots.as_mut_slice();
        let mask = slice.len() - 1;
        let mut i = (hash as u32 as usize) & mask;
        // Both reserved positions are vacant. Only an empty slot extends
        // the probe chain, so check occupancy once after finding the slot.
        while (slice[i] as u32) < TOMBSTONE {
            i = (i + 1) & mask;
        }
        self.used += u32::from(slice[i] as u32 == EMPTY);
        self.live += 1;
        slice[i] = pack(hash, value);
    }

    /// A preallocated table has no tombstones. Publish the two occupancy
    /// counts together after the last bucket, including for filtered input.
    #[inline]
    pub(super) fn fill_unique(
        &mut self,
        buckets: &mut crate::owned_vec::OwnedVec<super::Bucket>,
        entries: impl Iterator<Item = (u64, super::Bucket)>,
    ) {
        debug_assert_eq!(self.used, 0);
        debug_assert!(buckets.is_empty());
        let slots = self.slots.as_mut_slice();
        // One bound covers both the physical bucket reservation and the
        // probe load limit. A filtered iterator can produce fewer entries.
        let limit = buckets.capacity().min(slots.len() / 4 * 3);
        entries.for_each(|(hash, bucket)| {
            let pos = buckets.len();
            assert!(pos < limit, "too many entries for preallocated table");
            buckets.push(bucket);
            Self::place_entry(slots, pack(hash, pos as u32));
        });
        self.live = buckets.len() as u32;
        self.used = self.live;
    }

    /// Populate a fresh or cleared index in bucket order. Check the load
    /// limit once, before inserting into the tombstone-free probe chains.
    pub(super) fn fill_from_buckets(&mut self, buckets: &[super::Bucket]) {
        assert_eq!(self.used, 0);
        let slots = self.slots.as_mut_slice();
        assert!(buckets.len() <= slots.len() / 4 * 3);
        for (pos, bucket) in buckets.iter().enumerate() {
            let hash = super::hash_key(&bucket.key);
            Self::place_entry(slots, pack(hash, pos as u32));
        }
        self.live = buckets.len() as u32;
        self.used = self.live;
    }

    /// Rebuild probe chains as the buckets move. The next retained
    /// position is also the number of live entries before the old cursor.
    pub(super) fn compact(
        &mut self,
        buckets: &mut crate::owned_vec::OwnedVec<super::Bucket>,
        ip: usize,
    ) -> u32 {
        let mut old_pos = 0;
        let mut new_ip = 0;
        let mut kept = 0;
        let previous = self.live;
        let shrink = self.slot_count() > (previous as usize).max(8).saturating_mul(8);
        // Taking a mutable slice detaches a shared index. Only request
        // one if we will reuse the allocation, and keep it through refill.
        let mut slots = (!shrink).then(|| self.clear());
        buckets.retain(|bucket| {
            let before_cursor = old_pos < ip;
            old_pos += 1;
            if bucket.val.is_undef() {
                return false;
            }
            new_ip += u32::from(before_cursor);
            // Retention cannot increase the previous index load.
            debug_assert!(kept < previous);
            if let Some(slots) = slots.as_deref_mut() {
                Self::place_entry(slots, pack(super::hash_key(&bucket.key), kept));
            }
            kept += 1;
            true
        });
        self.live = kept;
        self.used = kept;

        // Shrink only after releasing the removed buckets, using the
        // actual retained length even for temporarily undefined values.
        let target = buckets.len().max(8);
        if self.slot_count() > target.saturating_mul(8) {
            *self = Self::with_capacity(target);
            self.fill_from_buckets(buckets);
        }
        new_ip
    }

    #[inline(always)]
    fn place_entry(slots: &mut [u64], entry: u64) {
        let mask = slots.len() - 1;
        let mut i = (entry >> 32) as usize & mask;
        while slots[i] != EMPTY_ENTRY {
            i = (i + 1) & mask;
        }
        slots[i] = entry;
    }

    /// Moving an existing bucket without changing its key leaves the
    /// probe chain and both occupancy counts intact.
    #[cfg(all(
        not(target_os = "wasi"),
        any(target_arch = "aarch64", target_arch = "x86_64")
    ))]
    #[inline]
    pub(super) fn relocate(&mut self, slot: usize, old: u32, new: u32) {
        let entry = &mut self.slots.as_mut_slice()[slot];
        debug_assert_eq!(*entry as u32, old);
        *entry = (*entry & !(u32::MAX as u64)) | u64::from(new);
    }

    #[inline]
    pub(super) fn remove(&mut self, hash: u64, equal: impl FnMut(&u32) -> bool) {
        if let Some((slot, pos)) = self.find_entry(hash, equal) {
            self.remove_entry(slot, pos);
        }
    }

    /// Apply the saved probe directly to the private words of a separating copy.
    #[cfg(all(
        not(target_os = "wasi"),
        any(target_arch = "aarch64", target_arch = "x86_64")
    ))]
    #[inline]
    pub(super) fn duplicate_removing(&self, slot: usize, pos: u32) -> Self {
        let mut used = self.used;
        let slots = self.slots.copy_buf_with(|slice| {
            Self::clear_entry(slice, slot, pos, &mut used);
        });
        Self {
            slots,
            live: self.live - 1,
            used,
        }
    }

    #[inline]
    pub(super) fn remove_entry(&mut self, slot: usize, pos: u32) {
        Self::clear_entry(self.slots.as_mut_slice(), slot, pos, &mut self.used);
        self.live -= 1;
    }

    /// A hole at the end of a probe chain can terminate misses immediately.
    /// Interior holes must keep the chain reachable, including across wraparound.
    #[inline]
    fn clear_entry(slice: &mut [u64], slot: usize, pos: u32, used: &mut u32) {
        debug_assert_eq!(slice[slot] as u32, pos);
        let mask = slice.len() - 1;
        if slice[(slot + 1) & mask] as u32 == EMPTY {
            let mut i = slot;
            loop {
                slice[i] = EMPTY_ENTRY;
                *used -= 1;
                i = i.wrapping_sub(1) & mask;
                if slice[i] as u32 != TOMBSTONE {
                    break;
                }
            }
        } else {
            slice[slot] = TOMBSTONE_ENTRY;
        }
    }

    #[cold]
    #[inline(never)]
    fn rehash_for_insert(&mut self) {
        let cap = self.slots.len();
        let new_cap = if (self.live as usize + 1) * 2 <= cap {
            cap
        } else {
            cap * 2
        };
        let cap_u32 = u32::try_from(new_cap).expect("array hash index capacity overflow");
        let mut new_slots = KernelU64Buf::filled_from(cap_u32, EMPTY_ENTRY, Some(&self.slots));
        let dst = new_slots.as_mut_slice();
        for &e in self.slots.as_slice() {
            if (e as u32) < TOMBSTONE {
                Self::place_entry(dst, e);
            }
        }
        self.slots = new_slots;
        // Rehashing discards tombstones and preserves every live entry.
        self.used = self.live;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(all(
        not(target_os = "wasi"),
        any(target_arch = "aarch64", target_arch = "x86_64")
    ))]
    #[test]
    fn removal_owns_wrapped_probes_even_at_the_load_limit() {
        let _request = crate::RequestGuard::begin();
        let hash = u64::from(u32::MAX);
        let mut source = HashIndex::with_capacity(4);
        for pos in 0..6 {
            source.insert_unique(hash, pos);
        }
        source.remove_entry(0, 1);
        assert!(source.needs_rehash());
        for removed in [0, 2, 5] {
            let (slot, _) = source.find_entry(hash, |&p| p == removed).unwrap();
            let mut control = source.duplicate(CopyPurpose::Remove);
            let storage = control.slots.as_slice().as_ptr();
            assert_ne!(storage, source.slots.as_slice().as_ptr());
            control.remove_entry(slot, removed);
            assert_eq!(storage, control.slots.as_slice().as_ptr());
            let mut copy = source.duplicate_removing(slot, removed);
            assert_ne!(
                copy.slots.as_slice().as_ptr(),
                source.slots.as_slice().as_ptr()
            );
            assert_eq!(copy.slots.as_slice(), control.slots.as_slice());
            assert_eq!((copy.live, copy.used), (control.live, control.used));
            assert_eq!(
                (copy.live, copy.used),
                (4, if removed == 5 { 5 } else { 6 })
            );
            copy.insert_unique(hash, 6);
            for p in 0..=6 {
                assert_eq!(
                    copy.find(hash, |&q| q == p),
                    (p != 1 && p != removed).then_some(p)
                );
                assert_eq!(
                    source.find(hash, |&q| q == p),
                    (p != 1 && p != 6).then_some(p)
                );
            }
        }
    }

    #[test]
    fn cloned_probe_chains_detach_on_either_owners_first_write() {
        let _request = crate::RequestGuard::begin();
        for capacity in [4, 8, 127, 767, 1535, 2048] {
            let mut source = HashIndex::with_capacity(capacity);
            for pos in 0..5 {
                source.insert_unique(7, pos);
            }
            source.remove(7, |&pos| pos == 1);
            let mut left = source.duplicate(CopyPurpose::PreserveKeys);
            let mut right = left.duplicate(CopyPurpose::PreserveKeys);
            let original = source.slots.as_slice().as_ptr();
            if source.slot_count() < 2048 {
                assert_eq!(original, left.slots.as_slice().as_ptr());
                assert_eq!(original, right.slots.as_slice().as_ptr());
            } else {
                assert_ne!(original, left.slots.as_slice().as_ptr());
            }
            let inserting = source.duplicate(CopyPurpose::Insert);
            assert_ne!(original, inserting.slots.as_slice().as_ptr());
            left.insert_unique(7, 5);
            assert_ne!(original, left.slots.as_slice().as_ptr());
            source.remove(7, |&pos| pos == 2);
            assert_eq!(source.find(7, |&pos| pos == 2), None);
            assert_eq!(right.find(7, |&pos| pos == 2), Some(2));
            assert_eq!(right.find(7, |&pos| pos == 5), None);
            assert_eq!(left.find(7, |&pos| pos == 5), Some(5));
            drop(source);
            drop(left);
            let ptr = right.slots.as_slice().as_ptr();
            right.clear();
            assert_eq!(ptr, right.slots.as_slice().as_ptr());
            assert_eq!(right.first_candidate(7), None);
        }
    }

    #[test]
    fn vacancy_survives_separation_and_rehash_with_high_hash_bits() {
        let _request = crate::RequestGuard::begin();
        let hash = 0xfabc_def0_ffff_ffff;
        let mut source = HashIndex::with_capacity(4);
        for pos in 0..6 {
            source.insert_unique(hash, pos);
        }
        source.remove_entry(0, 1);
        for tag in [hash, hash - 1] {
            let vacant = source.find_or_vacant(tag, |_| false).unwrap_err();
            assert_eq!(vacant.empty, tag != hash);
            let mut copy = source.duplicate(CopyPurpose::Insert);
            copy.insert_probed(vacant, 6, false);
            assert_eq!(copy.slot_count(), 16);
            assert_eq!(copy.find(tag, |&pos| pos == 6), Some(6));
            assert_eq!(source.find(tag, |&pos| pos == 6), None);
            assert_eq!((source.live, source.used), (5, 6));
            assert_eq!((copy.live, copy.used), (6, 6));
        }
    }

    #[test]
    fn write_probe_finds_existing_keys_past_holes_and_survives_growth() {
        let mut index = HashIndex::with_capacity(4);
        let hash = u64::from(u32::MAX);
        for pos in 0..5 {
            index.insert_unique(hash, pos);
        }
        index.remove(hash, |&pos| pos == 1);
        assert_eq!(index.find_or_vacant(hash, |pos| pos == 4).ok(), Some(4));
        let vacancy = index.find_or_vacant(hash, |_| false).unwrap_err();
        assert_eq!(vacancy.slot, 0);
        index.insert_probed(vacancy, 5, false);
        assert_eq!((index.live, index.used), (5, 5));
        for pos in 6..8 {
            let vacancy = index.find_or_vacant(hash, |_| false).unwrap_err();
            index.insert_probed(vacancy, pos, false);
        }
        assert_eq!(index.slot_count(), 16);
        assert_eq!((index.live, index.used), (7, 7));
        for pos in 0..8 {
            assert_eq!(index.find(hash, |&p| p == pos), (pos != 1).then_some(pos));
        }
    }

    #[test]
    fn first_probe_agrees_with_full_walk_across_cluster_boundaries() {
        for home in 0..16 {
            let mut index = HashIndex::with_capacity(8);
            let tags = [home, home + 16, home + 32, home + 48, home + 64];
            for (pos, &tag) in tags.iter().cycle().take(10).enumerate() {
                index.insert_unique(tag, pos as u32);
            }
            for remove in [0, 3, 1, 6, 9, 2, 7, 8, 4, 5] {
                index.remove(tags[remove % tags.len()], |&p| p as usize == remove);
                for tag in tags.into_iter().chain([home + 80, u64::from(u32::MAX)]) {
                    // Follow probe order independently of the masked loop.
                    let slots = index.slots.as_slice();
                    let start = tag as usize % slots.len();
                    let expected = slots
                        .iter()
                        .enumerate()
                        .cycle()
                        .skip(start)
                        .take_while(|&(_, entry)| *entry as u32 != EMPTY)
                        .find(|&(_, entry)| (*entry >> 32) == tag && (*entry as u32) < TOMBSTONE)
                        .map(|(slot, entry)| (slot, *entry as u32));
                    assert_eq!(index.first_candidate(tag), expected);
                }
            }
        }
    }

    #[test]
    fn first_candidate_and_continuation_cross_wrapped_deletions() {
        let mut index = HashIndex::with_capacity(4);
        let tag = u64::from(u32::MAX);
        index.insert_unique(7, 0);
        index.insert_unique(tag, 1);
        index.insert_unique(15, 2);
        index.insert_unique(tag, 3);
        assert_eq!(index.first_candidate(7), Some((7, 0)));
        index.remove_entry(7, 0);
        index.remove_entry(1, 2);
        let (slot, pos) = index.first_candidate(tag).unwrap();
        assert_eq!((slot, pos), (0, 1));
        assert_eq!(index.find_from(tag, slot + 1, |_| true), Some((2, 3)));
        assert_eq!(index.first_candidate(7), None);
        index.remove_entry(2, 3);
        index.remove_entry(0, 1);
        assert_eq!(index.first_candidate(tag), None);
    }

    #[test]
    fn projected_lookup_skips_deleted_slots_and_rejected_candidates() {
        let mut index = HashIndex::with_capacity(4);
        let hash = u64::from(u32::MAX);
        for pos in 0..4 {
            index.insert_unique(hash, pos);
        }
        index.remove(hash, |&pos| pos == 1);
        let mut tested = Vec::new();
        let hit = index.find_entry(hash, |&pos| {
            tested.push(pos);
            pos == 3
        });
        assert_eq!(hit, Some((2, 3)));
        assert_eq!(tested, [0, 2, 3]);
    }

    #[test]
    fn removing_wrapped_cluster_tail_reclaims_only_trailing_tombstones() {
        let mut index = HashIndex::with_capacity(4);
        for p in 0..4 {
            index.insert_unique(7, p);
        }
        index.remove(7, |&p| p == 1);
        index.remove(7, |&p| p == 2);
        assert_eq!(index.find(7, |&p| p == 3), Some(3));
        assert_eq!((index.live, index.used), (2, 4));
        index.remove(7, |&p| p == 3);
        assert_eq!((index.live, index.used), (1, 1));
        assert_eq!(index.find(7, |_| true), Some(0));
        index.insert_unique(7, 4);
        assert_eq!(index.find(7, |&p| p == 4), Some(4));
        assert_eq!((index.live, index.used), (2, 2));
    }
}
