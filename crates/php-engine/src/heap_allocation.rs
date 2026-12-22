//! PHP allocation ownership independent of Rust allocator headers.

#![forbid(unsafe_code)]
#![allow(dead_code)]

use crate::mem::request_epoch as epoch;
use std::cell::{Cell, RefCell};
use std::marker::PhantomData;
use std::num::NonZeroU64;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

// Transitional compatibility amount: the former 64-byte Reference plus its
// 16-byte Rc header. This is the existing model's request, not sizeof(reference).
pub(crate) const REFERENCE_REQUEST: usize = 80;
// Preserve the original Rc<Vec<u8>> request; buffer provenance is Rust metadata.
pub(crate) const STRING_HEADER_REQUEST: usize = 40;

static NEXT_EPOCH: AtomicU64 = AtomicU64::new(1);

// Slab owners store a 46-bit request epoch and two allocation-kind bits
// in the six bytes available beside a vector's bin and flags.
const MAX_EPOCH: u64 = (1 << 46) - 1;
#[cfg(test)]
const METADATA_MASK: u8 = 3;
#[cfg(test)]
const RAW: u8 = 4;
#[cfg(test)]
const ARMED: u8 = 8;

#[cfg(test)]
#[derive(Clone, Copy)]
#[repr(u8)]
enum StringFlags {
    F0,
    F1,
    F2,
    F3,
    F4,
    F5,
    F6,
    F7,
    F8,
    F9,
    F10,
    F11,
    F12,
    F13,
    F14,
    F15,
}
#[cfg(test)]
impl StringFlags {
    fn from_bits(bits: u8) -> Self {
        const VALUES: [StringFlags; 16] = [
            StringFlags::F0,
            StringFlags::F1,
            StringFlags::F2,
            StringFlags::F3,
            StringFlags::F4,
            StringFlags::F5,
            StringFlags::F6,
            StringFlags::F7,
            StringFlags::F8,
            StringFlags::F9,
            StringFlags::F10,
            StringFlags::F11,
            StringFlags::F12,
            StringFlags::F13,
            StringFlags::F14,
            StringFlags::F15,
        ];
        VALUES[usize::from(bits)]
    }
    fn bits(self) -> u8 {
        self as u8
    }
}

thread_local! {
    static NEXT_OPAQUE_ID: Cell<u64> = const { Cell::new(1) };
    static LEDGER: RefCell<Ledger> = const {
        RefCell::new(Ledger { records: Vec::new(), free: Vec::new() })
    };
}

struct Ledger {
    records: Vec<Option<Allocation>>,
    free: Vec<u32>,
}

struct Allocation {
    epoch: NonZeroU64,
    raw: bool,
}

#[cold]
#[inline(never)]
pub(crate) fn next_epoch() -> u64 {
    NEXT_EPOCH
        .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
            n.checked_add(1).filter(|next| *next <= MAX_EPOCH)
        })
        .expect("heap epoch exhausted")
}

/// Buffer provenance travels with the Vec, including across string transfers.
/// Zero denotes a pre-existing Vec still observed by Counting. Excluded buffers
/// retain that provenance when grown outside a compiler pause.
pub(crate) struct BufferAllocation {
    state: u64,
    _thread: PhantomData<Rc<()>>,
}

#[allow(dead_code)]
impl BufferAllocation {
    pub(crate) const fn legacy() -> Self {
        Self {
            state: 0,
            _thread: PhantomData,
        }
    }
    pub(crate) fn new() -> Self {
        Self::new_kind(if crate::mem::next_is_raw() { 3 } else { 2 })
    }
    pub(crate) fn new_raw() -> Self {
        Self::new_kind(3)
    }
    /// Logical charge for a payload backed by already reserved Rust storage.
    /// Its physical allocation stays excluded, including during later growth.
    pub(crate) fn new_reused() -> Self {
        let raw = crate::mem::next_is_raw();
        Self::new_kind(if raw { 3 | 8 } else { 2 | 8 })
    }
    pub(crate) fn new_packed_buckets() -> Self {
        Self::new_kind(4)
    }
    pub(crate) fn is_packed_buckets(&self) -> bool {
        self.state & 255 == 4
    }
    #[inline(always)]
    fn new_kind(kind: u64) -> Self {
        let ep = crate::mem::epoch_if_active();
        let state = if ep == 0 { 1 } else { (ep << 8) | kind };
        Self {
            state,
            _thread: PhantomData,
        }
    }
    pub(crate) fn physical_scope(&self) -> crate::mem::OwnedAllocationScope {
        if self.is_packed_buckets() {
            crate::mem::owned_packed_bucket_scope()
        } else {
            crate::mem::owned_allocation_kind_scope(self.state > 1, self.state & 255 == 3)
        }
    }
    #[inline(always)]
    pub(crate) fn is_untracked(&self) -> bool {
        self.state <= 1
    }

    #[inline(always)]
    fn active(&self) -> bool {
        self.state > 1 && self.state >> 8 == epoch()
    }

    /// Continue the original accounting for storage a thread deliberately
    /// keeps across requests and still grows. Excluded allocations keep
    /// their original provenance.
    pub(crate) fn renew_retained(&mut self) {
        if self.state > 1 {
            self.state = (epoch() << 8) | (self.state & 255);
        }
    }

    #[inline(always)]
    pub(crate) fn changed(&self, old: usize, old_size: usize, new: usize, new_size: usize) {
        if self.state <= 1 || old_size == new_size {
            return;
        }
        Self::record_change(self.state, old, old_size, new, new_size);
    }

    #[inline]
    fn record_change(state: u64, old: usize, old_size: usize, new: usize, new_size: usize) {
        let state_epoch = state >> 8;
        let kind = state & 7;
        let raw = kind == 3 || kind == 4;
        let (old_size, new_size) = if kind == 4 {
            // A packed ArraySlot already has the zval stride. PHP adds two
            // hash slots to the allocation, even for packed arrays.
            let request = |bytes| if bytes == 0 { 0 } else { bytes + 8 };
            (request(old_size), request(new_size))
        } else {
            (old_size, new_size)
        };
        #[cfg(all(test, feature = "heap-accounting-shadow"))]
        if state & 8 != 0 && state_epoch == epoch() {
            crate::mem::observe_reused_buffer(old, old_size, new, new_size, raw);
        }
        crate::mem::note_buffer_change(state_epoch, old, old_size, new, new_size, raw);
    }
}

/// A compact owner for payloads carved out of kernel storage. The
/// backing allocator does not know the request lifetime of each slot.
#[derive(Default)]
pub(crate) struct SlabAllocation([u8; 6]);

impl SlabAllocation {
    pub(crate) const fn empty() -> Self {
        Self([0; 6])
    }

    /// Construct a slab provenance ticket from a pre-charged epoch (zero extra TLS).
    #[inline(always)]
    pub(crate) fn from_charged_epoch(
        ep: u64,
        packed: bool,
        raw: bool,
        #[allow(unused_variables)] new: usize,
        #[allow(unused_variables)] new_size: usize,
    ) -> Self {
        if ep == 0 {
            return Self::empty();
        }
        let kind = if packed { 2 } else { u64::from(raw) };
        #[cfg(all(test, feature = "heap-accounting-shadow"))]
        {
            let charged_size = if packed && new_size != 0 {
                new_size + 8
            } else {
                new_size
            };
            if charged_size != 0 {
                crate::mem::observe_reused_buffer(0, 0, new, charged_size, kind != 0);
            }
        }
        let state = (ep << 2) | kind;
        let [a, b, c, d, e, f, _, _] = state.to_le_bytes();
        Self([a, b, c, d, e, f])
    }

    /// Unpack `(state_epoch, charged_old_size, raw)` for freeing an owned slab buffer.
    /// Returns `None` when untracked or `old_size == 0`.
    #[inline(always)]
    pub(crate) fn unpack_free(
        &self,
        #[allow(unused_variables)] old: usize,
        old_size: usize,
    ) -> Option<(u64, usize, bool)> {
        let [a, b, c, d, e, f] = self.0;
        let state = u64::from_le_bytes([a, b, c, d, e, f, 0, 0]);
        if state == 0 || old_size == 0 {
            return None;
        }
        let state_epoch = state >> 2;
        let kind = state & 3;
        let raw = kind != 0;
        let charged_old_size = if kind == 2 { old_size + 8 } else { old_size };
        #[cfg(all(test, feature = "heap-accounting-shadow"))]
        if state_epoch == epoch() {
            crate::mem::observe_reused_buffer(old, charged_old_size, 0, 0, raw);
        }
        Some((state_epoch, charged_old_size, raw))
    }

    /// Allocate a new slab provenance ticket and charge its initial size in a single TLS lookup.
    #[inline(always)]
    pub(crate) fn alloc_and_charge(packed: bool, new: usize, new_size: usize) -> Self {
        let raw = crate::mem::take_slab_raw();
        let kind = if packed { 2 } else { u64::from(raw) };
        let charged_size = if packed && new_size != 0 {
            new_size + 8
        } else {
            new_size
        };
        let is_raw = kind != 0;
        let ep = crate::mem::epoch_and_note_buffer_alloc(new, charged_size, is_raw);
        if ep == 0 {
            return Self::empty();
        }
        #[cfg(all(test, feature = "heap-accounting-shadow"))]
        if charged_size != 0 {
            crate::mem::observe_reused_buffer(0, 0, new, charged_size, is_raw);
        }
        let state = (ep << 2) | kind;
        let [a, b, c, d, e, f, _, _] = state.to_le_bytes();
        Self([a, b, c, d, e, f])
    }

    #[inline(always)]
    pub(crate) fn new(packed: bool) -> Self {
        let ep = crate::mem::epoch_if_active();
        if ep == 0 {
            return Self::empty();
        }
        let raw = crate::mem::take_slab_raw();
        let kind = if packed { 2 } else { u64::from(raw) };
        let state = ep << 2 | kind;
        let [a, b, c, d, e, f, _, _] = state.to_le_bytes();
        Self([a, b, c, d, e, f])
    }

    #[inline(always)]
    pub(crate) fn changed(&self, old: usize, old_size: usize, new: usize, new_size: usize) {
        let [a, b, c, d, e, f] = self.0;
        let state = u64::from_le_bytes([a, b, c, d, e, f, 0, 0]);
        if state == 0 || old_size == new_size {
            return;
        }
        let state_epoch = state >> 2;
        let kind = state & 3;
        let raw = kind != 0;
        let (old_size, new_size) = if kind == 2 {
            (
                if old_size == 0 { 0 } else { old_size + 8 },
                if new_size == 0 { 0 } else { new_size + 8 },
            )
        } else {
            (old_size, new_size)
        };
        #[cfg(all(test, feature = "heap-accounting-shadow"))]
        if state_epoch == epoch() {
            crate::mem::observe_reused_buffer(old, old_size, new, new_size, raw);
        }
        crate::mem::note_buffer_change(state_epoch, old, old_size, new, new_size, raw);
    }
}

/// A move-only lease for an opaque buffer whose dependency exposes its size
/// but not its address. The payload must be destroyed before this lease.
pub(crate) struct OpaqueAllocation {
    allocation: BufferAllocation,
    identity: NonZeroU64,
    bytes: usize,
}

#[allow(dead_code)]
impl OpaqueAllocation {
    pub(crate) fn new(allocation: BufferAllocation, bytes: usize) -> Self {
        let identity = NEXT_OPAQUE_ID.with(|next| {
            let id = next.get();
            next.set(
                id.checked_add(1)
                    .expect("opaque allocation identity exhausted"),
            );
            NonZeroU64::new(id).unwrap()
        });
        if bytes != 0 && allocation.active() {
            crate::mem::note_opaque_alloc(bytes, allocation.state & 255 == 3, identity);
        }
        Self {
            allocation,
            identity,
            bytes,
        }
    }

    pub(crate) fn bytes(&self) -> usize {
        self.bytes
    }
}

impl Drop for OpaqueAllocation {
    fn drop(&mut self) {
        if self.bytes != 0 && self.allocation.active() {
            crate::mem::note_opaque_free(
                self.bytes,
                self.allocation.state & 255 == 3,
                self.identity,
            );
        }
    }
}

impl Drop for Allocation {
    fn drop(&mut self) {
        // This allocation cannot subtract from a later request heap.
        if self.epoch.get() == epoch() {
            crate::mem::release_header(REFERENCE_REQUEST, self.raw);
        }
    }
}

/// Original allocation request for the reference counters and inline payload.
pub(crate) const fn legacy_rc_request(payload: std::alloc::Layout) -> usize {
    let counters = std::alloc::Layout::new::<[usize; 2]>();
    let Ok((allocation, _)) = counters.extend(payload) else {
        panic!("Shared allocation layout overflow");
    };
    allocation.pad_to_align().size()
}

/// Exclude inline lease metadata from the original payload request.
pub(crate) const fn legacy_rc_request_without_metadata(
    payload: std::alloc::Layout,
    metadata_bytes: usize,
) -> usize {
    // A pointer-sized lease can be narrower than the payload alignment.
    // Only complete alignment units reduce the original padded allocation.
    let metadata_bytes = metadata_bytes / payload.align() * payload.align();
    let Ok(legacy) =
        std::alloc::Layout::from_size_align(payload.size() - metadata_bytes, payload.align())
    else {
        panic!("Shared payload layout overflow");
    };
    legacy_rc_request(legacy)
}

/// A fixed small header, separate from the replaceable PHP payload it owns.
pub(crate) struct FixedHeader<const REQUEST: usize>(BufferAllocation);

impl<const REQUEST: usize> FixedHeader<REQUEST> {
    pub(crate) const fn unowned() -> Self {
        Self(BufferAllocation::legacy())
    }
    #[inline(always)]
    pub(crate) fn new() -> Self {
        let raw = crate::mem::next_is_raw();
        let ep = crate::mem::epoch_and_charge_header(REQUEST, raw);
        let state = if ep == 0 {
            1
        } else {
            (ep << 8) | if raw { 3 } else { 2 }
        };
        Self(BufferAllocation {
            state,
            _thread: PhantomData,
        })
    }
    /// Slab storage bypasses the global allocator's one-shot raw marker.
    #[inline(always)]
    pub(crate) fn new_slab() -> Self {
        let header = Self::new();
        if !header.0.is_untracked() {
            crate::mem::take_slab_raw();
        }
        header
    }
    pub(crate) fn physical_scope(&self) -> crate::mem::OwnedAllocationScope {
        crate::mem::owned_header_scope(self.0.state > 1, REQUEST)
    }
}

impl<const REQUEST: usize> Drop for FixedHeader<REQUEST> {
    #[inline(always)]
    fn drop(&mut self) {
        if self.0.state > 1 {
            crate::mem::release_header_if_epoch(
                self.0.state >> 8,
                REQUEST,
                self.0.state & 255 == 3,
            );
        }
    }
}

/// A move-only four-byte reference ticket fits its existing tail space.
pub(crate) struct ReferenceAllocation {
    // The high bit records a potentially shared property source, including
    // for an uncharged reference. Keep the reference payload at 64 bytes.
    index: Cell<u32>,
    _thread: PhantomData<Rc<()>>,
}

impl ReferenceAllocation {
    const SHARED: u32 = 1 << 31;

    pub(crate) fn mark_shared_source(&self) {
        self.index.set(self.index.get() | Self::SHARED);
    }

    pub(crate) fn may_share_source(&self) -> bool {
        self.index.get() & Self::SHARED != 0
    }

    pub(crate) fn new() -> Self {
        let index = if crate::mem::accounting_paused() {
            0
        } else {
            let raw = crate::mem::take_slab_raw();
            let record = Allocation {
                epoch: NonZeroU64::new(epoch()).unwrap(),
                raw,
            };
            crate::mem::charge_header(REFERENCE_REQUEST, raw);
            let _metadata = crate::mem::pause();
            LEDGER.with(|ledger| {
                let mut ledger = ledger.borrow_mut();
                match ledger.free.pop() {
                    Some(index) => {
                        ledger.records[index as usize - 1] = Some(record);
                        index
                    }
                    None => {
                        let index = u32::try_from(ledger.records.len() + 1)
                            .expect("allocation ledger exhausted");
                        assert!(index < Self::SHARED, "allocation ledger exhausted");
                        ledger.records.push(Some(record));
                        index
                    }
                }
            })
        };
        Self {
            index: Cell::new(index),
            _thread: PhantomData,
        }
    }
}

impl Drop for ReferenceAllocation {
    fn drop(&mut self) {
        let index = self.index.get() & !Self::SHARED;
        if index == 0 {
            return;
        }
        // TLS destruction already drops any remaining ledger records.
        let record = LEDGER
            .try_with(|ledger| {
                let mut ledger = ledger.borrow_mut();
                let record = ledger.records[index as usize - 1]
                    .take()
                    .expect("live reference allocation");
                let _metadata = crate::mem::pause();
                ledger.free.push(index);
                Some(record)
            })
            .ok()
            .flatten();
        // Accounting and any cleanup happen outside the ledger borrow.
        drop(record);
    }
}

/// Inline string-header accounting. Opaque string handles arm release only
/// for the last Rc owner, then drop their Rc before this field. Clones are
/// descriptor copies, not additional allocation charges or ledger entries.
/// Two caller metadata bits share the existing eight-byte handle tail.
#[cfg(test)]
pub(crate) struct StringAllocation {
    epoch: [u8; 7],
    flags: StringFlags,
    _thread: PhantomData<Rc<()>>,
}

#[cfg(test)]
#[allow(dead_code)]
impl StringAllocation {
    pub(crate) const fn untracked() -> Self {
        Self {
            epoch: [0; 7],
            flags: StringFlags::F0,
            _thread: PhantomData,
        }
    }
    // Construction starts armed so a failed initialization releases its charge.
    // The completed string handle disarms it until its final-owner Drop.
    pub(crate) fn new() -> Self {
        let (current, flags) = if crate::mem::accounting_paused() {
            (0, 0)
        } else {
            let current = epoch();
            let raw = crate::mem::next_is_raw();
            crate::mem::charge_header(STRING_HEADER_REQUEST, raw);
            (current, (if raw { RAW } else { 0 }) | ARMED)
        };
        let bytes = current.to_le_bytes();
        Self {
            epoch: [
                bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6],
            ],
            flags: StringFlags::from_bits(flags),
            _thread: PhantomData,
        }
    }
    fn recorded_epoch(&self) -> u64 {
        let b = self.epoch;
        u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], 0])
    }
    #[inline(always)]
    pub(crate) fn is_tracked(&self) -> bool {
        self.epoch != [0; 7]
    }
    #[inline]
    pub(crate) fn physical_scope(&self) -> crate::mem::OwnedAllocationScope {
        crate::mem::owned_string_header_scope(self.is_tracked())
    }
    #[inline(always)]
    pub(crate) fn arm(&mut self) {
        if self.is_tracked() {
            self.flags = StringFlags::from_bits(self.flags.bits() | ARMED);
        }
    }
    #[inline(always)]
    pub(crate) fn disarm(&mut self) {
        self.flags = StringFlags::from_bits(self.flags.bits() & !ARMED);
    }
    #[inline(always)]
    pub(crate) fn metadata(&self) -> u8 {
        self.flags.bits() & METADATA_MASK
    }
    #[inline(always)]
    pub(crate) fn set_metadata(&mut self, bits: u8) {
        debug_assert_eq!(bits & !METADATA_MASK, 0);
        self.flags =
            StringFlags::from_bits((self.flags.bits() & !METADATA_MASK) | (bits & METADATA_MASK));
    }
    #[cold]
    #[inline(never)]
    fn drop_slow(&self) {
        if self.recorded_epoch() == epoch() {
            crate::mem::release_header(STRING_HEADER_REQUEST, self.flags.bits() & RAW != 0);
        }
    }
}
#[cfg(test)]
impl Clone for StringAllocation {
    #[inline(always)]
    fn clone(&self) -> Self {
        Self {
            epoch: self.epoch,
            flags: StringFlags::from_bits(self.flags.bits() & !ARMED),
            _thread: PhantomData,
        }
    }
}
#[cfg(test)]
impl Drop for StringAllocation {
    #[inline(always)]
    fn drop(&mut self) {
        if self.flags.bits() & ARMED != 0 {
            self.drop_slow();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::zval::{ZRef, Zval};

    #[test]
    fn string_flag_states_preserve_typed_discriminants() {
        for bits in 0..16 {
            assert_eq!(StringFlags::from_bits(bits).bits(), bits);
        }
        assert_eq!(std::mem::size_of::<StringFlags>(), 1);
        assert_eq!(std::mem::size_of::<StringAllocation>(), 8);
    }

    #[test]
    fn inline_epochs_and_per_view_flags_roundtrip_without_arming_clones() {
        for current in [1, 255, 256, 1 << 32, MAX_EPOCH] {
            let bytes = current.to_le_bytes();
            let mut allocation = StringAllocation {
                epoch: [
                    bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6],
                ],
                flags: StringFlags::F0,
                _thread: PhantomData,
            };
            for bits in 0..4 {
                allocation.set_metadata(bits);
                assert_eq!(allocation.recorded_epoch(), current);
                assert_eq!(allocation.metadata(), bits);
                let cloned = allocation.clone();
                assert_eq!(cloned.recorded_epoch(), current);
                assert_eq!(cloned.metadata(), bits);
                assert_eq!(cloned.flags.bits() & ARMED, 0);
            }
        }
    }

    #[test]
    fn reference_charge_ends_with_payload_even_when_weak_headers_survive() {
        crate::mem::calibrate();
        let before = crate::mem::usage_now();
        let reference = ZRef::new(Zval::Long(1));
        let weak = crate::kernel::rc::KernelRc::downgrade(&reference.0);
        assert!(crate::mem::usage_now() > before);
        drop(reference);
        assert!(weak.upgrade().is_none());
        assert_eq!(crate::mem::usage_now(), before);
        drop(weak);
        assert_eq!(crate::mem::usage_now(), before);
    }

    #[test]
    fn old_request_reference_release_does_not_debit_current_request() {
        let request = crate::RequestGuard::begin();
        let old = ZRef::new(Zval::Long(1));
        drop(request);
        let request = crate::RequestGuard::begin();
        crate::mem::reset_request();
        crate::mem::calibrate();
        let baseline = crate::mem::usage_now();
        let current = ZRef::new(Zval::Long(2));
        let live = crate::mem::usage_now();
        assert!(live > baseline);
        drop(old);
        assert_eq!(crate::mem::usage_now(), live);
        drop(current);
        assert_eq!(crate::mem::usage_now(), baseline);
        drop(request);
    }

    #[test]
    fn reference_layout_and_logical_request_stay_stable() {
        assert_eq!(std::mem::size_of::<ReferenceAllocation>(), 4);
        assert_eq!(std::mem::size_of::<crate::zval::Reference>(), 64);
        assert_eq!(std::mem::size_of::<ZRef>(), 8);
        assert_eq!(REFERENCE_REQUEST, 80);
        // Reference rows need only a nonzero epoch and the original allocation kind.
        assert_eq!(std::mem::size_of::<Option<Allocation>>(), 16);
    }

    #[test]
    fn reference_owners_preserve_paused_and_one_shot_raw_allocation_kinds() {
        crate::mem::calibrate();
        let before = crate::mem::usage_now();
        let excluded = {
            let _compiler = crate::mem::pause();
            ZRef::new(Zval::Null)
        };
        assert_eq!(crate::mem::usage_now(), before);
        drop(excluded);
        assert_eq!(crate::mem::usage_now(), before);

        crate::mem::raw_next();
        let raw = ZRef::new(Zval::Null);
        assert_eq!(crate::mem::usage_now() - before, 40);
        let ordinary = ZRef::new(Zval::Null);
        assert_eq!(crate::mem::usage_now() - before, 40 + 56);
        drop(raw);
        drop(ordinary);
        assert_eq!(crate::mem::usage_now(), before);
    }
}
