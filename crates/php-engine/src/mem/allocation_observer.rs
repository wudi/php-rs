//! Test-only physical allocation measurements for ownership accounting.
//! The allocator charges unowned test allocations to the PHP model. With
//! heap-accounting-shadow it also tracks physical requests independently.

#[cfg(feature = "heap-accounting-shadow")]
use super::heap_shadow;
use super::{note_alloc_kind, note_free_kind, note_reallocation, pause, paused};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

thread_local! {
    /// Test oracle for retained host allocations.
    static UNTRACKED_MEASURE: Cell<Option<isize>> = const { Cell::new(None) };
    /// The next allocation is a raw `emalloc` block.
    static RAW_NEXT: Cell<bool> = const { Cell::new(false) };
    static OWNED_NEXT: Cell<Option<bool>> = const { Cell::new(None) };
    #[cfg(feature = "heap-accounting-shadow")]
    static OBSERVED_REQUEST: Cell<usize> = const { Cell::new(0) };
}

pub(super) fn next_is_raw() -> bool {
    RAW_NEXT.with(Cell::get)
}

pub(crate) struct Observation {
    previous: Option<bool>,
    #[cfg(feature = "heap-accounting-shadow")]
    observed_request: usize,
}

pub(super) fn observe_owner(owned: bool, raw: bool) -> Observation {
    Observation {
        previous: OWNED_NEXT.with(|next| next.replace(owned.then_some(raw))),
        #[cfg(feature = "heap-accounting-shadow")]
        observed_request: OBSERVED_REQUEST.with(|next| next.replace(0)),
    }
}

pub(super) fn observe_header(request: usize) {
    #[cfg(feature = "heap-accounting-shadow")]
    OBSERVED_REQUEST.with(|next| next.set(request));
    #[cfg(not(feature = "heap-accounting-shadow"))]
    let _ = request;
}

pub(super) fn observe_packed_buckets() {
    #[cfg(feature = "heap-accounting-shadow")]
    OBSERVED_REQUEST.with(|next| next.set(PACKED_BUCKET_REQUEST));
}

impl Drop for Observation {
    fn drop(&mut self) {
        OWNED_NEXT.with(|next| next.set(self.previous));
        #[cfg(feature = "heap-accounting-shadow")]
        OBSERVED_REQUEST.with(|next| next.set(self.observed_request));
    }
}

fn allocation_tag() -> usize {
    if paused() {
        return TAG_NONE;
    }
    // The ambient marker lets a test categorize allocations outside an owner.
    let raw = take_raw();
    let owned = OWNED_NEXT.with(|next| next.replace(None));
    let kind = if owned.unwrap_or(raw) {
        TAG_RAW
    } else {
        TAG_STRING
    };
    let tag = if owned.is_some() {
        kind | TAG_OWNED
    } else {
        kind
    };
    #[cfg(feature = "heap-accounting-shadow")]
    let tag = tag | (OBSERVED_REQUEST.with(|next| next.replace(0)) << 3);
    tag
}

/// Charge the next allocation on this thread as a raw `emalloc` block (an
/// output buffer), which carries no string header.
pub(crate) fn raw_next() {
    RAW_NEXT.with(|f| f.set(true));
}

#[inline]
pub(super) fn take_raw() -> bool {
    RAW_NEXT.with(|f| f.replace(false))
}

/// What the word before the payload records: how to charge the block.
const TAG_NONE: usize = 0;
const TAG_STRING: usize = 1;
const TAG_RAW: usize = 2;
/// Its PHP lifetime belongs to an explicit owner, not this Rust allocation.
const TAG_OWNED: usize = 4;
#[cfg(feature = "heap-accounting-shadow")]
const PACKED_BUCKET_REQUEST: usize = 1;

#[cfg(feature = "heap-accounting-shadow")]
fn observed_request(tag: usize, physical: usize) -> usize {
    match tag >> 3 {
        0 => physical,
        // Packed storage contains zvals plus two PHP hash slots.
        PACKED_BUCKET_REQUEST => physical + 8,
        request => request,
    }
}

// Slab headers bypass Counting. Keep their test-only observations by
// address until the physical slot is freed, including after the last
// strong owner or a request reset. A failed construction drops its
// observation without installing an address.
thread_local! {
    static SLAB_HEADERS: std::cell::RefCell<std::collections::BTreeMap<usize, SlabObservation>> =
        const { std::cell::RefCell::new(std::collections::BTreeMap::new()) };
}

pub(crate) struct SlabObservation {
    size: usize,
    raw: bool,
    owned: bool,
}

impl SlabObservation {
    pub(crate) fn new(size: usize, owned: bool) -> Self {
        let size = if paused() || (owned && !cfg!(feature = "heap-accounting-shadow")) {
            0
        } else {
            size
        };
        let raw = size != 0 && next_is_raw();
        if size != 0 {
            if !owned {
                take_raw();
                note_alloc_kind(size, raw, 0);
            }
            #[cfg(feature = "heap-accounting-shadow")]
            heap_shadow::run(|model| model.note_alloc_kind(size, raw, 0.into()));
        }
        Self { size, raw, owned }
    }

    pub(crate) fn attach(self, address: usize) {
        if self.size != 0 {
            let _metadata = pause();
            SLAB_HEADERS.with(|headers| {
                let old = headers.borrow_mut().insert(address, self);
                assert!(old.is_none(), "duplicate live slab header");
            });
        }
    }

    pub(crate) fn release(address: usize) {
        let _metadata = pause();
        let _ = SLAB_HEADERS.try_with(|headers| headers.borrow_mut().remove(&address));
    }
}

impl Drop for SlabObservation {
    fn drop(&mut self) {
        if self.size != 0 {
            if !self.owned {
                note_free_kind(self.size, self.raw, 0);
            }
            #[cfg(feature = "heap-accounting-shadow")]
            heap_shadow::run(|model| model.note_free_kind(self.size, self.raw, 0.into()));
        }
    }
}

/// Measure a newly built, self-contained allocation tree outside the PHP
/// heap. The closure must not free allocations owned before it was called.
/// Temporary allocations cancel out, leaving the retained storage charge.
pub(crate) fn measure_untracked<T>(build: impl FnOnce() -> T) -> (T, usize) {
    struct Restore(Option<isize>);
    impl Drop for Restore {
        fn drop(&mut self) {
            UNTRACKED_MEASURE.with(|m| m.set(self.0));
        }
    }
    let _pause = pause();
    let _restore = Restore(UNTRACKED_MEASURE.with(|m| m.replace(Some(0))));
    let result = build();
    let bytes = UNTRACKED_MEASURE.with(|m| m.get().unwrap_or(0).max(0) as usize);
    (result, bytes)
}

#[inline]
fn measure_untracked_delta(delta: isize) {
    UNTRACKED_MEASURE.with(|m| {
        if let Some(bytes) = m.get() {
            m.set(Some(bytes.saturating_add(delta)));
        }
    });
}

/// Offset from an allocation's base to the pointer handed out: the tracked
/// flag lives in the first word. One alignment unit keeps `l.align()`.
#[inline]
fn header(align: usize) -> usize {
    align.max(16)
}

/// Observe unmigrated allocations; explicit owners account migrated families.
struct Counting;

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        let h = header(l.align());
        let layout = unsafe { Layout::from_size_align_unchecked(l.size().max(1) + h, h) };
        let p = unsafe { System.alloc(layout) };
        if p.is_null() {
            return p;
        }
        let tag = allocation_tag();
        unsafe { (p as *mut usize).write(tag) };
        if tag == TAG_NONE {
            measure_untracked_delta(layout.size() as isize);
        }
        if tag != TAG_NONE && tag & TAG_OWNED == 0 {
            note_alloc_kind(l.size(), tag == TAG_RAW, p as usize + h);
        }
        #[cfg(feature = "heap-accounting-shadow")]
        if tag != TAG_NONE {
            heap_shadow::run(|model| {
                model.note_alloc_kind(
                    observed_request(tag, l.size()),
                    tag & 3 == TAG_RAW,
                    (p as usize + h).into(),
                )
            });
        }
        unsafe { p.add(h) }
    }

    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        let h = header(l.align());
        let layout = unsafe { Layout::from_size_align_unchecked(l.size().max(1) + h, h) };
        let p = unsafe { System.alloc_zeroed(layout) };
        if p.is_null() {
            return p;
        }
        let tag = allocation_tag();
        unsafe { (p as *mut usize).write(tag) };
        if tag == TAG_NONE {
            measure_untracked_delta(layout.size() as isize);
        }
        if tag != TAG_NONE && tag & TAG_OWNED == 0 {
            note_alloc_kind(l.size(), tag == TAG_RAW, p as usize + h);
        }
        #[cfg(feature = "heap-accounting-shadow")]
        if tag != TAG_NONE {
            heap_shadow::run(|model| {
                model.note_alloc_kind(
                    observed_request(tag, l.size()),
                    tag & 3 == TAG_RAW,
                    (p as usize + h).into(),
                )
            });
        }
        unsafe { p.add(h) }
    }

    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        let h = header(l.align());
        let base = unsafe { p.sub(h) };
        let tag = unsafe { (base as *const usize).read() };
        let layout = unsafe { Layout::from_size_align_unchecked(l.size().max(1) + h, h) };
        unsafe { System.dealloc(base, layout) };
        if tag == TAG_NONE {
            measure_untracked_delta(-(layout.size() as isize));
        }
        if tag != TAG_NONE && tag & TAG_OWNED == 0 {
            note_free_kind(l.size(), tag == TAG_RAW, p as usize);
        }
        #[cfg(feature = "heap-accounting-shadow")]
        if tag != TAG_NONE {
            heap_shadow::run(|model| {
                model.note_free_kind(
                    observed_request(tag, l.size()),
                    tag & 3 == TAG_RAW,
                    (p as usize).into(),
                )
            });
        }
    }

    unsafe fn realloc(&self, p: *mut u8, l: Layout, new_size: usize) -> *mut u8 {
        let h = header(l.align());
        let base = unsafe { p.sub(h) };
        let tag = unsafe { (base as *const usize).read() };
        let old = unsafe { Layout::from_size_align_unchecked(l.size().max(1) + h, h) };
        let layout = unsafe { Layout::from_size_align_unchecked(new_size.max(1) + h, h) };
        let q = unsafe { System.alloc(layout) };
        if q.is_null() {
            return q;
        }
        unsafe { std::ptr::copy_nonoverlapping(p, q.add(h), l.size().min(new_size)) };
        unsafe { System.dealloc(base, old) };
        if tag != TAG_NONE && tag & TAG_OWNED == 0 {
            note_reallocation(
                p as usize,
                l.size(),
                q as usize + h,
                new_size,
                tag == TAG_RAW,
            );
        }
        #[cfg(feature = "heap-accounting-shadow")]
        if tag != TAG_NONE {
            heap_shadow::run(|model| {
                model.note_reallocation(
                    (p as usize).into(),
                    observed_request(tag, l.size()),
                    (q as usize + h).into(),
                    observed_request(tag, new_size),
                    tag & 3 == TAG_RAW,
                )
            });
        }
        if tag == TAG_NONE {
            measure_untracked_delta(layout.size() as isize - old.size() as isize);
        }
        unsafe { (q as *mut usize).write(tag) };
        unsafe { q.add(h) }
    }
}

#[global_allocator]
static ALLOC: Counting = Counting;

mod tests {
    use super::*;

    #[test]
    fn untracked_measure_counts_retained_allocations_not_temporaries() {
        let (retained, bytes) = measure_untracked(|| {
            let mut temporary = vec![0u8; 8192];
            temporary.resize(16384, 1);
            std::hint::black_box(&temporary);
            let retained = vec![1u8; 64];
            // Capacity alone can be constant-folded without allocating the buffer.
            std::hint::black_box(&retained);
            drop(temporary);
            retained
        });
        assert_eq!(bytes, retained.capacity() + header(1));
        assert!(UNTRACKED_MEASURE.with(|m| m.get().is_none()));
        drop(retained);
    }
}
