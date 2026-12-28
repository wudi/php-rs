//! Single-threaded reference-counted pointer backed by [`crate::kernel::heap`]
//! size-classed slabs (`KernelRc<T>` / `KernelWeak<T>`).

use std::cell::Cell;
use std::marker::PhantomData;
use std::mem::ManuallyDrop;
use std::ops::{Deref, DerefMut};
use std::ptr::{self, NonNull};

use super::heap::{
    BIN_SIZES, LARGE_BIN, alloc_bytes, alloc_storage_from, free_bytes, size_to_bin, slab_accounting,
};
use crate::mem::HeapAccounting;

#[repr(C)]
struct RcInner<T> {
    strong: Cell<usize>,
    /// Number of `KernelWeak` handles plus 1 implicit weak count while `strong > 0`.
    weak: Cell<usize>,
    value: T,
}

#[inline(always)]
fn rc_bin<T>() -> u8 {
    debug_assert!(align_of::<RcInner<T>>() <= 8);
    size_to_bin(size_of::<RcInner<T>>()).unwrap_or(LARGE_BIN)
}

#[inline(always)]
unsafe fn free_rc_inner<T>(ptr: NonNull<RcInner<T>>) {
    #[cfg(test)]
    {
        // SAFETY: the payload address is used only as an identity. The
        // implicit weak count kept this allocation alive through destruction.
        let address = unsafe { ptr::addr_of!((*ptr.as_ptr()).value) };
        crate::mem::SlabObservation::release(address as usize);
    }
    let bin = rc_bin::<T>();
    let actual = if bin == LARGE_BIN {
        size_of::<RcInner<T>>().next_multiple_of(8)
    } else {
        BIN_SIZES[bin as usize]
    };
    unsafe {
        free_bytes(ptr.cast::<u8>(), bin, actual);
    }
}

pub(crate) struct KernelRc<T> {
    ptr: NonNull<RcInner<T>>,
    _marker: PhantomData<RcInner<T>>,
}

pub(crate) struct KernelWeak<T> {
    ptr: NonNull<RcInner<T>>,
    _marker: PhantomData<RcInner<T>>,
}

/// Unpublished storage. A large payload can stay in its original owner
/// through allocation and move directly into the reserved slot.
pub(crate) struct RcSlot<T>(NonNull<RcInner<T>>);

impl<T> Drop for RcSlot<T> {
    fn drop(&mut self) {
        // SAFETY: the slot has no initialized fields or published handles.
        unsafe { free_rc_inner(self.0) };
    }
}

impl<T> RcSlot<T> {
    #[inline(always)]
    pub(crate) fn write(self, value: T) -> KernelRc<T> {
        let ptr = self.0;
        // SAFETY: reserve_on acquired aligned storage for one RcInner<T>.
        // Transfer it to the first strong owner after initializing all fields.
        unsafe {
            ptr.as_ptr().write(RcInner {
                strong: Cell::new(1),
                weak: Cell::new(1),
                value,
            });
        }
        std::mem::forget(self);
        KernelRc {
            ptr,
            _marker: PhantomData,
        }
    }
}

impl<T> KernelRc<T> {
    #[inline]
    pub(crate) fn new(value: T) -> Self {
        Self::new_on(value, None)
    }

    /// Reuse the allocator that charged the payload, or the source slab
    /// when separating an existing owner. Always acquire fresh storage.
    #[inline(always)]
    pub(crate) fn new_on(value: T, heap: Option<&HeapAccounting>) -> Self {
        Self::reserve_on(heap).write(value)
    }

    #[inline(always)]
    pub(crate) fn reserve_on(heap: Option<&HeapAccounting>) -> RcSlot<T> {
        assert!(
            align_of::<RcInner<T>>() <= 8,
            "KernelRc requires align <= 8"
        );
        let bytes = size_of::<RcInner<T>>();
        let (raw, _bin, _cap) = unsafe { alloc_storage_from::<true>(bytes, heap) };
        RcSlot(raw.cast())
    }

    #[inline(always)]
    pub(crate) fn slab_heap(this: &Self) -> Option<&HeapAccounting> {
        // SAFETY: this strong owner keeps its thread-local allocation live.
        // The same type-derived bin selects the deallocator in free_rc_inner.
        unsafe { slab_accounting(&this.ptr, rc_bin::<T>()) }
    }

    // Construct the payload in the allocation without passing a large
    // captured property table across a separate closure call boundary.
    #[inline(always)]
    pub(crate) fn new_cyclic<F>(data_fn: F) -> Self
    where
        F: FnOnce(KernelWeak<T>) -> T,
    {
        assert!(
            align_of::<RcInner<T>>() <= 8,
            "KernelRc requires align <= 8"
        );
        let bytes = size_of::<RcInner<T>>();
        let (raw, _bin, _cap) = unsafe { alloc_bytes(bytes) };
        let ptr = raw.cast::<RcInner<T>>();
        // Initialize the store's weak count together with the implicit
        // one. Neither handle can upgrade before the payload is published.
        unsafe {
            ptr::addr_of_mut!((*ptr.as_ptr()).strong).write(Cell::new(0));
            ptr::addr_of_mut!((*ptr.as_ptr()).weak).write(Cell::new(2));
        }
        // The guard releases the implicit count if initialization unwinds,
        // even if the initializer already stored the registration handle.
        let init_weak = KernelWeak {
            ptr,
            _marker: PhantomData,
        };
        let registration = KernelWeak {
            ptr,
            _marker: PhantomData,
        };
        // Cyclic object allocations have no separate payload ticket. The
        // test allocator observes their full physical weak-header lifetime.
        #[cfg(test)]
        crate::mem::SlabObservation::new(bytes, false).attach(init_weak.as_ptr() as usize);
        let value = data_fn(registration);
        unsafe {
            ptr::addr_of_mut!((*ptr.as_ptr()).value).write(value);
            ptr.as_ref().strong.set(1);
        }
        // Transfer the implicit weak count from `init_weak` to the new `KernelRc`.
        std::mem::forget(init_weak);
        Self {
            ptr,
            _marker: PhantomData,
        }
    }

    #[inline(always)]
    pub(crate) fn as_ptr(this: &Self) -> *const T {
        unsafe { ptr::addr_of!((*this.ptr.as_ptr()).value) }
    }

    #[inline(always)]
    fn inner(&self) -> &RcInner<T> {
        unsafe { self.ptr.as_ref() }
    }

    #[inline(always)]
    pub(crate) fn strong_count(this: &Self) -> usize {
        this.inner().strong.get()
    }

    #[inline(always)]
    pub(crate) fn weak_count(this: &Self) -> usize {
        this.inner().weak.get() - 1
    }

    #[inline(always)]
    pub(crate) fn ptr_eq(this: &Self, other: &Self) -> bool {
        this.ptr == other.ptr
    }

    #[inline(always)]
    pub(crate) fn get_mut(this: &mut Self) -> Option<&mut T> {
        if Self::strong_count(this) == 1 && Self::weak_count(this) == 0 {
            Some(unsafe { &mut (*this.ptr.as_ptr()).value })
        } else {
            None
        }
    }

    #[inline]
    pub(crate) fn make_mut(this: &mut Self) -> &mut T
    where
        T: Clone,
    {
        if Self::strong_count(this) != 1 {
            let cloned = (**this).clone();
            *this = Self::new_on(cloned, Self::slab_heap(this));
        } else if Self::weak_count(this) != 0 {
            // Unique strong owner with outstanding weak handles: move value
            // into a fresh allocation and retire the old allocation's strong slot.
            let heap = Self::slab_heap(this);
            let fresh = unsafe {
                let value = ptr::read(&(*this.ptr.as_ptr()).value);
                let inner = this.inner();
                inner.strong.set(0);
                // Release the implicit weak count held by the strong owners.
                let w = inner.weak.get() - 1;
                inner.weak.set(w);
                debug_assert!(w > 0);
                Self::new_on(value, heap)
            };
            // Replace without running Drop on the old `this` (we already decremented strong).
            let old = std::mem::replace(this, fresh);
            std::mem::forget(old);
        }
        unsafe { &mut (*this.ptr.as_ptr()).value }
    }

    #[inline]
    pub(crate) fn downgrade(this: &Self) -> KernelWeak<T> {
        let inner = this.inner();
        let w = inner.weak.get();
        inner.weak.set(w + 1);
        KernelWeak {
            ptr: this.ptr,
            _marker: PhantomData,
        }
    }

    #[inline]
    pub(crate) fn try_unwrap(this: Self) -> Result<T, Self> {
        if Self::strong_count(&this) != 1 {
            return Err(this);
        }
        unsafe {
            let ptr = this.ptr;
            std::mem::forget(this);
            let value = ptr::read(&(*ptr.as_ptr()).value);
            let inner = ptr.as_ref();
            inner.strong.set(0);
            let w = inner.weak.get() - 1;
            inner.weak.set(w);
            if w == 0 {
                free_rc_inner(ptr);
            }
            Ok(value)
        }
    }
}

// Each read handle owns exactly one strong count. Keep this helper private
// so only the consuming wrappers below can skip a root notification.
#[inline(always)]
fn release_nonfinal_read<T>(owner: &KernelRc<T>) -> bool {
    let strong = &owner.inner().strong;
    let count = strong.get();
    if count == 1 {
        return false;
    }
    #[cfg(feature = "vm-profile")]
    crate::vm_profile::count(|c| &c.rc_drops);
    strong.set(count - 1);
    true
}

#[inline]
pub(crate) fn release_object_read(object: crate::object::ZObj) {
    if release_nonfinal_read(object.rc()) {
        std::mem::forget(object);
    }
}

#[inline]
pub(crate) fn release_reference_read(reference: crate::zval::ZRef) {
    if release_nonfinal_read(&reference.0) {
        std::mem::forget(reference);
    }
}

impl<T> Clone for KernelRc<T> {
    #[inline(always)]
    fn clone(&self) -> Self {
        #[cfg(feature = "vm-profile")]
        crate::vm_profile::count(|c| &c.rc_clones);
        let inner = self.inner();
        inner.strong.set(inner.strong.get() + 1);
        Self {
            ptr: self.ptr,
            _marker: PhantomData,
        }
    }
}

impl<T> Deref for KernelRc<T> {
    type Target = T;
    #[inline(always)]
    fn deref(&self) -> &T {
        &self.inner().value
    }
}

impl<T> Drop for KernelRc<T> {
    #[inline(always)]
    fn drop(&mut self) {
        // SAFETY: this is the sole release of this strong owner.
        if let Some(guard) = unsafe { self.release_strong() } {
            // SAFETY: the implicit weak count protects the final payload.
            unsafe { Self::drop_last(guard) };
        }
    }
}

/// A payload with a movable accounting ticket. On final release the ticket
/// can use the heap of the still-live Rc slot, even during TLS teardown.
pub(crate) trait SlabCharged {
    fn take_charge<'a>(&mut self, heap: &'a HeapAccounting) -> impl Drop + 'a;
}

/// Select the slab-aware finalizer without adding a field to the Rc slot
/// or changing the lifetime of weak handles.
#[repr(transparent)]
#[derive(Clone)]
pub(crate) struct ChargedRc<T: SlabCharged>(ManuallyDrop<KernelRc<T>>);

impl<T: SlabCharged> ChargedRc<T> {
    #[inline]
    pub(crate) fn new(owner: KernelRc<T>) -> Self {
        Self(ManuallyDrop::new(owner))
    }

    #[inline]
    pub(crate) fn into_owner(self) -> KernelRc<T> {
        let mut this = ManuallyDrop::new(self);
        // SAFETY: the wrapper cannot run its finalizer after this transfer.
        unsafe { ManuallyDrop::take(&mut this.0) }
    }
}

impl<T: SlabCharged> Deref for ChargedRc<T> {
    type Target = KernelRc<T>;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl<T: SlabCharged> DerefMut for ChargedRc<T> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl<T: SlabCharged> Drop for ChargedRc<T> {
    #[inline(always)]
    fn drop(&mut self) {
        // SAFETY: ManuallyDrop suppresses the ordinary release.
        if let Some(guard) = unsafe { self.0.release_strong() } {
            // SAFETY: the implicit weak count protects the final payload.
            unsafe { Self::drop_last(guard) };
        }
    }
}

impl<T: SlabCharged> ChargedRc<T> {
    #[inline(never)]
    unsafe fn drop_last(guard: KernelWeak<T>) {
        // SAFETY: no strong handles remain and the weak guard retains
        // the slot until the payload and its detached charge both retire.
        let value = unsafe { ptr::addr_of_mut!((*guard.ptr.as_ptr()).value) };
        let heap = unsafe { slab_accounting(&guard.ptr, rc_bin::<T>()) };
        let _charge = heap.map(|heap| unsafe { &mut *value }.take_charge(heap));
        unsafe { ptr::drop_in_place(value) };
    }
}

impl<T> KernelRc<T> {
    /// SAFETY: consumes one strong count. The caller must never access
    /// this handle again, including through ordinary drop glue.
    #[inline(always)]
    unsafe fn release_strong(&mut self) -> Option<KernelWeak<T>> {
        #[cfg(feature = "vm-profile")]
        crate::vm_profile::count(|c| &c.rc_drops);
        let inner = self.inner();
        let s = inner.strong.get() - 1;
        inner.strong.set(s);
        // Pass the implicit weak count by value, without spilling the
        // strong handle just to pass its address to the finalizer.
        (s == 0).then(|| KernelWeak {
            ptr: self.ptr,
            _marker: PhantomData,
        })
    }

    #[inline(never)]
    unsafe fn drop_last(guard: KernelWeak<T>) {
        // SAFETY: the strong count is zero, so weak handles cannot revive
        // the value. Keep the implicit weak count through unwind.
        unsafe { ptr::drop_in_place(ptr::addr_of_mut!((*guard.ptr.as_ptr()).value)) };
    }
}

impl<T> KernelWeak<T> {
    #[inline(always)]
    pub(crate) const fn new() -> Self {
        Self {
            ptr: NonNull::dangling(),
            _marker: PhantomData,
        }
    }

    #[inline(always)]
    fn is_dangling(&self) -> bool {
        self.ptr == NonNull::dangling()
    }

    #[inline(always)]
    pub(crate) fn as_ptr(&self) -> *const T {
        if self.is_dangling() {
            NonNull::<T>::dangling().as_ptr()
        } else {
            unsafe { ptr::addr_of!((*self.ptr.as_ptr()).value) }
        }
    }

    #[inline(always)]
    pub(crate) fn strong_count(&self) -> usize {
        if self.is_dangling() {
            0
        } else {
            // Only the counts are initialized throughout the weak lifetime.
            unsafe { (*self.ptr.as_ptr()).strong.get() }
        }
    }

    #[inline]
    pub(crate) fn upgrade(&self) -> Option<KernelRc<T>> {
        if self.is_dangling() {
            return None;
        }
        // SAFETY: the weak owner keeps the counts alive even during drop.
        let strong = unsafe { &(*self.ptr.as_ptr()).strong };
        let s = strong.get();
        if s == 0 {
            None
        } else {
            strong.set(s + 1);
            Some(KernelRc {
                ptr: self.ptr,
                _marker: PhantomData,
            })
        }
    }
}

impl<T> Clone for KernelWeak<T> {
    #[inline(always)]
    fn clone(&self) -> Self {
        if !self.is_dangling() {
            // SAFETY: the weak count outlives the payload.
            let weak = unsafe { &(*self.ptr.as_ptr()).weak };
            weak.set(weak.get() + 1);
        }
        Self {
            ptr: self.ptr,
            _marker: PhantomData,
        }
    }
}

impl<T> Drop for KernelWeak<T> {
    #[inline]
    fn drop(&mut self) {
        if self.is_dangling() {
            return;
        }
        unsafe {
            // The payload may be uninitialized or already destroyed.
            let weak = &(*self.ptr.as_ptr()).weak;
            let w = weak.get() - 1;
            if w == 0 {
                // No weak observer remains. The slab may cache this slot
                // without ever reading the old header again.
                free_rc_inner(self.ptr);
            } else {
                weak.set(w);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::rc::Rc;

    #[test]
    fn unused_reservation_returns_the_slot_without_dropping_a_payload() {
        struct Payload(Rc<Cell<usize>>);
        impl Drop for Payload {
            fn drop(&mut self) {
                self.0.set(self.0.get() + 1);
            }
        }
        let drops = Rc::new(Cell::new(0));
        let slot = KernelRc::<Payload>::reserve_on(None);
        let address = slot.0;
        drop(slot);
        let owner = KernelRc::reserve_on(None).write(Payload(drops.clone()));
        assert_eq!(owner.ptr, address);
        assert_eq!(drops.get(), 0);
        drop(owner);
        assert_eq!(drops.get(), 1);
    }

    #[test]
    fn rc_strong_weak_and_make_mut_work() {
        let mut a = KernelRc::new(42u64);
        assert_eq!(*a, 42);
        assert_eq!(KernelRc::strong_count(&a), 1);
        assert_eq!(KernelRc::weak_count(&a), 0);

        let w = KernelRc::downgrade(&a);
        assert_eq!(KernelRc::weak_count(&a), 1);
        assert_eq!(*w.upgrade().unwrap(), 42);

        // make_mut with weak handle disassociates
        *KernelRc::make_mut(&mut a) = 99;
        assert_eq!(*a, 99);
        assert!(w.upgrade().is_none());
        assert_eq!(KernelRc::weak_count(&a), 0);

        let b = a.clone();
        assert_eq!(KernelRc::strong_count(&a), 2);
        *KernelRc::make_mut(&mut a) = 123;
        assert_eq!(*a, 123);
        assert_eq!(*b, 99);

        assert_eq!(KernelRc::try_unwrap(a).ok(), Some(123));
        assert_eq!(KernelRc::try_unwrap(b).ok(), Some(99));
    }

    #[test]
    fn last_release_keeps_only_the_weak_header_during_unwind() {
        struct Owner(KernelWeak<Owner>);
        impl Drop for Owner {
            fn drop(&mut self) {
                assert_eq!(self.0.strong_count(), 0);
                assert!(self.0.upgrade().is_none());
                panic!("owner dropped");
            }
        }
        let value = KernelRc::new_cyclic(Owner);
        let weak = KernelRc::downgrade(&value);
        let copy = value.clone();
        drop(value);
        assert_eq!(weak.strong_count(), 1);
        let error = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop(copy)))
            .expect_err("last owner should unwind");
        assert_eq!(error.downcast_ref::<&str>(), Some(&"owner dropped"));
        assert!(weak.upgrade().is_none());
        // SAFETY: this weak handle still owns the header. The value is gone.
        assert_eq!(unsafe { (*weak.ptr.as_ptr()).weak.get() }, 1);
    }

    #[test]
    fn slab_charge_retires_after_panicking_payload_and_before_last_weak() {
        struct Charge(Rc<Cell<u8>>);
        impl Drop for Charge {
            fn drop(&mut self) {
                self.0.set(self.0.get() + 1);
            }
        }
        struct Payload {
            charge: Option<Charge>,
            retired: Rc<Cell<u8>>,
            weak: KernelWeak<Self>,
        }
        impl SlabCharged for Payload {
            fn take_charge<'a>(&mut self, heap: &'a HeapAccounting) -> impl Drop + 'a {
                crate::mem::with_heap(|current| assert!(ptr::eq(current, heap)));
                self.charge.take().unwrap()
            }
        }
        impl Drop for Payload {
            fn drop(&mut self) {
                assert!(self.charge.is_none());
                assert_eq!(self.retired.get(), 0);
                assert!(self.weak.upgrade().is_none());
                panic!("payload dropped");
            }
        }

        let retired = Rc::new(Cell::new(0));
        let owner = ChargedRc::new(KernelRc::new_cyclic(|weak| Payload {
            charge: Some(Charge(retired.clone())),
            retired: retired.clone(),
            weak,
        }));
        let weak = KernelRc::downgrade(&owner);
        drop(owner.clone());
        assert_eq!(retired.get(), 0);
        let error = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop(owner)))
            .expect_err("payload should unwind");
        assert_eq!(error.downcast_ref::<&str>(), Some(&"payload dropped"));
        assert_eq!(retired.get(), 1);
        assert!(weak.upgrade().is_none());
        drop(weak);
        assert_eq!(retired.get(), 1);
    }

    #[test]
    fn failed_cyclic_init_leaves_published_weak_inert() {
        let mut published = None;
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            KernelRc::<u64>::new_cyclic(|weak| {
                assert!(weak.upgrade().is_none());
                published = Some(weak);
                panic!("initializer failed");
            });
        }));
        assert!(result.is_err());
        let weak = published.unwrap();
        assert!(weak.upgrade().is_none());
        // SAFETY: only the published handle still retains the counts.
        assert_eq!(unsafe { (*weak.ptr.as_ptr()).weak.get() }, 1);
    }

    #[test]
    fn rc_drop_order_with_weak() {
        let drops = Rc::new(Cell::new(0));
        struct D(Rc<Cell<usize>>);
        impl Drop for D {
            fn drop(&mut self) {
                self.0.set(self.0.get() + 1);
            }
        }
        let a = KernelRc::new(D(drops.clone()));
        let w = KernelRc::downgrade(&a);
        assert_eq!(drops.get(), 0);
        drop(a);
        assert_eq!(drops.get(), 1);
        assert!(w.upgrade().is_none());
        drop(w);
    }
}
