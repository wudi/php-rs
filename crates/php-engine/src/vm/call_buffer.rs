//! Frame control payloads with the original inline Vec field size.

#![forbid(unsafe_code)]

use crate::owned_vec::OwnedVec;
use std::cell::{Cell, RefCell};
use std::ops::{Deref, DerefMut};
use std::thread::LocalKey;

const CACHED_DESCRIPTORS: usize = 32;
type Cache<T> = RefCell<Vec<Box<OwnedVec<T>>>>;
thread_local! {
    // Call-specific, empty descriptors only. No PHP payload/capacity or lease
    // can survive here, and no erased type or pointer registry is involved.
    static DESCRIPTORS: Cache<super::Call> = const { RefCell::new(Vec::new()) };
    static INITIALIZED: Cell<bool> = const { Cell::new(false) };
}

fn uncached<T>() -> Box<OwnedVec<T>> {
    let _metadata = crate::mem::pause();
    Box::new(OwnedVec::new())
}
#[inline]
fn cached<T: 'static>(
    cache: &'static LocalKey<Cache<T>>,
    initialized: &'static LocalKey<Cell<bool>>,
) -> Box<OwnedVec<T>> {
    let initialization = initialized.with(|flag| {
        if flag.replace(true) {
            None
        } else {
            Some(crate::mem::pause())
        }
    });
    let descriptor = cache
        .try_with(|cache| {
            cache
                .try_borrow_mut()
                .ok()
                .and_then(|mut cache| cache.pop())
        })
        .ok()
        .flatten();
    drop(initialization);
    match descriptor {
        Some(mut d) => {
            if !crate::mem::accounting_paused() && d.capacity() != 0 {
                *d = OwnedVec::new();
            }
            d
        }
        None => uncached(),
    }
}
#[inline]
fn recycle<T: 'static>(
    cache: &'static LocalKey<Cache<T>>,
    mut descriptor: Option<Box<OwnedVec<T>>>,
) {
    let values = descriptor.as_ref().unwrap();
    assert!(values.is_empty() && (values.capacity() == 0 || crate::mem::accounting_paused()));
    let _ = cache.try_with(|cache| {
        if let Ok(mut cache) = cache.try_borrow_mut()
            && cache.len() < CACHED_DESCRIPTORS
        {
            if cache.len() == cache.capacity() {
                let _metadata = crate::mem::pause();
                cache.reserve(1);
            }
            cache.push(descriptor.take().unwrap());
        }
    });
    // Full, borrowed or destroyed cache: free only the empty metadata box.
}
fn acquire_calls() -> Box<OwnedVec<super::Call>> {
    cached(&DESCRIPTORS, &INITIALIZED)
}
fn release_calls(values: Box<OwnedVec<super::Call>>) {
    recycle(&DESCRIPTORS, Some(values));
}

struct Return<T> {
    values: Option<Box<OwnedVec<T>>>,
    release: fn(Box<OwnedVec<T>>),
}
impl<T> Drop for Return<T> {
    fn drop(&mut self) {
        (self.release)(self.values.take().unwrap());
    }
}

#[repr(C)]
pub struct FrameControlBuffer<T> {
    values: Option<Box<OwnedVec<T>>>,
    // Safe, typed metadata policy callbacks occupy the original Vec's tail.
    acquire: fn() -> Box<OwnedVec<T>>,
    release: fn(Box<OwnedVec<T>>),
}

/// The existing name for the pending-call specialization.
pub type CallBuffer<T> = FrameControlBuffer<T>;

impl<T> FrameControlBuffer<T> {
    pub const fn new() -> Self {
        Self::with_policy(uncached::<T>, drop)
    }
    const fn with_policy(acquire: fn() -> Box<OwnedVec<T>>, release: fn(Box<OwnedVec<T>>)) -> Self {
        Self {
            values: None,
            acquire,
            release,
        }
    }
    fn with_replaced_values(&self, values: OwnedVec<T>) -> Self {
        let mut result = Self::with_policy(self.acquire, self.release);
        result.replace_payload(values);
        result
    }
    pub(crate) fn replace_payload(&mut self, values: OwnedVec<T>) {
        if let Some(descriptor) = &mut self.values {
            **descriptor = values;
        } else if values.capacity() != 0 {
            let mut descriptor = (self.acquire)();
            *descriptor = values;
            self.values = Some(descriptor);
        }
    }

    #[cfg(not(target_os = "wasi"))]
    pub(crate) fn take_payload(&mut self) -> OwnedVec<T> {
        self.values
            .as_deref_mut()
            .map(std::mem::take)
            .unwrap_or_default()
    }

    pub fn capacity(&self) -> usize {
        self.values.as_ref().map_or(0, |values| values.capacity())
    }
    #[inline]
    pub(crate) fn is_allocated(&self) -> bool {
        self.values.is_some()
    }
    #[inline]
    pub(crate) fn take_empty_descriptor(&mut self) -> Option<Box<OwnedVec<T>>> {
        if self.values.as_ref().is_some_and(|v| v.is_empty()) {
            self.values.take()
        } else {
            None
        }
    }
    #[inline]
    pub(crate) fn set_descriptor(&mut self, descriptor: Box<OwnedVec<T>>) {
        debug_assert!(self.values.is_none());
        self.values = Some(descriptor);
    }
    #[inline]
    pub fn push(&mut self, value: T) {
        self.values.get_or_insert_with(self.acquire).push(value);
    }
    #[inline]
    pub fn pop(&mut self) -> Option<T> {
        self.values.as_mut().and_then(|values| values.pop())
    }
    pub fn remove(&mut self, index: usize) -> T {
        self.values
            .as_mut()
            .expect("remove from an empty buffer")
            .remove(index)
    }
    pub fn retain(&mut self, keep: impl FnMut(&T) -> bool) {
        if let Some(values) = self.values.as_mut() {
            values.retain(keep);
        }
    }
    pub fn clear(&mut self) {
        if let Some(values) = self.values.as_mut() {
            values.truncate(0);
        }
    }
}
impl FrameControlBuffer<super::Call> {
    pub const fn pooled() -> Self {
        Self::with_policy(acquire_calls, release_calls)
    }
}
impl<T> FrameControlBuffer<T> {
    #[inline(never)]
    fn drop_non_empty(&mut self, mut descriptor: Box<OwnedVec<T>>) {
        if crate::mem::accounting_paused() && descriptor.capacity() <= 8 {
            descriptor.clear();
            (self.release)(descriptor);
            return;
        }
        let values = std::mem::take(descriptor.as_mut());
        // Empty metadata is recycled only after payload cleanup, even if
        // a child destructor unwinds. No pool borrow spans child drops.
        let _return = Return {
            values: Some(descriptor),
            release: self.release,
        };
        drop(values);
    }
}
impl<T> Drop for FrameControlBuffer<T> {
    #[inline(always)]
    fn drop(&mut self) {
        if let Some(descriptor) = self.values.take() {
            self.drop_non_empty(descriptor);
        }
    }
}
impl<T> Default for FrameControlBuffer<T> {
    fn default() -> Self {
        Self::new()
    }
}
impl<T: Clone> Clone for FrameControlBuffer<T> {
    fn clone(&self) -> Self {
        // Preallocate the exact outer payload before any child clone runs.
        // from_exact_iter ends its first-allocation marker before callbacks.
        self.with_replaced_values(OwnedVec::from_exact_iter(self.iter().cloned()))
    }
}
impl<T> Deref for FrameControlBuffer<T> {
    type Target = [T];
    fn deref(&self) -> &[T] {
        self.values.as_deref().map_or(&[], |values| values)
    }
}
impl<T> DerefMut for FrameControlBuffer<T> {
    fn deref_mut(&mut self) -> &mut [T] {
        self.values.as_deref_mut().map_or(&mut [], |values| values)
    }
}
impl<'a, T> IntoIterator for &'a FrameControlBuffer<T> {
    type Item = &'a T;
    type IntoIter = std::slice::Iter<'a, T>;
    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}
impl<'a, T> IntoIterator for &'a mut FrameControlBuffer<T> {
    type Item = &'a mut T;
    type IntoIter = std::slice::IterMut<'a, T>;
    fn into_iter(self) -> Self::IntoIter {
        self.iter_mut()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn envelope_preserves_the_legacy_vec_field_layout() {
        assert_eq!(
            size_of::<FrameControlBuffer<super::super::Call>>(),
            size_of::<Vec<super::super::Call>>()
        );
        assert_eq!(
            align_of::<FrameControlBuffer<super::super::Call>>(),
            align_of::<Vec<super::super::Call>>()
        );
        assert_eq!(FrameControlBuffer::<u8>::new().capacity(), 0);
    }

    #[test]
    fn retired_control_payload_cannot_debit_a_new_request() {
        let mut calls = FrameControlBuffer::new();
        calls.push(1u64);
        crate::mem::reset_request();
        crate::mem::calibrate();
        let live = crate::mem::usage_now();
        for value in 0..100 {
            calls.push(value);
        }
        calls.clear();
        assert_eq!(crate::mem::usage_now(), live);
        drop(calls);
        assert_eq!(crate::mem::usage_now(), live);
    }

    #[test]
    fn metadata_return_follows_payload_unwind() {
        thread_local! { static RELEASED: Cell<bool> = const { Cell::new(false) }; }
        struct Payload(u64);
        impl Drop for Payload {
            fn drop(&mut self) {
                assert_eq!(self.0, 17);
                assert!(!RELEASED.with(Cell::get));
                let _diagnostics = crate::mem::pause();
                panic!("call payload cleanup");
            }
        }
        fn release(values: Box<OwnedVec<Payload>>) {
            assert!(values.is_empty() && values.capacity() == 0);
            RELEASED.with(|flag| flag.set(true));
            drop(values);
        }
        crate::mem::reset_request();
        crate::mem::calibrate();
        let live = crate::mem::usage_now();
        RELEASED.with(|flag| flag.set(false));
        let mut values = FrameControlBuffer::with_policy(uncached, release);
        values.push(Payload(17));
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop(values)));
        assert!(result.is_err());
        drop(result);
        assert!(RELEASED.with(Cell::get));
        assert_eq!(crate::mem::usage_now(), live);
        #[cfg(feature = "heap-accounting-shadow")]
        {
            let (owned, observed) = crate::mem::accounting_comparison();
            assert_eq!(owned, observed);
        }
    }

    #[cfg(feature = "heap-accounting-shadow")]
    mod shadow {
        use super::*;
        use crate::mem;
        use std::cell::{Cell, RefCell};
        type Event = (mem::AccountingState, usize, bool);
        thread_local! {
            static TRACE: RefCell<Vec<Event>> = const { RefCell::new(Vec::new()) };
            static PANIC_CLONE: Cell<Option<usize>> = const { Cell::new(None) };
        }
        fn snap(capacity: usize) {
            let (owned, observed) = mem::accounting_comparison();
            assert_eq!(owned, observed);
            let item = (owned, capacity, mem::next_is_raw());
            let _metadata = mem::pause();
            TRACE.with(|trace| trace.borrow_mut().push(item));
        }
        // Match Call's physical stride while making child Clone allocation
        // and Drop order independently observable through ordinary std Vecs.
        #[repr(C)]
        struct Probe {
            bytes: Vec<u8>,
            id: usize,
            reserve: [usize; 7],
        }
        impl Clone for Probe {
            fn clone(&self) -> Self {
                snap(usize::MAX);
                let copy = Self {
                    bytes: self.bytes.clone(),
                    id: self.id,
                    reserve: self.reserve,
                };
                snap(usize::MAX);
                if PANIC_CLONE.with(|flag| flag.get() == Some(self.id)) {
                    // Exclude only Rust panic diagnostics, not child cloning
                    // or unwind cleanup (this guard drops before `copy`).
                    let _diagnostics = mem::pause();
                    panic!("call clone probe");
                }
                copy
            }
        }
        impl Drop for Probe {
            fn drop(&mut self) {
                drop(std::mem::take(&mut self.bytes));
                snap(usize::MAX - 1);
            }
        }
        trait Buffer: Default + Clone {
            fn capacity(&self) -> usize;
            fn push(&mut self, value: Probe);
            fn pop(&mut self) -> Option<Probe>;
            fn clear(&mut self);
        }
        impl Buffer for Vec<Probe> {
            fn capacity(&self) -> usize {
                self.capacity()
            }
            fn push(&mut self, value: Probe) {
                self.push(value);
            }
            fn pop(&mut self) -> Option<Probe> {
                self.pop()
            }
            fn clear(&mut self) {
                self.clear();
            }
        }
        impl Buffer for FrameControlBuffer<Probe> {
            fn capacity(&self) -> usize {
                self.capacity()
            }
            fn push(&mut self, value: Probe) {
                self.push(value);
            }
            fn pop(&mut self) -> Option<Probe> {
                self.pop()
            }
            fn clear(&mut self) {
                self.clear();
            }
        }
        thread_local! {
            static PROBE_CACHE: Cache<Probe> = const { RefCell::new(Vec::new()) };
            static PROBE_INITIALIZED: Cell<bool> = const { Cell::new(false) };
        }
        fn acquire_probes() -> Box<OwnedVec<Probe>> {
            cached(&PROBE_CACHE, &PROBE_INITIALIZED)
        }
        fn release_probes(values: Box<OwnedVec<Probe>>) {
            recycle(&PROBE_CACHE, Some(values));
        }
        #[derive(Clone)]
        struct Pooled(FrameControlBuffer<Probe>);
        impl Default for Pooled {
            fn default() -> Self {
                Self(FrameControlBuffer::with_policy(
                    acquire_probes,
                    release_probes,
                ))
            }
        }
        impl Buffer for Pooled {
            fn capacity(&self) -> usize {
                self.0.capacity()
            }
            fn push(&mut self, value: Probe) {
                self.0.push(value);
            }
            fn pop(&mut self) -> Option<Probe> {
                self.0.pop()
            }
            fn clear(&mut self) {
                self.0.clear();
            }
        }
        fn trace<B: Buffer>(raw: bool, excluded: bool, panic: bool, empty: bool) -> Vec<Event> {
            {
                let _metadata = mem::pause();
                TRACE.with(|trace| trace.borrow_mut().clear());
                PANIC_CLONE.with(|flag| flag.set(None));
            }
            mem::reset_request();
            mem::calibrate();
            let mut source = B::default();
            snap(source.capacity());
            {
                let _excluded = excluded.then(mem::pause);
                for id in 0..6 {
                    let value = Probe {
                        bytes: vec![id as u8; 17 + id * 8192],
                        id,
                        reserve: [0; 7],
                    };
                    snap(source.capacity());
                    if raw && id == 0 {
                        mem::raw_next();
                    }
                    source.push(value);
                    snap(source.capacity());
                }
            }
            if empty {
                source.clear();
            }
            snap(source.capacity());
            if raw {
                mem::raw_next();
            }
            PANIC_CLONE.with(|flag| flag.set(panic.then_some(2)));
            let copy = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| source.clone()));
            assert_eq!(copy.is_err(), panic && !empty);
            snap(source.capacity());
            drop(copy);
            snap(source.capacity());
            PANIC_CLONE.with(|flag| flag.set(None));
            // An empty clone leaves the one-shot marker for this allocation.
            let unrelated = vec![0u8; 13];
            snap(source.capacity());
            drop(unrelated);
            snap(source.capacity());
            drop(source.pop());
            snap(source.capacity());
            source.clear();
            snap(source.capacity());
            source.push(Probe {
                bytes: vec![9; 129],
                id: 9,
                reserve: [0; 7],
            });
            snap(source.capacity());
            let moved = std::mem::take(&mut source);
            snap(source.capacity());
            drop(source);
            snap(moved.capacity());
            drop(moved);
            snap(0);
            let _metadata = mem::pause();
            TRACE.with(|trace| std::mem::take(&mut *trace.borrow_mut()))
        }
        #[test]
        fn empty_metadata_cache_is_bounded_and_handles_a_borrowed_pool() {
            let descriptors: Vec<_> = (0..40).map(|_| acquire_probes()).collect();
            for descriptor in descriptors {
                release_probes(descriptor);
            }
            PROBE_CACHE.with(|pool| {
                let pool = pool.borrow_mut();
                assert_eq!(pool.len(), CACHED_DESCRIPTORS);
                assert!(pool.iter().all(|v| v.is_empty() && v.capacity() == 0));
                // A metadata callback must not panic or retain PHP storage
                // merely because this thread's pool is already borrowed.
                let fallback = acquire_probes();
                release_probes(fallback);
                assert_eq!(pool.len(), CACHED_DESCRIPTORS);
            });
        }

        #[test]
        fn allocating_clone_unwind_clear_and_move_match_independent_std_vec() {
            #[cfg(target_pointer_width = "64")]
            assert_eq!(size_of::<Probe>(), size_of::<super::super::super::Call>());
            for raw in [false, true] {
                for excluded in [false, true] {
                    for panic in [false, true] {
                        for empty in [false, true] {
                            assert_eq!(
                                trace::<FrameControlBuffer<Probe>>(raw, excluded, panic, empty),
                                trace::<Vec<Probe>>(raw, excluded, panic, empty)
                            );
                            assert_eq!(
                                trace::<Pooled>(raw, excluded, panic, empty),
                                trace::<Vec<Probe>>(raw, excluded, panic, empty)
                            );
                        }
                    }
                }
            }
        }
    }
}
