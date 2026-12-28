//! Opaque allocated array headers. Bare tables never contain header tickets.

#![forbid(unsafe_code)]

use std::ops::{Deref, DerefMut};

use super::ZArray;
use crate::kernel::boxed::KernelBox;
use crate::kernel::rc::{ChargedRc, KernelRc, KernelWeak, RcSlot, SlabCharged};
use crate::kernel::vec::IndexHeap;
use crate::mem::{self, HeapAccounting};

// Preserve the PHP heap model's header charges independently of the
// physical slab sizes, including when cursor history is allocated lazily.
const SHARED_REQUEST: usize = 176;
const BOX_REQUEST: usize = 160;

/// A table header can be charged through the same heap that supplies its
/// Rc slot. Store only the request epoch and raw allocation bit. The table
/// can move out of the slab, so release must not depend on its address.
struct ArrayHeader<const REQUEST: usize>(u64);

impl<const REQUEST: usize> ArrayHeader<REQUEST> {
    #[inline(always)]
    fn charge(heap: &HeapAccounting) -> Self {
        let raw = mem::next_is_raw();
        let epoch = heap.epoch_and_note_buffer_alloc_on(0, REQUEST, raw);
        if epoch != 0 {
            mem::take_slab_raw();
        }
        // Request epochs fit in 46 bits, including on 32-bit targets.
        Self((epoch << 1) | u64::from(raw))
    }
}

impl<const REQUEST: usize> Drop for ArrayHeader<REQUEST> {
    #[inline(always)]
    fn drop(&mut self) {
        let epoch = self.0 >> 1;
        if epoch != 0 {
            mem::release_header_if_epoch(epoch, REQUEST, self.0 & 1 != 0);
        }
    }
}

#[repr(C)]
struct ArrayData<const REQUEST: usize> {
    // Payload cleanup precedes retiring its header charge.
    table: ZArray,
    allocation: ArrayHeader<REQUEST>,
}

impl SlabCharged for ArrayData<SHARED_REQUEST> {
    #[inline(always)]
    fn take_charge<'a>(&mut self, heap: &'a HeapAccounting) -> impl Drop + 'a {
        struct Release<'a>(&'a HeapAccounting, u64);
        impl Drop for Release<'_> {
            #[inline(always)]
            fn drop(&mut self) {
                self.0
                    .note_buffer_free_on(self.1 >> 1, 0, SHARED_REQUEST, self.1 & 1 != 0);
            }
        }
        Release(heap, std::mem::take(&mut self.allocation.0))
    }
}

impl<const REQUEST: usize> Clone for ArrayData<REQUEST> {
    fn clone(&self) -> Self {
        // The COW/Box owner prepares and installs a ticket around allocation.
        // A bare descriptor alone owns no allocated header.
        Self {
            table: self.table.clone(),
            allocation: ArrayHeader(0),
        }
    }
}

#[derive(Clone)]
pub struct ArrayHandle(ChargedRc<ArrayData<SHARED_REQUEST>>);

#[derive(Clone)]
pub struct WeakArray(KernelWeak<ArrayData<SHARED_REQUEST>>);

pub struct BoxArray(KernelBox<ArrayData<BOX_REQUEST>>);

/// Charge before building buckets, but reserve the physical slot only once
/// the table is ready. An unwind before publication refunds the ticket.
struct PendingHeader {
    allocation: ArrayHeader<SHARED_REQUEST>,
    #[cfg(test)]
    observation: mem::SlabObservation,
}

impl PendingHeader {
    #[inline(always)]
    fn charge(heap: &HeapAccounting) -> Self {
        Self {
            #[cfg(test)]
            observation: mem::SlabObservation::new(SHARED_REQUEST, true),
            allocation: ArrayHeader::charge(heap),
        }
    }

    // Keep the fallible charge and reservation together. Only the heap
    // hint crosses this call, so a freshly built table can move straight
    // from its constructor into the initialized slot.
    #[inline(never)]
    fn reserve(origin: Option<IndexHeap>) -> (Self, RcSlot<ArrayData<SHARED_REQUEST>>) {
        let heap = origin.unwrap_or_else(IndexHeap::current);
        let heap = heap.accounting();
        let header = Self::charge(heap);
        let slot = KernelRc::reserve_on(Some(heap));
        (header, slot)
    }

    #[inline(always)]
    fn publish(self, slot: RcSlot<ArrayData<SHARED_REQUEST>>, table: ZArray) -> ArrayHandle {
        let owner = slot.write(ArrayData {
            table,
            allocation: self.allocation,
        });
        #[cfg(test)]
        self.observation.attach(KernelRc::as_ptr(&owner) as usize);
        ArrayHandle(ChargedRc::new(owner))
    }
}

impl ArrayHandle {
    #[inline]
    pub fn new(mut table: ZArray) -> Self {
        let (header, slot) = PendingHeader::reserve(table.body.index_heap());
        header.publish(slot, table)
    }

    #[inline]
    pub(super) fn new_with(build: impl FnOnce() -> ZArray) -> Self {
        mem::with_heap(|heap| Self::new_on(heap, build))
    }

    /// Charge the current request even if the source was built while paused.
    #[inline]
    pub(super) fn copy_with(&self, build: impl FnOnce() -> ZArray) -> Self {
        match KernelRc::slab_heap(&self.0) {
            Some(heap) => Self::new_on(heap, build),
            None => Self::new_with(build),
        }
    }

    #[inline(always)]
    fn new_on(heap: &HeapAccounting, build: impl FnOnce() -> ZArray) -> Self {
        let header = PendingHeader::charge(heap);
        let table = build();
        let slot = KernelRc::reserve_on(Some(heap));
        header.publish(slot, table)
    }
    #[inline]
    pub fn make_mut(owner: &mut Self) -> &mut ZArray {
        if KernelRc::strong_count(&owner.0) == 1 && KernelRc::weak_count(&owner.0) == 0 {
            return &mut KernelRc::get_mut(&mut owner.0).unwrap().table;
        }
        // Allocates before cloning buckets, or moves the descriptor when
        // disassociating Weak owners. Both allocate a fresh physical header.
        #[cfg(test)]
        let observation = crate::mem::SlabObservation::new(SHARED_REQUEST, true);
        let allocation = match KernelRc::slab_heap(&owner.0) {
            Some(heap) => ArrayHeader::charge(heap),
            None => mem::with_heap(ArrayHeader::charge),
        };
        let data = KernelRc::make_mut(&mut owner.0);
        #[cfg(test)]
        observation.attach(std::ptr::from_ref(data) as usize);
        data.allocation = allocation;
        &mut data.table
    }
    #[inline]
    pub fn get_mut(owner: &mut Self) -> Option<&mut ZArray> {
        KernelRc::get_mut(&mut owner.0).map(|data| &mut data.table)
    }
    #[inline]
    pub fn strong_count(owner: &Self) -> usize {
        KernelRc::strong_count(&owner.0)
    }
    #[inline]
    pub fn weak_count(owner: &Self) -> usize {
        KernelRc::weak_count(&owner.0)
    }
    #[inline]
    pub fn as_ptr(owner: &Self) -> *const ZArray {
        std::ptr::from_ref(&owner.0.table)
    }
    #[inline]
    pub fn ptr_eq(left: &Self, right: &Self) -> bool {
        KernelRc::ptr_eq(&left.0, &right.0)
    }
    #[inline]
    pub fn downgrade(owner: &Self) -> WeakArray {
        WeakArray(KernelRc::downgrade(&owner.0))
    }
    #[inline]
    pub fn try_unwrap(owner: Self) -> Result<ZArray, Self> {
        match KernelRc::try_unwrap(owner.0.into_owner()) {
            Ok(ArrayData { table, allocation }) => {
                drop(allocation);
                Ok(table)
            }
            Err(owner) => Err(Self(ChargedRc::new(owner))),
        }
    }
}

impl WeakArray {
    #[inline]
    pub fn as_ptr(&self) -> *const ZArray {
        // repr(C)'s first-field address is an opaque identity, never dereferenced.
        self.0.as_ptr().cast()
    }
    #[inline]
    pub fn strong_count(&self) -> usize {
        self.0.strong_count()
    }
    #[inline]
    pub fn upgrade(&self) -> Option<ArrayHandle> {
        self.0.upgrade().map(ChargedRc::new).map(ArrayHandle)
    }
}

impl BoxArray {
    #[inline]
    pub fn new(table: ZArray) -> Self {
        #[cfg(test)]
        let observation = crate::mem::SlabObservation::new(BOX_REQUEST, true);
        let allocation = mem::with_heap(ArrayHeader::charge);
        let owner = KernelBox::new(ArrayData { table, allocation });
        #[cfg(test)]
        observation.attach(std::ptr::from_ref(&*owner) as usize);
        Self(owner)
    }
    #[inline]
    pub fn into_inner(owner: Self) -> ZArray {
        let ArrayData { table, allocation } = owner.0.into_inner();
        drop(allocation);
        table
    }
}

impl Clone for BoxArray {
    fn clone(&self) -> Self {
        #[cfg(test)]
        let observation = crate::mem::SlabObservation::new(BOX_REQUEST, true);
        let allocation = mem::with_heap(ArrayHeader::charge);
        let mut data = (*self.0).clone();
        data.allocation = allocation;
        let owner = KernelBox::new(data);
        #[cfg(test)]
        observation.attach(std::ptr::from_ref(&*owner) as usize);
        Self(owner)
    }
}

impl Deref for ArrayHandle {
    type Target = ZArray;
    fn deref(&self) -> &ZArray {
        &self.0.table
    }
}
impl Deref for BoxArray {
    type Target = ZArray;
    fn deref(&self) -> &ZArray {
        &self.0.table
    }
}
impl DerefMut for BoxArray {
    fn deref_mut(&mut self) -> &mut ZArray {
        &mut self.0.table
    }
}

impl AsRef<ZArray> for ArrayHandle {
    fn as_ref(&self) -> &ZArray {
        self
    }
}
impl AsRef<ZArray> for BoxArray {
    fn as_ref(&self) -> &ZArray {
        self
    }
}
impl AsMut<ZArray> for BoxArray {
    fn as_mut(&mut self) -> &mut ZArray {
        self
    }
}

#[cfg(target_pointer_width = "64")]
const _: () = {
    assert!(size_of::<ZArray>() == 136);
    assert!(size_of::<ArrayHeader<SHARED_REQUEST>>() == 8);
    assert!(size_of::<ArrayData<SHARED_REQUEST>>() == 144);
    assert!(size_of::<ArrayData<BOX_REQUEST>>() == 144);
    assert!(size_of::<ArrayHandle>() == 8);
    assert!(size_of::<WeakArray>() == 8);
    assert!(size_of::<BoxArray>() == 8);
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::zval::{ZRef, Zval};

    #[test]
    fn replacing_and_extracting_payloads_cannot_move_the_header_ticket() {
        crate::mem::reset_request();
        crate::mem::calibrate();
        let baseline = crate::mem::usage_now();
        let mut shared = ArrayHandle::new(ZArray::new());
        let with_header = crate::mem::usage_now();
        assert!(with_header > baseline);
        let bare = std::mem::take(ArrayHandle::make_mut(&mut shared));
        drop(bare);
        assert_eq!(crate::mem::usage_now(), with_header);
        let bare = ArrayHandle::try_unwrap(shared).ok().unwrap();
        assert_eq!(crate::mem::usage_now(), baseline);
        drop(bare);
        let mut boxed = BoxArray::new(ZArray::new());
        let with_header = crate::mem::usage_now();
        drop(std::mem::take(&mut *boxed));
        assert_eq!(crate::mem::usage_now(), with_header);
        drop(BoxArray::into_inner(boxed));
        assert_eq!(crate::mem::usage_now(), baseline);
    }

    #[test]
    fn weak_disassociation_moves_payloads_and_retires_the_old_identity() {
        let reference = ZRef::new(Zval::Long(7));
        let mut owner = ArrayHandle::new(ZArray::from_list(vec![Zval::Ref(reference.clone())]));
        let old = ArrayHandle::as_ptr(&owner);
        let weak = ArrayHandle::downgrade(&owner);
        assert_eq!(weak.as_ptr(), old);
        assert!(ArrayHandle::get_mut(&mut owner).is_none());
        // Cloning a table would unwrap this lone bucket reference. Moving
        // the descriptor for weak-only COW must retain the actual wrapper.
        drop(reference);
        ArrayHandle::make_mut(&mut owner).set_next_free(9);
        assert_ne!(ArrayHandle::as_ptr(&owner), old);
        assert!(weak.upgrade().is_none());
        assert_eq!(ArrayHandle::weak_count(&owner), 0);
        assert!(owner.query_int(0, Zval::is_ref).unwrap());
    }

    #[test]
    fn clone_borrow_failure_releases_prepared_headers_without_claiming_panic_storage() {
        crate::mem::reset_request();
        crate::mem::calibrate();
        let mut owner = ArrayHandle::new(ZArray::new());
        let alias = owner.clone();
        let original = ArrayHandle::as_ptr(&owner);
        let borrowed = alias.body.borrow_mut();
        let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            ArrayHandle::make_mut(&mut owner);
        }));
        assert!(panic.is_err());
        drop(panic);
        // The test harness may retain panic-output storage. Compare the
        // independent allocation lane rather than assuming it allocates none.
        #[cfg(feature = "heap-accounting-shadow")]
        {
            let (owned, observed) = crate::mem::accounting_comparison();
            assert_eq!(owned, observed);
        }
        assert_eq!(ArrayHandle::as_ptr(&owner), original);
        assert_eq!(ArrayHandle::strong_count(&owner), 2);
        drop(borrowed);
        let boxed = BoxArray::new(ZArray::new());
        let borrowed = boxed.body.borrow_mut();
        let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| boxed.clone()));
        assert!(panic.is_err());
        drop(panic);
        #[cfg(feature = "heap-accounting-shadow")]
        {
            let (owned, observed) = crate::mem::accounting_comparison();
            assert_eq!(owned, observed);
        }
        drop(borrowed);
    }

    #[test]
    fn array_charges_match_fixed_headers_and_consume_raw_once() {
        use crate::heap_allocation::FixedHeader;

        mem::reset_request();
        mem::calibrate();
        let base = mem::usage_now();
        for raw in [false, true] {
            if raw {
                mem::raw_next();
            }
            let original = FixedHeader::<SHARED_REQUEST>::new_slab();
            let expected = mem::usage_now();
            drop(original);
            assert_eq!(mem::usage_now(), base);
            if raw {
                mem::raw_next();
            }
            let array = ArrayHandle::new(ZArray::new());
            assert!(!mem::next_is_raw());
            assert_eq!(mem::usage_now(), expected);
            drop(array);
            assert_eq!(mem::usage_now(), base);
        }
    }

    #[test]
    fn packed_heap_tracks_the_allocation_across_growth_and_escape() {
        use crate::array_storage::ArraySlot;

        let limit = crate::kernel::heap::MAX_SMALL_SIZE / size_of::<ArraySlot<Zval>>();
        let mut table = ZArray::new();
        assert!(table.body.index_heap().is_none());
        table.push(Zval::Null);
        let heap = table.body.index_heap().unwrap();
        mem::with_heap(|current| assert!(std::ptr::eq(heap.accounting(), current)));
        table.remove_at(0);
        assert!(table.body.index_heap().is_some());

        let mut full = ZArray::from_list(vec![Zval::Null; limit]);
        assert!(full.body.index_heap().is_some());
        full.push(Zval::Null);
        assert!(full.body.index_heap().is_none());
        assert_eq!(ArrayHandle::new(full).len(), limit + 1);

        let mut shared = ZArray::from_list(vec![Zval::Null]);
        let _token = shared.escaping_bucket_token(0);
        assert!(shared.body.index_heap().is_none());
        assert_eq!(ArrayHandle::new(shared).len(), 1);
    }

    #[test]
    fn headers_use_current_charges_even_with_old_array_storage() {
        use crate::array::Key;
        for (packed, raw) in [(true, false), (true, true), (false, false), (false, true)] {
            mem::reset_request();
            let mut table = ZArray::new();
            if packed {
                table.push(Zval::Long(1));
            } else {
                table.set(Key::from("field"), Zval::Long(1));
            }
            assert!(table.body.index_heap().is_some());
            mem::reset_request();
            mem::calibrate();
            let base = mem::usage_now();
            if raw {
                mem::raw_next();
            }
            let owner = ArrayHandle::new(table);
            assert!(!mem::next_is_raw());
            let live = mem::usage_now();
            assert!(live > base);
            let weak = ArrayHandle::downgrade(&owner);
            let other = weak.upgrade().unwrap();
            drop(owner);
            assert_eq!(mem::usage_now(), live);
            drop(other);
            assert_eq!(mem::usage_now(), base);
            assert!(weak.upgrade().is_none());
            drop(weak);
            assert_eq!(mem::usage_now(), base);
        }
    }

    #[test]
    fn copied_headers_use_the_current_epoch_and_pause_state() {
        mem::reset_request();
        let source = ArrayHandle::new(ZArray::new());
        mem::reset_request();
        mem::calibrate();
        let base = mem::usage_now();
        let excluded = {
            let _pause = mem::pause();
            source.copy_with(ZArray::new)
        };
        assert_eq!(mem::usage_now(), base);
        let mut copy = excluded.clone();
        ArrayHandle::make_mut(&mut copy);
        let with_copy = mem::usage_now();
        assert!(with_copy > base);
        let fresh = excluded.copy_with(ZArray::new);
        assert_eq!(mem::usage_now() - with_copy, with_copy - base);
        drop((source, excluded, copy));
        assert_eq!(mem::usage_now(), with_copy);
        drop(fresh);
        assert_eq!(mem::usage_now(), base);
    }

    #[test]
    fn retired_and_excluded_headers_do_not_debit_the_current_heap() {
        crate::mem::reset_request();
        let old = ArrayHandle::new(ZArray::new());
        let old_box = BoxArray::new(ZArray::new());
        let excluded = {
            let _compiler = crate::mem::pause();
            ArrayHandle::new(ZArray::new())
        };
        crate::mem::reset_request();
        crate::mem::calibrate();
        let current = ArrayHandle::new(ZArray::new());
        let live = crate::mem::usage_now();
        drop((old, old_box, excluded));
        assert_eq!(crate::mem::usage_now(), live);
        drop(current);
    }
}
