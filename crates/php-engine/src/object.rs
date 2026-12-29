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
use crate::kernel::rc::{KernelRc, KernelWeak};
use crate::kernel::vec::{clone_default_slot, clone_slot};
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
pub struct WeakZObj(KernelWeak<ZObject>);

impl WeakZObj {
    #[inline(always)]
    pub fn new() -> Self {
        Self(KernelWeak::new())
    }

    #[inline(always)]
    pub(crate) fn from_rc(object: &KernelRc<ZObject>) -> Self {
        Self(KernelRc::downgrade(object))
    }

    #[inline(always)]
    pub(crate) fn upgrade(&self) -> Option<KernelRc<ZObject>> {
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
    /// active __get/__set/__isset/__unset guards: (prop name, kind bits)
    pub guards: Vec<(ZStr, u8)>,
    /// property-table order after a sort reordered it (`array_sort` moves
    /// the HashTable entries, not the values); `None` = slot order then dynamics
    pub prop_order: Option<Vec<Key>>,
    /// Per-slot flags (`SLOT_*`) for declared properties with index >= 8.
    pub slot_flags_overflow: Vec<u8>,
}

/// Two inline slots occupy the same space as the vector descriptor. Wider
/// tables retain tag 5 so compiled property guards use their heap path.
#[repr(C, u8)]
pub enum ObjectProps {
    Empty = 0,
    One([Zval; 1]) = 1,
    Two([Zval; 2]) = 2,
    Heap(OwnedVec<Zval>) = 5,
}

impl Default for ObjectProps {
    #[inline(always)]
    fn default() -> Self {
        Self::Empty
    }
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

impl ObjectProps {
    #[inline(always)]
    pub(crate) fn empty() -> Self {
        Self::Empty
    }

    #[inline(always)]
    pub(crate) fn from_one(a: Zval) -> Self {
        Self::One([a])
    }

    #[inline(always)]
    pub(crate) fn from_two(a: Zval, b: Zval) -> Self {
        Self::Two([a, b])
    }

    #[inline(always)]
    pub(crate) fn from_slice(slice: &[Zval]) -> Self {
        Self::map_slice(slice, copy_property::<false>)
    }

    #[inline]
    pub(crate) fn from_defaults(ce: &ClassEntry) -> Self {
        // Uniform tables have one implicit default per declaration. Once
        // initialized, neither the values nor the length require a borrow.
        if ce.defaults_ready.get() {
            let slots = 0..ce.slots.len();
            match ce.default_kind {
                DefaultKind::Undef => {
                    return Self::Heap(OwnedVec::from_exact_iter(slots.map(|_| Zval::Undef)));
                }
                DefaultKind::Null => {
                    return Self::Heap(OwnedVec::from_exact_iter(slots.map(|_| Zval::Null)));
                }
                DefaultKind::Scalar => {
                    // Read the current table, including after cache resets.
                    // clone_slot copies immortal strings directly and retains
                    // counted strings, including interned declaration views.
                    return Self::map_slice(&ce.defaults.borrow(), |value| match value {
                        Zval::Undef
                        | Zval::Null
                        | Zval::Bool(_)
                        | Zval::Long(_)
                        | Zval::Double(_)
                        | Zval::Str(_) => clone_slot(value),
                        _ => copy_other_property::<false>(value),
                    });
                }
                DefaultKind::General => {}
            }
        }
        // A reevaluated constant can acquire a new owner. Inspect the
        // current slots under a single borrow, including on cache hits.
        Self::from_slice(&ce.defaults.borrow())
    }

    /// Copy directly from each source slot into its final location. In
    /// particular the heap path need not route each value through Option<Zval>.
    #[inline(always)]
    fn map_slice(slice: &[Zval], copy: impl Fn(&Zval) -> Zval) -> Self {
        match slice {
            [] => Self::Empty,
            [a] => Self::from_one(copy(a)),
            [a, b] => Self::from_two(copy(a), copy(b)),
            many => Self::map_heap(many, copy),
        }
    }

    // Keep allocation and partial-initialization cleanup out of inline
    // object construction. The exact iterator publishes each owner once.
    #[inline(never)]
    fn map_heap(values: &[Zval], copy: impl Fn(&Zval) -> Zval) -> Self {
        Self::Heap(OwnedVec::from_exact_iter(values.iter().map(copy)))
    }

    #[inline(always)]
    pub(crate) fn from_exact_iter(iter: impl ExactSizeIterator<Item = Zval>) -> Self {
        // Mark only references retained after any per-slot separation.
        // This also covers constructors that move an existing vector.
        let mut iter = iter.inspect(ZObj::mark_shared_source);
        match iter.len() {
            0 => Self::Empty,
            1 => Self::One([iter.next().unwrap()]),
            2 => {
                let a = iter.next().unwrap();
                let b = iter.next().unwrap();
                Self::Two([a, b])
            }
            _ => Self::Heap(OwnedVec::from_exact_iter(iter)),
        }
    }

    /// An existing table already selects inline or heap storage. Keep
    /// that choice when copying it instead of decoding its length again.
    #[inline]
    fn map_values(&self, copy: impl Fn(&Zval) -> Zval) -> Self {
        match self {
            Self::Empty => Self::Empty,
            Self::One([a]) => Self::from_one(copy(a)),
            Self::Two([a, b]) => Self::from_two(copy(a), copy(b)),
            Self::Heap(values) => Self::map_heap(values, copy),
        }
    }

    #[inline]
    pub(crate) fn copy_values(&self) -> Self {
        // A lazy initialization snapshot belongs to the same instance.
        self.map_values(clone_slot)
    }

    #[cfg(test)]
    pub(crate) fn capacity(&self) -> usize {
        match self {
            Self::Empty | Self::One(_) | Self::Two(_) => 2,
            Self::Heap(v) => v.capacity(),
        }
    }

    #[cfg(test)]
    pub(crate) fn reserve(&mut self, additional: usize) {
        match self {
            Self::Heap(v) => v.reserve(additional),
            other => {
                let old = std::mem::take(other);
                let mut vec = OwnedVec::with_capacity(old.len() + additional);
                match old {
                    Self::Empty => {}
                    Self::One([a]) => vec.push(a),
                    Self::Two([a, b]) => {
                        vec.push(a);
                        vec.push(b);
                    }
                    Self::Heap(_) => unreachable!(),
                }
                *other = Self::Heap(vec);
            }
        }
    }

    #[inline]
    pub(crate) fn retire_slots(&mut self) {
        match self {
            Self::Empty => {}
            Self::One(_) | Self::Two(_) => *self = Self::Empty,
            Self::Heap(v) => v.retire_slots(),
        }
    }
}

impl std::ops::Deref for ObjectProps {
    type Target = [Zval];

    #[inline(always)]
    fn deref(&self) -> &[Zval] {
        match self {
            Self::Empty => &[],
            Self::One(v) => v,
            Self::Two(v) => v,
            Self::Heap(v) => v,
        }
    }
}

impl std::ops::DerefMut for ObjectProps {
    #[inline(always)]
    fn deref_mut(&mut self) -> &mut [Zval] {
        match self {
            Self::Empty => &mut [],
            Self::One(v) => v,
            Self::Two(v) => v,
            Self::Heap(v) => v,
        }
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
    pub props: RefCell<ObjectProps>,
    /// dynamic properties (and the order they were added)
    pub dyn_props: RefCell<Option<BoxArray>>,
    pub extra: RefCell<Extra>,
    /// rarely used magic-method recursion guards, sort order, and overflow slot flags
    pub cold: RefCell<Option<Box<ObjectCold>>>,
    /// the object's property table's `nInternalPointer` (reset/next/prev)
    pub pos: Cell<u32>,
    /// Transient dense GC node index during cycle collection (`u32::MAX` = unvisited).
    pub(crate) gc_mark: Cell<u32>,
}

#[cfg(target_pointer_width = "64")]
const _: () = {
    assert!(size_of::<WeakZObj>() == 8);
    assert!(size_of::<Option<WeakZObj>>() == 8);
    assert!(size_of::<ObjectProps>() == 40);
    assert!(size_of::<Extra>() == 24);
    // The two KernelRc counts and the payload fit the 160-byte slab.
    assert!(size_of::<ZObject>() + 2 * size_of::<usize>() <= 160);
};

impl ZObject {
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
    STORE.with(|s| s.handles.borrow_mut().no_reuse = v);
}

pub fn no_reuse() -> bool {
    STORE.with(|s| s.handles.borrow().no_reuse)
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
        STORE.with(|store| {
            let mut store = store.handles.borrow_mut();
            let handle = object.handle();
            let weak = store.objects.get(handle as usize)?.as_ref()?;
            if !std::ptr::eq(weak.as_ptr(), &**object) {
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
        STORE.with(|store| {
            let store = store.handles.borrow();
            if store.serials.get(self.handle as usize) != Some(&self.serial) {
                return None;
            }
            store
                .objects
                .get(self.handle as usize)?
                .as_ref()?
                .upgrade()
                .filter(|object| object.flags.get() & oflags::HAS_IDENTITY != 0)
                .map(ZObj::from_rc)
                .map(ZObj::into_read_pin)
        })
    }
}

struct Store {
    // Additional identity metadata is uncharged. The store's bootstrap weak
    // handle is removed by ZObject::drop before the rest of the payload drops.
    serials: Vec<u64>,
    objects: OwnedVec<Option<KernelWeak<ZObject>>>,
    // Keep both handles of a release pair next to the table descriptor.
    // Replacing a temporary and then its owner need not touch the spill vector.
    free_head: [u32; 2],
    free: Vec<u32>,
    // `EG_FLAGS_OBJECT_STORE_NO_REUSE`: during `objects_store_call_destructors`
    // a freed handle is NOT put back on the free list.
    no_reuse: bool,
    /// Mirror of `GC_FLAG_PENDING` so `ZObject::drop` checks it without a second TLS lookup.
    gc_pending: bool,
}

#[inline]
pub(crate) fn set_store_gc_pending(v: bool) {
    let _ = STORE.try_with(|s| {
        if let Ok(mut s) = s.handles.try_borrow_mut() {
            s.gc_pending = v;
        }
    });
}

impl Store {
    #[inline]
    fn owns_handle(&self, object: &ZObject) -> bool {
        self.objects
            .get(object.handle as usize)
            .and_then(Option::as_ref)
            .is_some_and(|weak| std::ptr::eq(weak.as_ptr(), object))
    }

    /// Recheck identity after any nested releases. An inert object from a
    /// previous request must never retire a newer occupant of its handle.
    #[inline]
    fn release_handle(&mut self, object: &ZObject, defer_dtor: bool) {
        let h = object.handle;
        let Some(slot) = self.objects.get_mut(h as usize) else {
            return;
        };
        if !slot
            .as_ref()
            .is_some_and(|weak| std::ptr::eq(weak.as_ptr(), object))
        {
            return;
        }
        *slot = None;
        if defer_dtor || self.gc_pending {
            Self::defer_handle(h);
        } else if !self.no_reuse {
            self.push_free(h);
        }
    }

    // Keep deferred-list TLS out of ordinary final releases.
    #[cold]
    #[inline(never)]
    fn defer_handle(h: u32) {
        let _ = DEFERRED_HANDLES.try_with(|d| d.borrow_mut().push(h));
    }

    #[inline]
    fn push_free(&mut self, h: u32) {
        debug_assert_ne!(h, 0);
        let [head, older] = self.free_head;
        self.free_head = [h, head];
        if older != 0 {
            self.free.push(older);
        }
    }

    // A late release from an earlier request can leave a stale handle on
    // either free list. Consume the inline pair before touching the spill.
    #[inline]
    fn insert_handle(&mut self, owner: Option<KernelWeak<ZObject>>) -> u32 {
        while self.free_head[0] != 0 {
            let [head, older] = self.free_head;
            self.free_head = [older, 0];
            if let Some(slot @ None) = self.objects.get_mut(head as usize) {
                *slot = owner;
                return head;
            }
        }
        // The vector already sends growth to a cold path. Only spills
        // and the initial reservation of handle zero need special handling.
        let handle = self.objects.len();
        if self.free.is_empty() && handle != 0 {
            self.objects.push_retained(owner);
            return handle as u32;
        }
        self.insert_uncached_handle(owner)
    }

    // Refill both inline slots in LIFO order. They are checked for stale
    // entries by insert_handle, just like individually released handles.
    #[inline]
    fn refill_free_head(&mut self) {
        self.free_head = [self.free.pop().unwrap_or(0), self.free.pop().unwrap_or(0)];
    }

    // Keep spill lookup and initial setup off the inline reuse path.
    #[inline(never)]
    fn insert_uncached_handle(&mut self, owner: Option<KernelWeak<ZObject>>) -> u32 {
        while let Some(handle) = self.free.pop() {
            if let Some(slot @ None) = self.objects.get_mut(handle as usize) {
                *slot = owner;
                self.refill_free_head();
                return handle;
            }
        }
        if self.objects.is_empty() {
            self.objects.push_retained(None); // handle zero is reserved
        }
        let handle = self.objects.len();
        debug_assert!(handle >= self.serials.len());
        self.objects.push_retained(owner);
        handle as u32
    }
}

/// `objects_store_init(&EG(objects_store), 1024)`: the store starts with
/// its initial buckets inside the request baseline, so the first objects a
/// script creates do not show up in memory_get_usage(). Called from
/// `start_request`, just before the request's `mem::calibrate()`.
pub(crate) fn warm_store() {
    STORE.with(|s| {
        let mut s = s.handles.borrow_mut();
        let extra = 1024usize.saturating_sub(s.objects.capacity());
        if extra != 0 {
            s.objects.reserve_exact(extra);
        }
        let extra = 1024usize.saturating_sub(s.serials.capacity());
        if extra != 0 {
            s.serials.reserve_exact(extra);
        }
    });
}

// A final release can unlink a root and retire its handle with one TLS
// lookup. Keep the borrows independent: dropping a property can register
// new roots or queue destructors while its parent's handle is reserved.
struct ObjectState {
    roots: RefCell<RootBuffer>,
    handles: RefCell<Store>,
    dtors: RefCell<Vec<KernelRc<ZObject>>>,
}

impl ObjectState {
    // Bound the speculative walk. Ordinary drop glue handles deeper chains.
    const CHILD_DEPTH: u8 = 8;

    /// The kernel stops before a new root or a potentially final release.
    /// Consume adjacent shared children here without restarting the prefix
    /// scan for each one. A preceding slot may own the very same child.
    #[inline]
    fn release_property_prefix(&self, mut slots: &mut [Zval], depth: u8) -> usize {
        let len = slots.len();
        loop {
            // An object at the head can be handled here immediately. The
            // kernel already skips buffered children in a mixed prefix.
            while let [Zval::Obj(child), ..] = slots {
                if child.refcount() == 1 {
                    if depth == 0 || !self.release_plain_child(child, depth - 1) {
                        return len - slots.len();
                    }
                } else if child.gc_idx.get() == 0
                    && child.flags() & oflags::FREE_CALLED == 0
                    && self.roots.borrow_mut().buffer_object(child.rc())
                {
                    // The ordinary drop path also handles threshold overflow.
                    return len - slots.len();
                }
                let Zval::Obj(child) = std::mem::take(&mut slots[0]) else {
                    unreachable!()
                };
                child.drop_borrow();
                slots = &mut slots[1..];
            }
            if slots.is_empty() {
                return len;
            }
            let consumed = crate::kernel::vec::reset_property_prefix(slots);
            slots = &mut slots[consumed..];
            if !matches!(slots.first(), Some(Zval::Obj(_))) {
                return len - slots.len();
            }
        }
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
        if !matches!(*props, ObjectProps::Empty) {
            if self.release_property_prefix(&mut props, depth) != props.len() {
                return false;
            }
            std::mem::take(&mut *props).discard_cleared();
        }
        // Dropping the last class entry could itself release PHP owners.
        if Rc::strong_count(&child.ce) == 1 {
            return false;
        }
        // Postorder is observable through handle reuse. No release above
        // can have queued a destructor, so only pending GC can defer reuse.
        let Ok(mut store) = self.handles.try_borrow_mut() else {
            return false;
        };
        store.release_handle(child, false);
        child.set_flag(oflags::HANDLE_RELEASED);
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
    static STORE: ObjectState = const { ObjectState {
        roots: RefCell::new(RootBuffer::new()),
        handles: RefCell::new(Store {
            objects: OwnedVec::new(),
            serials: Vec::new(),
            free_head: [0; 2],
            free: Vec::new(),
            no_reuse: false,
            gc_pending: false,
        }),
        dtors: RefCell::new(Vec::new()),
    } };
    /// Handles whose free-list push waits until destructors queued while the
    /// object was freed have released theirs. That nesting runs synchronously
    /// under `free_obj` in PHP, so such a value's handle is reused first.
    static DEFERRED_HANDLES: RefCell<Vec<u32>> = const { RefCell::new(Vec::new()) };
    /// destructors are not queued during shutdown's final free
    static NO_DTORS: Cell<bool> = const { Cell::new(false) };
}

#[inline]
pub(crate) fn with_roots<T>(f: impl FnOnce(&RefCell<RootBuffer>) -> T) -> T {
    STORE.with(|state| f(&state.roots))
}

#[inline]
pub(crate) fn try_with_roots<T>(
    f: impl FnOnce(&RefCell<RootBuffer>) -> T,
) -> Result<T, std::thread::AccessError> {
    STORE.try_with(|state| f(&state.roots))
}

/// A handle to an object (`zval` IS_OBJECT).
pub struct ZObj(KernelRc<ZObject>);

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
        let s = KernelRc::strong_count(&self.0);
        if s == 1 {
            let f = self.0.flags.get();
            if f & oflags::DESTRUCTOR_CALLED == 0
                && (self.0.ce.magic.dtor.is_some() || f & oflags::NATIVE_DTOR != 0)
            {
                self.drop_last_cold();
            }
        } else if self.0.gc_idx.get() == 0 && self.0.flags.get() & oflags::FREE_CALLED == 0 {
            self.note_possible_root();
        }
    }
}

impl ZObj {
    #[cold]
    #[inline(never)]
    fn drop_last_cold(&mut self) {
        if self.0.flags.get() & oflags::DESTRUCTOR_CALLED == 0
            && (self.0.ce.magic.dtor.is_some() || self.0.flags.get() & oflags::NATIVE_DTOR != 0)
            && !NO_DTORS.try_with(|n| n.get()).unwrap_or(true)
            // objects_destroy_object: a lazy object has no destructor of
            // its own; a proxy's real instance runs its own when released
            && self.0.flags.get() & (oflags::LAZY_UNINIT | oflags::LAZY_PROXY) == 0
        {
            self.0
                .flags
                .set(self.0.flags.get() | oflags::DESTRUCTOR_CALLED);
            let rc = self.0.clone();
            if STORE
                .try_with(|state| state.dtors.borrow_mut().push(rc))
                .is_ok()
            {
                crate::safepoint::assign(crate::safepoint::DTORS, true);
            }
        }
    }

    // Keep the root buffer and overflow TLS lookups inside the conditional
    // notification. Inlining can hoist both out of a slot cleanup loop.
    #[inline(never)]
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
                let Ok(store) = store.handles.try_borrow() else {
                    return true;
                };
                store.objects.iter().flatten().any(|weak| {
                    let Some(other) = weak.upgrade() else {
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

impl Drop for ZObject {
    fn drop(&mut self) {
        if matches!(*self.extra.get_mut(), Extra::Closure(_)) {
            bump_closure_drop_epoch();
        }
        let flags = self.flags.get();
        if flags & oflags::HANDLE_RELEASED != 0 {
            self.props.get_mut().retire_slots();
            return;
        }
        let result = STORE.try_with(|state| {
            let check_handle =
                flags & (oflags::HAS_WEAK | oflags::HAD_LAZY | oflags::FREE_CALLED) != 0;
            let defer = if !check_handle
                && self.dyn_props.get_mut().is_none()
                && matches!(*self.extra.get_mut(), Extra::None)
            {
                if self.gc_idx.get() != 0 {
                    RootBuffer::remove_object(&state.roots, self);
                }
                self.release_final_slots(Some(state))
            } else {
                let Some(defer) = self.release_special_properties(state, check_handle) else {
                    return;
                };
                defer
            };
            if let Ok(mut store) = state.handles.try_borrow_mut() {
                store.release_handle(self, defer);
            }
        });
        if result.is_err() {
            // Class statics can outlive the thread-local object store.
            self.release_properties(None);
        }
    }
}

impl ObjectProps {
    /// All owners have already been released in declaration order.
    #[inline]
    fn discard_cleared(self) {
        match self {
            Self::Heap(mut values) => values.clamp_frame_len(0),
            inline => std::mem::forget(inline),
        }
    }
}

impl ZObject {
    #[cold]
    fn release_special_properties(
        &mut self,
        state: &ObjectState,
        check_handle: bool,
    ) -> Option<bool> {
        // reset_store marks surviving objects FREE_CALLED. Do not apply
        // handle-based cleanup to a newer request's occupant.
        if check_handle
            && let Ok(store) = state.handles.try_borrow()
            && !store.owns_handle(self)
        {
            return None;
        }
        // Even a slotless closure can queue a destructor through its
        // captures. Keep the handle reserved across all drops.
        Some(state.queued_during(|| self.release_properties(Some(state))))
    }

    #[inline(never)]
    fn release_properties(&mut self, state: Option<&ObjectState>) {
        let flags = self.flags.get();
        let has_weak = flags & oflags::HAS_WEAK != 0;
        let had_lazy = flags & oflags::HAD_LAZY != 0;
        let has_gc = self.gc_idx.get() != 0;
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
        // `objects_store_del` removes the object from the GC root buffer
        if has_gc {
            if let Some(state) = state {
                RootBuffer::remove_object(&state.roots, self);
            } else {
                crate::vm::gc::remove_object_root(self);
            }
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
        let props = self.props.get_mut();
        if matches!(props, ObjectProps::Empty) {
            return false;
        }
        let slots = &mut props[..];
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
        std::mem::take(props).discard_cleared();
        queued
    }

    pub(crate) fn release_declared_properties(&self, mut props: ObjectProps) {
        // Detached cycle members have already lost their root indices, so
        // the buffered-owner prefix would stop at the first such edge.
        if !matches!(props, ObjectProps::Empty) {
            Self::release_slot_owners(&self.ce, &mut props, 0);
            props.discard_cleared();
        }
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
            return Self::allocate_empty(ce, extra);
        }
        Self::new_with_properties(ce, props, extra)
    }

    // Keep the empty constructor independent of Vec conversion and unwind
    // cleanup. Callers passing Vec::new() can omit the vector altogether.
    #[inline(never)]
    fn allocate_empty(ce: Rc<ClassEntry>, extra: Extra) -> ZObj {
        Self::allocate(ce, ObjectProps::Empty, extra)
    }

    #[inline(never)]
    fn new_with_properties(ce: Rc<ClassEntry>, props: Vec<Zval>, extra: Extra) -> ZObj {
        Self::new_owned(ce, ObjectProps::from_exact_iter(props.into_iter()), extra)
    }

    /// Property builders mark shared sources during the copy. Any later
    /// replacement must also mark a reference before installing the table.
    #[inline]
    pub(crate) fn new_owned(ce: Rc<ClassEntry>, props: ObjectProps, extra: Extra) -> ZObj {
        Self::check_shared_sources(&props);
        Self::allocate(ce, props, extra)
    }

    #[inline]
    fn check_shared_sources(props: &ObjectProps) {
        debug_assert!(
            props.iter().all(|value| {
                !matches!(value, Zval::Ref(r) if !r.0.allocation.may_share_source())
            })
        );
    }

    /// Allocate an unregistered probe object for JIT ABI layout detection without
    /// touching the request-local object store, handle numbering, or GC roots.
    #[cfg(all(
        not(target_os = "wasi"),
        any(target_arch = "aarch64", target_arch = "x86_64")
    ))]
    pub(crate) fn new_unregistered_for_probe(ce: Rc<ClassEntry>, props: Vec<Zval>) -> ZObj {
        let props = ObjectProps::from_exact_iter(props.into_iter());
        let obj = KernelRc::new(ZObject {
            handle: 0,
            ce,
            props: RefCell::new(props),
            dyn_props: RefCell::new(None),
            flags: Cell::new(
                oflags::FREE_CALLED | oflags::HANDLE_RELEASED | oflags::DESTRUCTOR_CALLED,
            ),
            extra: RefCell::new(Extra::None),
            slot_flags_inline: Cell::new(0),
            cold: RefCell::new(None),
            pos: Cell::new(0),
            gc_idx: Cell::new(0),
            gc_mark: Cell::new(u32::MAX),
        });
        Self::from_rc(obj)
    }

    /// Fast constructor for JIT 2-property plain objects (no `Zval::Ref` possible).
    #[cfg(all(
        not(target_os = "wasi"),
        any(target_arch = "aarch64", target_arch = "x86_64")
    ))]
    #[inline]
    pub(crate) fn new_two_plain_with_root(ce: Rc<ClassEntry>, v0: Zval, v1: Zval) -> ZObj {
        Self::new_owned_with_root(ce, ObjectProps::from_two(v0, v1), Extra::None)
    }

    /// Register and buffer a new owner with one store lookup. The handle
    /// borrow ends before publishing the root, and overflow can only take
    /// an additional owner after the root-buffer borrow ends.
    #[cfg(any(
        test,
        all(
            not(target_os = "wasi"),
            any(target_arch = "aarch64", target_arch = "x86_64")
        )
    ))]
    #[inline]
    pub(crate) fn new_owned_with_root(
        ce: Rc<ClassEntry>,
        props: ObjectProps,
        extra: Extra,
    ) -> ZObj {
        Self::check_shared_sources(&props);
        STORE.with(|state| {
            let obj = Self::allocate_with(ce, props, extra, |weak| {
                state.handles.borrow_mut().insert_handle(Some(weak))
            });
            if !crate::safepoint::test(crate::safepoint::OVERFLOW)
                && state.roots.borrow_mut().buffer_object(obj.rc())
            {
                crate::vm::gc::defer_object_root(obj.rc());
            }
            obj
        })
    }

    // A copied property table can carry references directly into a new
    // object without going through ASSIGN_REF. This includes native clones.
    #[inline]
    pub(crate) fn mark_shared_source(value: &Zval) {
        if let Zval::Ref(r) = value {
            r.0.allocation.mark_shared_source();
        }
    }

    /// Only references need separation or shared-source bookkeeping.
    /// Other slots can acquire their owners directly, including objects.
    /// No property borrow crosses allocation of the object handle.
    pub(crate) fn clone_with_extra(&self, extra: Extra) -> ZObj {
        let props = self.props.borrow().map_values(copy_property::<true>);
        Self::allocate(self.ce.clone(), props, extra)
    }

    /// Copy initialized defaults for a class with no native create handler.
    #[inline]
    pub(crate) fn from_defaults(ce: &Rc<ClassEntry>) -> ZObj {
        Self::from_defaults_owned(ce.clone())
    }

    /// Like `from_defaults`, consuming an already-owned `Rc<ClassEntry>` without an extra clone.
    #[inline]
    pub(crate) fn from_defaults_owned(ce: Rc<ClassEntry>) -> ZObj {
        let props = ObjectProps::from_defaults(&ce);
        Self::allocate(ce, props, Extra::None)
    }

    // Keep the store lookup behind a small call boundary. The cyclic
    // initializer can then build the object directly in its allocation
    // without passing the property table and the whole object by value.
    #[inline(never)]
    fn register_handle(weak: KernelWeak<ZObject>) -> u32 {
        STORE.with(|s| s.handles.borrow_mut().insert_handle(Some(weak)))
    }

    #[inline]
    fn allocate(ce: Rc<ClassEntry>, props: ObjectProps, extra: Extra) -> ZObj {
        Self::allocate_with(ce, props, extra, Self::register_handle)
    }

    #[inline(always)]
    fn allocate_with(
        ce: Rc<ClassEntry>,
        props: ObjectProps,
        extra: Extra,
        register: impl FnOnce(KernelWeak<ZObject>) -> u32,
    ) -> ZObj {
        let obj = KernelRc::new_cyclic(|weak| {
            let handle = register(weak);
            ZObject {
                handle,
                ce,
                props: RefCell::new(props),
                dyn_props: RefCell::new(None),
                flags: Cell::new(0),
                extra: RefCell::new(extra),
                slot_flags_inline: Cell::new(0),
                cold: RefCell::new(None),
                pos: Cell::new(0),
                gc_idx: Cell::new(0),
                gc_mark: Cell::new(u32::MAX),
            }
        });
        Self::from_rc(obj)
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
        KernelRc::ptr_eq(&a.0, &b.0)
    }
    pub fn downgrade(&self) -> WeakZObj {
        WeakZObj::from_rc(&self.0)
    }
    #[inline]
    pub(crate) fn from_rc(rc: KernelRc<ZObject>) -> ZObj {
        Self(rc)
    }
    pub fn refcount(&self) -> usize {
        KernelRc::strong_count(&self.0)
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
    pub(crate) fn rc(&self) -> &KernelRc<ZObject> {
        &self.0
    }
    pub fn as_ptr(&self) -> *const ZObject {
        KernelRc::as_ptr(&self.0)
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
    let _ = STORE.try_with(|s| {
        if let Ok(mut s) = s.handles.try_borrow_mut() {
            if s.gc_pending {
                return;
            }
            let reuse = !s.no_reuse;
            // Append the batch directly. Rotate the inline pair only once
            // at each boundary instead of spilling one older handle per object.
            if reuse {
                s.free.reserve(order.len() + 2);
                let [head, older] = std::mem::take(&mut s.free_head);
                if older != 0 {
                    s.free.push(older);
                }
                if head != 0 {
                    s.free.push(head);
                }
            }
            for obj in order {
                let h = obj.handle;
                let self_ptr = obj as *const ZObject;
                if let Some(slot) = s.objects.get_mut(h as usize)
                    && slot.as_ref().is_some_and(|w| w.as_ptr() == self_ptr)
                {
                    *slot = None;
                    if reuse {
                        s.free.push(h);
                    }
                    obj.flags.set(obj.flags.get() | oflags::HANDLE_RELEASED);
                }
            }
            if reuse {
                s.refill_free_head();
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

pub(crate) fn take_dtor_queue() -> Vec<KernelRc<ZObject>> {
    crate::safepoint::assign(crate::safepoint::DTORS, false);
    STORE.with(|state| state.dtors.take())
}

/// Free-list pushes delayed across `weakrefs_notify`. Call after the
/// destructor queue has been drained.
pub fn flush_deferred_handles() {
    let hs = DEFERRED_HANDLES.with(|d| std::mem::take(&mut *d.borrow_mut()));
    if hs.is_empty() || no_reuse() {
        return;
    }
    let _ = STORE.try_with(|s| {
        if let Ok(mut s) = s.handles.try_borrow_mut() {
            for h in hs {
                if (h as usize) < s.objects.len() {
                    s.push_free(h);
                }
            }
        }
    });
}

pub fn set_no_dtors(v: bool) {
    NO_DTORS.with(|n| n.set(v));
}

/// True during shutdown's final free, where nothing is queued any more.
pub fn no_dtors() -> bool {
    NO_DTORS.try_with(|n| n.get()).unwrap_or(true)
}

/// Request teardown: a fresh `Vm` on a reused thread must number its first
/// object 1 (`spl_object_id`, `var_dump` handles), so both the handle table
/// and any queued destructors are dropped. Call once the old `Vm` is gone.
pub fn reset_store() {
    // The store is weak: clearing it alone abandons every reference cycle.
    // At this point the request's Vm is gone and user destructors have run.
    // Hold all objects while dismantling them, then drop native state outside
    // every RefCell borrow (native destructors can release other objects).
    set_no_dtors(true);
    set_no_reuse(true);
    crate::vm::gc::release_request_references();
    let objects = live_objects();
    let mut extras = Vec::with_capacity(objects.len());
    crate::vm::gc::suppress_roots(|| {
        for o in &objects {
            o.set_flag(oflags::DESTRUCTOR_CALLED | oflags::FREE_CALLED);
            crate::builtins::lazy::del_handle(o.handle());
            drop(std::mem::take(&mut *o.props.borrow_mut()));
            drop(o.dyn_props.borrow_mut().take());
            extras.push(o.extra.replace(Extra::None));
        }
        drop(extras);
        drop(objects);
        drop(take_dtor_queue());
    });
    STORE.with(|s| {
        let mut s = s.handles.borrow_mut();
        s.objects.clear();
        s.serials.clear();
        s.free_head = [0; 2];
        s.free.clear();
        s.no_reuse = false;
    });
    drop(take_dtor_queue());
    DEFERRED_HANDLES.with(|d| d.borrow_mut().clear());
    NO_DTORS.with(|n| n.set(false));
    crate::safepoint::assign(crate::safepoint::DTORS, false);
}

/// `iterator_init` takes a handle from the store for the C-level iterator
/// wrapper even though no PHP object is created. Handles taken this way are
/// released (LIFO, like any other) when the returned token is dropped.
pub struct IterHandle(u32);

impl IterHandle {
    pub fn take() -> IterHandle {
        IterHandle(STORE.with(|s| s.handles.borrow_mut().insert_handle(None)))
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
            if let Ok(mut s) = s.handles.try_borrow_mut()
                && (h as usize) < s.objects.len()
            {
                s.push_free(h);
            }
        });
    }
}

/// All live objects in handle order (for shutdown destructors and GC).
pub fn live_objects() -> Vec<ZObj> {
    STORE.with(|s| {
        s.handles
            .borrow()
            .objects
            .iter()
            .filter_map(|w| w.as_ref().and_then(|w| w.upgrade()).map(ZObj::from_rc))
            .collect()
    })
}

/// Look up a live object by handle.
pub fn object_by_handle(h: u32) -> Option<ZObj> {
    STORE.with(|s| {
        s.handles
            .borrow()
            .objects
            .get(h as usize)
            .and_then(|w| w.as_ref())
            .and_then(|w| w.upgrade())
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
        let mut s = Store {
            objects: OwnedVec::from_exact_iter([None, None, None].into_iter()),
            serials: Vec::new(),
            free_head: [1, 0],
            free: vec![2, 467],
            no_reuse: false,
            gc_pending: false,
        };
        assert_eq!(s.insert_handle(None), 1);
        s.push_free(1);
        s.push_free(468);
        assert_eq!(s.insert_handle(None), 1);
        assert_eq!(s.insert_handle(Some(KernelWeak::new())), 2);
        s.push_free(2);
        assert_eq!(s.insert_handle(None), 3);
        assert!(s.objects[2].is_some());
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
        let copy = ObjectProps::from_defaults(&ce);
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
        ce.defaults.borrow_mut()[5] = Zval::Str(ZStr::interned_empty());
        ce.defaults.borrow_mut()[6] = Zval::Str(text.clone());
        let reference = ZRef::new(Zval::Long(9));
        ce.defaults.borrow_mut()[1] = Zval::Ref(reference.clone());
        let changed = ObjectProps::from_defaults(&ce);
        assert!(matches!(changed[1], Zval::Ref(_)));
        assert!(matches!(&changed[5], Zval::Str(s) if s.counted().is_none()));
        assert_eq!(text.rc_count(), 3);
        assert!(reference.0.allocation.may_share_source());
        assert_eq!(reference.refcount(), 3);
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
        let copy = ObjectProps::from_defaults(&ce);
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
        let updated = ObjectProps::from_defaults(&ce);
        assert_eq!(text.rc_count(), 3);
        assert!(
            matches!(&updated[6], Zval::Arr(a) if crate::array::ArrayHandle::strong_count(a) == 2)
        );
        assert_eq!((child.refcount(), reference.refcount()), (3, 3));
        assert!(reference.0.allocation.may_share_source());
        drop(updated);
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
        let copy = ObjectProps::from_defaults(&ce);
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
        let live = ObjectProps::from_defaults(&ce);
        assert_eq!(text.rc_count(), 3);
        assert_eq!(reference.refcount(), 3);
        assert!(reference.0.allocation.may_share_source());
        drop(live);
        assert_eq!(text.rc_count(), 2);
        assert_eq!(reference.refcount(), 2);
    }

    #[test]
    fn prepared_tables_mark_references_in_inline_and_heap_slots() {
        let _request = crate::RequestGuard::begin();
        for count in [1, 2, 3, 9] {
            for from_iter in [false, true] {
                let shared = ZRef::new(Zval::Long(8));
                let mut props = vec![Zval::Null; count];
                props[count - 1] = Zval::Ref(shared.clone());
                let table = if from_iter {
                    ObjectProps::from_exact_iter(props.iter().map(Vm::separate_clone_prop))
                } else {
                    ObjectProps::from_slice(&props)
                };
                assert!(shared.0.allocation.may_share_source());
                let object = ZObj::new_owned(bare_object().ce.clone(), table, Extra::None);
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
                ObjectProps::map_slice(&props, clone_slot),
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
    fn heap_properties_recheck_repeated_owners_and_retire_the_buffer() {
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
        let weak = KernelRc::downgrade(&reference.0);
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
            let weak_ref = KernelRc::downgrade(&r.0);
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
        let weak = KernelRc::weak_count(&old.0);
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
        assert_eq!(KernelRc::weak_count(&old.0), weak);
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
