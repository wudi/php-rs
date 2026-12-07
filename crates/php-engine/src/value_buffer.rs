//! Call/frame payload owners with the original inline Vec layout.

#![forbid(unsafe_code)]

use crate::args::ArgumentValues;
use crate::zval::Zval;
use std::cell::{Cell, RefCell};
use std::fmt;
use std::ops::{Deref, DerefMut};

const CACHED_DESCRIPTORS: usize = 32;
const EXACT_CAPACITIES: usize = 64;
const LARGE_CAPACITY_BUCKETS: usize = 8;
const MAX_CACHED_SLOTS: usize = 512;
// Vec<Zval>'s first amortized push reserves four elements. Keep the same
// capacity for the logical charge and subsequent growth.
const FIRST_ARGUMENT_CAPACITY: usize = 4;
const MAX_SLOTS_PER_BUCKET: usize = 16;
thread_local! {
    // Every cached descriptor is empty: no PHP values, capacity or live lease.
    #[allow(clippy::vec_box, reason = "Cache the Box allocations for reuse by subsequent calls")]
    static DESCRIPTORS: RefCell<Vec<Box<ArgumentValues>>> = const { RefCell::new(Vec::new()) };
    static CACHE_INITIALIZED: Cell<bool> = const { Cell::new(false) };
    // Exact slots for small capacities, and a bounded direct-mapped cache
    // for larger ones. Each buffer is empty and has no active heap lease.
    #[allow(clippy::vec_box, reason = "Cache pooled ArgumentValues Box allocations across deep call stacks")]
    static SLOTS: RefCell<[Vec<Box<ArgumentValues>>; EXACT_CAPACITIES + LARGE_CAPACITY_BUCKETS]> =
        const { RefCell::new([const { Vec::new() }; EXACT_CAPACITIES + LARGE_CAPACITY_BUCKETS]) };
    static SLOTS_INITIALIZED: Cell<bool> = const { Cell::new(false) };
}

fn descriptor() -> Box<ArgumentValues> {
    // TLS destructor registration can allocate on first access. Subsequent
    // pops only move empty boxes and need no allocation exclusion scope.
    let initialization = CACHE_INITIALIZED.with(|initialized| {
        if initialized.get() {
            None
        } else {
            initialized.set(true);
            Some(crate::mem::pause())
        }
    });
    let cached = DESCRIPTORS
        .try_with(|cache| {
            cache
                .try_borrow_mut()
                .ok()
                .and_then(|mut cache| cache.pop())
        })
        .ok()
        .flatten();
    drop(initialization);
    cached.unwrap_or_else(|| {
        let _metadata = crate::mem::pause();
        Box::new(ArgumentValues::default())
    })
}

// A guard returns metadata only after payload cleanup, including unwinding.
struct Descriptor(Option<Box<ArgumentValues>>);
impl Drop for Descriptor {
    fn drop(&mut self) {
        if let Some(values) = self.0.as_ref() {
            assert!(values.is_empty() && values.capacity() == 0);
        }
        let _ = DESCRIPTORS.try_with(|cache| {
            if let Ok(mut cache) = cache.try_borrow_mut()
                && cache.len() < CACHED_DESCRIPTORS
                && let Some(values) = self.0.take()
            {
                if cache.len() == cache.capacity() {
                    let _metadata = crate::mem::pause();
                    cache.reserve(1);
                }
                cache.push(values);
            }
        });
        // A full/borrowed/destroyed cache simply frees the empty descriptor.
    }
}

// Parent frame/call allocations remain PHP-visible. Keep their original field
// size; only the separately allocated ownership descriptor is Rust metadata.
#[repr(C)]
pub struct ValueBuffer {
    values: Option<Box<ArgumentValues>>,
    cached_slots: bool,
    _layout_reserve: usize,
}

impl ValueBuffer {
    #[inline]
    pub const fn new() -> Self {
        Self {
            values: None,
            cached_slots: false,
            _layout_reserve: 0,
        }
    }

    pub fn with_capacity(capacity: usize) -> Self {
        Self::from_values(ArgumentValues::with_capacity(capacity))
    }

    pub(crate) fn undef(count: usize) -> Self {
        Self::from_values(ArgumentValues::from_exact_iter(std::iter::repeat_n(
            Zval::Undef,
            count,
        )))
    }

    pub(crate) fn from_values(values: ArgumentValues) -> Self {
        if values.capacity() == 0 {
            return Self::new();
        }
        let mut descriptor = descriptor();
        *descriptor = values;
        Self {
            values: Some(descriptor),
            cached_slots: false,
            _layout_reserve: 0,
        }
    }

    /// Take over supplied argument slots, or reuse exact-capacity storage
    /// for a frame with no existing argument buffer.
    #[inline(always)]
    pub(crate) fn into_frame_slots(mut self, count: usize) -> Self {
        if self.values.is_none() {
            if count == 0 {
                return self;
            }
            if count <= MAX_CACHED_SLOTS && !crate::mem::next_is_raw() {
                let mut slots = acquire_slots(count);
                slots.resize_undef(count);
                return slots;
            }
        }
        let values = self.values_mut();
        if values.capacity() >= count {
            values.resize_undef(count);
        } else {
            values.resize_undef_exact(count);
        }
        self
    }

    #[inline]
    fn values_mut(&mut self) -> &mut ArgumentValues {
        self.values.get_or_insert_with(descriptor)
    }

    #[inline]
    pub fn capacity(&self) -> usize {
        self.values.as_ref().map_or(0, |values| values.capacity())
    }

    #[inline]
    pub fn reserve(&mut self, additional: usize) {
        if additional != 0 {
            self.values_mut().reserve(additional);
        }
    }

    #[inline]
    pub fn reserve_exact(&mut self, additional: usize) {
        if additional != 0 {
            self.values_mut().reserve_exact(additional);
        }
    }

    #[inline]
    pub fn push(&mut self, value: Zval) {
        self.values_mut().push(value);
    }

    #[inline]
    pub(crate) fn push_reusing_first_slots(
        &mut self,
        value: Zval,
        callee_slots: impl FnOnce() -> Option<u32>,
    ) {
        if self.values.is_none()
            && !crate::mem::next_is_raw()
            && let Some(count) = callee_slots()
        {
            let count = count as usize;
            if count <= FIRST_ARGUMENT_CAPACITY {
                *self = acquire_slots(FIRST_ARGUMENT_CAPACITY);
            } else if crate::mem::accounting_paused() && count <= MAX_CACHED_SLOTS {
                *self = acquire_slots(count);
            }
        }
        self.push(value);
    }

    pub fn resize(&mut self, len: usize, value: Zval) {
        if len != 0 || self.values.is_some() {
            self.values_mut().resize_values(len, value);
        }
    }

    #[inline]
    pub(crate) fn resize_undef(&mut self, len: usize) {
        if len != 0 || self.values.is_some() {
            self.values_mut().resize_undef(len);
        }
    }

    #[inline]
    pub(crate) fn clear_keep_capacity(&mut self) {
        if let Some(values) = self.values.as_mut() {
            values.clear();
        }
    }

    /// Reset `0..used` to `Zval::Undef` in place while keeping `len` unchanged,
    /// skipping `drop_in_place<Zval>` for scalar/undef slots.
    #[inline]
    pub(crate) fn reset_undef_in_place(&mut self, used: usize) {
        if let Some(values) = self.values.as_mut() {
            let n = used.min(values.len());
            for slot in &mut values[..n] {
                match slot {
                    Zval::Undef => {}
                    Zval::Null | Zval::Bool(_) | Zval::Long(_) | Zval::Double(_) => {
                        std::mem::forget(std::mem::replace(slot, Zval::Undef));
                    }
                    _ => {
                        *slot = Zval::Undef;
                    }
                }
            }
        }
    }

    pub(crate) fn split_off(&mut self, at: usize) -> ArgumentValues {
        self.values_mut().split_off(at)
    }

    /// Move the exact buffer and its lease; only excluded metadata is freed.
    pub fn into_values(mut self) -> ArgumentValues {
        let Some(mut descriptor) = self.values.take() else {
            return ArgumentValues::default();
        };
        let values = std::mem::take(descriptor.as_mut());
        drop(Descriptor(Some(descriptor)));
        values
    }
}

impl Drop for ValueBuffer {
    #[inline]
    fn drop(&mut self) {
        if let Some(descriptor) = self.values.take() {
            if self.cached_slots && (1..=MAX_CACHED_SLOTS).contains(&descriptor.capacity()) {
                release_slots(descriptor);
            } else {
                release(descriptor);
            }
        }
    }
}

#[inline]
fn slot_cache_index(capacity: usize) -> usize {
    if capacity <= EXACT_CAPACITIES {
        capacity - 1
    } else {
        EXACT_CAPACITIES + capacity % LARGE_CAPACITY_BUCKETS
    }
}

#[inline]
fn acquire_slots(capacity: usize) -> ValueBuffer {
    let initialization =
        SLOTS_INITIALIZED.with(|initialized| (!initialized.replace(true)).then(crate::mem::pause));
    let cached = SLOTS.try_with(|cache| {
        let mut cache = cache.borrow_mut();
        let bucket = &mut cache[slot_cache_index(capacity)];
        if capacity <= EXACT_CAPACITIES {
            bucket.pop()
        } else {
            bucket
                .iter()
                .rposition(|buf| buf.capacity() == capacity)
                .map(|pos| bucket.swap_remove(pos))
        }
    });
    drop(initialization);
    let mut values = cached.ok().flatten().unwrap_or_else(|| {
        let _metadata = crate::mem::pause();
        Box::new(ArgumentValues::idle_slots(capacity))
    });
    values.activate_slots();
    ValueBuffer {
        values: Some(values),
        cached_slots: true,
        _layout_reserve: 0,
    }
}

fn release_slots(mut values: Box<ArgumentValues>) {
    values.retire_slots();
    let capacity = values.capacity();
    let mut displaced = None;
    let _ = SLOTS.try_with(|cache| {
        let mut cache = cache.borrow_mut();
        let bucket = &mut cache[slot_cache_index(capacity)];
        if bucket.len() < MAX_SLOTS_PER_BUCKET {
            if bucket.len() == bucket.capacity() {
                let _metadata = crate::mem::pause();
                bucket.reserve(4);
            }
            bucket.push(values);
        } else {
            displaced = Some(values);
        }
    });
    drop(displaced);
}

fn release(mut descriptor: Box<ArgumentValues>) {
    let values = std::mem::take(descriptor.as_mut());
    let _metadata = Descriptor(Some(descriptor));
    drop(values);
}

impl Default for ValueBuffer {
    #[inline]
    fn default() -> Self {
        Self::new()
    }
}

impl Clone for ValueBuffer {
    fn clone(&self) -> Self {
        self.values
            .as_ref()
            .map_or_else(Self::new, |values| Self::from_values(values.copy_values()))
    }
}

impl fmt::Debug for ValueBuffer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.deref().fmt(f)
    }
}

impl Deref for ValueBuffer {
    type Target = [Zval];
    #[inline]
    fn deref(&self) -> &[Zval] {
        self.values.as_deref().map_or(&[], |values| values)
    }
}

impl DerefMut for ValueBuffer {
    #[inline]
    fn deref_mut(&mut self) -> &mut [Zval] {
        self.values.as_deref_mut().map_or(&mut [], |values| values)
    }
}

impl IntoIterator for ValueBuffer {
    type Item = Zval;
    type IntoIter = crate::owned_vec::IntoIter<Zval>;
    fn into_iter(self) -> Self::IntoIter {
        self.into_values().into_iter()
    }
}

impl<'a> IntoIterator for &'a ValueBuffer {
    type Item = &'a Zval;
    type IntoIter = std::slice::Iter<'a, Zval>;
    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

impl<'a> IntoIterator for &'a mut ValueBuffer {
    type Item = &'a mut Zval;
    type IntoIter = std::slice::IterMut<'a, Zval>;
    fn into_iter(self) -> Self::IntoIter {
        self.iter_mut()
    }
}

impl From<ArgumentValues> for ValueBuffer {
    fn from(values: ArgumentValues) -> Self {
        Self::from_values(values)
    }
}

#[cfg(target_pointer_width = "64")]
const _: () = {
    assert!(size_of::<ValueBuffer>() == size_of::<Vec<Zval>>());
    assert!(align_of::<ValueBuffer>() == align_of::<Vec<Zval>>());
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::args::Arguments;
    use crate::mem;
    use crate::zval::{ZRef, ZStr};

    fn equal() {
        #[cfg(feature = "heap-accounting-shadow")]
        {
            let (owned, observed) = mem::accounting_comparison();
            assert_eq!(owned, observed);
        }
    }

    #[test]
    fn empty_operations_leave_the_next_payload_marker_untouched() {
        mem::reset_request();
        mem::calibrate();
        let base = mem::usage_now();
        mem::raw_next();
        let mut values = ValueBuffer::new();
        values.reserve(0);
        values.reserve_exact(0);
        values.resize(0, Zval::Undef);
        assert!(values.values.is_none());
        assert!(mem::next_is_raw());
        assert_eq!(mem::usage_now(), base);
        values.push(Zval::Long(7));
        assert!(!mem::next_is_raw());
        equal();
        drop(values);
        assert_eq!(mem::usage_now(), base);
        equal();
    }

    #[test]
    fn small_frame_storage_reuses_capacity_with_a_fresh_request_charge() {
        mem::reset_request();
        mem::calibrate();
        let base = mem::usage_now();
        let reference = ZRef::new(Zval::Long(7));
        let before_frame = mem::usage_now();
        let legacy = ValueBuffer::undef(3);
        let charge = mem::usage_now() - before_frame;
        drop(legacy);

        let mut first = ValueBuffer::new().into_frame_slots(3);
        let pointer = first.as_ptr();
        assert_eq!(first.capacity(), 3);
        assert_eq!(mem::usage_now(), before_frame + charge);
        first[1] = Zval::Ref(reference.clone());
        let nested = ValueBuffer::new().into_frame_slots(3);
        assert_ne!(nested.as_ptr(), pointer);
        assert_eq!(mem::usage_now(), before_frame + 2 * charge);
        equal();
        drop(nested);
        drop(first);
        assert_eq!(reference.refcount(), 1);
        assert_eq!(mem::usage_now(), before_frame);
        drop(reference);
        assert_eq!(mem::usage_now(), base);
        equal();

        mem::reset_request();
        mem::calibrate();
        let base = mem::usage_now();
        let mut reused = ValueBuffer::new().into_frame_slots(3);
        assert_eq!(reused.as_ptr(), pointer);
        assert!(reused.iter().all(|slot| matches!(slot, Zval::Undef)));
        assert_eq!(mem::usage_now(), base + charge);
        equal();
        // A promoted or transferred buffer still owns its original lease.
        reused.reserve_exact(16);
        equal();
        drop(reused.into_values());
        assert_eq!(mem::usage_now(), base);
        equal();
    }

    #[test]
    fn medium_frame_reuses_capacity_and_expands_argument_storage_exactly() {
        mem::reset_request();
        mem::calibrate();
        let base = mem::usage_now();
        let count = 41;
        let standard = ValueBuffer::undef(count);
        let charge = mem::usage_now() - base;
        drop(standard);
        let mut first = ValueBuffer::new().into_frame_slots(count);
        let pointer = first.as_ptr();
        assert_eq!(first.capacity(), count);
        assert_eq!(mem::usage_now(), base + charge);
        first[0] = Zval::Long(7);
        drop(first);
        assert_eq!(mem::usage_now(), base);
        equal();

        let next = ValueBuffer::new().into_frame_slots(count);
        assert_eq!(next.as_ptr(), pointer);
        assert!(next.iter().all(Zval::is_undef));
        drop(next);

        let mut args = ValueBuffer::new();
        args.push(Zval::Long(9));
        let frame = args.into_frame_slots(count);
        assert_eq!(frame.capacity(), count);
        assert!(matches!(frame[0], Zval::Long(9)));
        assert!(frame[1..].iter().all(Zval::is_undef));
        assert_eq!(mem::usage_now(), base + charge);
        equal();
        drop(frame);
        assert_eq!(mem::usage_now(), base);
        equal();
    }

    #[test]
    fn large_frame_cache_compares_exact_capacities_after_a_collision() {
        mem::reset_request();
        mem::calibrate();
        let base = mem::usage_now();
        let capacity = 391;
        let other_capacity = capacity + LARGE_CAPACITY_BUCKETS;

        let first = ValueBuffer::new().into_frame_slots(capacity);
        let pointer = first.as_ptr();
        drop(first);
        let other = ValueBuffer::new().into_frame_slots(other_capacity);
        assert_eq!(other.capacity(), other_capacity);
        let first = ValueBuffer::new().into_frame_slots(capacity);
        assert_eq!(first.as_ptr(), pointer);
        assert_eq!(first.capacity(), capacity);
        equal();
        drop(first);
        drop(other);
        assert_eq!(mem::usage_now(), base);
        equal();

        let first = ValueBuffer::new().into_frame_slots(capacity);
        assert_eq!(first.capacity(), capacity);
        assert!(first.iter().all(Zval::is_undef));
        drop(first);
        assert_eq!(mem::usage_now(), base);
        equal();
    }

    #[test]
    fn user_argument_storage_preserves_growth_and_reuses_empty_frame_buffers() {
        mem::reset_request();
        mem::calibrate();
        let base = mem::usage_now();
        let mut ordinary = ValueBuffer::new();
        ordinary.push(Zval::Long(0));
        assert_eq!(ordinary.capacity(), FIRST_ARGUMENT_CAPACITY);
        let charge = mem::usage_now() - base;
        drop(ordinary);

        let frame = ValueBuffer::new().into_frame_slots(FIRST_ARGUMENT_CAPACITY);
        let pointer = frame.as_ptr();
        drop(frame);
        let mut args = ValueBuffer::new();
        args.push_reusing_first_slots(Zval::Long(1), || Some(2));
        assert_eq!(args.as_ptr(), pointer);
        assert_eq!(args.len(), 1);
        assert_eq!(mem::usage_now(), base + charge);
        equal();

        let mut ordinary = ValueBuffer::new();
        ordinary.push(Zval::Long(1));
        for value in 2..=17 {
            args.push(Zval::Long(value));
            ordinary.push(Zval::Long(value));
            assert_eq!(args.capacity(), ordinary.capacity());
            equal();
        }
        drop(args.into_frame_slots(17));
        drop(ordinary);
        assert_eq!(mem::usage_now(), base);
        equal();

        mem::raw_next();
        let mut raw = ValueBuffer::new();
        raw.push_reusing_first_slots(Zval::Long(1), || Some(2));
        assert!(!mem::next_is_raw());
        assert!(!raw.cached_slots);
        drop(raw);
        assert_eq!(mem::usage_now(), base);
        equal();
    }

    #[test]
    fn descriptor_reuse_is_bounded_and_retains_no_payload_or_epoch() {
        {
            let _metadata = mem::pause();
            DESCRIPTORS.with(|cache| cache.borrow_mut().clear());
        }
        mem::reset_request();
        mem::calibrate();
        let base = mem::usage_now();
        let reference = ZRef::new(Zval::Long(7));
        let mut values = ValueBuffer::with_capacity(17);
        values.push(Zval::Ref(reference.clone()));
        let descriptor = &**values.values.as_ref().unwrap() as *const ArgumentValues;
        let pointer = values.as_ptr();
        let live = mem::usage_now();
        let payload = values.into_values();
        assert_eq!(payload.as_ptr(), pointer);
        assert_eq!(mem::usage_now(), live);
        let next = ValueBuffer::with_capacity(3);
        assert_eq!(
            &**next.values.as_ref().unwrap() as *const ArgumentValues,
            descriptor
        );
        drop(payload);
        assert_eq!(reference.refcount(), 1);
        drop(next);
        drop(reference);
        assert_eq!(mem::usage_now(), base);
        equal();
        let mut active = {
            let _metadata = mem::pause();
            Vec::with_capacity(CACHED_DESCRIPTORS + 7)
        };
        for _ in 0..CACHED_DESCRIPTORS + 7 {
            active.push(ValueBuffer::with_capacity(1));
        }
        drop(active);
        DESCRIPTORS.with(|cache| {
            let cache = cache.borrow();
            assert_eq!(cache.len(), CACHED_DESCRIPTORS);
            assert!(
                cache
                    .iter()
                    .all(|values| values.is_empty() && values.capacity() == 0)
            );
        });
        assert_eq!(mem::usage_now(), base);
        equal();
    }

    #[test]
    fn late_tls_payload_release_survives_an_already_destroyed_descriptor_cache() {
        use std::cell::RefCell;
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        };
        struct After(Arc<AtomicBool>);
        impl Drop for After {
            fn drop(&mut self) {
                assert!(DESCRIPTORS.try_with(|_| ()).is_err());
                assert!(LATE.try_with(|_| ()).is_err());
                // Native cleanup may allocate again after cache teardown.
                // The const, non-Drop initialization flag remains usable;
                // try_with must still choose the fresh-descriptor fallback.
                drop(ValueBuffer::with_capacity(3));
                equal();
                self.0.store(true, Ordering::SeqCst);
            }
        }
        thread_local! {
            static AFTER: RefCell<Option<After>> = const { RefCell::new(None) };
            static LATE: RefCell<Option<ValueBuffer>> = const { RefCell::new(None) };
        }
        for cache_first in [false, true] {
            let finished = Arc::new(AtomicBool::new(false));
            let observed = finished.clone();
            std::thread::spawn(move || {
                mem::reset_request();
                mem::calibrate();
                AFTER.with(|value| *value.borrow_mut() = Some(After(observed)));
                if cache_first {
                    let _metadata = mem::pause();
                    DESCRIPTORS.with(|_| ());
                }
                LATE.with(|value| *value.borrow_mut() = Some(ValueBuffer::new()));
                let mut values = ValueBuffer::with_capacity(3);
                values.push(Zval::Long(1));
                LATE.with(|value| *value.borrow_mut() = Some(values));
            })
            .join()
            .unwrap();
            assert!(finished.load(Ordering::SeqCst));
        }
    }

    #[test]
    fn borrowed_cache_falls_back_to_allocating_and_freeing_empty_metadata() {
        mem::reset_request();
        mem::calibrate();
        let base = mem::usage_now();
        let values = ValueBuffer::with_capacity(17);
        DESCRIPTORS.with(|cache| {
            let cache = cache.borrow_mut();
            let count = cache.len();
            let mut nested = ValueBuffer::new();
            nested.resize(3, Zval::Long(1));
            drop(nested);
            drop(values);
            assert_eq!(cache.len(), count);
            assert_eq!(mem::usage_now(), base);
            equal();
        });
    }

    #[test]
    fn call_frame_and_argument_storage_transfer_the_original_payload() {
        let (mut call, mut frame) = {
            let _metadata = mem::pause();
            let vm = crate::Vm::new();
            let func = vm.dummy_func();
            (
                crate::vm::Call::new(func.clone()),
                crate::vm::Frame::new(func, None),
            )
        };
        mem::reset_request();
        mem::calibrate();
        let reference = ZRef::new(Zval::Long(7));
        call.args.reserve_exact(17);
        call.args.push(Zval::Ref(reference.clone()));
        let pointer = call.args.as_ptr();
        let live = mem::usage_now();
        frame.slots = std::mem::take(&mut call.args);
        assert_eq!(frame.slots.as_ptr(), pointer);
        assert_eq!(frame.slots.capacity(), 17);
        assert_eq!(mem::usage_now(), live);
        let mut copy = frame.clone();
        assert_ne!(copy.slots.as_ptr(), pointer);
        assert_eq!(copy.slots.capacity(), 1);
        assert_eq!(reference.refcount(), 3);
        copy.slots[0] = Zval::Long(8);
        assert!(matches!(frame.slots[0], Zval::Ref(_)));
        drop(copy);
        assert_eq!(reference.refcount(), 2);
        equal();
        let args = Arguments::from(std::mem::take(&mut frame.slots));
        assert_eq!(args.capacity(), 17);
        let values = args.into_values();
        assert_eq!(values.as_ptr(), pointer);
        assert_eq!(values.capacity(), 17);
        assert_eq!(mem::usage_now(), live);
        let values = ValueBuffer::from(values);
        assert_eq!(values.as_ptr(), pointer);
        drop(values);
        assert_eq!(reference.refcount(), 1);
        equal();
    }

    #[test]
    fn exhausted_and_partial_iterators_retain_capacity_until_release() {
        for partial in [false, true] {
            mem::reset_request();
            mem::calibrate();
            let base = mem::usage_now();
            let mut values = ValueBuffer::with_capacity(17);
            values.push(Zval::Long(1));
            values.push(Zval::Long(2));
            let live = mem::usage_now();
            let mut iter = values.into_iter();
            assert!(matches!(iter.next(), Some(Zval::Long(1))));
            if !partial {
                assert!(matches!(iter.next_back(), Some(Zval::Long(2))));
                assert!(iter.next().is_none());
            }
            assert_eq!(mem::usage_now(), live);
            equal();
            drop(iter);
            assert_eq!(mem::usage_now(), base);
            equal();
        }
    }

    #[test]
    fn paused_and_retired_buffers_keep_their_epoch_during_growth_and_transfer() {
        mem::reset_request();
        let mut retired = ValueBuffer::with_capacity(17);
        retired.push(Zval::Long(1));
        let mut excluded = {
            let _metadata = mem::pause();
            let mut values = ValueBuffer::with_capacity(17);
            values.push(Zval::Long(2));
            values
        };
        mem::reset_request();
        mem::calibrate();
        let base = mem::usage_now();
        let copy = retired.clone();
        assert!(mem::usage_now() > base);
        equal();
        drop(copy);
        retired.reserve_exact(8193);
        excluded.reserve_exact(8193);
        retired.resize(33, Zval::Undef);
        excluded.resize(33, Zval::Undef);
        assert_eq!(mem::usage_now(), base);
        drop(retired.into_values());
        drop(excluded.into_iter());
        assert_eq!(mem::usage_now(), base);
        // The legacy observer cannot distinguish an old-epoch realloc; compare
        // both lanes before stale growth, and production lifetime afterwards.
    }

    #[test]
    fn native_cleanup_reentry_and_unwinding_keep_payload_before_buffer_release() {
        use crate::object::{Extra, NativeData, ZObj};
        use std::cell::RefCell;
        use std::rc::Rc;
        struct Probe {
            args: Arguments,
            observations: Rc<RefCell<Vec<usize>>>,
            panic: bool,
        }
        impl NativeData for Probe {
            fn trace(&self, visit: &mut dyn FnMut(&Zval)) {
                for value in self.args.iter() {
                    visit(&value);
                }
            }
        }
        impl Drop for Probe {
            fn drop(&mut self) {
                let mut nested = ValueBuffer::with_capacity(3);
                nested.push(Zval::Long(1));
                drop(nested);
                self.args.push(Zval::Str(ZStr::from_slice(&[b'x'; 129])));
                equal();
                let usage = mem::usage_now();
                let _metadata = mem::pause();
                self.observations.borrow_mut().push(usage);
                assert!(!self.panic, "buffer payload cleanup");
            }
        }
        fn trace(owned: bool, panic: bool) -> Vec<usize> {
            let _request = crate::RequestGuard::begin();
            let (payloads, args, observations) = {
                let _metadata = mem::pause();
                let mut args = Arguments::new();
                let observations = Rc::new(RefCell::new(Vec::new()));
                let class = crate::class::class_by_id(crate::class::reserve_class_id(&ZStr::from(
                    "BufferDropProbe",
                )));
                // reset_store clears but retains the free-list capacity. Warm
                // its first growth before comparing two buffer pipelines;
                // otherwise only the first run pays that unrelated 24 bytes.
                drop(ZObj::new(class.clone(), Vec::new(), Extra::None));
                let payloads = [panic, false].map(|panic| {
                    Zval::Obj(ZObj::new(
                        class.clone(),
                        Vec::new(),
                        Extra::Native(Box::new(Probe {
                            args: args.share(),
                            observations: observations.clone(),
                            panic,
                        })),
                    ))
                });
                (payloads, args, observations)
            };
            mem::reset_request();
            mem::calibrate();
            // In the panic case only Rust unwind bookkeeping is excluded;
            // the already-current payload buffer must still retire normally.
            let result = if owned {
                let mut values = ValueBuffer::with_capacity(17);
                for value in payloads {
                    values.push(value);
                }
                let _unwind_metadata = panic.then(mem::pause);
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop(values)))
            } else {
                let mut values = Vec::with_capacity(17);
                values.extend(payloads);
                let _unwind_metadata = panic.then(mem::pause);
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop(values)))
            };
            assert_eq!(result.is_err(), panic);
            drop(result);
            assert_eq!(observations.borrow().len(), 2);
            equal();
            {
                let usage = mem::usage_now();
                let _metadata = mem::pause();
                observations.borrow_mut().push(usage);
            }
            drop(args);
            equal();
            let usage = mem::usage_now();
            let _metadata = mem::pause();
            observations.borrow_mut().push(usage);
            std::mem::take(&mut *observations.borrow_mut())
        }
        for panic in [false, true] {
            assert_eq!(trace(true, panic), trace(false, panic));
        }
    }

    #[cfg(feature = "heap-accounting-shadow")]
    #[test]
    fn complete_growth_clone_resize_and_drop_trace_matches_std_vec() {
        use crate::mem::AccountingState;
        trait Buffer: Clone {
            fn new(capacity: usize) -> Self;
            fn capacity(&self) -> usize;
            fn push(&mut self, value: Zval);
            fn reserve(&mut self, n: usize);
            fn reserve_exact(&mut self, n: usize);
            fn resize(&mut self, n: usize, value: Zval);
        }
        impl Buffer for Vec<Zval> {
            fn new(n: usize) -> Self {
                Self::with_capacity(n)
            }
            fn capacity(&self) -> usize {
                self.capacity()
            }
            fn push(&mut self, v: Zval) {
                self.push(v);
            }
            fn reserve(&mut self, n: usize) {
                self.reserve(n);
            }
            fn reserve_exact(&mut self, n: usize) {
                self.reserve_exact(n);
            }
            fn resize(&mut self, n: usize, v: Zval) {
                self.resize(n, v);
            }
        }
        impl Buffer for ValueBuffer {
            fn new(n: usize) -> Self {
                Self::with_capacity(n)
            }
            fn capacity(&self) -> usize {
                self.capacity()
            }
            fn push(&mut self, v: Zval) {
                self.push(v);
            }
            fn reserve(&mut self, n: usize) {
                self.reserve(n);
            }
            fn reserve_exact(&mut self, n: usize) {
                self.reserve_exact(n);
            }
            fn resize(&mut self, n: usize, v: Zval) {
                self.resize(n, v);
            }
        }
        fn snap(out: &mut Vec<(AccountingState, usize, bool)>, capacity: usize) {
            let (owned, observed) = mem::accounting_comparison();
            assert_eq!(owned, observed);
            let item = (owned, capacity, mem::next_is_raw());
            let _metadata = mem::pause();
            out.push(item);
        }
        fn trace<B: Buffer>(capacity: usize, raw: bool) -> Vec<(AccountingState, usize, bool)> {
            mem::reset_request();
            mem::calibrate();
            let mut out = Vec::new();
            if raw {
                mem::raw_next();
            }
            let mut values = B::new(capacity);
            snap(&mut out, values.capacity());
            values.push(Zval::Long(7));
            snap(&mut out, values.capacity());
            for n in [0, 1, 17, 4096, 129, 8193] {
                let value = Zval::Str(ZStr::from_slice(&[b'x'; 8193][..n]));
                snap(&mut out, values.capacity());
                values.push(value);
                snap(&mut out, values.capacity());
            }
            values.reserve(129);
            snap(&mut out, values.capacity());
            values.reserve_exact(1025);
            snap(&mut out, values.capacity());
            let reference = ZRef::new(Zval::Long(42));
            values.resize(2049, Zval::Ref(reference.clone()));
            snap(&mut out, values.capacity());
            let copy = values.clone();
            snap(&mut out, copy.capacity());
            drop(copy);
            snap(&mut out, values.capacity());
            values.resize(3, Zval::Undef);
            snap(&mut out, values.capacity());
            values.resize(0, Zval::Undef);
            snap(&mut out, values.capacity());
            drop(values);
            drop(reference);
            snap(&mut out, 0);
            out
        }
        for capacity in [0, 1, 3, 17, 129] {
            for raw in [false, true] {
                assert_eq!(
                    trace::<ValueBuffer>(capacity, raw),
                    trace::<Vec<Zval>>(capacity, raw)
                );
            }
        }
    }

    #[cfg(feature = "heap-accounting-shadow")]
    #[test]
    fn undef_initialization_and_magic_pair_match_std_allocation_evaluation_order() {
        fn snap(out: &mut Vec<(mem::AccountingState, bool)>) {
            let (owned, observed) = mem::accounting_comparison();
            assert_eq!(owned, observed);
            let item = (owned, mem::next_is_raw());
            let _metadata = mem::pause();
            out.push(item);
        }
        fn pair(owned: bool, raw: bool) -> Vec<(mem::AccountingState, bool)> {
            mem::reset_request();
            mem::calibrate();
            let name = ZStr::from_slice(b"magic");
            let array = crate::array::ZArray::with_capacity(3);
            let mut out = Vec::new();
            if raw {
                mem::raw_next();
            }
            if owned {
                let mut values = ValueBuffer::with_capacity(2);
                snap(&mut out);
                values.push(Zval::Str(name));
                snap(&mut out);
                let value = Zval::arr(array);
                snap(&mut out);
                values.push(value);
                snap(&mut out);
                drop(values);
            } else {
                let values = vec![
                    {
                        snap(&mut out);
                        Zval::Str(name)
                    },
                    {
                        snap(&mut out);
                        let value = Zval::arr(array);
                        snap(&mut out);
                        value
                    },
                ];
                snap(&mut out);
                drop(values);
            }
            snap(&mut out);
            out
        }
        for raw in [false, true] {
            assert_eq!(pair(true, raw), pair(false, raw));
            for count in [0, 1, 3, 17, 129, 8193] {
                let mut states = Vec::new();
                for owned in [false, true] {
                    mem::reset_request();
                    mem::calibrate();
                    if raw {
                        mem::raw_next();
                    }
                    if owned {
                        let values = ValueBuffer::undef(count);
                        snap(&mut states);
                        drop(values);
                    } else {
                        let values = vec![Zval::Undef; count];
                        snap(&mut states);
                        drop(values);
                    }
                }
                assert_eq!(states[0], states[1]);
            }
        }
    }
}
