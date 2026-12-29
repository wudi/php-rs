//! Single-threaded slab owners with a fixed header and an optional in-place tail.

use std::any::{Any, TypeId};
use std::cell::{Cell, Ref, RefCell};
use std::marker::PhantomData;
use std::mem::ManuallyDrop;
use std::ops::{Deref, DerefMut};
use std::ptr::{self, NonNull};

use super::heap::{
    BIN_SIZES, ChunkHeader, LARGE_BIN, alloc_storage_from, alloc_tail_bytes, free_bytes,
    free_slab_on, release_object_tail, size_to_bin, slab_accounting,
};
use crate::mem::HeapAccounting;
use crate::object::{ObjectState, ZObject};
use crate::owned_vec::OwnedVec;
use crate::zval::Zval;

/// A fixed-size header followed by a separately borrowed, initialized prefix.
/// Weak handles only access the first three fields, even during construction.
#[repr(C)]
struct FlexRcInner<H, T> {
    strong: Cell<usize>,
    weak: Cell<u32>,
    tail_cap: u32,
    header: H,
    _tail: PhantomData<Cell<T>>,
}

#[repr(transparent)]
pub(crate) struct FlexRc<H: 'static, T> {
    ptr: NonNull<FlexRcInner<H, T>>,
    _marker: PhantomData<FlexRcInner<H, T>>,
}

#[repr(transparent)]
pub(crate) struct FlexWeak<H, T> {
    ptr: NonNull<FlexRcInner<H, T>>,
    _marker: PhantomData<FlexRcInner<H, T>>,
}

// Ordinary kernel owners use the same counted prefix with zero capacity.
// This also lets existing weak-map visitors borrow an object owner directly.
pub(crate) type KernelRc<H> = FlexRc<H, crate::zval::Zval>;
pub(crate) type KernelWeak<H> = FlexWeak<H, crate::zval::Zval>;
type RcInner<H> = FlexRcInner<H, crate::zval::Zval>;

#[inline(always)]
const fn tail_offset<H, T>() -> usize {
    size_of::<FlexRcInner<H, T>>().next_multiple_of(align_of::<T>())
}

#[inline(always)]
fn total_bytes<H, T>(cap: u32) -> usize {
    (cap as usize)
        .checked_mul(size_of::<T>())
        .and_then(|bytes| tail_offset::<H, T>().checked_add(bytes))
        .filter(|&bytes| bytes <= isize::MAX as usize - 7)
        .expect("tail allocation too large")
}

#[inline(always)]
unsafe fn free_rc_inner<H, T>(ptr: NonNull<FlexRcInner<H, T>>, header: Option<ChunkHeader>) {
    // SAFETY: capacity remains initialized until the final weak release.
    let cap = unsafe { (*ptr.as_ptr()).tail_cap };
    #[cfg(test)]
    {
        let address = unsafe { ptr::addr_of!((*ptr.as_ptr()).header) };
        crate::mem::SlabObservation::release(address as usize);
    }
    let bytes = total_bytes::<H, T>(cap);
    let bin = size_to_bin(bytes).unwrap_or(LARGE_BIN);
    if let Some(header) = header {
        debug_assert_ne!(bin, LARGE_BIN);
        unsafe { free_slab_on(ptr.cast(), bin, header) };
        return;
    }
    let actual = if bin == LARGE_BIN {
        bytes.next_multiple_of(8)
    } else {
        BIN_SIZES[bin as usize]
    };
    unsafe { free_bytes(ptr.cast(), bin, actual) };
}

/// The pointer comes from the allocation, never from a reference to the
/// header. Only the live prefix is initialized. Cell<T> makes writes invariant.
#[repr(C)]
pub struct TailCell<T> {
    ptr: NonNull<T>,
    len: Cell<u32>,
    borrow: Cell<i32>,
    _invariant: PhantomData<Cell<T>>,
}

pub struct TailRef<'a, T>(&'a TailCell<T>);
pub struct TailRefMut<'a, T>(&'a TailCell<T>);

impl<T> TailCell<T> {
    // A dismantled object with no active views can record that its store
    // slot was removed before final drop. Only ObjectSlots sets this state.
    // A later borrow of the empty table consumes the hint, so final drop
    // simply rechecks the store in that unusual case.
    const UNREGISTERED: i32 = -2;

    #[inline(always)]
    pub fn len(&self) -> usize {
        self.len.get() as usize
    }

    #[inline(always)]
    pub fn is_empty(&self) -> bool {
        self.len.get() == 0
    }

    #[inline(always)]
    pub fn borrow(&self) -> TailRef<'_, T> {
        self.try_borrow().expect("tail already mutably borrowed")
    }

    #[inline(always)]
    pub fn borrow_mut(&self) -> TailRefMut<'_, T> {
        self.try_borrow_mut().expect("tail already borrowed")
    }

    #[inline(always)]
    pub fn try_borrow(&self) -> Result<TailRef<'_, T>, TailBorrowError> {
        let count = self.borrow.get();
        let next = count.wrapping_add(1);
        if next > 0 {
            self.borrow.set(next);
        } else if count == Self::UNREGISTERED {
            self.borrow.set(1);
        } else {
            return Err(TailBorrowError);
        }
        Ok(TailRef(self))
    }

    #[inline(always)]
    pub fn try_borrow_mut(&self) -> Result<TailRefMut<'_, T>, TailBorrowError> {
        if !matches!(self.borrow.get(), 0 | Self::UNREGISTERED) {
            return Err(TailBorrowError);
        }
        self.borrow.set(-1);
        Ok(TailRefMut(self))
    }

    #[inline(always)]
    pub fn get_mut(&mut self) -> &mut [T] {
        // SAFETY: exclusive access to the header excludes all live guards.
        unsafe { std::slice::from_raw_parts_mut(self.ptr.as_ptr(), self.len()) }
    }

    #[inline(always)]
    pub(crate) fn discard_cleared(&mut self) {
        self.len.set(0);
    }

    #[inline]
    pub(crate) fn retire_slots(&mut self) {
        let len = self.len.replace(0) as usize;
        if len != 0 {
            // SAFETY: unpublish before running any destructor. Slice drop
            // glue also releases the remaining suffix on unwind.
            unsafe { ptr::drop_in_place(ptr::slice_from_raw_parts_mut(self.ptr.as_ptr(), len)) };
        }
    }

    pub(crate) fn take_all(&self) -> Vec<T> {
        let mut guard = self.borrow_mut();
        let len = self.len();
        let mut out = Vec::with_capacity(len);
        // SAFETY: exclusive guard, disjoint reserved destination, no
        // unwinding operation between unpublishing and setting Vec length.
        guard.discard_cleared_mut();
        unsafe {
            ptr::copy_nonoverlapping(self.ptr.as_ptr(), out.as_mut_ptr(), len);
            out.set_len(len);
        }
        out
    }

    #[cfg(all(
        not(target_os = "wasi"),
        any(target_arch = "aarch64", target_arch = "x86_64")
    ))]
    pub(crate) fn jit_offsets(&self) -> (usize, usize) {
        let base = ptr::from_ref(self).addr();
        (
            self.borrow.as_ptr().addr() - base,
            self.len.as_ptr().addr() - base,
        )
    }
}

impl TailCell<Zval> {
    /// The collector holds the object alive while releasing its properties.
    /// Publish an empty table first, so even a reentrant typed-source search
    /// can borrow it without seeing any of the retiring owners.
    #[inline]
    pub(crate) fn release_for_gc(&self, before_ref: impl FnMut(usize, &crate::zval::ZRef)) {
        let len = self.len();
        if len == 0 {
            return;
        }
        self.borrow_mut().discard_cleared_mut();
        // SAFETY: the exclusive borrow above ruled out all outstanding views.
        // A tail never grows, so subsequent borrows can only see an empty
        // slice. The held header pins this unpublished prefix until the
        // reset guard has released all its owners, including on unwind.
        let slots = unsafe { std::slice::from_raw_parts_mut(self.ptr.as_ptr(), len) };
        super::vec::reset_slot_owners::<false>(slots, before_ref);
    }
}

#[derive(Debug)]
pub struct TailBorrowError;

impl<T> Drop for TailCell<T> {
    #[inline]
    fn drop(&mut self) {
        self.retire_slots();
    }
}

impl<T> Deref for TailRef<'_, T> {
    type Target = [T];
    #[inline(always)]
    fn deref(&self) -> &[T] {
        // SAFETY: a positive borrow count excludes mutation and retirement.
        unsafe { std::slice::from_raw_parts(self.0.ptr.as_ptr(), self.0.len()) }
    }
}

impl<T> Drop for TailRef<'_, T> {
    #[inline(always)]
    fn drop(&mut self) {
        self.0.borrow.set(self.0.borrow.get() - 1);
    }
}

impl<T> Deref for TailRefMut<'_, T> {
    type Target = [T];
    #[inline(always)]
    fn deref(&self) -> &[T] {
        // SAFETY: only shared reborrows of this exclusive guard can coexist.
        unsafe { std::slice::from_raw_parts(self.0.ptr.as_ptr(), self.0.len()) }
    }
}

impl<T> DerefMut for TailRefMut<'_, T> {
    #[inline(always)]
    fn deref_mut(&mut self) -> &mut [T] {
        // SAFETY: the guard has the sole borrow of the initialized prefix.
        unsafe { std::slice::from_raw_parts_mut(self.0.ptr.as_ptr(), self.0.len()) }
    }
}

impl<T> TailRefMut<'_, T> {
    #[inline(always)]
    pub(crate) fn discard_cleared_mut(&mut self) {
        self.0.len.set(0);
    }
}

impl<T> Drop for TailRefMut<'_, T> {
    #[inline(always)]
    fn drop(&mut self) {
        self.0.borrow.set(0);
    }
}

/// Unpublished tail. Keep the initialized prefix local to the copy loop,
/// independent of the cell's borrow state and eventual published length.
struct TailInitGuard<T> {
    ptr: NonNull<T>,
    init: usize,
}

impl<T> Drop for TailInitGuard<T> {
    fn drop(&mut self) {
        // SAFETY: each write advances init only after transferring ownership.
        unsafe { ptr::drop_in_place(ptr::slice_from_raw_parts_mut(self.ptr.as_ptr(), self.init)) };
    }
}

impl<T> TailInitGuard<T> {
    #[inline(always)]
    fn into_cell(self) -> TailCell<T> {
        let slots = TailCell {
            ptr: self.ptr,
            len: Cell::new(self.init as u32),
            borrow: Cell::new(0),
            _invariant: PhantomData,
        };
        std::mem::forget(self);
        slots
    }
}

/// Owns the initial implicit count until publication or rollback. Only
/// test-only cyclic builders can also export a counted weak during init.
struct TailAllocation<H, T> {
    ptr: NonNull<FlexRcInner<H, T>>,
    epoch: u32,
}

impl<H, T> Drop for TailAllocation<H, T> {
    fn drop(&mut self) {
        // SAFETY: the prefix was initialized at reservation and the implicit
        // count is still held, even if a cyclic builder unwound.
        unsafe {
            let header = (self.epoch != 0).then(|| {
                let cap = (*self.ptr.as_ptr()).tail_cap;
                release_object_tail(self.ptr.cast(), self.epoch, cap as usize * size_of::<T>())
            });
            release_weak(self.ptr, header);
        }
    }
}

/// A nonzero ticket is installed only alongside a pinned object tail.
#[derive(Default)]
pub(crate) struct ObjectTailEpoch(u32);

/// Slots are neither owners nor transferable weak handles. Only ObjectSlots
/// can create one, and callers can borrow, never move or clone, its entries.
/// Cell permits removal even during a shared scan of the handle table.
pub(crate) struct FlexHandleSlot<H, T>(Cell<Option<NonNull<FlexRcInner<H, T>>>>);

impl<H: 'static, T> FlexHandleSlot<H, T> {
    #[inline(always)]
    pub(crate) fn is_empty(&self) -> bool {
        self.0.get().is_none()
    }

    #[inline(always)]
    pub(crate) fn ptr_eq(&self, header: *const H) -> bool {
        // Compare addresses only. Never access the prefix through a pointer
        // derived from a header reference, whose provenance excludes it.
        let offset = std::mem::offset_of!(FlexRcInner<H, T>, header);
        let base = header.wrapping_byte_sub(offset).cast();
        let entry = self.0.get().map_or(ptr::null_mut(), NonNull::as_ptr);
        ptr::eq(entry, base)
    }

    #[inline]
    pub(crate) fn upgrade(&self) -> Option<FlexRc<H, T>> {
        // SAFETY: publication is the last step of finish. The pinned header
        // removes this entry before its implicit count can be released,
        // including on unwind. No callback intervenes between load and retain.
        unsafe { upgrade_live(self.0.get()?) }
    }
}

pub(crate) type ObjectSlot = FlexHandleSlot<ZObject, Zval>;

/// Non-owning identity in a GC entry. The handle is stored beside the enum
/// discriminant so each entry still fits in two words. A detached root can
/// outlive the object, even on unwind. Never dereference this saved address:
/// only the live object table can supply a pointer with valid provenance.
pub(crate) struct RootObjectSlot(*const ZObject);

impl RootObjectSlot {
    #[inline]
    pub(crate) fn new(object: &ZObject) -> Self {
        Self(ptr::from_ref(object))
    }

    #[inline]
    pub(crate) fn as_ptr(&self) -> *const ZObject {
        self.0
    }

    #[inline]
    pub(crate) fn upgrade(&self, slots: &[ObjectSlot], handle: u32) -> Option<KernelRc<ZObject>> {
        let slot = slots.get(handle as usize)?;
        if !slot.ptr_eq(self.0) {
            return None;
        }
        slot.upgrade()
    }
}

/// The only published table belongs to the thread's ObjectState. Structural
/// writes never invoke payload code. A reset can forget every slot at once.
pub(crate) struct ObjectSlots(RefCell<OwnedVec<ObjectSlot>>);

thread_local! {
    // Construct the table only here. Safe callers can never supply a second
    // registry that ZObject::drop would be unable to find.
    pub(crate) static STORE: ObjectState = const {
        ObjectState::new(ObjectSlots(RefCell::new(OwnedVec::new())))
    };
}

impl ObjectSlots {
    #[inline]
    pub(crate) fn borrow(&self) -> Ref<'_, [ObjectSlot]> {
        Ref::map(self.0.borrow(), |v| &v[..])
    }

    pub(crate) fn warm(&self, capacity: usize) {
        let mut slots = self.0.borrow_mut();
        let extra = capacity.saturating_sub(slots.capacity());
        if extra != 0 {
            slots.reserve_exact(extra);
        }
    }

    pub(crate) fn clear(&self) {
        self.0.borrow_mut().clear();
    }

    #[inline]
    pub(crate) fn append_empty(&self) -> u32 {
        let mut slots = self.0.borrow_mut();
        if slots.is_empty() {
            slots.push_retained(FlexHandleSlot(Cell::new(None))); // reserve handle zero
        }
        let handle = u32::try_from(slots.len()).expect("object handle overflow");
        slots.push_retained(FlexHandleSlot(Cell::new(None)));
        handle
    }

    #[inline]
    pub(crate) fn remove(&self, object: &ZObject) -> bool {
        Self::remove_from(&self.borrow(), object)
    }

    /// Public object flags alone cannot prove the raw slot was cleared.
    #[inline]
    pub(crate) fn already_removed(object: &ZObject) -> bool {
        object.props.borrow.get() == TailCell::<Zval>::UNREGISTERED
    }

    #[inline]
    pub(crate) fn remove_early(slots: &[ObjectSlot], object: &ZObject) -> bool {
        if !Self::remove_from(slots, object) {
            return false;
        }
        if object.props.is_empty() && object.props.borrow.get() == 0 {
            object.props.borrow.set(TailCell::<Zval>::UNREGISTERED);
        }
        true
    }

    #[inline]
    fn remove_from(slots: &[ObjectSlot], object: &ZObject) -> bool {
        if let Some(slot) = slots.get(object.handle as usize)
            && slot.ptr_eq(object)
        {
            slot.0.set(None);
            true
        } else {
            false
        }
    }
}

/// Field order retires the prefix before returning the charge and implicit
/// count. No handle can upgrade until finish has written the entire header.
pub(crate) struct TailSlot<H, T> {
    values: TailInitGuard<T>,
    allocation: TailAllocation<H, T>,
}

impl<H, T> TailSlot<H, T> {
    #[inline(always)]
    fn reserve(heap: &HeapAccounting, len: usize, charge: bool) -> Self {
        assert!(align_of::<FlexRcInner<H, T>>() <= 8 && align_of::<T>() <= 8);
        let cap = u32::try_from(len).expect("tail length overflow");
        let bytes = total_bytes::<H, T>(cap);
        let charge_bytes = if charge && len >= 3 {
            bytes - tail_offset::<H, T>()
        } else {
            0
        };
        let (raw, epoch) = unsafe { alloc_tail_bytes(heap, bytes, charge_bytes) };
        let ptr = raw.cast::<FlexRcInner<H, T>>();
        // SAFETY: derive both regions from the original allocation before
        // creating any references. Neither region overlaps the other.
        let tail = if len == 0 {
            NonNull::dangling()
        } else {
            unsafe { raw.add(tail_offset::<H, T>()).cast::<T>() }
        };
        unsafe {
            ptr::addr_of_mut!((*ptr.as_ptr()).strong).write(Cell::new(0));
            ptr::addr_of_mut!((*ptr.as_ptr()).weak).write(Cell::new(1));
            ptr::addr_of_mut!((*ptr.as_ptr()).tail_cap).write(cap);
        }
        let slot = Self {
            values: TailInitGuard { ptr: tail, init: 0 },
            allocation: TailAllocation { ptr, epoch },
        };
        #[cfg(test)]
        {
            let address = unsafe { ptr::addr_of!((*ptr.as_ptr()).header) };
            crate::mem::SlabObservation::new(bytes, false).attach(address as usize);
        }
        slot
    }

    /// # Safety
    /// The builder must confine the cell and charge to the pinned header,
    /// including on unwind. A general safe closure could let the cell escape.
    #[inline(always)]
    unsafe fn publish(self, build: impl FnOnce(TailCell<T>, u32) -> H) -> FlexRc<H, T> {
        let Self { values, allocation } = self;
        let ptr = allocation.ptr;
        let header = build(values.into_cell(), allocation.epoch);
        unsafe {
            ptr::addr_of_mut!((*ptr.as_ptr()).header).write(header);
            (*ptr.as_ptr()).strong.set(1);
        }
        std::mem::forget(allocation);
        FlexRc {
            ptr,
            _marker: PhantomData,
        }
    }
}

#[cfg(test)]
impl<H, T> FlexRc<H, T> {
    /// # Safety
    /// Same cell confinement contract as TailSlot::publish.
    unsafe fn try_new_cyclic_with_tail<E>(
        len: usize,
        mut init: impl FnMut(usize) -> Result<T, E>,
        build_header: impl FnOnce(TailCell<T>, FlexWeak<H, T>) -> H,
    ) -> Result<Self, E> {
        let mut slot = crate::mem::with_heap(|heap| TailSlot::<H, T>::reserve(heap, len, false));
        for i in 0..len {
            let value = init(i)?;
            // SAFETY: i is the next uninitialized slot within capacity.
            unsafe { slot.values.ptr.as_ptr().add(i).write(value) };
            slot.values.init = i + 1;
        }
        drop(init);
        let ptr = slot.allocation.ptr;
        // SAFETY: the reserved prefix owns one implicit count. Only cyclic
        // builders receive a second, independently retainable count.
        unsafe { (*ptr.as_ptr()).weak.set(2) };
        let weak = FlexWeak {
            ptr,
            _marker: PhantomData,
        };
        Ok(unsafe { slot.publish(|props, _| build_header(props, weak)) })
    }

    /// # Safety
    /// Same cell confinement contract as try_new_cyclic_with_tail.
    unsafe fn new_cyclic_with_tail(
        len: usize,
        mut init: impl FnMut(usize) -> T,
        build_header: impl FnOnce(TailCell<T>, FlexWeak<H, T>) -> H,
    ) -> Self {
        let result = unsafe {
            Self::try_new_cyclic_with_tail(
                len,
                move |i| Ok::<_, std::convert::Infallible>(init(i)),
                build_header,
            )
        };
        match result {
            Ok(owner) => owner,
            Err(never) => match never {},
        }
    }
}

pub(crate) type ObjectTailSlot = TailSlot<crate::object::ZObject, crate::zval::Zval>;

impl ObjectTailSlot {
    #[inline(always)]
    pub(crate) fn repeat(heap: &HeapAccounting, len: usize, value: Zval) -> Self {
        assert!(matches!(value, Zval::Undef | Zval::Null));
        let mut slot = Self::reserve(heap, len, true);
        let tail = slot.values.ptr.as_ptr();
        for i in 0..len {
            // SAFETY: these two variants own no resources. The loop cannot
            // unwind and each destination lies within the reserved tail.
            unsafe { tail.add(i).write(ptr::read(&value)) };
        }
        slot.values.init = len;
        slot
    }

    #[inline(always)]
    pub(crate) fn from_slice<S>(
        heap: &HeapAccounting,
        values: &[S],
        copy: impl Fn(&S) -> Zval,
    ) -> Self {
        let mut slot = Self::reserve(heap, values.len(), true);
        let tail = slot.values.ptr.as_ptr();
        for (i, source) in values.iter().enumerate() {
            let value = copy(source);
            // SAFETY: the slice length is the allocation capacity.
            unsafe { tail.add(i).write(value) };
            slot.values.init = i + 1;
        }
        slot
    }

    /// A scalar declaration can still contain counted strings or an owner
    /// installed by reevaluation. Check the current tags as a group before
    /// copying, and retain owners through the usual guarded initializer.
    #[inline]
    pub(crate) fn from_scalar_defaults(heap: &HeapAccounting, values: &[Zval]) -> Self {
        let plain = values.iter().fold(true, |plain, value| {
            plain
                & matches!(
                    value,
                    Zval::Undef | Zval::Null | Zval::Bool(_) | Zval::Long(_) | Zval::Double(_)
                )
        });
        if !plain {
            return Self::from_slice(heap, values, super::vec::clone_default_slot);
        }
        let mut slot = Self::reserve(heap, values.len(), true);
        let tail = slot.values.ptr.as_ptr();
        // SAFETY: the tail is fresh and disjoint, and every value in the slice
        // has a scalar tag that owns no counted resources.
        unsafe { ptr::copy_nonoverlapping(values.as_ptr(), tail, values.len()) };
        slot.values.init = values.len();
        slot
    }

    #[inline(always)]
    pub(crate) fn from_iter(
        heap: &HeapAccounting,
        values: impl ExactSizeIterator<Item = Zval>,
    ) -> Self {
        let len = values.len();
        let mut slot = Self::reserve(heap, len, true);
        let tail = slot.values.ptr.as_ptr();
        // ExactSizeIterator is safe to implement. Bound writes even if an
        // iterator misreports its size, then reject a short prefix once.
        for (i, value) in values.take(len).enumerate() {
            unsafe { tail.add(i).write(value) };
            slot.values.init = i + 1;
        }
        assert_eq!(slot.values.init, len, "short property iterator");
        slot
    }

    #[inline(always)]
    pub(crate) fn finish(
        self,
        build: impl FnOnce() -> ZObject,
        state: Option<&ObjectState>,
    ) -> KernelRc<ZObject> {
        // Run all fallible header construction before publishing any pointer.
        // SAFETY: only this function installs the tail in the pinned header.
        let owner = unsafe {
            self.publish(|props, epoch| {
                let mut header = build();
                header.props = props;
                header.tail_epoch = ObjectTailEpoch(epoch);
                header
            })
        };
        if let Some(state) = state {
            let slots = state.objects();
            let free_head = state.free_head();
            // Try just the newest cached handle inline. The reservation
            // path validates any remaining entries after a stale head.
            let [head, older] = free_head.get();
            if head != 0 {
                let entries = slots.0.borrow();
                free_head.set([older, 0]);
                if let Some(slot) = entries.get(head as usize)
                    && slot.is_empty()
                {
                    // SAFETY: the first owner has not escaped. Neither operation can
                    // unwind. No header reference is used to derive the slot pointer.
                    unsafe { (*owner.ptr.as_ptr()).header.handle = head };
                    slot.0.set(Some(owner.ptr));
                    return owner;
                }
            }
            let handle = state.reserve_handle();
            let entries = slots.0.borrow();
            let slot = &entries[handle as usize];
            debug_assert!(slot.is_empty());
            // SAFETY: the first owner has not escaped. Neither operation can
            // unwind. No header reference is used to derive the slot pointer.
            unsafe { (*owner.ptr.as_ptr()).header.handle = handle };
            slot.0.set(Some(owner.ptr));
        }
        owner
    }
}

impl<T> TailCell<T> {
    pub(crate) fn empty() -> Self {
        Self {
            ptr: NonNull::dangling(),
            len: Cell::new(0),
            borrow: Cell::new(0),
            _invariant: PhantomData,
        }
    }
}

/// Unpublished storage. A large payload can stay in its original owner
/// through allocation and move directly into the reserved slot.
pub(crate) struct RcSlot<T>(NonNull<RcInner<T>>);

impl<T> Drop for RcSlot<T> {
    fn drop(&mut self) {
        // SAFETY: only capacity is initialized and no handles were published.
        unsafe { free_rc_inner(self.0, None) };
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
                tail_cap: 0,
                header: value,
                _tail: PhantomData,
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
        let bytes = total_bytes::<T, crate::zval::Zval>(0);
        let (raw, _bin, _cap) = unsafe { alloc_storage_from::<true>(bytes, heap) };
        let ptr = raw.cast::<RcInner<T>>();
        // Even an unpublished reservation can reach the common deallocator.
        unsafe { ptr::addr_of_mut!((*ptr.as_ptr()).tail_cap).write(0) };
        RcSlot(ptr)
    }

    #[inline(always)]
    pub(crate) fn slab_heap(this: &Self) -> Option<&HeapAccounting> {
        // SAFETY: this strong owner keeps its thread-local allocation live.
        // Capacity selects the same bin as free_rc_inner.
        let bytes = total_bytes::<T, crate::zval::Zval>(this.inner().tail_cap);
        unsafe { slab_accounting(&this.ptr, size_to_bin(bytes).unwrap_or(LARGE_BIN)) }
    }

    #[cfg(test)]
    fn new_cyclic(data_fn: impl FnOnce(KernelWeak<T>) -> T) -> Self {
        // SAFETY: no tail is allocated or exposed to the caller.
        unsafe { Self::new_cyclic_with_tail(0, |_| unreachable!(), |_, weak| data_fn(weak)) }
    }
}

impl<T, U> FlexRc<T, U> {
    #[inline(always)]
    pub(crate) fn as_ptr(this: &Self) -> *const T {
        unsafe { ptr::addr_of!((*this.ptr.as_ptr()).header) }
    }

    #[inline(always)]
    fn inner(&self) -> &FlexRcInner<T, U> {
        unsafe { self.ptr.as_ref() }
    }

    #[inline(always)]
    pub(crate) fn strong_count(this: &Self) -> usize {
        this.inner().strong.get()
    }

    #[inline(always)]
    pub(crate) fn weak_count(this: &Self) -> usize {
        this.inner().weak.get() as usize - 1
    }

    #[inline(always)]
    pub(crate) fn ptr_eq(this: &Self, other: &Self) -> bool {
        this.ptr == other.ptr
    }

    #[inline]
    pub(crate) fn downgrade(this: &Self) -> FlexWeak<T, U> {
        let weak = &this.inner().weak;
        weak.set(weak.get().checked_add(1).expect("weak count overflow"));
        FlexWeak {
            ptr: this.ptr,
            _marker: PhantomData,
        }
    }
}

impl<T: 'static> KernelRc<T> {
    // A registered header must never move or admit an exclusive reference:
    // its slot can upgrade even when the tail is empty and weak_count is 0.
    #[inline(always)]
    fn pinned() -> bool {
        TypeId::of::<T>() == TypeId::of::<ZObject>()
    }

    #[inline(always)]
    pub(crate) fn get_mut(this: &mut Self) -> Option<&mut T> {
        if !Self::pinned()
            && Self::strong_count(this) == 1
            && Self::weak_count(this) == 0
            && this.inner().tail_cap == 0
        {
            Some(unsafe { &mut (*this.ptr.as_ptr()).header })
        } else {
            None
        }
    }

    #[inline]
    pub(crate) fn make_mut(this: &mut Self) -> &mut T
    where
        T: Clone,
    {
        assert!(!Self::pinned(), "registered header cannot move");
        assert_eq!(this.inner().tail_cap, 0, "tail header cannot move");
        if Self::strong_count(this) != 1 {
            let cloned = (**this).clone();
            *this = Self::new_on(cloned, Self::slab_heap(this));
        } else if Self::weak_count(this) != 0 {
            // Unique strong owner with outstanding weak handles: move value
            // into a fresh allocation and retire the old allocation's strong slot.
            let heap = Self::slab_heap(this);
            let fresh = unsafe {
                let value = ptr::read(&(*this.ptr.as_ptr()).header);
                (*this.ptr.as_ptr()).strong.set(0);
                let weak = &(*this.ptr.as_ptr()).weak;
                // Release the implicit weak count held by the strong owners.
                let w = weak.get() - 1;
                weak.set(w);
                debug_assert!(w > 0);
                Self::new_on(value, heap)
            };
            // Replace without running Drop on the old `this` (we already decremented strong).
            let old = std::mem::replace(this, fresh);
            std::mem::forget(old);
        }
        unsafe { &mut (*this.ptr.as_ptr()).header }
    }

    #[inline]
    pub(crate) fn try_unwrap(this: Self) -> Result<T, Self> {
        if Self::pinned() || Self::strong_count(&this) != 1 || this.inner().tail_cap != 0 {
            return Err(this);
        }
        unsafe {
            let ptr = this.ptr;
            std::mem::forget(this);
            let value = ptr::read(&(*ptr.as_ptr()).header);
            (*ptr.as_ptr()).strong.set(0);
            let weak = &(*ptr.as_ptr()).weak;
            let w = weak.get() - 1;
            weak.set(w);
            if w == 0 {
                free_rc_inner(ptr, None);
            }
            Ok(value)
        }
    }
}

// Each read handle owns exactly one strong count. Keep this helper private
// so only the consuming wrappers below can skip a root notification.
#[inline(always)]
fn release_nonfinal_flex_read<T, U>(owner: &FlexRc<T, U>) -> bool {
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
    if release_nonfinal_flex_read(object.rc()) {
        std::mem::forget(object);
    }
}

#[inline]
pub(crate) fn release_reference_read(reference: crate::zval::ZRef) {
    if release_nonfinal_flex_read(&reference.0) {
        std::mem::forget(reference);
    }
}

impl<T, U> Clone for FlexRc<T, U> {
    #[inline(always)]
    fn clone(&self) -> Self {
        #[cfg(feature = "vm-profile")]
        crate::vm_profile::count(|c| &c.rc_clones);
        let inner = self.inner();
        inner.strong.set(
            inner
                .strong
                .get()
                .checked_add(1)
                .expect("strong count overflow"),
        );
        Self {
            ptr: self.ptr,
            _marker: PhantomData,
        }
    }
}

impl<T, U> Deref for FlexRc<T, U> {
    type Target = T;
    #[inline(always)]
    fn deref(&self) -> &T {
        &self.inner().header
    }
}

impl<T, U> Drop for FlexRc<T, U> {
    #[inline(always)]
    fn drop(&mut self) {
        // SAFETY: this is the sole release of this strong owner.
        if let Some(ptr) = unsafe { self.release_strong() } {
            // SAFETY: the implicit weak count protects the final payload.
            unsafe { Self::drop_last(ptr) };
        }
    }
}

/// A payload with a movable accounting ticket. On final release the ticket
/// can use the heap of the still-live Rc slot, even during TLS teardown.
pub(crate) trait SlabCharged: 'static {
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
        if let Some(ptr) = unsafe { self.0.release_strong() } {
            // SAFETY: the implicit weak count protects the final payload.
            unsafe { Self::drop_last(ptr) };
        }
    }
}

impl<T: SlabCharged> ChargedRc<T> {
    #[inline(never)]
    unsafe fn drop_last(ptr: NonNull<RcInner<T>>) {
        let guard = FinalRelease { ptr, header: None };
        // SAFETY: no strong handles remain and the weak guard retains
        // the slot until the payload and its detached charge both retire.
        let value = unsafe { ptr::addr_of_mut!((*guard.ptr.as_ptr()).header) };
        let heap = unsafe {
            slab_accounting(
                &guard.ptr,
                size_to_bin(total_bytes::<T, crate::zval::Zval>(0)).unwrap_or(LARGE_BIN),
            )
        };
        let _charge = heap.map(|heap| unsafe { &mut *value }.take_charge(heap));
        unsafe { ptr::drop_in_place(value) };
    }
}

/// Own the implicit weak through payload destruction, including unwind.
/// Keep the chunk owner local to the finalizer, off the shared release path.
struct FinalRelease<H, T> {
    ptr: NonNull<FlexRcInner<H, T>>,
    header: Option<ChunkHeader>,
}

impl<H, T> Drop for FinalRelease<H, T> {
    #[inline(always)]
    fn drop(&mut self) {
        // SAFETY: the payload has finished dropping. It may itself have
        // released the last external weak, so inspect the count only now.
        unsafe { release_weak(self.ptr, self.header) };
    }
}

impl<T, U> FlexRc<T, U> {
    /// SAFETY: consumes one strong count. The caller must never access
    /// this handle again, including through ordinary drop glue.
    #[inline(always)]
    unsafe fn release_strong(&mut self) -> Option<NonNull<FlexRcInner<T, U>>> {
        #[cfg(feature = "vm-profile")]
        crate::vm_profile::count(|c| &c.rc_drops);
        let inner = self.inner();
        let s = inner.strong.get() - 1;
        inner.strong.set(s);
        // Pass the implicit weak count by value, without spilling the
        // strong handle just to pass its address to the finalizer.
        (s == 0).then_some(self.ptr)
    }

    #[inline(never)]
    unsafe fn drop_last(ptr: NonNull<FlexRcInner<T, U>>) {
        // SAFETY: the strong count is zero. The implicit weak protects the
        // allocation until both the payload and its handle have retired.
        let value = unsafe { ptr::addr_of_mut!((*ptr.as_ptr()).header) };
        // The downcast folds away for every other monomorphization. Only a
        // small object tail can carry a ticket. GC may have detached the
        // live slots, so always charge against the original capacity.
        let header = if let Some(object) =
            (unsafe { &*value } as &dyn Any).downcast_ref::<ZObject>()
            && object.tail_epoch.0 != 0
        {
            let cap = unsafe { (*ptr.as_ptr()).tail_cap };
            Some(unsafe {
                release_object_tail(
                    ptr.cast(),
                    object.tail_epoch.0,
                    cap as usize * size_of::<U>(),
                )
            })
        } else {
            None
        };
        let _guard = FinalRelease { ptr, header };
        unsafe { ptr::drop_in_place(value) };
    }
}

/// SAFETY: ptr retains a live counted prefix. Only a positive strong count
/// permits access to the payload, which may be initializing or dropping.
#[inline]
unsafe fn upgrade_live<H: 'static, T>(ptr: NonNull<FlexRcInner<H, T>>) -> Option<FlexRc<H, T>> {
    let strong = unsafe { &(*ptr.as_ptr()).strong };
    let s = strong.get();
    if s == 0 {
        return None;
    }
    strong.set(s.checked_add(1).expect("strong count overflow"));
    Some(FlexRc {
        ptr,
        _marker: PhantomData,
    })
}

impl<T, U> FlexWeak<T, U> {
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
            unsafe { ptr::addr_of!((*self.ptr.as_ptr()).header) }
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
    pub(crate) fn upgrade(&self) -> Option<FlexRc<T, U>> {
        if self.is_dangling() {
            return None;
        }
        // SAFETY: the weak owner keeps the counts alive even during drop.
        unsafe { upgrade_live(self.ptr) }
    }
}

impl<T, U> Clone for FlexWeak<T, U> {
    #[inline(always)]
    fn clone(&self) -> Self {
        if !self.is_dangling() {
            // SAFETY: the weak count outlives the payload.
            let weak = unsafe { &(*self.ptr.as_ptr()).weak };
            weak.set(weak.get().checked_add(1).expect("weak count overflow"));
        }
        Self {
            ptr: self.ptr,
            _marker: PhantomData,
        }
    }
}

impl<T, U> Drop for FlexWeak<T, U> {
    #[inline]
    fn drop(&mut self) {
        if self.is_dangling() {
            return;
        }
        // SAFETY: this handle owns one weak count.
        unsafe { release_weak(self.ptr, None) };
    }
}

/// SAFETY: consumes one weak count. A cached header must be from this slot.
#[inline(always)]
unsafe fn release_weak<H, T>(ptr: NonNull<FlexRcInner<H, T>>, header: Option<ChunkHeader>) {
    let weak = unsafe { &(*ptr.as_ptr()).weak };
    let remaining = weak.get() - 1;
    if remaining == 0 {
        unsafe { free_rc_inner(ptr, header) };
    } else {
        weak.set(remaining);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::rc::Rc;

    struct TailHeader<T> {
        slots: TailCell<T>,
        weak: FlexWeak<Self, T>,
    }

    fn with_tail<T>(len: usize, init: impl FnMut(usize) -> T) -> FlexRc<TailHeader<T>, T> {
        // SAFETY: TailHeader owns the cell directly until drop.
        unsafe {
            FlexRc::new_cyclic_with_tail(len, init, |slots, weak| {
                assert!(weak.upgrade().is_none());
                assert_eq!(slots.len(), len);
                TailHeader { slots, weak }
            })
        }
    }

    #[test]
    fn flex_counts_tail_address_and_borrow_guards() {
        let owner = with_tail(5, |i| i as u64);
        assert_eq!(size_of_val(&owner), size_of::<usize>());
        assert_eq!(size_of_val(&owner.weak), size_of::<usize>());
        assert_eq!(FlexRc::weak_count(&owner), 1);
        let weak = owner.weak.clone();
        let copy = weak.upgrade().unwrap();
        assert!(FlexRc::ptr_eq(&owner, &copy));
        assert_eq!(weak.strong_count(), 2);
        assert_eq!(FlexRc::weak_count(&owner), 2);
        let first = owner.slots.borrow();
        let second = copy.slots.borrow();
        assert_eq!(
            first.as_ptr().addr(),
            owner.ptr.addr().get() + tail_offset::<TailHeader<u64>, u64>()
        );
        assert_eq!(&*second, &[0, 1, 2, 3, 4]);
        assert!(owner.slots.try_borrow_mut().is_err());
        drop(first);
        assert!(owner.slots.try_borrow_mut().is_err());
        drop(second);
        {
            let mut write = copy.slots.borrow_mut();
            assert!(owner.slots.try_borrow().is_err());
            assert!(owner.slots.try_borrow_mut().is_err());
            write[3] = 42;
        }
        assert_eq!(owner.slots.borrow()[3], 42);
        drop(copy);
        assert_eq!(weak.strong_count(), 1);
        drop(owner);
        assert!(weak.upgrade().is_none());
    }

    #[test]
    fn flex_rejects_counter_overflow_without_changing_live_counts() {
        let owner = with_tail(1, |_| 1);
        owner.slots.borrow.set(i32::MAX);
        assert!(owner.slots.try_borrow().is_err());
        assert_eq!(owner.slots.borrow.replace(0), i32::MAX);
        let count = &owner.inner().weak;
        let live = count.replace(u32::MAX);
        let overflow =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| owner.weak.clone()));
        assert!(overflow.is_err());
        assert_eq!(count.replace(live), u32::MAX);
    }

    #[test]
    fn flex_empty_and_zero_sized_slots() {
        let empty = with_tail(0, |_| 1_u32);
        assert_eq!(empty.slots.ptr, NonNull::dangling());
        assert!(empty.slots.take_all().is_empty());
        let units = with_tail(5, |_| ());
        assert_eq!(units.slots.take_all().len(), 5);
        assert!(units.slots.is_empty());
    }

    struct CountDrop(Rc<Cell<usize>>);
    impl Drop for CountDrop {
        fn drop(&mut self) {
            self.0.set(self.0.get() + 1);
        }
    }

    #[test]
    fn flex_take_all_detaches_owners_before_drop() {
        let drops = Rc::new(Cell::new(0));
        let owner = with_tail(4, |_| CountDrop(drops.clone()));
        let values = owner.slots.take_all();
        assert!(owner.slots.try_borrow_mut().unwrap().is_empty());
        assert!(owner.slots.take_all().is_empty());
        drop(owner);
        assert_eq!(drops.get(), 0);
        drop(values);
        assert_eq!(drops.get(), 4);
    }

    #[test]
    fn gc_release_unpublishes_slots_and_drops_the_suffix_on_unwind() {
        use crate::zval::{ZRef, ZStr};
        let _request = crate::RequestGuard::begin();
        let reference = ZRef::new(Zval::Long(42));
        let text = ZStr::from_slice(b"shared");
        let owner = with_tail(5, |i| match i {
            0 => Zval::Undef,
            2 => Zval::Ref(reference.clone()),
            _ => Zval::Str(text.clone()),
        });
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            owner.slots.release_for_gc(|index, value| {
                assert_eq!(index, 2);
                assert!(ZRef::ptr_eq(value, &reference));
                assert_eq!(text.rc_count(), 3);
                assert!(owner.slots.borrow_mut().is_empty());
                std::panic::resume_unwind(Box::new(index));
            });
        }));
        assert_eq!(result.unwrap_err().downcast_ref::<usize>(), Some(&2));
        assert_eq!(reference.refcount(), 1);
        assert_eq!(text.rc_count(), 1);
        owner.slots.release_for_gc(|_, _| unreachable!());
    }

    #[test]
    fn flex_retirement_is_idempotent_and_precedes_weak_release() {
        struct Header(TailCell<CountDrop>);
        impl Drop for Header {
            fn drop(&mut self) {
                assert_eq!(self.0.get_mut().len(), 3);
                self.0.retire_slots();
                self.0.retire_slots();
                assert!(self.0.is_empty());
            }
        }
        let drops = Rc::new(Cell::new(0));
        // SAFETY: Header only retires the cell in place.
        let owner = unsafe {
            FlexRc::<Header, _>::new_cyclic_with_tail(
                3,
                |_| CountDrop(drops.clone()),
                |slots, _| Header(slots),
            )
        };
        let weak = FlexRc::downgrade(&owner);
        drop(owner);
        assert!(weak.upgrade().is_none());
        assert_eq!(drops.get(), 3);
        drop(weak);
        assert_eq!(drops.get(), 3);
    }

    #[test]
    fn flex_init_error_and_panic_drop_only_the_initialized_prefix() {
        let drops = Rc::new(Cell::new(0));
        crate::mem::calibrate();
        let before = crate::mem::usage_now();
        // SAFETY: neither failure path publishes the cell.
        let result = unsafe {
            FlexRc::<TailHeader<CountDrop>, _>::try_new_cyclic_with_tail(
                7,
                |i| {
                    if i == 3 {
                        Err(i)
                    } else {
                        Ok(CountDrop(drops.clone()))
                    }
                },
                |_, _| unreachable!(),
            )
        };
        assert!(matches!(result, Err(3)));
        assert_eq!(drops.get(), 3);
        assert_eq!(crate::mem::usage_now(), before);
        let failed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            with_tail(7, |i| {
                assert_ne!(i, 4);
                CountDrop(drops.clone())
            });
        }));
        assert!(failed.is_err());
        assert_eq!(drops.get(), 7);
    }

    #[test]
    fn object_tail_unwind_releases_copied_owners_and_charge() {
        use crate::zval::{ZStr, Zval};
        use std::panic::{AssertUnwindSafe, catch_unwind};

        let _request = crate::RequestGuard::begin();
        let text = ZStr::from_slice(b"owned property");
        crate::mem::calibrate();
        let before = crate::mem::usage_now();
        // Bypass the test harness panic hook, whose captured diagnostics
        // would otherwise be counted as live allocations after the unwind.
        let fail = || std::panic::resume_unwind(Box::new(()));
        for fail_at in [2, 4] {
            let failed = catch_unwind(AssertUnwindSafe(|| {
                let slot = crate::mem::with_heap(|heap| {
                    ObjectTailSlot::from_slice(heap, &[0, 1, 2, 3], |&i| {
                        if i == fail_at {
                            fail();
                        }
                        Zval::Str(text.clone())
                    })
                });
                slot.finish(fail, None);
            }));
            assert!(failed.is_err());
            drop(failed);
            assert_eq!(text.rc_count(), 1);
            assert_eq!(crate::mem::usage_now(), before);
        }
    }

    #[test]
    fn flex_header_unwind_retires_slots_and_leaves_published_weak_inert() {
        let drops = Rc::new(Cell::new(0));
        let mut published = None;
        let failed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            // SAFETY: the unwinding builder only publishes a weak handle.
            unsafe {
                FlexRc::<TailHeader<CountDrop>, _>::new_cyclic_with_tail(
                    4,
                    |_| CountDrop(drops.clone()),
                    |slots, weak| {
                        assert_eq!(slots.borrow().len(), 4);
                        published = Some(weak);
                        panic!("header initialization failed")
                    },
                );
            }
        }));
        assert!(failed.is_err());
        assert_eq!(drops.get(), 4);
        let weak = published.unwrap();
        assert!(weak.upgrade().is_none());
        // SAFETY: the escaped weak still owns the counted prefix.
        assert_eq!(unsafe { (*weak.ptr.as_ptr()).weak.get() }, 1);
    }

    #[test]
    fn flex_slab_observation_lasts_through_last_weak_even_after_take() {
        crate::mem::calibrate();
        for count in [0, 1, 5, 27, 4096] {
            let before = crate::mem::usage_now();
            let owner = with_tail(count, |i| i as u64);
            let observed = crate::mem::usage_now();
            assert!(
                observed > before,
                "count={count}, before={before}, observed={observed}"
            );
            let weak = FlexRc::downgrade(&owner);
            drop(owner.slots.take_all());
            drop(owner);
            assert_eq!(crate::mem::usage_now(), observed);
            drop(weak);
            assert_eq!(crate::mem::usage_now(), before);
        }
    }

    #[test]
    fn root_slots_upgrade_only_through_live_object_handles() {
        use crate::object::{Extra, ZObj};
        let _request = crate::RequestGuard::begin();
        let ce = crate::class::ClassEntry::shared(crate::class::ClassEntry::placeholder(
            0,
            "root".into(),
        ));
        assert!(!std::mem::needs_drop::<RootObjectSlot>());
        assert_eq!(size_of::<RootObjectSlot>(), size_of::<usize>());
        let object = ZObj::new_empty(ce.clone(), Extra::None);
        let handle = object.handle();
        let slot = RootObjectSlot::new(&object);
        let upgrade = || STORE.with(|state| slot.upgrade(&state.objects().borrow(), handle));
        let hold = upgrade().unwrap();
        assert!(FlexRc::ptr_eq(&hold, object.rc()));
        assert_eq!((object.refcount(), FlexRc::weak_count(&hold)), (2, 0));
        drop(hold);
        // Keep the original slab reserved to test a different address at
        // exactly the same handle. Graph marks separately cover slab reuse.
        let weak = object.downgrade();
        drop(object);
        assert!(upgrade().is_none());
        let replacement = ZObj::new_empty(ce, Extra::None);
        assert_eq!(replacement.handle(), handle);
        assert!(upgrade().is_none());
        drop(weak);
        assert!(upgrade().is_none());
        assert_eq!(replacement.refcount(), 1);
    }

    #[test]
    fn failed_header_builder_leaves_cached_handle_available() {
        use crate::object::{Extra, ZObj, object_by_handle};

        let _request = crate::RequestGuard::begin();
        let ce = crate::class::ClassEntry::shared(crate::class::ClassEntry::placeholder(
            0,
            "slot".into(),
        ));
        let original = ZObj::new_empty(ce.clone(), Extra::None);
        let handle = original.handle();
        drop(original);
        let result = std::panic::catch_unwind(|| {
            STORE.with(|state| {
                ObjectTailSlot::repeat(state.heap(), 2, Zval::Null)
                    .finish(|| panic!("header construction failed"), Some(state))
            })
        });
        assert!(result.is_err());
        assert!(object_by_handle(handle).is_none());
        let next = ZObj::new_empty(ce, Extra::None);
        assert_eq!(next.handle(), handle);
        assert!(ZObj::ptr_eq(&next, &object_by_handle(handle).unwrap()));
    }

    #[test]
    fn registered_empty_headers_are_pinned_without_counted_weak_owners() {
        use crate::object::{Extra, ZObj, object_by_handle};
        let _request = crate::RequestGuard::begin();
        let ce = crate::class::ClassEntry::shared(crate::class::ClassEntry::placeholder(
            0,
            "pinned".into(),
        ));
        let object = ZObj::new_empty(ce, Extra::None);
        let handle = object.handle();
        let mut owner = object.rc().clone();
        object.drop_borrow();
        assert_eq!(owner.inner().strong.get(), 1);
        assert_eq!(owner.inner().weak.get(), 1);
        assert!(KernelRc::get_mut(&mut owner).is_none());
        let owner = KernelRc::try_unwrap(owner)
            .err()
            .expect("registered header");
        let lookup = object_by_handle(handle).unwrap();
        assert!(FlexRc::ptr_eq(&owner, lookup.rc()));
        lookup.drop_borrow();
        drop(owner);
        assert!(object_by_handle(handle).is_none());
    }

    #[cfg(target_pointer_width = "64")]
    #[test]
    fn object_slots_share_the_counted_slab_across_bins() {
        use crate::object::{Extra, ZObj, ZObject};
        use crate::zval::Zval;
        let _request = crate::RequestGuard::begin();
        let ce = crate::class::ClassEntry::shared(crate::class::ClassEntry::placeholder(
            0,
            "layout".into(),
        ));
        assert_eq!(std::mem::offset_of!(FlexRcInner<ZObject,Zval>, strong), 0);
        assert_eq!(std::mem::offset_of!(FlexRcInner<ZObject,Zval>, weak), 8);
        assert_eq!(std::mem::offset_of!(FlexRcInner<ZObject,Zval>, header), 16);
        assert_eq!(std::mem::offset_of!(ZObject, ce), 0);
        assert_eq!(std::mem::offset_of!(ZObject, flags), 8);
        assert_eq!(std::mem::offset_of!(ZObject, gc_idx), 12);
        assert_eq!(std::mem::offset_of!(ZObject, handle), 16);
        assert_eq!(std::mem::offset_of!(ZObject, props), 24);
        assert_eq!(std::mem::offset_of!(ZObject, dyn_props), 40);
        assert_eq!(size_of::<ObjectSlot>(), size_of::<usize>());
        assert!(!std::mem::needs_drop::<ObjectSlot>());
        for (count, bin_bytes) in [
            (0, 128),
            (1, 160),
            (2, 160),
            (3, 192),
            (4, 192),
            (7, 256),
            (8, 256),
            (9, 320),
            (10, 320),
            (14, 384),
            (27, 640),
        ] {
            let obj = ZObj::new_exact_iter(
                ce.clone(),
                (0..count).map(|i| Zval::Long(i as i64)),
                Extra::None,
            );
            let inner = obj.rc().inner();
            assert_eq!(inner.tail_cap as usize, count);
            let bytes = total_bytes::<ZObject, Zval>(inner.tail_cap);
            assert_eq!(BIN_SIZES[size_to_bin(bytes).unwrap() as usize], bin_bytes);
            if count != 0 {
                assert_eq!(
                    obj.props.borrow().as_ptr().addr(),
                    obj.rc().ptr.addr().get() + 128
                );
            }
        }
    }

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
