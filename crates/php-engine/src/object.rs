//! Objects and the object store (`objects_API.c`).
//!
//! Handles are allocated like PHP's object store: freed handles are reused
//! LIFO. Destructors run when the last reference goes away: dropping the
//! last `ZObj` of an object with `__destruct` resurrects it into a queue the
//! VM drains between opcodes (so the destructor runs at the same point in
//! the script as in php, without re-entering the VM from `Drop`).

#![forbid(unsafe_code)]

use crate::array::BoxArray;
use std::any::Any;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::array::Key;
use crate::class::{ClassEntry, DefaultKind, PropInfoRef};
use crate::kernel::rc::{
    FlexRc, FlexWeak, ObjectSlot, ObjectSlots, ObjectTailEpoch, ObjectTailSlot, STORE, TailCell,
    TailRef,
};
use crate::kernel::vec::{IndexHeap, clone_default_slot, clone_slot};
use crate::mem::HeapAccounting;
use crate::owned_vec::OwnedVec;
use crate::read_pin::ReadPin;
use crate::vm::Vm;
use crate::vm::gc::RootBuffer;
use crate::zval::{ZRef, ZStr, Zval};

pub type NativeDestructor = fn(&mut Vm, &ZObj);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NativeAttachError {
    Finalized,
    Occupied,
    Borrowed,
}

impl std::fmt::Display for NativeAttachError {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.write_str(match self {
            Self::Finalized => "cannot attach native data to a finalized object",
            Self::Occupied => "object already has an internal payload",
            Self::Borrowed => "object payload is currently borrowed",
        })
    }
}

impl std::error::Error for NativeAttachError {}

pub mod oflags {
    pub const DESTRUCTOR_CALLED: u32 = 1 << 0;
    pub const ENUM_CASE: u32 = 1 << 1;
    pub const LAZY_GHOST: u32 = 1 << 2;
    pub const LAZY_PROXY: u32 = 1 << 3;
    /// lazy object not yet initialized
    pub const LAZY_UNINIT: u32 = 1 << 4;
    /// set while a property guard (__get/__set recursion) is active is
    /// tracked separately per property name
    pub const IN_SHUTDOWN: u32 = 1 << 5;
    /// native dtor_obj handler (generators run pending finally blocks)
    pub const NATIVE_DTOR: u32 = 1 << 6;
    /// create_graceful_exit(): unwinds through finally, never caught
    pub const GRACEFUL_EXIT: u32 = 1 << 7;
    /// create_unwind_exit(): unwinds local values, skipping catch and finally
    pub const UNWIND_EXIT: u32 = 1 << 8;
    pub const EXIT_EXCEPTION: u32 = GRACEFUL_EXIT | UNWIND_EXIT;
    /// freed by the cycle collector (IS_OBJ_FREE_CALLED)
    pub const FREE_CALLED: u32 = 1 << 9;
    /// `zobj->properties` has been built (`rebuild_object_properties`)
    pub const PROPS_REBUILT: u32 = 1 << 10;
    /// `HASH_FLAG_HAS_EMPTY_IND`: an unset declared slot no longer counts.
    /// Set only after the old value's destructor returns.
    pub const PROPS_EMPTY_IND: u32 = 1 << 11;
    /// `GC_PROTECT_RECURSION` while `==` walks this object's properties
    pub const COMPARING: u32 = 1 << 12;
    /// the declared values were copied into `dyn_props` (PHP duplicated the
    /// property table that `lazy_object_init` had addref'd): the copy is
    /// what table views see, the slots keep changing
    pub const PROPS_FROZEN: u32 = 1 << 13;
    /// Sticky bit: this object was registered in the lazy-objects store at least
    /// once, so `ZObject::drop` must clean up its handle in `builtins::lazy`.
    pub const HAD_LAZY: u32 = 1 << 14;
    /// Sticky bit: a `WeakZObj` handle was created for this object (WeakRef/WeakMap/GC).
    pub const HAS_WEAK: u32 = 1 << 15;
    /// Sticky bit: at least one declared property slot has `SLOT_UNSET` set.
    pub const HAS_UNSET_PROP: u32 = 1 << 16;
    /// Set by GC batch teardown once the object's handle was already removed
    /// from `STORE` and returned to `free` in exact release order.
    pub const HANDLE_RELEASED: u32 = 1 << 17;
    /// Sticky bit: at least one declared property slot >= 8 has a non-zero
    /// `SLOT_*` flag stored in `ObjectCold::slot_flags_overflow`.
    pub const HAS_OVERFLOW_SLOT_FLAGS: u32 = 1 << 18;
    /// The store's serial for this handle belongs to this allocation.
    pub(super) const HAS_IDENTITY: u32 = 1 << 19;
}

/// Slot flag: readonly property initialized at least once.
pub const SLOT_RO_INIT: u8 = 1;
/// Slot flag: property was explicitly unset (magic __get applies).
pub const SLOT_UNSET: u8 = 2;
/// Slot flag: property can be reinitialized inside __clone (IS_PROP_REINITABLE).
pub const SLOT_REINIT: u8 = 4;
/// Slot flag: lazy property not yet initialized (IS_PROP_LAZY).
pub const SLOT_LAZY: u8 = 8;

/// GC contract for opaque builtin state. There is deliberately no default or
/// blanket implementation: adding a native payload must account for its strong
/// PHP references, even when the correct answer is that it owns none.
/// Report each owned reference once. Weak references and class metadata are not
/// edges. Shared native storage must have a single PHP owner (or expose its own
/// ownership node), never be traversed once per alias.
///
/// ```compile_fail
/// use php_engine::object::Extra;
/// struct Untraced;
/// let _ = Extra::Native(Box::new(Untraced));
/// ```
pub trait NativeData: Any {
    fn trace(&self, visit: &mut dyn FnMut(&Zval));

    /// Return a VM teardown hook. The object releases the payload borrow
    /// before invoking it, since the hook can borrow the object and run PHP.
    fn destructor(&self) -> Option<NativeDestructor> {
        None
    }

    /// Whether the native handler runs before the userland destructor.
    fn destructor_before_user(&self) -> bool {
        false
    }

    /// PHP's visible collection policy. A few upstream handlers deliberately
    /// expose fewer edges than they own. Such compatibility exceptions must be
    /// explicit at the type, with a source reference; request teardown still
    /// dismantles the payload unconditionally, even with GC disabled.
    fn gc_trace(&self, visit: &mut dyn FnMut(&Zval)) {
        self.trace(visit);
    }
}

impl dyn NativeData {
    pub fn downcast<T: Any>(self: Box<Self>) -> Result<Box<T>, Box<Self>> {
        if self.is::<T>() {
            Ok((self as Box<dyn Any>).downcast().ok().unwrap())
        } else {
            Err(self)
        }
    }
    pub fn downcast_ref<T: Any>(&self) -> Option<&T> {
        (self as &dyn Any).downcast_ref()
    }
    pub fn downcast_mut<T: Any>(&mut self) -> Option<&mut T> {
        (self as &mut dyn Any).downcast_mut()
    }
    pub fn is<T: Any>(&self) -> bool {
        (self as &dyn Any).is::<T>()
    }
}

impl<T: NativeData> NativeData for Option<T> {
    fn trace(&self, visit: &mut dyn FnMut(&Zval)) {
        if let Some(value) = self {
            value.trace(visit);
        }
    }
    fn gc_trace(&self, visit: &mut dyn FnMut(&Zval)) {
        if let Some(value) = self {
            value.gc_trace(visit);
        }
    }
}

impl<T: NativeData> NativeData for RefCell<T> {
    fn trace(&self, visit: &mut dyn FnMut(&Zval)) {
        self.borrow().trace(visit);
    }
    fn gc_trace(&self, visit: &mut dyn FnMut(&Zval)) {
        self.borrow().gc_trace(visit);
    }
}

impl<T: NativeData> NativeData for (T, IterHandle) {
    fn trace(&self, visit: &mut dyn FnMut(&Zval)) {
        self.0.trace(visit);
    }
    fn gc_trace(&self, visit: &mut dyn FnMut(&Zval)) {
        self.0.gc_trace(visit);
    }
}

/// Explicit leaf declaration, kept next to the type. An exhaustive pattern
/// makes adding a field require revisiting the GC decision.
#[macro_export]
macro_rules! native_leaf {
    ($ty:ty, $pattern:pat) => {
        impl $crate::object::NativeData for $ty {
            fn trace(&self, _: &mut dyn FnMut(&$crate::zval::Zval)) {
                let $pattern = self;
            }
        }
    };
}

/// Builtin per-object state.
pub enum Extra {
    None,
    Closure(crate::vm::closure::ClosureHandle),
    Generator(Box<crate::vm::generator::GeneratorData>),
    SplArray(Box<crate::builtins::spl_array::SplArrayData>),
    Native(Box<dyn NativeData>),
}

/// A weak object handle with zero extra heap allocation.
#[derive(Clone)]
pub struct WeakZObj(FlexWeak<ZObject, Zval>);

impl WeakZObj {
    #[inline(always)]
    pub fn new() -> Self {
        Self(FlexWeak::new())
    }

    #[inline(always)]
    pub(crate) fn from_rc(object: &FlexRc<ZObject, Zval>) -> Self {
        Self(FlexRc::downgrade(object))
    }

    #[inline(always)]
    pub(crate) fn upgrade(&self) -> Option<FlexRc<ZObject, Zval>> {
        self.0.upgrade()
    }

    #[inline(always)]
    pub fn as_ptr(&self) -> *const ZObject {
        self.0.as_ptr()
    }

    #[inline(always)]
    pub fn strong_count(&self) -> usize {
        self.0.strong_count()
    }

    #[inline(always)]
    pub fn ptr_eq(a: &Self, b: &Self) -> bool {
        std::ptr::eq(a.as_ptr(), b.as_ptr())
    }
}

impl Default for WeakZObj {
    fn default() -> Self {
        Self::new()
    }
}

/// Cold, rarely populated per-object metadata moved out of `ZObject` so hot
/// objects fit in a smaller slab bin and skip empty `Vec` drops.
#[derive(Default)]
pub struct ObjectCold {
    /// The property table's internal pointer for reset/next/prev.
    pub pos: u32,
    /// active __get/__set/__isset/__unset guards: (prop name, kind bits)
    pub guards: Vec<(ZStr, u8)>,
    /// property-table order after a sort reordered it (`array_sort` moves
    /// the HashTable entries, not the values); `None` = slot order then dynamics
    pub prop_order: Option<Vec<Key>>,
    /// Per-slot flags (`SLOT_*`) for declared properties with index >= 8.
    pub slot_flags_overflow: Vec<u8>,
}

/// Scalars occupy a contiguous tag range. Copy those slots directly and
/// acquire the common owners without entering reference-source handling.
#[inline(always)]
fn copy_property<const SEPARATE: bool>(value: &Zval) -> Zval {
    if matches!(
        value,
        Zval::Undef | Zval::Null | Zval::Bool(_) | Zval::Long(_) | Zval::Double(_)
    ) {
        return clone_slot(value);
    }
    if let Zval::Str(text) = value {
        return Zval::Str(text.clone());
    }
    if let Zval::Arr(array) = value {
        return Zval::Arr(array.clone());
    }
    if let Zval::Obj(object) = value {
        return Zval::Obj(object.clone());
    }
    copy_other_property::<SEPARATE>(value)
}

/// A clone separates a sole reference. Retained references, including
/// those in evaluated defaults, must mark their type source as shared.
#[cold]
fn copy_other_property<const SEPARATE: bool>(value: &Zval) -> Zval {
    if SEPARATE
        && let Zval::Ref(reference) = value
        && reference.refcount() == 1
    {
        return clone_default_slot(&reference.borrow());
    }
    clone_default_slot(value)
}

impl TailRef<'_, Zval> {
    /// A lazy initialization snapshot belongs to the same instance.
    pub(crate) fn copy_values(&self) -> OwnedVec<Zval> {
        OwnedVec::from_exact_iter(self.iter().map(clone_slot))
    }
}

#[cfg(test)]
impl crate::kernel::rc::TailRefMut<'_, Zval> {
    /// Exercise native location resolution across a move of the values.
    /// The physical table itself has fixed capacity for the object's lifetime.
    pub(crate) fn reserve(&mut self, additional: usize) {
        let mut moved = Vec::with_capacity(self.len() + additional);
        moved.extend(self.iter_mut().map(std::mem::take));
        self.swap_with_slice(&mut moved);
    }
}

// Group the class, GC root and access flags next to the strong and weak
// counts. Both a property access and a shared release use this prefix.
#[repr(C)]
pub struct ZObject {
    pub ce: Rc<ClassEntry>,
    pub flags: Cell<u32>,
    /// 1-based slot in the GC root buffer, 0 when not buffered
    pub gc_idx: Cell<u32>,
    pub(crate) handle: u32,
    /// Packed per-slot flags (`SLOT_*`, 4 bits each) for declared slots 0..8.
    pub slot_flags_inline: Cell<u32>,
    /// declared property slots (`properties_table`); Undef = uninitialized/unset
    pub props: TailCell<Zval>,
    /// dynamic properties (and the order they were added)
    pub dyn_props: RefCell<Option<BoxArray>>,
    pub extra: RefCell<Extra>,
    /// rarely used magic-method recursion guards, sort order, and overflow slot flags
    pub cold: RefCell<Option<Box<ObjectCold>>>,
    /// Logical property storage retires with the last strong owner.
    pub(crate) tail_epoch: ObjectTailEpoch,
    /// Transient dense GC node index during cycle collection (`u32::MAX` = unvisited).
    pub(crate) gc_mark: Cell<u32>,
}

#[cfg(target_pointer_width = "64")]
const _: () = {
    assert!(size_of::<WeakZObj>() == 8);
    assert!(size_of::<Option<WeakZObj>>() == 8);
    assert!(size_of::<FlexRc<ZObject, Zval>>() == size_of::<usize>());
    assert!(size_of::<FlexWeak<ZObject, Zval>>() == size_of::<usize>());
    assert!(size_of::<TailCell<Zval>>() == 16);
    assert!(size_of::<Extra>() == 24);
    assert!(size_of::<ZObject>() == 112);
    assert!(size_of::<ZObject>() + 16 == 128);
};

impl ZObject {
    pub fn pos(&self) -> u32 {
        self.cold.borrow().as_ref().map_or(0, |cold| cold.pos)
    }

    pub fn set_pos(&self, pos: u32) {
        let mut cold = self.cold.borrow_mut();
        if pos != 0 || cold.is_some() {
            cold.get_or_insert_with(Default::default).pos = pos;
        }
    }

    #[inline(always)]
    pub fn slot_flag(&self, slot: usize) -> u8 {
        if slot < 8 {
            ((self.slot_flags_inline.get() >> (slot * 4)) & 0x0F) as u8
        } else if self.flags.get() & oflags::HAS_OVERFLOW_SLOT_FLAGS == 0 {
            0
        } else {
            self.slot_flag_overflow(slot)
        }
    }

    #[cold]
    fn slot_flag_overflow(&self, slot: usize) -> u8 {
        self.cold
            .borrow()
            .as_deref()
            .and_then(|c| c.slot_flags_overflow.get(slot - 8).copied())
            .unwrap_or(0)
    }

    #[inline(always)]
    pub fn set_slot_flag(&self, slot: usize, bits: u8) {
        debug_assert!(bits <= 0x0F);
        if slot < 8 {
            let shift = slot * 4;
            self.slot_flags_inline
                .set(self.slot_flags_inline.get() | (((bits & 0x0F) as u32) << shift));
        } else if bits != 0 {
            self.set_slot_flag_overflow(slot, bits);
        }
    }

    #[cold]
    fn set_slot_flag_overflow(&self, slot: usize, bits: u8) {
        let idx = slot - 8;
        let mut cold = self.cold.borrow_mut();
        let c = cold.get_or_insert_with(Default::default);
        if c.slot_flags_overflow.len() <= idx {
            c.slot_flags_overflow.resize(idx + 1, 0);
        }
        c.slot_flags_overflow[idx] |= bits;
        self.flags
            .set(self.flags.get() | oflags::HAS_OVERFLOW_SLOT_FLAGS);
    }

    #[inline(always)]
    pub fn clear_slot_flag(&self, slot: usize, bits: u8) {
        debug_assert!(bits <= 0x0F);
        if slot < 8 {
            let shift = slot * 4;
            self.slot_flags_inline
                .set(self.slot_flags_inline.get() & !(((bits & 0x0F) as u32) << shift));
        } else if self.flags.get() & oflags::HAS_OVERFLOW_SLOT_FLAGS != 0 {
            self.clear_slot_flag_overflow(slot, bits);
        }
    }

    #[cold]
    fn clear_slot_flag_overflow(&self, slot: usize, bits: u8) {
        let idx = slot - 8;
        if let Some(c) = self.cold.borrow_mut().as_deref_mut()
            && let Some(entry) = c.slot_flags_overflow.get_mut(idx)
        {
            *entry &= !bits;
        }
    }

    #[inline(always)]
    pub fn write_slot_flag(&self, slot: usize, val: u8) {
        debug_assert!(val <= 0x0F);
        if slot < 8 {
            let shift = slot * 4;
            let cur = self.slot_flags_inline.get();
            self.slot_flags_inline
                .set((cur & !(0x0Fu32 << shift)) | (((val & 0x0F) as u32) << shift));
        } else if val != 0 || self.flags.get() & oflags::HAS_OVERFLOW_SLOT_FLAGS != 0 {
            self.write_slot_flag_overflow(slot, val);
        }
    }

    #[cold]
    fn write_slot_flag_overflow(&self, slot: usize, val: u8) {
        let idx = slot - 8;
        let mut cold = self.cold.borrow_mut();
        let c = cold.get_or_insert_with(Default::default);
        if c.slot_flags_overflow.len() <= idx {
            if val == 0 {
                return;
            }
            c.slot_flags_overflow.resize(idx + 1, 0);
        }
        c.slot_flags_overflow[idx] = val;
        if val != 0 {
            self.flags
                .set(self.flags.get() | oflags::HAS_OVERFLOW_SLOT_FLAGS);
        }
    }

    #[inline]
    pub fn set_all_slot_flags(&self, count: usize, bits: u8) {
        for i in 0..count {
            self.set_slot_flag(i, bits);
        }
    }

    #[inline]
    pub fn clear_all_slot_flags(&self, count: usize, bits: u8) {
        for i in 0..count {
            self.clear_slot_flag(i, bits);
        }
    }

    pub fn snapshot_slot_flags(&self) -> (u32, Option<Vec<u8>>) {
        let inline = self.slot_flags_inline.get();
        let overflow = if self.flags.get() & oflags::HAS_OVERFLOW_SLOT_FLAGS != 0 {
            self.cold
                .borrow()
                .as_deref()
                .map(|c| c.slot_flags_overflow.clone())
        } else {
            None
        };
        (inline, overflow)
    }

    pub fn restore_slot_flags(&self, snap: &(u32, Option<Vec<u8>>)) {
        self.slot_flags_inline.set(snap.0);
        if let Some(ov) = &snap.1 {
            let mut cold = self.cold.borrow_mut();
            let c = cold.get_or_insert_with(Default::default);
            c.slot_flags_overflow.clone_from(ov);
            self.flags
                .set(self.flags.get() | oflags::HAS_OVERFLOW_SLOT_FLAGS);
        } else if self.flags.get() & oflags::HAS_OVERFLOW_SLOT_FLAGS != 0 {
            if let Some(c) = self.cold.borrow_mut().as_deref_mut() {
                c.slot_flags_overflow.clear();
            }
            self.flags
                .set(self.flags.get() & !oflags::HAS_OVERFLOW_SLOT_FLAGS);
        }
    }

    pub fn clone_slot_flags_from(&self, other: &ZObject) {
        self.slot_flags_inline.set(other.slot_flags_inline.get());
        if other.flags.get() & oflags::HAS_OVERFLOW_SLOT_FLAGS != 0 {
            let ov = other
                .cold
                .borrow()
                .as_deref()
                .map(|c| c.slot_flags_overflow.clone())
                .unwrap_or_default();
            if !ov.is_empty() {
                let mut cold = self.cold.borrow_mut();
                cold.get_or_insert_with(Default::default)
                    .slot_flags_overflow = ov;
                self.flags
                    .set(self.flags.get() | oflags::HAS_OVERFLOW_SLOT_FLAGS);
            }
        }
    }
}

/// Enter or leave the shutdown destructor sweep.
pub fn set_no_reuse(v: bool) {
    STORE.with(|s| s.no_reuse.set(v));
}

pub fn no_reuse() -> bool {
    STORE.with(|s| s.no_reuse.get())
}

/// Owner-free identity for a particular object allocation. Handles alone are
/// reused, including across requests; serials are never reused.
#[derive(Clone, Copy)]
pub(crate) struct ObjectIdentity {
    serial: u64,
    handle: u32,
}

static NEXT_OBJECT_SERIAL: AtomicU64 = AtomicU64::new(1);

impl ObjectIdentity {
    pub(crate) fn capture(object: &ZObj) -> Option<Self> {
        STORE.with(|state| {
            let mut store = state.handles.borrow_mut();
            let handle = object.handle();
            if !state.owns_handle(object) {
                return None;
            }
            // A reused slot can still hold its previous serial. Only capture
            // publishes a serial for the current object, so ordinary allocation
            // and retirement never have to touch this auxiliary table.
            if object.flags() & oflags::HAS_IDENTITY == 0 {
                let _metadata = crate::mem::pause();
                if store.serials.len() <= handle as usize {
                    store.serials.resize(handle as usize + 1, 0);
                }
                store.serials[handle as usize] = NEXT_OBJECT_SERIAL
                    .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
                    .expect("object identity exhausted");
                object.set_flag(oflags::HAS_IDENTITY);
            }
            Some(Self {
                handle,
                serial: store.serials[handle as usize],
            })
        })
    }

    pub(crate) fn resolve(self) -> Option<ReadPin<ZObj>> {
        self.resolve_object().map(ZObj::into_read_pin)
    }

    pub(crate) fn resolve_object(self) -> Option<ZObj> {
        STORE.with(|state| {
            let store = state.handles.borrow();
            if store.serials.get(self.handle as usize) != Some(&self.serial) {
                return None;
            }
            state
                .objects
                .borrow()
                .get(self.handle as usize)?
                .upgrade()
                .filter(|object| object.flags.get() & oflags::HAS_IDENTITY != 0)
                .map(ZObj::from_rc)
        })
    }
}

struct HandlePool {
    // Additional identity metadata is uncharged.
    serials: Vec<u64>,
    free: Vec<u32>,
}

#[inline]
pub(crate) fn set_store_gc_pending(v: bool) {
    let _ = STORE.try_with(|s| s.gc_pending.set(v));
}

impl HandlePool {
    // Keep deferred-list TLS out of ordinary final releases.
    #[cold]
    #[inline(never)]
    fn defer_handle(h: u32) {
        let _ = DEFERRED_HANDLES.try_with(|d| d.borrow_mut().push(h));
    }

    // Refill both inline slots in LIFO order. They are checked for stale
    // entries at publication, just like individually released handles.
    #[inline]
    fn refill_free_head(&mut self, free_head: &Cell<[u32; 2]>) {
        free_head.set([self.free.pop().unwrap_or(0), self.free.pop().unwrap_or(0)]);
    }
}

/// `objects_store_init(&EG(objects_store), 1024)`: the store starts with
/// its initial buckets inside the request baseline, so the first objects a
/// script creates do not show up in memory_get_usage(). Called from
/// `start_request`, just before the request's `mem::calibrate()`.
pub(crate) fn warm_store() {
    STORE.with(|s| {
        s.objects.warm(1024);
        let mut s = s.handles.borrow_mut();
        let extra = 1024usize.saturating_sub(s.serials.capacity());
        if extra != 0 {
            s.serials.reserve_exact(extra);
        }
    });
}

// A final release can unlink a root and retire its handle with one TLS
// lookup. Keep the borrows independent: dropping a property can register
// new roots or queue destructors while its parent's handle is reserved.
pub(crate) struct ObjectState {
    roots: RefCell<RootBuffer>,
    // Clearing a raw slot must never depend on borrowing the free list.
    objects: ObjectSlots,
    // Cache only the destructor-free key. Each reservation still reads
    // the current slab cache, pause depth and request epoch.
    heap: std::cell::OnceCell<IndexHeap>,
    // Keep the hot LIFO pair and pool flags directly in Cells so common
    // alloc/release paths need only a single RefCell borrow of `objects`.
    free_head: Cell<[u32; 2]>,
    no_reuse: Cell<bool>,
    gc_pending: Cell<bool>,
    // Check destructor suppression and enqueue under the same STORE lookup.
    no_dtors: Cell<bool>,
    // Share the VM's interrupt word. Initializing it lazily keeps STORE const.
    #[cfg(any(
        test,
        all(
            not(target_os = "wasi"),
            any(target_arch = "aarch64", target_arch = "x86_64")
        )
    ))]
    safepoint: std::cell::OnceCell<crate::safepoint::Flags>,
    handles: RefCell<HandlePool>,
    dtors: RefCell<Vec<FlexRc<ZObject, Zval>>>,
}

impl ObjectState {
    pub(crate) const fn new(objects: ObjectSlots) -> Self {
        Self {
            roots: RefCell::new(RootBuffer::new()),
            objects,
            heap: std::cell::OnceCell::new(),
            free_head: Cell::new([0; 2]),
            no_reuse: Cell::new(false),
            gc_pending: Cell::new(false),
            no_dtors: Cell::new(false),
            #[cfg(any(
                test,
                all(
                    not(target_os = "wasi"),
                    any(target_arch = "aarch64", target_arch = "x86_64")
                )
            ))]
            safepoint: std::cell::OnceCell::new(),
            handles: RefCell::new(HandlePool {
                serials: Vec::new(),
                free: Vec::new(),
            }),
            dtors: RefCell::new(Vec::new()),
        }
    }

    #[inline(always)]
    pub(crate) fn heap(&self) -> &HeapAccounting {
        self.heap.get_or_init(IndexHeap::current).accounting()
    }

    #[inline(always)]
    pub(crate) fn free_head(&self) -> &Cell<[u32; 2]> {
        &self.free_head
    }

    #[inline(always)]
    pub(crate) fn objects(&self) -> &ObjectSlots {
        &self.objects
    }

    #[inline(never)]
    pub(crate) fn reserve_handle(&self) -> u32 {
        while self.free_head.get()[0] != 0 {
            let [head, older] = self.free_head.get();
            self.free_head.set([older, 0]);
            if self
                .objects
                .borrow()
                .get(head as usize)
                .is_some_and(|slot| slot.is_empty())
            {
                return head;
            }
        }
        let mut pool = self.handles.borrow_mut();
        while let Some(handle) = pool.free.pop() {
            if self
                .objects
                .borrow()
                .get(handle as usize)
                .is_some_and(|slot| slot.is_empty())
            {
                pool.refill_free_head(&self.free_head);
                return handle;
            }
        }
        self.objects.append_empty()
    }

    #[inline(always)]
    fn push_free(&self, h: u32) {
        debug_assert_ne!(h, 0);
        let [head, older] = self.free_head.get();
        self.free_head.set([h, head]);
        if older != 0 {
            self.spill_free(older);
        }
    }

    #[cold]
    #[inline(never)]
    fn spill_free(&self, older: u32) {
        if let Ok(mut pool) = self.handles.try_borrow_mut() {
            pool.free.push(older);
        } else {
            HandlePool::defer_handle(older);
        }
    }

    #[inline]
    fn owns_handle(&self, object: &ZObject) -> bool {
        self.objects
            .borrow()
            .get(object.handle as usize)
            .is_some_and(|slot| slot.ptr_eq(object))
    }

    #[inline]
    fn release_handle(&self, object: &ZObject, defer: bool) {
        if self.objects.remove(object) {
            self.recycle_handle(object.handle, defer);
        }
    }

    #[inline]
    fn recycle_handle(&self, handle: u32, defer: bool) {
        if defer || self.gc_pending.get() {
            HandlePool::defer_handle(handle);
        } else if !self.no_reuse.get() {
            self.push_free(handle);
        }
    }

    // Bound the speculative walk. Ordinary drop glue handles deeper chains.
    const CHILD_DEPTH: u8 = 8;

    /// Let the kernel consume scalars, strings and buffered shared owners
    /// in one pass. Only an unbuffered or potentially final child needs the
    /// store. Recheck aliases after each preceding owner has been released.
    #[inline]
    fn release_property_prefix(&self, slots: &mut [Zval], depth: u8) -> usize {
        crate::kernel::vec::reset_property_prefix(slots, |child| {
            if child.refcount() == 1 {
                return depth != 0 && self.release_plain_child(child, depth - 1);
            }
            // Overflow needs the ordinary path after all borrows have ended.
            child.gc_idx.get() != 0
                || child.flags() & oflags::FREE_CALLED != 0
                || !self.roots.borrow_mut().buffer_object(child.rc())
        })
    }

    /// The slot still owns the last strong handle. Only consume a prefix
    /// that cannot run callbacks, queue a destructor or search the store
    /// for a typed source. On a miss, unwind all property borrows and let
    /// normal final release make the owner impossible to upgrade first.
    fn release_plain_child(&self, child: &ZObj, depth: u8) -> bool {
        let flags = child.flags();
        if flags
            & (oflags::HAS_WEAK
                | oflags::HAD_LAZY
                | oflags::FREE_CALLED
                | oflags::HANDLE_RELEASED
                | oflags::NATIVE_DTOR)
            != 0
            || child.ce.magic.dtor.is_some()
            || !child.dyn_props.try_borrow().is_ok_and(|d| d.is_none())
            || !child
                .extra
                .try_borrow()
                .is_ok_and(|e| matches!(*e, Extra::None))
        {
            return false;
        }
        let Ok(mut props) = child.props.try_borrow_mut() else {
            return false;
        };
        if child.gc_idx.get() != 0 {
            RootBuffer::remove_object(&self.roots, child);
        }
        if !props.is_empty() {
            if self.release_property_prefix(&mut props, depth) != props.len() {
                return false;
            }
            props.discard_cleared_mut();
        }
        // Dropping the last class entry could itself release PHP owners.
        if Rc::strong_count(&child.ce) == 1 {
            return false;
        }
        // Postorder is observable through handle reuse. No release above
        // can have queued a destructor, so only pending GC can defer reuse.
        drop(props);
        if ObjectSlots::remove_early(&self.objects.borrow(), child) {
            self.recycle_handle(child.handle, false);
            child.set_flag(oflags::HANDLE_RELEASED);
        }
        true
    }

    /// Keep the handle reserved and both borrows clear during nested drops.
    #[inline]
    fn queued_during(&self, release: impl FnOnce()) -> bool {
        let before = self.dtors.borrow().len();
        release();
        self.dtors.borrow().len() > before
    }
}

thread_local! {
    /// Handles whose free-list push waits until destructors queued while the
    /// object was freed have released theirs. That nesting runs synchronously
    /// under `free_obj` in PHP, so such a value's handle is reused first.
    static DEFERRED_HANDLES: RefCell<Vec<u32>> = const { RefCell::new(Vec::new()) };
}

#[inline]
pub(crate) fn with_roots<T>(f: impl FnOnce(&RefCell<RootBuffer>) -> T) -> T {
    STORE.with(|state| f(&state.roots))
}

/// Collector scans retain live owners before running any payload code.
pub(crate) fn with_root_slots<T>(f: impl FnOnce(&mut RootBuffer, &[ObjectSlot]) -> T) -> T {
    STORE.with(|state| f(&mut state.roots.borrow_mut(), &state.objects.borrow()))
}

#[inline]
pub(crate) fn try_with_roots<T>(
    f: impl FnOnce(&RefCell<RootBuffer>) -> T,
) -> Result<T, std::thread::AccessError> {
    STORE.try_with(|state| f(&state.roots))
}

/// A handle to an object (`zval` IS_OBJECT).
pub struct ZObj(FlexRc<ZObject, Zval>);

impl Clone for ZObj {
    #[inline]
    fn clone(&self) -> ZObj {
        Self::from_rc(self.0.clone())
    }
}

impl ZObj {
    /// Release a handle that exists only because a read cloned the CV.
    /// PHP does not incref an object to read it, so this must not mark a
    /// possible GC root the way a real `unset` does.
    #[inline]
    pub fn drop_borrow(self) {
        crate::kernel::rc::release_object_read(self);
    }

    pub(crate) fn into_read_pin(self) -> ReadPin<Self> {
        ReadPin::new(self)
    }
}

impl Drop for ZObj {
    #[inline]
    fn drop(&mut self) {
        let s = FlexRc::strong_count(&self.0);
        if s == 1 {
            let f = self.0.flags.get();
            if f & oflags::DESTRUCTOR_CALLED == 0
                && (self.0.ce.magic.dtor.is_some() || f & oflags::NATIVE_DTOR != 0)
            {
                self.drop_last_cold(f);
            }
        } else {
            self.note_possible_root();
        }
    }
}

impl ZObj {
    #[cold]
    #[inline(never)]
    fn drop_last_cold(&mut self, flags: u32) {
        // objects_destroy_object: a lazy object has no destructor of
        // its own. A proxy's real instance runs its own when released.
        if flags & (oflags::LAZY_UNINIT | oflags::LAZY_PROXY) != 0 {
            return;
        }
        let _ = STORE.try_with(|state| {
            if state.no_dtors.get() {
                return;
            }
            self.0.flags.set(flags | oflags::DESTRUCTOR_CALLED);
            state.dtors.borrow_mut().push(self.0.clone());
            crate::safepoint::assign(crate::safepoint::DTORS, true);
        });
    }

    #[inline(always)]
    pub(crate) fn note_possible_root(&self) {
        crate::vm::gc::possible_root(&self.0);
    }
}

/// The slot has been detached, or its owner can no longer be upgraded.
/// Sources are stored once per declaration. A clone can keep that source
/// alive, but another property aliasing the same reference cannot.
pub(crate) fn release_property_source(r: &ZRef, info: &PropInfoRef) {
    if info.ty.is_none() {
        return;
    }
    if r.0.allocation.may_share_source() && !info.is_static() && r.refcount() > 1 {
        if !r
            .0
            .sources
            .borrow()
            .iter()
            .any(|s| PropInfoRef::ptr_eq(s, info))
        {
            return;
        }
        let slot = info.slot as usize;
        let held = STORE
            .try_with(|store| {
                store.objects.borrow().iter().any(|slot_entry| {
                    let Some(other) = slot_entry.upgrade() else {
                        return false;
                    };
                    if !other
                        .ce
                        .slots
                        .get(slot)
                        .is_some_and(|s| PropInfoRef::ptr_eq(s, info))
                    {
                        return false;
                    }
                    let Ok(props) = other.props.try_borrow() else {
                        return true;
                    };
                    matches!(props.get(slot), Some(Zval::Ref(other)) if ZRef::ptr_eq(r, other))
                })
            })
            .unwrap_or(true);
        if held {
            return;
        }
    }
    r.0.sources
        .borrow_mut()
        .retain(|s| !PropInfoRef::ptr_eq(s, info));
}

thread_local! {
    /// Incremented whenever any `Extra::Closure` object is dropped so JIT
    /// inline closure PICs can validate cached `ZObject` pointers without ABA.
    static CLOSURE_DROP_EPOCH: Cell<u64> = const { Cell::new(1) };
}

#[cfg(all(
    not(target_os = "wasi"),
    any(target_arch = "aarch64", target_arch = "x86_64")
))]
#[inline(always)]
pub(crate) fn closure_drop_epoch() -> u64 {
    CLOSURE_DROP_EPOCH.with(Cell::get)
}

#[cfg(all(
    not(target_os = "wasi"),
    any(target_arch = "aarch64", target_arch = "x86_64")
))]
#[inline(always)]
pub(crate) fn closure_drop_epoch_ptr() -> *const u64 {
    CLOSURE_DROP_EPOCH.with(|c| c.as_ptr() as *const u64)
}

#[inline(always)]
fn bump_closure_drop_epoch() {
    CLOSURE_DROP_EPOCH.with(|c| c.set(c.get().wrapping_add(1)));
}

// Property and native destructors can unwind or reenter the store. Reserve
// the handle until they finish and recheck identity even on the unwind path.
struct RetireHandle<'a> {
    state: &'a ObjectState,
    object: &'a mut ZObject,
    defer: bool,
}

impl Drop for RetireHandle<'_> {
    #[inline]
    fn drop(&mut self) {
        self.state.release_handle(self.object, self.defer);
    }
}

impl Drop for ZObject {
    fn drop(&mut self) {
        let flags = self.flags.get();
        let plain = flags
            & (oflags::HAS_WEAK | oflags::HAD_LAZY | oflags::FREE_CALLED | oflags::HANDLE_RELEASED)
            == 0
            && self.dyn_props.get_mut().is_none()
            && matches!(*self.extra.get_mut(), Extra::None);
        if !plain {
            if matches!(*self.extra.get_mut(), Extra::Closure(_)) {
                bump_closure_drop_epoch();
            }
            // Plain children and GC batches already retired both the
            // properties and handle. A probe or a flag alone is insufficient.
            if flags & oflags::HANDLE_RELEASED != 0
                && self.gc_idx.get() == 0
                && ObjectSlots::already_removed(self)
            {
                return;
            }
        }
        let result = STORE.try_with(|state| {
            let mut retire = RetireHandle {
                state,
                object: self,
                defer: false,
            };
            let object = &mut *retire.object;
            // Unlink before any weak notification or native cleanup can
            // reenter the store or unwind, including for retired handles.
            if object.gc_idx.get() != 0 {
                RootBuffer::remove_object(&state.roots, object);
            }
            retire.defer = if plain {
                object.release_final_slots(Some(state))
            } else {
                object.release_special_properties(state, flags)
            };
        });
        if result.is_err() {
            // Class statics can outlive the thread-local object store.
            self.release_properties();
        }
    }
}

impl ZObject {
    #[cold]
    fn release_special_properties(&mut self, state: &ObjectState, flags: u32) -> bool {
        if flags & oflags::HANDLE_RELEASED != 0 {
            self.props.retire_slots();
            return false;
        }
        let check_handle = flags & (oflags::HAS_WEAK | oflags::HAD_LAZY | oflags::FREE_CALLED) != 0;
        // reset_store marks surviving objects FREE_CALLED. Do not apply
        // handle-based cleanup to a newer request's occupant.
        if check_handle && !state.owns_handle(self) {
            return false;
        }
        // Even a slotless closure can queue a destructor through its
        // captures. Keep the handle reserved across all drops.
        state.queued_during(|| self.release_properties())
    }

    #[inline(never)]
    fn release_properties(&mut self) {
        let flags = self.flags.get();
        let has_weak = flags & oflags::HAS_WEAK != 0;
        let had_lazy = flags & oflags::HAD_LAZY != 0;
        // The collector has already purged the batch's map entries before
        // dismantling it. A second pass would buffer live maps again when
        // the temporary lookup handles drop outside the collecting phase.
        if has_weak && flags & oflags::FREE_CALLED == 0 {
            crate::builtins::classobj::notify_freed(self);
        }
        // `object_std_dtor` -> lazy_object_del_info: the handle is
        // about to be reused, so its lazy state must not linger
        if had_lazy {
            crate::builtins::lazy::del_handle(self.handle);
        }
        // object_std_dtor destroys dynamic properties first, then removes
        // each typed source immediately before releasing its declared slot.
        drop(self.dyn_props.get_mut().take());
        self.release_final_slots(None);
        let extra = self.extra.get_mut();
        if !matches!(*extra, Extra::None) {
            drop(std::mem::replace(extra, Extra::None));
        }
    }

    /// Final strong release has already made this object impossible to
    /// upgrade. Retire its slots in place, including during a typed-source
    /// search. The collector instead detaches the table while it holds the
    /// object alive.
    #[inline]
    fn release_final_slots(&mut self, monitor: Option<&ObjectState>) -> bool {
        if self.props.is_empty() {
            return false;
        }
        let slots = self.props.get_mut();
        let queued = if let Some(state) = monitor {
            let first = state.release_property_prefix(slots, ObjectState::CHILD_DEPTH);
            first < slots.len()
                && state.queued_during(|| {
                    Self::release_slot_owners(&self.ce, &mut slots[first..], first)
                })
        } else {
            // The caller is already monitoring the entire teardown. No
            // prefix scan is needed to locate a potentially reentrant owner.
            Self::release_slot_owners(&self.ce, slots, 0);
            false
        };
        self.props.discard_cleared();
        queued
    }

    pub(crate) fn release_declared_properties(&self) {
        self.props.release_for_gc(|offset, reference| {
            if let Some(info) = self.ce.slots.get(offset) {
                release_property_source(reference, info);
            }
        });
    }

    // Keep the unwind guard and typed-source search out of the prefix loop.
    #[inline(never)]
    fn release_slot_owners(ce: &ClassEntry, slots: &mut [Zval], first: usize) {
        crate::kernel::vec::reset_slot_owners::<false>(slots, |offset, reference| {
            if let Some(info) = ce.slots.get(first + offset) {
                release_property_source(reference, info);
            }
        });
    }
}

impl ZObj {
    #[inline]
    pub fn new(ce: Rc<ClassEntry>, props: Vec<Zval>, extra: Extra) -> ZObj {
        if props.is_empty() {
            Self::new_empty(ce, extra)
        } else {
            Self::new_exact_iter(ce, props.into_iter(), extra)
        }
    }

    #[inline]
    pub(crate) fn new_empty(ce: Rc<ClassEntry>, extra: Extra) -> ZObj {
        Self::allocate(
            ce,
            |heap| ObjectTailSlot::repeat(heap, 0, Zval::Undef),
            extra,
        )
    }

    #[inline]
    pub(crate) fn new_exact_iter(
        ce: Rc<ClassEntry>,
        values: impl ExactSizeIterator<Item = Zval>,
        extra: Extra,
    ) -> ZObj {
        Self::allocate(
            ce,
            |heap| ObjectTailSlot::from_iter(heap, values.inspect(Self::mark_shared_source)),
            extra,
        )
    }

    /// Take ownership of a source guard so it ends before handle registration.
    #[cfg(any(test, feature = "ext-curl"))]
    pub(crate) fn from_slice_owned(
        ce: Rc<ClassEntry>,
        values: impl std::ops::Deref<Target = [Zval]>,
        extra: Extra,
    ) -> ZObj {
        Self::allocate(
            ce,
            |heap| {
                let slots = ObjectTailSlot::from_slice(heap, &values, copy_property::<false>);
                drop(values);
                slots
            },
            extra,
        )
    }

    /// Probe allocations must leave object numbering and GC roots untouched.
    #[cfg(all(
        not(target_os = "wasi"),
        any(target_arch = "aarch64", target_arch = "x86_64")
    ))]
    pub(crate) fn new_unregistered_for_probe(ce: Rc<ClassEntry>, props: Vec<Zval>) -> ZObj {
        let obj = Self::allocate_with(
            ce,
            crate::mem::with_heap(|heap| ObjectTailSlot::from_iter(heap, props.into_iter())),
            Extra::None,
            None,
        );
        obj.set_flag(oflags::FREE_CALLED | oflags::HANDLE_RELEASED | oflags::DESTRUCTOR_CALLED);
        obj
    }

    #[cfg(all(
        not(target_os = "wasi"),
        any(target_arch = "aarch64", target_arch = "x86_64")
    ))]
    #[inline]
    pub(crate) fn new_two_plain_with_root(ce: Rc<ClassEntry>, v0: Zval, v1: Zval) -> ZObj {
        Self::new_with_root_from_iter(ce, [v0, v1].into_iter())
    }

    #[cfg(any(
        test,
        all(
            not(target_os = "wasi"),
            any(target_arch = "aarch64", target_arch = "x86_64")
        )
    ))]
    #[inline]
    pub(crate) fn new_with_root_from_iter(
        ce: Rc<ClassEntry>,
        values: impl ExactSizeIterator<Item = Zval>,
    ) -> ZObj {
        Self::finish_with_root(ce, |heap| {
            ObjectTailSlot::from_iter(heap, values.inspect(Self::mark_shared_source))
        })
    }

    /// The initializer has already rejected references and nonscalar owners.
    #[cfg(all(
        not(target_os = "wasi"),
        any(target_arch = "aarch64", target_arch = "x86_64")
    ))]
    #[inline(always)]
    pub(crate) fn new_with_root_from_ptrs(ce: Rc<ClassEntry>, args: &[&Zval]) -> ZObj {
        Self::finish_with_root(ce, |heap| {
            ObjectTailSlot::from_slice(heap, args, |arg| clone_default_slot(arg))
        })
    }

    /// The handle borrow ends before publishing the root. Overflow can
    /// take an additional owner only after the root borrow ends.
    #[cfg(any(
        test,
        all(
            not(target_os = "wasi"),
            any(target_arch = "aarch64", target_arch = "x86_64")
        )
    ))]
    #[inline]
    fn finish_with_root(
        ce: Rc<ClassEntry>,
        init: impl FnOnce(&HeapAccounting) -> ObjectTailSlot,
    ) -> ZObj {
        STORE.with(|state| {
            let slots = init(state.heap());
            let obj = Self::allocate_with(ce, slots, Extra::None, Some(state));
            let flags = state.safepoint.get_or_init(crate::safepoint::handle);
            if flags.get() & crate::safepoint::OVERFLOW == 0
                && state.roots.borrow_mut().buffer_object(obj.rc())
            {
                crate::vm::gc::defer_object_root(obj.rc());
            }
            obj
        })
    }

    #[inline]
    pub(crate) fn mark_shared_source(value: &Zval) {
        if let Zval::Ref(r) = value {
            r.0.allocation.mark_shared_source();
        }
    }

    pub(crate) fn clone_with_extra(&self, extra: Extra) -> ZObj {
        Self::allocate(
            self.ce.clone(),
            |heap| ObjectTailSlot::from_slice(heap, &self.props.borrow(), copy_property::<true>),
            extra,
        )
    }

    #[inline]
    pub(crate) fn from_defaults(ce: &Rc<ClassEntry>) -> ZObj {
        Self::from_defaults_owned(ce.clone())
    }

    #[inline]
    pub(crate) fn from_defaults_owned(ce: Rc<ClassEntry>) -> ZObj {
        Self::from_defaults_with(ce, || Extra::None)
    }

    /// Release the defaults borrow before moving the class into the header
    /// and invoking native creation or handle registration.
    #[inline]
    pub(crate) fn from_defaults_with(ce: Rc<ClassEntry>, create: impl FnOnce() -> Extra) -> ZObj {
        STORE.with(|state| {
            let heap = state.heap();
            // General tables always copy the current slots, even during evaluation.
            let slots = match ce.default_kind {
                DefaultKind::Undef if ce.defaults_ready.get() => {
                    ObjectTailSlot::repeat(heap, ce.slots.len(), Zval::Undef)
                }
                DefaultKind::Null if ce.defaults_ready.get() => {
                    ObjectTailSlot::repeat(heap, ce.slots.len(), Zval::Null)
                }
                DefaultKind::Scalar if ce.defaults_ready.get() => {
                    ObjectTailSlot::from_scalar_defaults(heap, &ce.defaults.borrow())
                }
                _ => {
                    ObjectTailSlot::from_slice(heap, &ce.defaults.borrow(), copy_property::<false>)
                }
            };
            // No store or defaults borrow survives across native creation.
            Self::allocate_with(ce, slots, create(), Some(state))
        })
    }

    #[inline(always)]
    fn allocate(
        ce: Rc<ClassEntry>,
        init: impl FnOnce(&HeapAccounting) -> ObjectTailSlot,
        extra: Extra,
    ) -> ZObj {
        STORE.with(|state| Self::allocate_with(ce, init(state.heap()), extra, Some(state)))
    }

    #[inline(always)]
    fn allocate_with(
        ce: Rc<ClassEntry>,
        slots: ObjectTailSlot,
        extra: Extra,
        state: Option<&ObjectState>,
    ) -> ZObj {
        Self::from_rc(slots.finish(
            || ZObject {
                handle: 0,
                ce,
                props: TailCell::empty(),
                dyn_props: RefCell::new(None),
                flags: Cell::new(0),
                extra: RefCell::new(extra),
                slot_flags_inline: Cell::new(0),
                cold: RefCell::new(None),
                tail_epoch: ObjectTailEpoch::default(),
                gc_idx: Cell::new(0),
                gc_mark: Cell::new(u32::MAX),
            },
            state,
        ))
    }

    #[inline]
    pub fn handle(&self) -> u32 {
        self.0.handle
    }
    #[inline]
    pub fn ce(&self) -> &Rc<ClassEntry> {
        &self.0.ce
    }
    pub fn class_name(&self) -> &ZStr {
        &self.0.ce.name
    }
    #[inline]
    pub fn ptr_eq(a: &ZObj, b: &ZObj) -> bool {
        FlexRc::ptr_eq(&a.0, &b.0)
    }
    pub fn downgrade(&self) -> WeakZObj {
        WeakZObj::from_rc(&self.0)
    }
    #[inline]
    pub(crate) fn from_rc(rc: FlexRc<ZObject, Zval>) -> ZObj {
        Self(rc)
    }
    pub fn refcount(&self) -> usize {
        FlexRc::strong_count(&self.0)
    }
    /// Releasing one such owner neither destroys the object nor registers
    /// another GC root. The check is valid only for the immediate release.
    #[inline(always)]
    pub(crate) fn is_buffered_and_shared(&self) -> bool {
        self.0.gc_idx.get() != 0 && self.refcount() > 1
    }
    pub fn flags(&self) -> u32 {
        self.0.flags.get()
    }
    pub fn set_flag(&self, f: u32) {
        self.0.flags.set(self.0.flags.get() | f)
    }
    pub fn clear_flag(&self, f: u32) {
        self.0.flags.set(self.0.flags.get() & !f)
    }
    pub fn inner(&self) -> &ZObject {
        &self.0
    }

    /// A frozen copy of a declared property (made during a lazy initializer)
    /// shadows its slot in every property-table view.
    pub fn frozen_prop(&self, key: &crate::array::Key) -> bool {
        self.flags() & oflags::PROPS_FROZEN != 0
            && self
                .0
                .dyn_props
                .borrow()
                .as_ref()
                .is_some_and(|d| d.contains_key(key))
    }

    /// `zobj->properties` exists: the property table was materialized (a sort
    /// or an ArrayObject write did it), which foreach treats as all-dynamic.
    pub fn props_materialized(&self) -> bool {
        self.0
            .cold
            .borrow()
            .as_ref()
            .is_some_and(|c| c.prop_order.is_some())
    }

    /// Reorder a property list into the table order a sort left behind
    /// (`prop_order`); keys the order does not mention stay at the end.
    pub fn order_props<T>(&self, list: &mut [(Key, T)]) {
        let cold = self.0.cold.borrow();
        let Some(order) = cold.as_ref().and_then(|c| c.prop_order.as_ref()) else {
            return;
        };
        list.sort_by_key(|(k, _)| order.iter().position(|o| o == k).unwrap_or(usize::MAX));
    }
    pub(crate) fn rc(&self) -> &FlexRc<ZObject, Zval> {
        &self.0
    }
    pub fn as_ptr(&self) -> *const ZObject {
        FlexRc::as_ptr(&self.0)
    }

    /// Attach traced native state to an object without replacing existing engine
    /// state. Native destruction is queued through the VM, never run from Drop.
    pub fn attach_native(&self, data: impl NativeData) -> Result<(), NativeAttachError> {
        if self.flags() & (oflags::FREE_CALLED | oflags::DESTRUCTOR_CALLED) != 0 {
            return Err(NativeAttachError::Finalized);
        }
        let destructor = data.destructor().is_some();
        let mut extra = self
            .0
            .extra
            .try_borrow_mut()
            .map_err(|_| NativeAttachError::Borrowed)?;
        if !matches!(*extra, Extra::None) {
            drop(extra);
            return Err(NativeAttachError::Occupied);
        }
        *extra = Extra::Native(Box::new(data));
        if destructor {
            self.set_flag(oflags::NATIVE_DTOR);
        }
        Ok(())
    }

    /// Native state downcast helper. Release this borrow before calling PHP;
    /// clone an Rc to independent native data when callback reentry is needed.
    pub fn native<T: 'static, R>(&self, f: impl FnOnce(&mut T) -> R) -> Option<R> {
        let mut e = self.0.extra.borrow_mut();
        match &mut *e {
            Extra::Native(b) => b.downcast_mut::<T>().map(f),
            _ => None,
        }
    }

    pub(crate) fn native_destructor(&self) -> Option<(NativeDestructor, bool)> {
        match &*self.0.extra.borrow() {
            Extra::Generator(_) => Some((|vm, object| vm.generator_dtor(object), false)),
            Extra::Native(data) => data
                .destructor()
                .map(|destructor| (destructor, data.destructor_before_user())),
            _ => None,
        }
    }
}

impl std::ops::Deref for ZObj {
    type Target = ZObject;
    #[inline]
    fn deref(&self) -> &ZObject {
        &self.0
    }
}

// `safepoint::DTORS` is set whenever a destructor is queued; read on every VM
// op. Thread-local because the object store is: a worker thread must never
// drain another worker's queue (one `Vm` per thread).

/// Batch-release `STORE` handles for plain GC-collected objects in exact
/// release order under a single TLS borrow. Every object in `order` must
/// already have its properties/extras dismantled, no weak/lazy/gc flags, and
/// strong count == 1.
pub(crate) fn batch_release_gc_handles<'a>(order: impl ExactSizeIterator<Item = &'a ZObject>) {
    if order.len() == 0 {
        return;
    }
    let _ = STORE.try_with(|state| {
        if state.gc_pending.get() {
            return;
        }
        let objects = &state.objects;
        if let Ok(mut pool) = state.handles.try_borrow_mut() {
            let reuse = !state.no_reuse.get();
            // Append the batch directly. Rotate the inline pair only once
            // at each boundary instead of spilling one older handle per object.
            if reuse {
                pool.free.reserve(order.len() + 2);
                let [head, older] = state.free_head.replace([0; 2]);
                if older != 0 {
                    pool.free.push(older);
                }
                if head != 0 {
                    pool.free.push(head);
                }
            }
            let entries = objects.borrow();
            for obj in order {
                let h = obj.handle;
                if ObjectSlots::remove_early(&entries, obj) {
                    if reuse {
                        pool.free.push(h);
                    }
                    obj.flags.set(obj.flags.get() | oflags::HANDLE_RELEASED);
                }
            }
            if reuse {
                pool.refill_free_head(&state.free_head);
            }
        }
    });
}

/// Ask the VM to stop at the next safepoint (destructors / GC).
#[inline]
pub fn request_safepoint() {
    crate::safepoint::assign(crate::safepoint::DTORS, true);
}

#[inline]
pub fn dtors_pending() -> bool {
    crate::safepoint::test(crate::safepoint::DTORS)
}

pub(crate) fn take_dtor_queue() -> Vec<FlexRc<ZObject, Zval>> {
    crate::safepoint::assign(crate::safepoint::DTORS, false);
    STORE.with(|state| state.dtors.take())
}

/// Free-list pushes delayed across `weakrefs_notify`. Call after the
/// destructor queue has been drained.
pub fn flush_deferred_handles() {
    let hs = DEFERRED_HANDLES.with(|d| std::mem::take(&mut *d.borrow_mut()));
    if hs.is_empty() {
        return;
    }
    let _ = STORE.try_with(|s| {
        if s.no_reuse.get() {
            return;
        }
        let len = s.objects.borrow().len();
        for h in hs {
            if (h as usize) < len {
                s.push_free(h);
            }
        }
    });
}

pub fn set_no_dtors(v: bool) {
    STORE.with(|s| s.no_dtors.set(v));
}

/// True during shutdown's final free, where nothing is queued any more.
pub fn no_dtors() -> bool {
    STORE.try_with(|s| s.no_dtors.get()).unwrap_or(true)
}

/// Request teardown: a fresh `Vm` on a reused thread must number its first
/// object 1 (`spl_object_id`, `var_dump` handles), so both the handle table
/// and any queued destructors are dropped. Call once the old `Vm` is gone.
pub fn reset_store() {
    // Clearing the non-owning table alone would abandon reference cycles.
    // At this point the request's Vm is gone and user destructors have run.
    // Hold all objects while dismantling them, then drop native state outside
    // every RefCell borrow (native destructors can release other objects).
    STORE.with(|state| {
        state.no_dtors.set(true);
        state.no_reuse.set(true);
    });
    crate::vm::gc::release_request_references();
    let objects = live_objects();
    let mut extras = Vec::with_capacity(objects.len());
    crate::vm::gc::suppress_roots(|| {
        for o in &objects {
            o.set_flag(oflags::DESTRUCTOR_CALLED | oflags::FREE_CALLED);
            crate::builtins::lazy::del_handle(o.handle());
            drop(o.props.take_all());
            drop(o.dyn_props.borrow_mut().take());
            extras.push(o.extra.replace(Extra::None));
        }
        drop(extras);
        drop(objects);
        drop(take_dtor_queue());
    });
    crate::vm::gc::clear_roots();
    STORE.with(|s| {
        s.objects.clear();
        s.free_head.set([0; 2]);
        s.no_reuse.set(false);
        let mut s = s.handles.borrow_mut();
        s.serials.clear();
        s.free.clear();
    });
    drop(take_dtor_queue());
    DEFERRED_HANDLES.with(|d| d.borrow_mut().clear());
    set_no_dtors(false);
    crate::safepoint::assign(crate::safepoint::DTORS, false);
}

/// `iterator_init` takes a handle from the store for the C-level iterator
/// wrapper even though no PHP object is created. Handles taken this way are
/// released (LIFO, like any other) when the returned token is dropped.
pub struct IterHandle(u32);

impl IterHandle {
    pub fn take() -> IterHandle {
        IterHandle(STORE.with(|s| s.reserve_handle()))
    }
}

/// A handle-free token: a cloned `Frame` (reflection traces) never advances
/// the iterator, so it must not release a store slot it does not own.
const DETACHED: u32 = u32::MAX;

impl Clone for IterHandle {
    fn clone(&self) -> IterHandle {
        IterHandle(DETACHED)
    }
}

impl Drop for IterHandle {
    fn drop(&mut self) {
        let h = self.0;
        if h == DETACHED {
            return;
        }
        let _ = STORE.try_with(|s| {
            if (h as usize) < s.objects.borrow().len() {
                s.push_free(h);
            }
        });
    }
}

/// All live objects in handle order (for shutdown destructors and GC).
pub fn live_objects() -> Vec<ZObj> {
    STORE.with(|s| {
        s.objects
            .borrow()
            .iter()
            .filter_map(|slot| slot.upgrade().map(ZObj::from_rc))
            .collect()
    })
}

/// Look up a live object by handle.
pub fn object_by_handle(h: u32) -> Option<ZObj> {
    STORE.with(|s| {
        s.objects
            .borrow()
            .get(h as usize)
            .and_then(|slot| slot.upgrade())
            .map(ZObj::from_rc)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A previous request can push handles into `free` after `reset_store()`
    /// cleared `objects`; reusing one indexed past the vec (object.rs:249).
    #[test]
    fn insert_handle_skips_stale_handles() {
        let _request = crate::RequestGuard::begin();
        let first = bare_object();
        let second = bare_object();
        drop(first);
        STORE.with(|state| {
            state.push_free(468);
            assert_eq!(state.reserve_handle(), 1);
            state
                .handles
                .borrow_mut()
                .free
                .extend([second.handle(), 467]);
            assert_eq!(state.reserve_handle(), 3);
            assert!(state.owns_handle(&second));
        });
    }

    #[test]
    fn rooted_publication_skips_stale_heads_without_losing_the_next_handle() {
        let _request = crate::RequestGuard::begin();
        let live = bare_object();
        let free = bare_object();
        let handle = free.handle();
        drop(free);
        STORE.with(|state| state.push_free(live.handle()));
        let next = ZObj::new_with_root_from_iter(live.ce.clone(), [].into_iter());
        assert_eq!(next.handle(), handle);
        assert_ne!(next.gc_idx.get(), 0);
        assert!(ZObj::ptr_eq(
            &object_by_handle(live.handle()).unwrap(),
            &live
        ));
    }

    struct NativeCycle {
        object: ZObj,
        drops: Rc<Cell<usize>>,
    }

    impl NativeData for NativeCycle {
        fn trace(&self, visit: &mut dyn FnMut(&Zval)) {
            visit(&Zval::Obj(self.object.clone()));
        }
    }

    impl Drop for NativeCycle {
        fn drop(&mut self) {
            self.drops.set(self.drops.get() + 1);
        }
    }

    fn bare_object() -> ZObj {
        ZObj::new(
            crate::class::class_by_id(crate::class::reserve_class_id(&ZStr::from("test"))),
            Vec::new(),
            Extra::None,
        )
    }

    #[test]
    fn handle_is_reserved_but_cannot_upgrade_during_final_release() {
        struct Probe {
            handle: u32,
            ran: Rc<Cell<bool>>,
            unwind: bool,
        }
        impl NativeData for Probe {
            fn trace(&self, _: &mut dyn FnMut(&Zval)) {}
        }
        impl Drop for Probe {
            fn drop(&mut self) {
                STORE.with(|state| {
                    let slots = state.objects.borrow();
                    let slot = &slots[self.handle as usize];
                    assert!(!slot.is_empty());
                    assert!(slot.upgrade().is_none());
                });
                assert!(object_by_handle(self.handle).is_none());
                assert_eq!(crate::vm::gc::status().3, 0);
                assert_ne!(bare_object().handle(), self.handle);
                self.ran.set(true);
                if self.unwind {
                    std::panic::resume_unwind(Box::new(()));
                }
            }
        }

        let _request = crate::RequestGuard::begin();
        for unwind in [false, true] {
            let object = bare_object();
            let handle = object.handle();
            assert_eq!(FlexRc::weak_count(object.rc()), 0);
            object.note_possible_root();
            assert_eq!(crate::vm::gc::status().3, 1);
            assert_eq!(FlexRc::weak_count(object.rc()), 0);
            let lookup = object_by_handle(handle).unwrap();
            assert!(ZObj::ptr_eq(&lookup, &object));
            assert_eq!(object.refcount(), 2);
            lookup.drop_borrow();
            let ran = Rc::new(Cell::new(false));
            object
                .attach_native(Probe {
                    handle,
                    ran: ran.clone(),
                    unwind,
                })
                .unwrap();
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop(object)));
            assert_eq!(result.is_err(), unwind);
            assert!(ran.get());
            assert!(object_by_handle(handle).is_none());
            let replacement = bare_object();
            assert_eq!(replacement.handle(), handle);
            assert!(ZObj::ptr_eq(
                &object_by_handle(handle).unwrap(),
                &replacement
            ));
        }
    }

    #[test]
    fn retirement_clears_slots_even_during_a_scan_or_pool_borrow() {
        let _request = crate::RequestGuard::begin();
        let object = bare_object();
        let handle = object.handle();
        STORE.with(|state| {
            let slots = state.objects.borrow();
            let _pool = state.handles.borrow_mut();
            drop(object);
            assert!(slots[handle as usize].is_empty());
        });
        assert!(object_by_handle(handle).is_none());
        flush_deferred_handles();
        assert_eq!(bare_object().handle(), handle);
    }

    #[test]
    fn early_retirement_requires_a_removed_slot_and_preserves_reuse() {
        let _request = crate::RequestGuard::begin();
        let obj = bare_object();
        let handle = obj.handle();
        obj.set_flag(oflags::HANDLE_RELEASED);
        assert!(!ObjectSlots::already_removed(&obj));
        drop(obj);
        assert!(object_by_handle(handle).is_none());

        for reborrow in [false, true] {
            let old = bare_object();
            assert_eq!(old.handle(), handle);
            batch_release_gc_handles(std::iter::once(old.inner()));
            assert!(ObjectSlots::already_removed(&old));
            let replacement = bare_object();
            assert_eq!(replacement.handle(), handle);
            if reborrow {
                assert!(old.props.borrow().is_empty());
                assert!(!ObjectSlots::already_removed(&old));
            }
            drop(old);
            assert!(ZObj::ptr_eq(
                &replacement,
                &object_by_handle(handle).unwrap()
            ));
        }
    }

    #[test]
    fn failed_finish_does_not_publish_a_handle() {
        let _request = crate::RequestGuard::begin();
        let first = bare_object();
        let failed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            STORE.with(|state| {
                ObjectTailSlot::repeat(state.heap(), 3, Zval::Null)
                    .finish(|| std::panic::resume_unwind(Box::new(())), Some(state))
            })
        }));
        assert!(failed.is_err());
        assert!(object_by_handle(first.handle() + 1).is_none());
        assert_eq!(bare_object().handle(), first.handle() + 1);
    }

    #[cfg(target_pointer_width = "64")]
    #[test]
    fn exact_object_usage_with_and_without_weak_references() {
        use crate::mem::{calibrate, usage_now};

        assert_eq!(size_of::<ZObject>(), 112);
        let _request = crate::RequestGuard::begin();
        let ce = ClassEntry::shared(ClassEntry::placeholder(0, "usage".into()));
        warm_store();
        calibrate();
        // The test observer tracks the physical header and slots through
        // the last weak. Only the logical tail retires at last strong.
        for (count, physical, tail) in [
            (0, 80, 0),
            (1, 88, 0),
            (2, 96, 0),
            (3, 104, 40),
            (27, 296, 232),
            (40, 400, 336),
        ] {
            for keep_weak in [false, true] {
                let before = usage_now();
                let object =
                    ZObj::new_exact_iter(ce.clone(), (0..count).map(|_| Zval::Null), Extra::None);
                let weak = keep_weak.then(|| object.downgrade());
                assert_eq!(FlexRc::weak_count(object.rc()), usize::from(keep_weak));
                assert_eq!(usage_now() - before, physical + tail, "live count={count}");
                drop(object);
                if let Some(weak) = weak {
                    assert!(weak.upgrade().is_none());
                    assert_eq!(usage_now() - before, physical, "weak count={count}");
                    drop(weak);
                }
                assert_eq!(usage_now(), before, "released count={count}");
            }
        }
    }

    #[test]
    fn store_reset_retires_roots_before_reusing_a_static_owners_handle() {
        let _request = crate::RequestGuard::begin();
        let old = bare_object();
        old.note_possible_root();
        let old_index = old.gc_idx.get();
        assert_ne!(old_index, 0);
        reset_store();
        assert_eq!(old.gc_idx.get(), 0);
        assert_eq!(crate::vm::gc::status().3, 0);
        let new = bare_object();
        new.note_possible_root();
        assert_eq!(new.handle(), old.handle());
        assert_eq!(new.gc_idx.get(), old_index);
        old.note_possible_root();
        assert_eq!(old.gc_idx.get(), 0);
        drop(old);
        assert_eq!(crate::vm::gc::status().3, 1);
        assert_eq!(FlexRc::weak_count(new.rc()), 0);
        drop(new);
        assert_eq!(crate::vm::gc::status().3, 0);
    }

    #[test]
    fn reset_keeps_a_late_tail_from_debiting_a_reused_handle() {
        let _request = crate::RequestGuard::begin();
        let ce = ClassEntry::shared(ClassEntry::placeholder(0, "reset".into()));
        let allocate =
            || ZObj::new_exact_iter(ce.clone(), (0..27).map(|_| Zval::Null), Extra::None);
        let old = allocate();
        let weak = old.downgrade();
        reset_store();
        assert_ne!(old.flags() & oflags::FREE_CALLED, 0);
        assert!(object_by_handle(old.handle()).is_none());
        crate::mem::reset_request();
        crate::mem::calibrate();
        let new = allocate();
        assert_eq!(old.handle(), new.handle());
        let live = crate::mem::usage_now();
        drop(old);
        assert!(weak.upgrade().is_none());
        assert_eq!(crate::mem::usage_now(), live);
        assert!(ZObj::ptr_eq(&object_by_handle(new.handle()).unwrap(), &new));
    }

    #[test]
    fn default_slots_retain_each_owner_and_mark_shared_sources() {
        use crate::array::{ArrayHandle, ZArray};

        let _request = crate::RequestGuard::begin();
        for count in [4, 5, 12] {
            let ce = ClassEntry::shared(ClassEntry::placeholder(0, "defaults".into()));
            let text = ZStr::from_slice(b"owned default");
            let array = ArrayHandle::new(ZArray::new());
            let child = bare_object();
            let reference = ZRef::new(Zval::Long(7));
            let mut defaults = vec![
                Zval::Str(text.clone()),
                Zval::Arr(array.clone()),
                Zval::Obj(child.clone()),
                Zval::Ref(reference.clone()),
            ];
            defaults.resize(count, Zval::Undef);
            ce.defaults.replace(defaults);
            let object = ZObj::from_defaults(&ce);
            assert_eq!(object.props.borrow().len(), count);
            assert_eq!(text.rc_count(), 3);
            assert_eq!(ArrayHandle::strong_count(&array), 3);
            assert_eq!(child.refcount(), 3);
            assert_eq!(reference.refcount(), 3);
            assert!(reference.0.allocation.may_share_source());
            object.props.borrow_mut()[0] = Zval::Null;
            assert!(matches!(&ce.defaults.borrow()[0], Zval::Str(s) if ZStr::ptr_eq(s, &text)));
            drop(object);
            assert_eq!(text.rc_count(), 2);
            assert_eq!(ArrayHandle::strong_count(&array), 2);
            assert_eq!(child.refcount(), 2);
            assert_eq!(reference.refcount(), 2);
        }
    }

    #[test]
    fn implicit_defaults_bypass_the_table_only_after_evaluation() {
        let mut vm = Vm::new();
        assert_eq!(
            vm.run_direct(
                "class Typed { public int $a, $b, $c; }
             class Untyped {
                public $a { get => $this->a; }
                public $b { get => $this->b; }
                public $c { get => $this->c; }
             }
             new Typed; new Untyped;"
            ),
            0
        );
        for (name, typed) in [("Typed", true), ("Untyped", false)] {
            let ce = vm.find_class(name.as_bytes()).unwrap();
            assert!(ce.defaults_ready.get());
            {
                let mut defaults = ce.defaults.borrow_mut();
                let object = ZObj::from_defaults(&ce);
                let slots = object.props.borrow();
                assert_eq!(slots.len(), 3);
                assert!(slots.iter().all(|slot| if typed {
                    matches!(slot, Zval::Undef)
                } else {
                    matches!(slot, Zval::Null)
                }));
                ce.defaults_ready.set(false);
                defaults[1] = Zval::Ref(ZRef::new(Zval::Long(7)));
            }
            let object = ZObj::from_defaults(&ce);
            let slots = object.props.borrow();
            let Zval::Ref(reference) = &slots[1] else {
                panic!("lost default reference")
            };
            assert_eq!(reference.refcount(), 2);
            assert!(reference.0.allocation.may_share_source());
        }
    }

    #[test]
    fn native_creation_sees_unborrowed_defaults_before_handle_registration() {
        let _request = crate::RequestGuard::begin();
        let ce = ClassEntry::shared(ClassEntry::placeholder(0, "defaults".into()));
        ce.defaults.replace(vec![Zval::Long(1); 5]);
        let mut nested = None;
        let object = ZObj::from_defaults_with(ce.clone(), || {
            ce.defaults.borrow_mut()[4] = Zval::Long(2);
            nested = Some(ZObj::from_defaults(&ce));
            Extra::None
        });
        let nested = nested.unwrap();
        assert!(nested.handle() < object.handle());
        assert!(matches!(nested.props.borrow()[4], Zval::Long(2)));
        assert!(matches!(object.props.borrow()[4], Zval::Long(1)));
    }

    #[test]
    fn scalar_declarations_copy_current_slots_and_prehash_public_keys() {
        let mut vm = Vm::new();
        assert_eq!(
            vm.run_direct(
                "class Fields { public int $missing; public $empty; public int $number = 3;
                public bool $enabled = true; public float $ratio = 1.5;
                public string $prefix = ''; public string $text = 'abc'; } new Fields;"
            ),
            0
        );
        let ce = vm.find_class(b"Fields").unwrap();
        assert!(ce.default_kind == DefaultKind::Scalar);
        assert!(
            ce.slots
                .iter()
                .all(|info| info.name.cached_array_hash() != 0)
        );
        let copy_owner = ZObj::from_defaults(&ce);
        let copy = copy_owner.props.borrow();
        assert!(matches!(
            &copy[..],
            [
                Zval::Undef,
                Zval::Null,
                Zval::Long(3),
                Zval::Bool(true),
                Zval::Double(1.5),
                Zval::Str(prefix),
                Zval::Str(text)
            ] if prefix.is_empty() && text.as_bytes() == b"abc"
        ));
        let text = ZStr::from_slice(b"replacement");
        ce.defaults.borrow_mut()[5] = Zval::Long(-1);
        ce.defaults.borrow_mut()[6] = Zval::Double(-0.0);
        let scalars = ZObj::from_defaults(&ce);
        assert!(matches!(
            &scalars.props.borrow()[..],
            [Zval::Undef, Zval::Null, Zval::Long(3), Zval::Bool(true),
             Zval::Double(1.5), Zval::Long(-1), Zval::Double(n)] if n.is_sign_negative()
        ));
        ce.defaults.borrow_mut()[5] = Zval::Str(ZStr::interned_empty());
        ce.defaults.borrow_mut()[6] = Zval::Str(text.clone());
        let reference = ZRef::new(Zval::Long(9));
        ce.defaults.borrow_mut()[1] = Zval::Ref(reference.clone());
        let changed_owner = ZObj::from_defaults(&ce);
        let changed = changed_owner.props.borrow();
        assert!(matches!(changed[1], Zval::Ref(_)));
        assert!(matches!(&changed[5], Zval::Str(s) if s.counted().is_none()));
        assert_eq!(text.rc_count(), 3);
        assert!(reference.0.allocation.may_share_source());
        assert_eq!(reference.refcount(), 3);
    }

    #[test]
    fn scalar_defaults_and_clones_bulk_copy_only_owner_free_slots() {
        use crate::array::{ArrayHandle, ZArray};

        let _request = crate::RequestGuard::begin();
        let child = bare_object();
        let ce = child.ce.clone();
        let mut values = vec![
            Zval::Undef,
            Zval::Null,
            Zval::Str(ZStr::interned_empty()),
            Zval::Bool(true),
            Zval::Str(ZStr::one_byte(b'x')),
            Zval::Double(-0.0),
        ];
        let text = ZStr::interned(ZStr::from_slice(b"counted interned view").rc());
        assert!(text.is_interned() && text.counted().is_some());
        let array = ArrayHandle::new(ZArray::new());
        crate::vm::gc::register_immutable(&array);
        values.extend([
            Zval::Str(text.clone()),
            Zval::Arr(array.clone()),
            Zval::Obj(child.clone()),
        ]);
        let object = ZObj::allocate(
            ce,
            |heap| ObjectTailSlot::from_scalar_defaults(heap, &values),
            Extra::None,
        );
        drop(values);
        assert_eq!(text.rc_count(), 2);
        assert_eq!(ArrayHandle::strong_count(&array), 2);
        assert_eq!(child.refcount(), 2);

        struct Payload;
        crate::native_leaf!(Payload, Payload);
        let copy = object.clone_with_extra(Extra::Native(Box::new(Payload)));
        assert_ne!(object.handle(), copy.handle());
        assert!(matches!(*object.extra.borrow(), Extra::None));
        assert!(matches!(&*copy.extra.borrow(), Extra::Native(data) if data.is::<Payload>()));
        assert_eq!(text.rc_count(), 3);
        assert_eq!(ArrayHandle::strong_count(&array), 3);
        assert_eq!(child.refcount(), 3);
        drop(object);
        assert!(matches!(
            &copy.props.borrow()[..],
            [Zval::Undef, Zval::Null, Zval::Str(empty), Zval::Bool(true), Zval::Str(x),
             Zval::Double(n), Zval::Str(s), Zval::Arr(a), Zval::Obj(o)]
            if empty.is_empty() && x.as_bytes() == b"x" && n.is_sign_negative()
                && ZStr::ptr_eq(s, &text) && ArrayHandle::as_ptr(a) == ArrayHandle::as_ptr(&array)
                && ZObj::ptr_eq(o, &child)
        ));
        drop(copy);
        assert_eq!(text.rc_count(), 1);
        assert_eq!(ArrayHandle::strong_count(&array), 1);
        assert_eq!(child.refcount(), 1);
    }

    #[test]
    fn defaults_check_replaced_slots_in_place() {
        let _request = crate::RequestGuard::begin();
        let ce = ClassEntry::shared(ClassEntry::placeholder(0, "defaults".into()));
        ce.defaults.replace(vec![
            Zval::Null,
            Zval::Bool(false),
            Zval::Long(42),
            Zval::Double(-0.0),
            Zval::Undef,
            Zval::empty_str(),
            Zval::Str(ZStr::one_byte(b'/')),
        ]);
        let copy_owner = ZObj::from_defaults(&ce);
        let copy = copy_owner.props.borrow();
        assert!(
            matches!(&copy[..], [Zval::Null, Zval::Bool(false), Zval::Long(42),
            Zval::Double(n), Zval::Undef, Zval::Str(empty), Zval::Str(slash)]
            if n.is_sign_negative() && empty.is_empty() && slash.as_bytes() == b"/")
        );

        let child = bare_object();
        let reference = ZRef::new(Zval::Long(9));
        ce.defaults.borrow_mut()[1] = Zval::Obj(child.clone());
        ce.defaults.borrow_mut()[3] = Zval::Ref(reference.clone());
        let text = ZStr::from_slice(b"changed");
        ce.defaults.borrow_mut()[5] = Zval::Str(text.clone());
        ce.defaults.borrow_mut()[6] = Zval::new_arr();
        let updated_owner = ZObj::from_defaults(&ce);
        let updated = updated_owner.props.borrow();
        assert_eq!(text.rc_count(), 3);
        assert!(
            matches!(&updated[6], Zval::Arr(a) if crate::array::ArrayHandle::strong_count(a) == 2)
        );
        assert_eq!((child.refcount(), reference.refcount()), (3, 3));
        assert!(reference.0.allocation.may_share_source());
        drop(updated);
        drop(updated_owner);
        assert_eq!(text.rc_count(), 2);
        assert_eq!((child.refcount(), reference.refcount()), (2, 2));
    }

    #[test]
    fn mixed_defaults_retain_owners_after_reevaluation() {
        let _request = crate::RequestGuard::begin();
        let ce = ClassEntry::shared(ClassEntry::placeholder(0, "defaults".into()));
        ce.defaults.replace(vec![
            Zval::Undef,
            Zval::Null,
            Zval::Bool(false),
            Zval::Long(42),
            Zval::Double(1.5),
            Zval::empty_str(),
            Zval::new_arr(),
        ]);
        let copy_owner = ZObj::from_defaults(&ce);
        let copy = copy_owner.props.borrow();
        assert!(
            matches!(&copy[..], [Zval::Undef, Zval::Null, Zval::Bool(false),
            Zval::Long(42), Zval::Double(1.5), Zval::Str(s), Zval::Arr(_)] if s.is_empty())
        );
        let text = ZStr::from_slice(b"re-evaluated");
        let reference = ZRef::new(Zval::Long(1));
        ce.defaults.replace(vec![
            Zval::Str(text.clone()),
            Zval::new_arr(),
            Zval::Ref(reference.clone()),
        ]);
        let live_owner = ZObj::from_defaults(&ce);
        let live = live_owner.props.borrow();
        assert_eq!(text.rc_count(), 3);
        assert_eq!(reference.refcount(), 3);
        assert!(reference.0.allocation.may_share_source());
        drop(live);
        drop(live_owner);
        assert_eq!(text.rc_count(), 2);
        assert_eq!(reference.refcount(), 2);
    }

    #[test]
    fn prepared_tables_mark_references_at_each_tail_size() {
        let _request = crate::RequestGuard::begin();
        for count in [1, 2, 3, 9] {
            for from_iter in [false, true] {
                let shared = ZRef::new(Zval::Long(8));
                let mut props = vec![Zval::Null; count];
                props[count - 1] = Zval::Ref(shared.clone());
                let ce = bare_object().ce.clone();
                let object = if from_iter {
                    ZObj::new_exact_iter(ce, props.iter().map(Vm::separate_clone_prop), Extra::None)
                } else {
                    ZObj::from_slice_owned(ce, props.as_slice(), Extra::None)
                };
                assert!(shared.0.allocation.may_share_source());
                assert_eq!(shared.refcount(), 3);
                drop(object);
                assert_eq!(shared.refcount(), 2);
            }
        }
    }

    #[test]
    fn cloned_slots_separate_sole_references_and_mark_retained_sources() {
        let _request = crate::RequestGuard::begin();
        for count in [2, 3, 4, 5, 10] {
            let mut props = vec![Zval::Null; count];
            let shared = ZRef::new(Zval::Long(8));
            props[0] = Zval::Ref(ZRef::new(Zval::Long(7)));
            props[count - 1] = Zval::Ref(shared.clone());
            let object = ZObj::allocate(
                bare_object().ce.clone(),
                // Model the original table before any copy marks its sources.
                |heap| ObjectTailSlot::from_iter(heap, props.iter().map(clone_slot)),
                Extra::None,
            );
            drop(props);
            assert!(!shared.0.allocation.may_share_source());
            let copy = object.clone_with_extra(Extra::None);
            assert!(matches!(copy.props.borrow()[0], Zval::Long(7)));
            assert!(
                matches!(&copy.props.borrow()[count - 1], Zval::Ref(r) if ZRef::ptr_eq(r, &shared))
            );
            assert!(shared.0.allocation.may_share_source());
            assert_eq!(shared.refcount(), 3);
            drop(copy);
            assert_eq!(shared.refcount(), 2);
        }
    }

    #[test]
    fn scalar_prefix_stops_before_each_kind_of_owner_at_either_alignment() {
        let _request = crate::RequestGuard::begin();
        let reference = ZRef::new(Zval::Long(42));
        let text = ZStr::from_slice(b"owned property");
        for len in 0..=9 {
            let mut slots: Vec<_> = [
                Zval::Null,
                Zval::Long(1),
                Zval::Bool(false),
                Zval::Double(0.25),
                Zval::Undef,
            ]
            .into_iter()
            .cycle()
            .take(len)
            .collect();
            STORE.with(|state| assert_eq!(state.release_property_prefix(&mut slots, 0), len));
            slots.extend([
                Zval::Str(text.clone()),
                Zval::Ref(reference.clone()),
                Zval::Str(text.clone()),
            ]);
            STORE.with(|state| assert_eq!(state.release_property_prefix(&mut slots, 0), len + 1));
            assert_eq!(text.rc_count(), 2);
            assert_eq!(reference.refcount(), 2);
            assert!(matches!(slots[len + 1], Zval::Ref(_)));
            drop(slots);
            assert_eq!(text.rc_count(), 1);
            assert_eq!(reference.refcount(), 1);
        }
    }

    #[test]
    fn rooted_scalar_tables_release_keys_and_handles_before_reuse() {
        use crate::array::ZArray;

        let _request = crate::RequestGuard::begin();
        let ce = bare_object().ce.clone();
        let text = ZStr::from_slice(b"shared key");
        for count in [2, 5] {
            let mut table = ZArray::new();
            table.set(Key::Str(text.clone()), Zval::Long(7));
            assert!(table.has_only_scalars());
            let mut props = vec![Zval::Str(text.clone()), Zval::arr(table)];
            props.resize(count, Zval::Null);
            let parent = ZObj::new(ce.clone(), props, Extra::None);
            let handle = parent.handle();
            drop(parent.clone());
            assert_eq!(crate::vm::gc::status().3, 1);
            assert_eq!(text.rc_count(), 3);
            drop(parent);
            assert_eq!(text.rc_count(), 1);
            assert_eq!(crate::vm::gc::status().3, 0);
            assert_eq!(bare_object().handle(), handle);
        }
    }

    #[test]
    fn tail_properties_recheck_repeated_owners_and_retire_slots() {
        use crate::array::{ArrayHandle, ZArray};

        let _request = crate::RequestGuard::begin();
        let ce = bare_object().ce.clone();
        let text = ZStr::from_slice(b"held");
        let child = bare_object();
        drop(child.clone());
        let array = ArrayHandle::new(ZArray::from_list(vec![Zval::Str(text.clone())]));
        let roots = crate::vm::gc::status().3;
        for (rooted, final_array) in [(false, false), (false, true), (true, false), (true, true)] {
            let items = if final_array {
                ArrayHandle::new(ZArray::from_list(vec![Zval::Str(text.clone())]))
            } else {
                array.clone()
            };
            let parent = ZObj::new(
                ce.clone(),
                vec![
                    Zval::Str(text.clone()),
                    Zval::Arr(items.clone()),
                    Zval::Obj(child.clone()),
                    Zval::Long(42),
                    Zval::Arr(items),
                    Zval::Obj(child.clone()),
                    Zval::Undef,
                ],
                Extra::None,
            );
            let handle = parent.handle();
            if rooted {
                drop(parent.clone());
            }
            assert_eq!(crate::vm::gc::status().3, roots + usize::from(rooted));
            drop(parent);
            assert_eq!(crate::vm::gc::status().3, roots);
            assert_eq!(child.refcount(), 1);
            assert_eq!(ArrayHandle::strong_count(&array), 1);
            assert_eq!(text.rc_count(), 2);
            assert_eq!(bare_object().handle(), handle);
        }
    }

    #[test]
    fn a_leaf_array_with_an_object_still_defers_parent_handle_reuse() {
        use crate::array::ZArray;

        let _request = crate::RequestGuard::begin();
        let child = bare_object();
        child.set_flag(oflags::NATIVE_DTOR);
        let ce = child.ce.clone();
        let child_handle = child.handle();
        let table = ZArray::from_list(vec![Zval::Obj(child)]);
        assert!(!table.has_only_scalars());
        let parent = ZObj::new(ce, vec![Zval::arr(table)], Extra::None);
        let handle = parent.handle();
        drop(parent);
        let other = bare_object();
        assert_ne!(other.handle(), handle);
        let queue = take_dtor_queue();
        assert_eq!(queue.len(), 1);
        assert_eq!(queue[0].handle, child_handle);
        drop(queue);
        flush_deferred_handles();
        assert_eq!(bare_object().handle(), handle);
    }

    #[test]
    fn detached_properties_queue_children_in_order_before_handle_reuse() {
        let _request = crate::RequestGuard::begin();
        let queued = bare_object();
        queued.set_flag(oflags::NATIVE_DTOR);
        let first = bare_object();
        let last = bare_object();
        first.set_flag(oflags::NATIVE_DTOR);
        last.set_flag(oflags::NATIVE_DTOR);
        let expected = [queued.handle(), first.handle(), last.handle()];
        drop(queued);
        let parent = ZObj::new(
            first.ce.clone(),
            vec![
                Zval::Obj(first),
                Zval::Null,
                Zval::Long(7),
                Zval::new_arr(),
                Zval::Obj(last),
            ],
            Extra::None,
        );
        let handle = parent.handle();
        drop(parent.clone());
        drop(parent);
        assert_eq!(crate::vm::gc::status().3, 0);
        let other = bare_object();
        assert_ne!(other.handle(), handle);
        let queue = take_dtor_queue();
        assert_eq!(queue.iter().map(|o| o.handle).collect::<Vec<_>>(), expected);
        drop(queue);
        flush_deferred_handles();
        assert_eq!(bare_object().handle(), handle);
    }

    #[test]
    fn plain_child_prefix_stops_before_a_nested_destructor() {
        let _request = crate::RequestGuard::begin();
        let leaf = bare_object();
        let leaf_handle = leaf.handle();
        let shared = bare_object();
        let child = ZObj::new(
            leaf.ce.clone(),
            vec![Zval::Obj(leaf), Zval::Obj(shared.clone())],
            Extra::None,
        );
        let child_handle = child.handle();
        let witness = bare_object();
        let witness_handle = witness.handle();
        witness.set_flag(oflags::NATIVE_DTOR);
        let parent = ZObj::new(
            witness.ce.clone(),
            vec![Zval::Obj(bare_object()), Zval::Obj(witness)],
            Extra::None,
        );
        let parent_handle = parent.handle();
        drop(parent.clone());
        drop(child.clone());
        assert_eq!(crate::vm::gc::status().3, 2);
        let mut slots = [Zval::Obj(child), Zval::Null, Zval::Obj(parent)];
        STORE.with(|state| {
            assert_eq!(
                state.release_property_prefix(&mut slots, ObjectState::CHILD_DEPTH),
                2
            );
            assert!(state.dtors.borrow().is_empty());
        });
        assert!(object_by_handle(leaf_handle).is_none());
        assert!(object_by_handle(child_handle).is_none());
        assert_eq!(shared.refcount(), 1);
        assert_ne!(shared.gc_idx.get(), 0);
        assert_eq!(crate::vm::gc::status().3, 1);
        drop(slots);
        let queue = take_dtor_queue();
        assert_eq!(queue.len(), 1);
        assert_eq!(queue[0].handle, witness_handle);
        let reused = bare_object();
        assert_ne!(reused.handle(), parent_handle);
        drop(queue);
        flush_deferred_handles();
        assert_eq!(bare_object().handle(), parent_handle);
    }

    #[test]
    fn nested_releases_unregister_roots_before_reusing_handles() {
        let _request = crate::RequestGuard::begin();
        let child = bare_object();
        let child_handle = child.handle();
        drop(child.clone());
        let parent = ZObj::new(child.ce.clone(), vec![Zval::Obj(child)], Extra::None);
        let parent_handle = parent.handle();
        drop(parent.clone());
        assert_eq!(crate::vm::gc::status().3, 2);
        drop(parent);
        assert_eq!(crate::vm::gc::status().3, 0);
        let first = bare_object();
        let second = bare_object();
        assert_eq!(
            (first.handle(), second.handle()),
            (parent_handle, child_handle)
        );
    }

    #[cfg(feature = "heap-accounting-shadow")]
    #[test]
    fn object_charge_lasts_until_its_final_weak_header() {
        use crate::mem;
        let _request = crate::RequestGuard::begin();
        let ce = crate::class::class_by_id(crate::class::reserve_class_id(&ZStr::from("test")));
        let make = || ZObj::new(ce.clone(), Vec::new(), Extra::None);
        drop(make()); // reserve the object store and free-list slots
        mem::calibrate();
        let object = make();
        let weak = object.downgrade();
        let other = object.downgrade();
        assert!(WeakZObj::ptr_eq(&weak, &other));
        let (live, observed_live) = mem::accounting_comparison();
        assert_eq!(live.usage, observed_live.usage);
        drop(object);
        assert!(weak.upgrade().is_none());
        drop(other);
        let (dead, observed_weak) = mem::accounting_comparison();
        assert_eq!(live.usage, dead.usage);
        assert_eq!(observed_live.usage, observed_weak.usage);
        drop(weak);
        let (owned_end, observed_end) = mem::accounting_comparison();
        assert!(dead.usage > owned_end.usage);
        assert_eq!(owned_end.usage, observed_end.usage);
    }

    #[test]
    fn read_pins_do_not_buffer_roots() {
        let _request = crate::RequestGuard::begin();
        let object = bare_object();
        let reference = ZRef::new(Zval::new_arr());
        drop(object.clone().into_read_pin());
        drop(reference.clone().into_read_pin());
        assert_eq!(crate::vm::gc::status().3, 0);
        assert_eq!(object.refcount(), 1);
        assert_eq!(reference.refcount(), 1);
    }

    #[test]
    fn stack_cleanup_rechecks_buffered_objects_before_the_last_owner() {
        use crate::kernel::vec::reset_stack_values;

        let _request = crate::RequestGuard::begin();
        let object = bare_object();
        object.set_flag(oflags::NATIVE_DTOR);
        let handle = object.handle();
        let mut first = [Zval::Obj(object.clone())];
        assert!(!object.is_buffered_and_shared());
        reset_stack_values(&mut first);
        assert_eq!(crate::vm::gc::status().3, 1);
        assert!(!object.is_buffered_and_shared());
        let second = object.clone();
        assert!(object.is_buffered_and_shared());
        let mut slots = [Zval::Obj(object), Zval::Long(1), Zval::Obj(second)];
        reset_stack_values(&mut slots);
        assert!(slots.iter().all(Zval::is_undef));
        let queue = take_dtor_queue();
        assert_eq!(queue.len(), 1);
        assert_eq!(queue[0].handle, handle);
        drop(queue);
        assert_eq!(crate::vm::gc::status().3, 0);
    }

    #[test]
    fn object_reads_preserve_existing_roots_and_weak_handles() {
        let _request = crate::RequestGuard::begin();
        let object = bare_object();
        let weak = object.downgrade();
        for _ in 0..16 {
            object.clone().drop_borrow();
        }
        assert_eq!(object.refcount(), 1);
        assert_eq!(crate::vm::gc::status().3, 0);
        drop(object.clone());
        ZObj::from_rc(weak.upgrade().unwrap()).drop_borrow();
        assert_eq!(object.refcount(), 1);
        assert_eq!(crate::vm::gc::status().3, 1);
        object.drop_borrow();
        assert!(weak.upgrade().is_none());
        assert_eq!(crate::vm::gc::status().3, 0);
    }

    #[cfg(target_pointer_width = "64")]
    #[test]
    fn read_pins_preserve_php_value_layout() {
        // Growing these values changes allocation sizes and OOM diagnostics.
        use std::mem::size_of;
        assert_eq!(size_of::<ZObj>(), size_of::<usize>());
        assert_eq!(size_of::<ZRef>(), size_of::<usize>());
        assert_eq!(size_of::<Zval>(), 2 * size_of::<usize>());
        assert_eq!(size_of::<ReadPin<ZObj>>(), size_of::<ZObj>());
        assert_eq!(size_of::<ReadPin<ZRef>>(), size_of::<ZRef>());
    }

    #[test]
    fn root_suppression_is_restored_after_host_unwind() {
        let _request = crate::RequestGuard::begin();
        let object = bare_object();
        let result = std::panic::catch_unwind(|| {
            crate::vm::gc::suppress_roots(|| panic!("host callback failed"));
        });
        assert!(result.is_err());
        drop(object.clone());
        assert_eq!(crate::vm::gc::status().3, 1);
    }

    #[test]
    fn clones_of_read_pins_are_owning_handles() {
        let _request = crate::RequestGuard::begin();
        let object = bare_object().into_read_pin();
        let reference = ZRef::new(Zval::new_arr()).into_read_pin();
        drop(object.owning_clone());
        drop(reference.owning_clone());
        assert_eq!(crate::vm::gc::status().3, 2);
        drop(object);
        drop(reference);
        assert_eq!(crate::vm::gc::status().3, 0);
    }

    #[test]
    fn destructor_suppression_ends_with_the_release_batch() {
        let _request = crate::RequestGuard::begin();
        let object = bare_object();
        object.set_flag(oflags::NATIVE_DTOR);
        let handle = object.handle();
        set_no_dtors(true);
        drop(object);
        set_no_dtors(false);
        assert!(take_dtor_queue().is_empty());
        let next = bare_object();
        assert_eq!(next.handle(), handle);
        next.set_flag(oflags::NATIVE_DTOR);
        drop(next);
        assert!(dtors_pending());
        let queue = take_dtor_queue();
        assert_eq!(queue.len(), 1);
        assert_eq!(queue[0].handle, handle);
    }

    #[test]
    fn last_object_read_pin_still_queues_destructor() {
        let _request = crate::RequestGuard::begin();
        let object = bare_object();
        object.set_flag(oflags::NATIVE_DTOR);
        let weak = object.downgrade();
        drop(object.into_read_pin());
        let queue = take_dtor_queue();
        assert_eq!(queue.len(), 1);
        assert_ne!(queue[0].flags.get() & oflags::DESTRUCTOR_CALLED, 0);
        assert!(weak.upgrade().is_some());
        drop(queue);
        assert!(weak.upgrade().is_none());
    }

    #[test]
    fn last_reference_read_pin_releases_buffered_root() {
        let _request = crate::RequestGuard::begin();
        let reference = ZRef::new(Zval::new_arr());
        let weak = crate::kernel::rc::KernelRc::downgrade(&reference.0);
        drop(reference.clone());
        assert_eq!(crate::vm::gc::status().3, 1);
        reference.drop_borrow();
        assert!(weak.upgrade().is_none());
        assert_eq!(crate::vm::gc::status().3, 0);
    }

    #[test]
    fn request_boundary_releases_cycles_with_gc_disabled() {
        let drops = Rc::new(Cell::new(0));
        for i in 1..=32 {
            let request = crate::RequestGuard::begin();
            crate::vm::gc::set_enabled(false);
            let o = bare_object();
            let weak = o.downgrade();
            o.extra.replace(Extra::Native(Box::new(NativeCycle {
                object: o.clone(),
                drops: drops.clone(),
            })));
            drop(o);
            assert!(weak.upgrade().is_some());
            // Also cover cycles containing only references/arrays.
            let r = ZRef::new(Zval::Null);
            let weak_ref = crate::kernel::rc::KernelRc::downgrade(&r.0);
            r.set(Zval::Ref(r.clone()));
            drop(r);
            drop(request);
            assert!(weak.upgrade().is_none());
            assert!(weak_ref.upgrade().is_none());
            assert_eq!(drops.get(), i);
            assert!(live_objects().is_empty());
        }
    }

    #[test]
    fn native_identity_does_not_own_objects_or_follow_reused_handles() {
        let request = crate::RequestGuard::begin();
        let old = bare_object();
        let strong = old.refcount();
        let weak = FlexRc::weak_count(&old.0);
        crate::mem::calibrate();
        let charged = crate::mem::usage_now();
        let identity = ObjectIdentity::capture(&old).unwrap();
        assert_eq!(crate::mem::usage_now(), charged);
        let (again, allocations) =
            crate::mem::measure_untracked(|| ObjectIdentity::capture(&old).unwrap());
        assert_eq!(again.serial, identity.serial);
        assert_eq!(allocations, 0);
        assert_eq!(crate::mem::usage_now(), charged);
        assert_eq!(old.refcount(), strong);
        assert_eq!(FlexRc::weak_count(&old.0), weak);
        assert!(ZObj::ptr_eq(&identity.resolve().unwrap(), &old));
        assert_eq!(old.refcount(), strong);
        let handle = old.handle();
        drop(old);
        let new = bare_object();
        assert_eq!(new.handle(), handle);
        assert!(identity.resolve().is_none());
        let replacement = ObjectIdentity::capture(&new).unwrap();
        assert!(replacement.resolve().is_some());
        assert!(identity.resolve().is_none());
        let copy = new.clone_with_extra(Extra::None);
        let copied = ObjectIdentity::capture(&copy).unwrap();
        assert_ne!(copied.serial, replacement.serial);
        assert!(ZObj::ptr_eq(&copied.resolve().unwrap(), &copy));
        drop(copy);
        drop(new);
        drop(request);
    }

    #[test]
    fn native_identity_is_retired_across_requests_even_if_old_object_survives() {
        let request = crate::RequestGuard::begin();
        let old = bare_object();
        let identity = ObjectIdentity::capture(&old).unwrap();
        drop(request);
        let request = crate::RequestGuard::begin();
        let new = bare_object();
        assert_eq!(old.handle(), new.handle());
        assert!(ObjectIdentity::capture(&old).is_none());
        assert!(identity.resolve().is_none());
        drop(old);
        assert!(ObjectIdentity::capture(&new).unwrap().resolve().is_some());
        drop(new);
        drop(request);
    }

    #[test]
    fn old_request_object_cannot_erase_a_reused_handle() {
        let request = crate::RequestGuard::begin();
        let old = bare_object();
        drop(request);
        let request = crate::RequestGuard::begin();
        let new = bare_object();
        assert_eq!(old.handle(), new.handle());
        drop(old);
        assert!(ZObj::ptr_eq(&object_by_handle(new.handle()).unwrap(), &new));
        drop(new);
        drop(request);
    }
}
