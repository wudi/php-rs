//! Possible roots, free slots and deferred overflow across collections.

use super::{
    GC_FLAG_ACTIVE, GC_FLAG_COLLECTING, GC_FLAG_ENABLED, GC_FLAG_PENDING, GC_FLAG_SUPPRESS,
    GC_FLAGS, OVERFLOW, THRESHOLD_DEFAULT, get_flag, set_flag,
};
use crate::array::ArrayHandle;
use crate::kernel::rc::{FlexRc, KernelRc, KernelWeak, RootObjectSlot};
use crate::object::{ZObj, ZObject, oflags, try_with_roots, with_root_slots, with_roots};
use crate::zval::{Reference, ZRef, Zval};
use std::cell::{Cell, RefCell};

/// An object unlinks its slot on final release. Retain only its handle
/// and address for validation against the store. References have no store
/// and still need a counted weak. Holes form a LIFO list until compaction.
pub(super) enum Root {
    Obj(u32, RootObjectSlot),
    Ref(KernelWeak<Reference>),
    Unused(usize),
}

impl Root {
    #[inline]
    pub(super) fn object(object: &ZObject) -> Self {
        Self::Obj(object.handle, RootObjectSlot::new(object))
    }
}

pub(crate) struct RootBuffer {
    pub(super) slots: Vec<Root>,
    /// One-based index, like gc_idx. Zero terminates the unused list.
    first_unused: usize,
    unused: usize,
    /// The plain collector can take an object-only buffer without scanning
    /// every live slot and hole once just to rule out reference roots.
    pub(super) references: usize,
    /// Mirror of `GC_FLAGS` so `possible_root` completes in a single TLS lookup.
    pub(super) flags: u8,
    /// Mirror of `THRESHOLD` so `possible_root` completes in a single TLS lookup.
    pub(super) threshold: usize,
}

impl RootBuffer {
    pub(crate) const fn new() -> Self {
        Self {
            slots: Vec::new(),
            first_unused: 0,
            unused: 0,
            references: 0,
            flags: GC_FLAG_ENABLED,
            threshold: THRESHOLD_DEFAULT,
        }
    }

    #[inline]
    pub(crate) fn remove_object(roots: &RefCell<Self>, object: &ZObject) {
        let index = object.gc_idx.replace(0) as usize;
        if index != 0
            && let Ok(mut roots) = roots.try_borrow_mut()
        {
            roots.remove(
                index,
                |root| matches!(root, Root::Obj(_, slot) if std::ptr::eq(slot.as_ptr(), object)),
            );
        }
    }

    pub(super) fn len(&self) -> usize {
        self.slots.len() - self.unused
    }

    #[inline]
    fn append_would_overflow(&self, flags: u8) -> bool {
        self.slots.len() + 1 >= self.threshold
            && self.threshold != 0
            && flags & (GC_FLAG_ACTIVE | GC_FLAG_ENABLED) == GC_FLAG_ENABLED
    }

    /// A true result leaves the release to the overflow handler, which
    /// may acquire another strong owner after this borrow ends.
    #[inline(always)]
    pub(crate) fn buffer_object(&mut self, object: &FlexRc<ZObject, Zval>) -> bool {
        debug_assert_eq!(object.gc_idx.get(), 0);
        if self.flags & (GC_FLAG_COLLECTING | GC_FLAG_SUPPRESS) != 0 {
            return false;
        }
        // Reuse precedes threshold checks. On the append path only consult
        // the collector mode if the new one-based index reaches the limit.
        let index = if self.first_unused != 0 {
            self.reuse(Root::object(object))
        } else {
            if self.append_would_overflow(self.flags) {
                return true;
            }
            self.append(Root::object(object))
        };
        object.gc_idx.set(index);
        false
    }

    #[inline(always)]
    pub(super) fn push(&mut self, root: Root) -> u32 {
        if matches!(root, Root::Ref(_)) {
            self.references += 1;
        }
        if self.first_unused != 0 {
            self.reuse(root)
        } else {
            self.append(root)
        }
    }

    #[inline]
    fn reuse(&mut self, root: Root) -> u32 {
        let head = self.first_unused;
        let slot = &mut self.slots[head - 1];
        // Inspect the link before writing. The vacant variant carries no
        // weak owner, so replacing it needs no displaced root or drop.
        let Root::Unused(next) = *slot else {
            unreachable!("free list must point to an unused root")
        };
        *slot = root;
        self.first_unused = next;
        self.unused -= 1;
        head as u32
    }

    #[inline]
    fn append(&mut self, root: Root) -> u32 {
        if self.slots.len() == self.slots.capacity() {
            self.grow();
        }
        self.slots.push(root);
        self.slots.len() as u32
    }

    #[cold]
    fn grow(&mut self) {
        // Persistent root storage is outside the request heap.
        let _untracked = crate::mem::pause();
        self.slots.reserve(1);
    }

    /// gc_link_unused keeps the high-water mark and reuses holes LIFO.
    #[inline]
    pub(super) fn remove(&mut self, index: usize, matches_owner: impl FnOnce(&Root) -> bool) {
        if let Some(slot) = self.slots.get_mut(index - 1)
            && matches_owner(slot)
        {
            if matches!(slot, Root::Ref(_)) {
                self.references -= 1;
            }
            *slot = Root::Unused(self.first_unused);
            self.first_unused = index;
            self.unused += 1;
        }
    }

    pub(super) fn clear(&mut self) {
        self.slots.clear();
        self.first_unused = 0;
        self.unused = 0;
        self.references = 0;
    }
}

/// A root deferred by `gc_possible_root_when_full`. The handle is the ADDREF
/// that keeps it alive across the collection.
pub(super) enum Overflow {
    Obj(ZObj),
    Ref(ZRef),
}

pub(super) fn push_root(root: Root) -> u32 {
    with_roots(|roots| roots.borrow_mut().push(root))
}

/// Check the threshold and insert under one borrow. Only take the extra
/// strong reference after releasing the buffer borrow on overflow.
#[inline]
fn buffer_possible_root(
    flags: u8,
    index: &Cell<u32>,
    weak: impl FnOnce() -> Root,
    strong: impl FnOnce() -> Overflow,
) {
    let full = try_with_roots(|roots| {
        let mut roots = roots.borrow_mut();
        if roots.first_unused == 0 && roots.append_would_overflow(flags) {
            return true;
        }
        index.set(roots.push(weak()));
        false
    });
    if matches!(full, Ok(true)) && OVERFLOW.try_with(|_| ()).is_ok() {
        defer_overflow(strong());
    }
}

pub(super) fn defer_overflow(item: Overflow) {
    OVERFLOW.with(|q| q.borrow_mut().push(item));
    if !get_flag(GC_FLAG_PENDING) {
        set_flag(GC_FLAG_PENDING, true);
        crate::object::request_safepoint();
    }
}

/// `vm_stack_free_args` frees argument zvals with `zval_ptr_dtor_nogc`,
/// which does not call `gc_check_possible_root`; releasing them in Rust must
/// not register a possible root the reference never had.
#[inline]
pub fn suppress_roots<R>(f: impl FnOnce() -> R) -> R {
    struct Restore(Option<u8>);
    impl Drop for Restore {
        fn drop(&mut self) {
            if let Some(old_bit) = self.0 {
                let _ = GC_FLAGS.try_with(|s| {
                    let cur = s.get();
                    let next = (cur & !GC_FLAG_SUPPRESS) | old_bit;
                    s.set(next);
                    let _ = try_with_roots(|r| {
                        if let Ok(mut r) = r.try_borrow_mut() {
                            r.flags = next;
                        }
                    });
                });
            }
        }
    }
    let old = GC_FLAGS
        .try_with(|s| {
            let cur = s.get();
            let next = cur | GC_FLAG_SUPPRESS;
            s.set(next);
            let _ = try_with_roots(|r| {
                if let Ok(mut r) = r.try_borrow_mut() {
                    r.flags = next;
                }
            });
            cur & GC_FLAG_SUPPRESS
        })
        .ok();
    let _restore = Restore(old);
    f()
}

/// `gc_check_possible_root` for an object whose refcount was decremented.
#[inline(always)]
pub(crate) fn possible_root(o: &FlexRc<ZObject, Zval>) {
    if o.gc_idx.get() != 0 || o.flags.get() & oflags::FREE_CALLED != 0 {
        return;
    }
    buffer_object_root(o);
}

// Keep TLS access behind the eligibility check, even in slot cleanup loops.
#[inline(never)]
fn buffer_object_root(o: &FlexRc<ZObject, Zval>) {
    let full = try_with_roots(|roots| roots.borrow_mut().buffer_object(o));
    if matches!(full, Ok(true)) {
        defer_object_root(o);
    }
}

// Keep the overflow queue's TLS lookup out of ordinary object releases.
#[cold]
pub(crate) fn defer_object_root(o: &FlexRc<ZObject, Zval>) {
    if OVERFLOW.try_with(|_| ()).is_ok() {
        defer_overflow(Overflow::Obj(ZObj::from_rc(o.clone())));
    }
}

/// ... for a reference.
#[inline]
pub(crate) fn possible_ref_root(r: &KernelRc<Reference>) {
    if r.gc_idx.get() != 0 {
        return;
    }
    // Rule out scalar payloads before consulting collector TLS. A failed
    // borrow means the value is being replaced right now (`*a = out` in a
    // sort); the reference outlives that write, so skip the root check here
    // instead of panicking on the active borrow.
    let Ok(v) = r.val.try_borrow() else { return };
    if !matches!(&*v, Zval::Arr(_) | Zval::Obj(_) | Zval::Ref(_)) {
        return;
    }
    drop(v);
    let Ok(flags) = GC_FLAGS.try_with(Cell::get) else {
        return;
    };
    if flags & (GC_FLAG_COLLECTING | GC_FLAG_SUPPRESS) != 0 {
        return;
    }
    buffer_possible_root(
        flags,
        &r.gc_idx,
        || Root::Ref(KernelRc::downgrade(r)),
        || Overflow::Ref(ZRef::from_rc(r.clone())),
    );
}

/// Re-root collectable references/objects held inside an array whose refcount
/// drops while remaining > 0 (for example, when a foreach loop tmpvar is freed
/// after a mid-loop GC removed the cycle's reference from the root buffer).
pub(crate) fn possible_array_roots(arr: &ArrayHandle) {
    let Ok(flags) = GC_FLAGS.try_with(Cell::get) else {
        return;
    };
    if flags & (GC_FLAG_COLLECTING | GC_FLAG_SUPPRESS) != 0 {
        return;
    }
    arr.for_each_direct_ref(|r| possible_ref_root(&r.0));
}

/// After the collection a full buffer triggered, insert roots that survived
/// and were not already buffered by a destructor (`GC_INFO` still clear).
pub(super) fn drain_overflow() {
    let items = OVERFLOW.with(|q| std::mem::take(&mut *q.borrow_mut()));
    for item in items {
        match item {
            Overflow::Obj(o) => {
                if o.rc().gc_idx.get() == 0 && FlexRc::strong_count(o.rc()) > 1 {
                    let idx = push_root(Root::object(&o));
                    o.rc().gc_idx.set(idx);
                }
                // release the ADDREF. Already buffered, so this does not
                // re-enter the full-buffer path.
                drop(o);
            }
            Overflow::Ref(r) => {
                if r.0.gc_idx.get() == 0 && KernelRc::strong_count(&r.0) > 1 {
                    let idx = push_root(Root::Ref(KernelRc::downgrade(&r.0)));
                    r.0.gc_idx.set(idx);
                }
                drop(r);
            }
        }
    }
}

/// `GC_REMOVE_FROM_BUFFER`: the owner is being freed, so its slot becomes
/// unused. The hole stays where it is (`gc_link_unused`); compaction, not
/// removal, is what slides a later root into it.
pub fn remove_root(idx: &Cell<u32>) {
    let i = idx.replace(0) as usize;
    if i == 0 {
        return;
    }
    // A free during thread-local teardown may find the buffer already gone.
    let _ = try_with_roots(|roots| {
        if let Ok(mut roots) = roots.try_borrow_mut() {
            roots.remove(i, |root| matches!(root, Root::Ref(_)));
        }
    });
}

/// Surviving owners (for example class statics) must not carry an index
/// into a fresh buffer. Run before the object table itself is reset.
pub(crate) fn clear_roots() {
    with_root_slots(|roots, objects| {
        for entry in &roots.slots {
            match entry {
                Root::Obj(handle, slot) => {
                    if let Some(owner) = slot.upgrade(objects, *handle) {
                        owner.gc_idx.set(0);
                    }
                }
                Root::Ref(weak) => {
                    if let Some(owner) = weak.upgrade() {
                        owner.gc_idx.set(0);
                    }
                }
                Root::Unused(_) => {}
            }
        }
        roots.clear();
    });
}

/// Break reference/array-only cycles at request teardown, including when GC
/// was disabled. Objects are dismantled separately by the object store. Take
/// strong holds before releasing any values: their drops mutate the root buffer.
pub(crate) fn release_request_references() {
    let mut refs: Vec<KernelRc<Reference>> = with_roots(|roots| {
        roots
            .borrow()
            .slots
            .iter()
            .filter_map(|root| match root {
                Root::Ref(reference) => reference.upgrade(),
                Root::Obj(..) | Root::Unused(_) => None,
            })
            .collect()
    });
    // An overflow reference has not entered the buffer yet, but can already own
    // an array/reference cycle that must be dismantled at request teardown.
    OVERFLOW.with(|overflow| {
        refs.extend(overflow.borrow().iter().filter_map(|root| match root {
            Overflow::Ref(reference) => Some(reference.0.clone()),
            Overflow::Obj(_) => None,
        }));
    });
    suppress_roots(|| {
        for r in &refs {
            drop(r.val.replace(Zval::Null));
        }
        drop(refs);
    });
}

/// `gc_compact` fills each hole with the last remaining occupied slot.
/// Consume from both ends so neither pass needs a rewritten slot table.
/// Object-only buffers close holes before marking, then remove black roots
/// from that dense order to determine destructor and handle order.
pub(super) fn compact_roots<T>(
    mut slots: impl DoubleEndedIterator<Item = T>,
    keep: impl Fn(&T) -> bool,
) -> impl Iterator<Item = T> {
    std::iter::from_fn(move || {
        let slot = slots.next()?;
        if keep(&slot) {
            Some(slot)
        } else {
            slots.rfind(&keep)
        }
    })
}
