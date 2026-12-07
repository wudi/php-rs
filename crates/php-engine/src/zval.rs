//! `zval` and friends (`zend_types.h`): the tagged value, byte strings and
//! `zend_reference` boxes. Arrays live in `array.rs`, objects in `object.rs`.

#![forbid(unsafe_code)]

use crate::array::ArrayHandle;
use std::cell::{Cell, RefCell};
use std::fmt;
use std::rc::Rc;

use crate::array::ZArray;
use crate::byte_buffer::ByteBuffer;
use crate::object::{WeakZObj, ZObj};
use crate::read_pin::ReadPin;
use crate::resource::Resource;

mod string_table;
pub(crate) use string_table::StringTable;

/// A refcounted, copy-on-write byte string (`zend_string`).
#[derive(Clone)]
pub struct ZStr(StringHandle);

/// An opaque strong owner of shared bytes. The inline allocation ticket also
/// carries ZStr's two per-view flags, keeping both handle types 16 bytes.
#[derive(Clone)]
pub struct StringHandle {
    // None exists only while a consumed handle transfers its Vec out.
    bytes: Option<Rc<StringBytes>>,
    // Field order matters: last-owner release follows Rc/payload destruction.
    allocation: crate::heap_allocation::StringAllocation,
}

struct StringBytes {
    buffer: ByteBuffer,
    // Zero means uncached. A hash of zero is valid and is recomputed.
    array_hash: Cell<u64>,
}

impl StringBytes {
    fn new(buffer: ByteBuffer) -> Self {
        Self {
            buffer,
            array_hash: Cell::new(0),
        }
    }
}

#[cfg(target_pointer_width = "64")]
const _: () = {
    assert!(std::mem::size_of::<ZStr>() == 16);
    assert!(std::mem::size_of::<StringHandle>() == 16);
    assert!(std::mem::size_of::<Zval>() == 16);
};

impl StringHandle {
    pub(crate) fn new(bytes: Vec<u8>) -> Self {
        Self::from_buffer(bytes.into())
    }
    pub(crate) fn from_slice(bytes: &[u8]) -> Self {
        Self::from_buffer(ByteBuffer::from_slice(bytes))
    }
    fn from_buffer(bytes: ByteBuffer) -> Self {
        let mut allocation = crate::heap_allocation::StringAllocation::new();
        let _physical = allocation.physical_scope();
        let bytes = Rc::new(StringBytes::new(bytes));
        allocation.disarm();
        Self {
            bytes: Some(bytes),
            allocation,
        }
    }
    fn copy_from(source: &ByteBuffer) -> Self {
        let mut allocation = crate::heap_allocation::StringAllocation::new();
        let _physical = allocation.physical_scope();
        // Like Rc::make_mut, allocate the header before cloning its payload.
        // new_cyclic provides safe in-place initialization; its Weak is unused
        // and never escapes, so the completed handle has no weak observers.
        let bytes = Rc::new_cyclic(|_| StringBytes::new(source.clone()));
        allocation.disarm();
        Self {
            bytes: Some(bytes),
            allocation,
        }
    }
    fn buffer(&self) -> &Rc<StringBytes> {
        self.bytes.as_ref().expect("live string handle")
    }
    pub fn identity(&self) -> usize {
        Rc::as_ptr(self.buffer()) as usize
    }
    pub fn rc_count(&self) -> usize {
        Rc::strong_count(self.buffer())
    }
    pub fn ptr_eq(a: &Self, b: &Self) -> bool {
        Rc::ptr_eq(a.buffer(), b.buffer())
    }
    #[inline(always)]
    pub fn as_bytes(&self) -> &[u8] {
        &self.buffer().buffer
    }
    fn make_mut(&mut self) -> &mut ByteBuffer {
        if self.rc_count() > 1 {
            *self = Self::copy_from(&self.buffer().buffer);
        }
        // Opaque handles expose neither raw Rc owners nor Weak observers.
        let bytes = Rc::get_mut(self.bytes.as_mut().unwrap()).expect("exclusive string buffer");
        bytes.array_hash.set(0);
        &mut bytes.buffer
    }
    fn into_buffer(mut self) -> ByteBuffer {
        let bytes = self.bytes.take().unwrap();
        let exclusive = Rc::strong_count(&bytes) == 1;
        let bytes = match Rc::try_unwrap(bytes) {
            Ok(bytes) => bytes.buffer,
            Err(shared) => shared.buffer.clone(),
        };
        // try_unwrap has retired this header; the Vec itself moves on.
        if exclusive {
            self.allocation.arm();
        }
        bytes
    }
}

impl Drop for StringHandle {
    #[inline(always)]
    fn drop(&mut self) {
        if self.allocation.is_tracked()
            && self
                .bytes
                .as_ref()
                .is_some_and(|bytes| Rc::strong_count(bytes) == 1)
        {
            self.allocation.arm();
        }
    }
}

impl Default for ZStr {
    fn default() -> Self {
        // Preserve the original derived Default's false UTF8/interned flags.
        Self::with_flags(Vec::new(), false, false)
    }
}

/// The bytes a `%s` conversion prints: everything before the first NUL.
pub fn prefix_nul(b: &[u8]) -> &[u8] {
    &b[..b.iter().position(|&c| c == 0).unwrap_or(b.len())]
}

impl ZStr {
    /// Rebuild an immutable compiler-template string with its original flags.
    /// The caller supplies a request-local shared handle or validated binding.
    pub(crate) fn from_template(mut bytes: StringHandle, valid_utf8: bool, interned: bool) -> Self {
        bytes
            .allocation
            .set_metadata(u8::from(valid_utf8) | (u8::from(interned) << 1));
        Self(bytes)
    }
    fn with_flags(bytes: Vec<u8>, valid_utf8: bool, interned: bool) -> Self {
        Self::from_template(StringHandle::new(bytes), valid_utf8, interned)
    }
    pub fn from_buffer(bytes: ByteBuffer) -> Self {
        let valid = bytes.is_empty();
        Self::from_template(StringHandle::from_buffer(bytes), valid, false)
    }
    pub fn from_valid_utf8_buffer(bytes: ByteBuffer) -> Self {
        Self::from_template(StringHandle::from_buffer(bytes), true, false)
    }
    pub fn new(v: Vec<u8>) -> ZStr {
        let valid = v.is_empty();
        Self::with_flags(v, valid, false)
    }
    /// A string known to be valid UTF-8 (`IS_STR_VALID_UTF8`).
    pub fn new_valid_utf8(v: Vec<u8>) -> ZStr {
        Self::with_flags(v, true, false)
    }
    pub fn from_slice(b: &[u8]) -> ZStr {
        Self::from_buffer(ByteBuffer::from_slice(b))
    }
    pub(crate) fn try_from_slice(bytes: &[u8]) -> Option<Self> {
        if crate::mem::overflow_pending() || crate::mem::demand_string_bytes(bytes.len()) {
            return None;
        }
        let string = Self::from_slice(bytes);
        (!crate::mem::overflow_pending()).then_some(string)
    }
    pub fn empty() -> ZStr {
        thread_local!(static EMPTY: ZStr = ZStr::with_flags(Vec::new(), true, false));
        EMPTY.with(|e| e.clone())
    }
    /// Zend uses a permanent empty string and one interned string per byte.
    pub(crate) fn interned_empty() -> ZStr {
        thread_local! {
            static EMPTY: ZStr = {
                let _metadata = crate::mem::pause();
                ZStr::with_flags(Vec::new(), true, true)
            };
        }
        EMPTY.with(Clone::clone)
    }

    pub(crate) fn one_byte(byte: u8) -> ZStr {
        thread_local! {
            static BYTES: [ZStr; 256] = {
                let _metadata = crate::mem::pause();
                std::array::from_fn(|index| ZStr::with_flags(vec![index as u8], index < 128, true))
            };
        }
        BYTES.with(|bytes| bytes[usize::from(byte)].clone())
    }

    /// Empty and one-byte strings are interned (`zend_string_finit_fast`).
    pub fn finit_fast(v: Vec<u8>) -> ZStr {
        if v.len() <= 1 {
            let valid = v.first().is_none_or(|c| *c < 0x80);
            Self::with_flags(v, valid, true)
        } else {
            Self::new(v)
        }
    }
    #[inline]
    pub fn is_valid_utf8(&self) -> bool {
        self.0.allocation.metadata() & 1 != 0
    }
    #[inline]
    pub fn as_bytes(&self) -> &[u8] {
        self.0.as_bytes()
    }
    #[inline]
    pub(crate) fn array_hash(&self) -> u64 {
        let bytes = self.0.buffer();
        let cached = bytes.array_hash.get();
        if cached != 0 {
            return cached;
        }
        let hash = crate::array::hash_bytes(&bytes.buffer);
        bytes.array_hash.set(hash);
        hash
    }
    /// Mutable access separates shared bytes and clears both per-view flags.
    #[inline]
    pub fn make_mut(&mut self) -> &mut ByteBuffer {
        self.0.allocation.set_metadata(0);
        self.0.make_mut()
    }
    pub(crate) fn append(&mut self, suffix: &Self) {
        if self.is_empty() {
            *self = suffix.clone();
        } else if !suffix.is_empty() {
            let valid = self.is_valid_utf8() && suffix.is_valid_utf8();
            self.make_mut().extend_from_slice(suffix);
            self.0.allocation.set_metadata(u8::from(valid));
        }
    }
    pub fn into_buffer(self) -> ByteBuffer {
        self.0.into_buffer()
    }
    pub fn ptr_eq(a: &ZStr, b: &ZStr) -> bool {
        StringHandle::ptr_eq(&a.0, &b.0)
    }
    pub fn rc_count(&self) -> usize {
        self.0.rc_count()
    }
    /// A shared byte owner, suitable for interning and compiler bindings.
    pub fn rc(&self) -> StringHandle {
        self.0.clone()
    }
    pub(crate) fn buffer_identity(&self) -> usize {
        self.0.identity()
    }
    pub fn interned(rc: StringHandle) -> ZStr {
        let bytes = rc.as_bytes();
        let valid = bytes.len() <= 1 && bytes.first().is_none_or(|c| *c < 0x80);
        Self::from_template(rc, valid, true)
    }
    pub fn is_interned(&self) -> bool {
        self.0.allocation.metadata() & 2 != 0
    }
    pub fn to_string_lossy(&self) -> String {
        String::from_utf8_lossy(self).into_owned()
    }
    pub fn c_str(&self) -> String {
        let end = self.iter().position(|&c| c == 0).unwrap_or(self.len());
        String::from_utf8_lossy(&self[..end]).into_owned()
    }
    pub fn to_ascii_lowercase(&self) -> ZStr {
        if self.iter().any(|c| c.is_ascii_uppercase()) {
            let mut bytes = ByteBuffer::from_slice(self);
            bytes.make_ascii_lowercase();
            Self::from_buffer(bytes)
        } else {
            self.clone()
        }
    }
}

impl std::ops::Deref for ZStr {
    type Target = [u8];
    #[inline]
    fn deref(&self) -> &[u8] {
        self.as_bytes()
    }
}

impl PartialEq for ZStr {
    fn eq(&self, other: &Self) -> bool {
        Self::ptr_eq(self, other) || self.as_bytes() == other.as_bytes()
    }
}
impl Eq for ZStr {}

impl std::hash::Hash for ZStr {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.as_bytes().hash(state)
    }
}

impl std::borrow::Borrow<[u8]> for ZStr {
    fn borrow(&self) -> &[u8] {
        self.as_bytes()
    }
}

impl fmt::Debug for ZStr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}", String::from_utf8_lossy(self))
    }
}

impl From<&str> for ZStr {
    fn from(s: &str) -> ZStr {
        ZStr::from_slice(s.as_bytes())
    }
}
impl From<String> for ZStr {
    fn from(s: String) -> ZStr {
        ZStr::new(s.into_bytes())
    }
}
impl From<Vec<u8>> for ZStr {
    fn from(v: Vec<u8>) -> ZStr {
        ZStr::new(v)
    }
}
impl From<&[u8]> for ZStr {
    fn from(v: &[u8]) -> ZStr {
        ZStr::from_slice(v)
    }
}

/// `zend_reference`: a shared box that several variables alias.
pub struct Reference {
    pub val: RefCell<Zval>,
    /// Typed properties this reference is bound to (`ZEND_REF_TYPE_SOURCES`).
    pub sources: RefCell<Vec<crate::class::PropInfoRef>>,
    /// 1-based slot in the GC root buffer, 0 when not buffered
    pub gc_idx: std::cell::Cell<u32>,
    /// Last field: release the PHP allocation after values and type sources.
    _allocation: crate::heap_allocation::ReferenceAllocation,
}

impl Drop for Reference {
    fn drop(&mut self) {
        // the owner is gone: its GC root buffer slot goes too
        crate::vm::gc::remove_root(&self.gc_idx);
    }
}

#[derive(Clone)]
pub struct ZRef(pub Rc<Reference>);

impl Drop for ZRef {
    fn drop(&mut self) {
        // refcount decremented to non-zero: possible cycle root
        if Rc::strong_count(&self.0) > 1 {
            crate::vm::gc::possible_ref_root(&self.0);
        }
    }
}

impl ZRef {
    /// Release a handle that exists only because a read cloned the reference.
    /// PHP does not incref it, so this must not mark a possible GC root.
    pub fn drop_borrow(self) {
        if Rc::strong_count(&self.0) > 1 {
            // No payload is destroyed on this branch: only the temporary
            // handle's root notification is suppressed.
            crate::vm::gc::suppress_roots(|| drop(self));
        } else {
            drop(self);
        }
    }

    pub(crate) fn into_read_pin(self) -> ReadPin<Self> {
        ReadPin::new(self)
    }

    pub fn from_rc(rc: Rc<Reference>) -> Self {
        Self(rc)
    }

    pub fn new(v: Zval) -> ZRef {
        let allocation = crate::heap_allocation::ReferenceAllocation::new();
        let _physical = allocation.physical_scope();
        Self::from_rc(Rc::new(Reference {
            val: RefCell::new(v),
            sources: RefCell::new(Vec::new()),
            gc_idx: std::cell::Cell::new(0),
            _allocation: allocation,
        }))
    }
    #[inline]
    pub fn get(&self) -> Zval {
        self.0.val.borrow().clone()
    }
    #[inline]
    pub fn set(&self, v: Zval) -> Zval {
        std::mem::replace(&mut *self.0.val.borrow_mut(), v)
    }
    #[inline]
    pub fn borrow(&self) -> std::cell::Ref<'_, Zval> {
        self.0.val.borrow()
    }
    #[inline]
    pub fn borrow_mut(&self) -> std::cell::RefMut<'_, Zval> {
        self.0.val.borrow_mut()
    }
    pub fn ptr_eq(a: &ZRef, b: &ZRef) -> bool {
        Rc::ptr_eq(&a.0, &b.0)
    }
    pub fn refcount(&self) -> usize {
        Rc::strong_count(&self.0)
    }
    pub fn has_sources(&self) -> bool {
        !self.0.sources.borrow().is_empty()
    }
}

/// The PHP value (`zval`). `Undef` marks unset CVs, holes and uninitialized
/// typed properties, exactly like `IS_UNDEF`.
#[derive(Default)]
pub enum Zval {
    #[default]
    Undef,
    Null,
    Bool(bool),
    Long(i64),
    Double(f64),
    Str(ZStr),
    Arr(ArrayHandle),
    Obj(ZObj),
    Ref(ZRef),
    Resource(Rc<Resource>),
    /// An indirect property bucket copied out of Zend's hooked iterator.
    Indirect(Rc<IndirectProperty>),
}

impl Clone for Zval {
    #[inline(always)]
    fn clone(&self) -> Self {
        match self {
            Zval::Undef => Zval::Undef,
            Zval::Null => Zval::Null,
            Zval::Bool(b) => Zval::Bool(*b),
            Zval::Long(l) => Zval::Long(*l),
            Zval::Double(d) => Zval::Double(*d),
            Zval::Str(s) => Zval::Str(s.clone()),
            Zval::Arr(a) => Zval::Arr(a.clone()),
            Zval::Obj(o) => Zval::Obj(o.clone()),
            Zval::Ref(r) => Zval::Ref(r.clone()),
            other => other.clone_rare(),
        }
    }
}

impl Zval {
    #[cold]
    #[inline(never)]
    fn clone_rare(&self) -> Self {
        match self {
            Zval::Resource(r) => Zval::Resource(r.clone()),
            Zval::Indirect(i) => Zval::Indirect(i.clone()),
            _ => unreachable!(),
        }
    }
}

/// Reads the type of the original property without retaining its object or
/// accessing a detached slot. The iterator's value itself remains indirect.
pub struct IndirectProperty {
    object: WeakZObj,
    slot: u32,
    initial_type: u32,
}

impl IndirectProperty {
    #[cfg(all(unix, feature = "ext-ev"))]
    pub(crate) fn value(object: &ZObj, slot: u32) -> Zval {
        let initial_type = object.props.borrow()[slot as usize].zend_type_info();
        let object = object.downgrade();
        let _metadata = crate::mem::pause();
        Zval::Indirect(Rc::new(Self {
            object,
            slot,
            initial_type,
        }))
    }

    pub(crate) fn type_info(&self) -> u32 {
        let Some(object) = self.object.upgrade() else {
            return self.initial_type;
        };
        let Ok(props) = object.props.try_borrow() else {
            return self.initial_type;
        };
        props
            .get(self.slot as usize)
            .map_or(self.initial_type, Zval::zend_type_info)
    }
}

/// `IS_*` type codes, for `zend_get_type_by_const` style dispatch.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Ty {
    Undef,
    Null,
    False,
    True,
    Long,
    Double,
    String,
    Array,
    Object,
    Resource,
    Indirect,
}

impl Zval {
    /// Zend's zval type tag and flags. An indirect iterator value can expose
    /// these bits through a cast without accessing the original slot address.
    fn zend_type_info(&self) -> u32 {
        match self {
            Zval::Undef => 0,
            Zval::Null => 1,
            Zval::Bool(false) => 2,
            Zval::Bool(true) => 3,
            Zval::Long(_) => 4,
            Zval::Double(_) => 5,
            Zval::Str(s) => 6 | if s.is_interned() { 0 } else { 1 << 8 },
            Zval::Arr(_) => 7 | (3 << 8),
            Zval::Obj(_) => 8 | (3 << 8),
            Zval::Resource(_) => 9 | (1 << 8),
            Zval::Ref(_) => 10 | (3 << 8),
            Zval::Indirect(_) => 12,
        }
    }

    #[inline]
    pub fn str(b: impl Into<ZStr>) -> Zval {
        Zval::Str(b.into())
    }
    pub fn empty_str() -> Zval {
        Zval::Str(ZStr::empty())
    }
    pub fn new_arr() -> Zval {
        Zval::Arr(ArrayHandle::new(ZArray::new()))
    }
    pub fn arr(a: ZArray) -> Zval {
        Zval::Arr(ArrayHandle::new(a))
    }
    #[inline]
    pub fn is_undef(&self) -> bool {
        matches!(self, Zval::Undef)
    }
    #[inline]
    pub fn is_null(&self) -> bool {
        matches!(self, Zval::Null | Zval::Undef)
    }
    #[inline]
    pub fn is_ref(&self) -> bool {
        matches!(self, Zval::Ref(_))
    }

    /// `ZVAL_DEREF` + copy.
    #[inline]
    pub fn deref(&self) -> Zval {
        match self {
            Zval::Ref(r) => r.get(),
            v => v.clone(),
        }
    }

    /// Strip one `Ref` layer from an owned value.
    #[inline(always)]
    pub fn unref(self) -> Zval {
        match self {
            Zval::Ref(r) => r.get(),
            v => v,
        }
    }

    #[inline(always)]
    pub fn ty(&self) -> Ty {
        match self {
            Zval::Undef => Ty::Undef,
            Zval::Null => Ty::Null,
            Zval::Bool(false) => Ty::False,
            Zval::Bool(true) => Ty::True,
            Zval::Long(_) => Ty::Long,
            Zval::Double(_) => Ty::Double,
            Zval::Str(_) => Ty::String,
            Zval::Arr(_) => Ty::Array,
            Zval::Obj(_) => Ty::Object,
            Zval::Resource(_) => Ty::Resource,
            Zval::Indirect(_) => Ty::Indirect,
            Zval::Ref(r) => r.borrow().ty(),
        }
    }

    /// `zend_get_type_by_const`/`zend_zval_type_name`: "int", "string", ...
    pub fn type_name(&self) -> &'static str {
        match self {
            Zval::Undef | Zval::Null => "null",
            Zval::Bool(_) => "bool",
            Zval::Long(_) => "int",
            Zval::Double(_) => "float",
            Zval::Str(_) => "string",
            Zval::Arr(_) => "array",
            Zval::Obj(_) => "object",
            Zval::Resource(_) => "resource",
            Zval::Indirect(_) => "callable",
            Zval::Ref(r) => r.borrow().type_name(),
        }
    }

    /// `zend_zval_value_name`: like `type_name` but objects give their class
    /// and booleans give "true"/"false".
    pub fn value_name(&self) -> String {
        match self {
            Zval::Bool(true) => "true".into(),
            Zval::Bool(false) => "false".into(),
            Zval::Obj(o) => o.class_name().c_str(),
            Zval::Ref(r) => r.borrow().value_name(),
            v => v.type_name().into(),
        }
    }

    /// `gettype()`.
    pub fn gettype(&self) -> &'static str {
        match self {
            Zval::Undef | Zval::Null => "NULL",
            Zval::Bool(_) => "boolean",
            Zval::Long(_) => "integer",
            Zval::Double(_) => "double",
            Zval::Str(_) => "string",
            Zval::Arr(_) => "array",
            Zval::Obj(_) => "object",
            Zval::Resource(r) => {
                if r.is_closed() {
                    "resource (closed)"
                } else {
                    "resource"
                }
            }
            Zval::Ref(r) => r.borrow().gettype(),
            Zval::Indirect(_) => "unknown type",
        }
    }

    pub fn as_obj(&self) -> Option<&ZObj> {
        match self {
            Zval::Obj(o) => Some(o),
            _ => None,
        }
    }
    pub fn as_arr(&self) -> Option<&ArrayHandle> {
        match self {
            Zval::Arr(a) => Some(a),
            _ => None,
        }
    }
    pub fn as_zstr(&self) -> Option<&ZStr> {
        match self {
            Zval::Str(s) => Some(s),
            _ => None,
        }
    }
}

impl fmt::Debug for Zval {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Zval::Undef => write!(f, "undef"),
            Zval::Null => write!(f, "null"),
            Zval::Bool(b) => write!(f, "{b}"),
            Zval::Long(l) => write!(f, "{l}"),
            Zval::Double(d) => write!(f, "{d:?}"),
            Zval::Str(s) => write!(f, "{s:?}"),
            Zval::Arr(a) => write!(f, "array({})", a.len()),
            Zval::Obj(o) => write!(f, "object({})#{}", o.class_name().c_str(), o.handle()),
            Zval::Ref(r) => write!(f, "&{:?}", *r.borrow()),
            Zval::Resource(r) => write!(f, "resource({})", r.id),
            Zval::Indirect(property) => write!(f, "indirect({})", property.type_info()),
        }
    }
}

impl From<bool> for Zval {
    fn from(b: bool) -> Zval {
        Zval::Bool(b)
    }
}
impl From<i64> for Zval {
    fn from(l: i64) -> Zval {
        Zval::Long(l)
    }
}
impl From<f64> for Zval {
    fn from(d: f64) -> Zval {
        Zval::Double(d)
    }
}
impl From<&str> for Zval {
    fn from(s: &str) -> Zval {
        Zval::Str(s.into())
    }
}
impl From<String> for Zval {
    fn from(s: String) -> Zval {
        Zval::Str(s.into())
    }
}
impl From<Vec<u8>> for Zval {
    fn from(v: Vec<u8>) -> Zval {
        Zval::Str(v.into())
    }
}
impl From<&[u8]> for Zval {
    fn from(v: &[u8]) -> Zval {
        Zval::Str(v.into())
    }
}
impl From<ZStr> for Zval {
    fn from(v: ZStr) -> Zval {
        Zval::Str(v)
    }
}
impl From<ZArray> for Zval {
    fn from(a: ZArray) -> Zval {
        Zval::Arr(ArrayHandle::new(a))
    }
}
impl From<ZObj> for Zval {
    fn from(o: ZObj) -> Zval {
        Zval::Obj(o)
    }
}

#[cfg(test)]
mod string_storage_tests {
    use super::*;

    #[test]
    fn exported_handles_share_the_original_owner_and_release_on_last_drop() {
        crate::mem::calibrate();
        let before = crate::mem::usage_now();
        let value = ZStr::from_slice(b"retained bytes");
        let charged = crate::mem::usage_now();
        let handle = value.rc();
        let second = handle.clone();
        assert_eq!(value.rc_count(), 3);
        assert_eq!(handle.rc_count(), 3);
        assert_eq!(value.buffer_identity(), handle.identity());
        assert!(StringHandle::ptr_eq(&handle, &second));
        assert_eq!(crate::mem::usage_now(), charged);
        drop(value);
        drop(handle);
        assert_eq!(second.as_bytes(), b"retained bytes");
        assert_eq!(second.rc_count(), 1);
        assert_eq!(crate::mem::usage_now(), charged);
        drop(second);
        assert_eq!(crate::mem::usage_now(), before);
    }

    #[test]
    fn copy_on_write_preserves_original_capacity_bytes_and_flags() {
        let mut bytes = Vec::with_capacity(64);
        bytes.extend_from_slice(b"abc");
        let original = ZStr::new_valid_utf8(bytes);
        let handle = original.rc();
        let mut copy = original.clone();
        assert!(ZStr::ptr_eq(&original, &copy));
        assert_eq!(copy.make_mut().capacity(), 3);
        copy.make_mut().push(b'd');
        assert_eq!(original.as_bytes(), b"abc");
        assert_eq!(handle.as_bytes(), b"abc");
        assert_eq!(copy.as_bytes(), b"abcd");
        assert!(!ZStr::ptr_eq(&original, &copy));
        assert!(original.is_valid_utf8());
        assert!(!copy.is_valid_utf8());
        drop(handle);
        assert_eq!(original.into_buffer().capacity(), 64);
    }

    #[test]
    fn exclusive_transfer_moves_payload_and_releases_only_the_header() {
        crate::mem::calibrate();
        let before = crate::mem::usage_now();
        let mut bytes = Vec::with_capacity(64);
        bytes.extend_from_slice(b"abc");
        let payload = crate::mem::usage_now();
        let string = ZStr::new(bytes);
        assert_eq!(crate::mem::usage_now() - payload, 36);
        let pointer = string.as_bytes().as_ptr();
        let bytes = string.into_buffer();
        assert_eq!(bytes.as_ptr(), pointer);
        assert_eq!(bytes.capacity(), 64);
        assert_eq!(crate::mem::usage_now(), payload);
        drop(bytes);
        assert_eq!(crate::mem::usage_now(), before);
    }

    #[test]
    fn shared_transfer_clones_exact_length_without_retiring_other_handles() {
        let mut bytes = Vec::with_capacity(64);
        bytes.extend_from_slice(b"abc");
        let string = ZStr::new(bytes);
        let handle = string.rc();
        let pointer = string.as_bytes().as_ptr();
        let bytes = string.into_buffer();
        assert_ne!(bytes.as_ptr(), pointer);
        assert_eq!(bytes.capacity(), 3);
        assert_eq!(handle.as_bytes(), b"abc");
        assert_eq!(handle.rc_count(), 1);
    }

    #[test]
    fn constructors_preserve_flags_and_native_layouts() {
        assert_eq!(std::mem::size_of::<ZStr>(), 16);
        assert_eq!(std::mem::size_of::<Zval>(), 16);
        assert_eq!(std::mem::size_of::<StringHandle>(), 16);
        assert_eq!(
            std::mem::size_of::<crate::heap_allocation::StringAllocation>(),
            8
        );
        assert!(!ZStr::default().is_valid_utf8());
        assert!(ZStr::empty().is_valid_utf8());
        assert!(ZStr::new(Vec::new()).is_valid_utf8());
        assert!(ZStr::finit_fast(vec![b'a']).is_valid_utf8());
        assert!(ZStr::finit_fast(vec![b'a']).is_interned());
        assert!(!ZStr::finit_fast(vec![0xff]).is_valid_utf8());
        assert!(ZStr::finit_fast(vec![0xff]).is_interned());
        let value = ZStr::new_valid_utf8(b"shared".to_vec());
        let interned = ZStr::interned(value.rc());
        assert!(ZStr::ptr_eq(&value, &interned));
        assert!(!interned.is_valid_utf8());
        assert!(interned.is_interned());
        assert!(value.is_valid_utf8());
        assert!(!value.is_interned());
    }

    #[test]
    fn header_owners_preserve_pause_and_one_shot_raw_kinds() {
        crate::mem::calibrate();
        let before = crate::mem::usage_now();
        let excluded = {
            let _compiler = crate::mem::pause();
            ZStr::new(Vec::new())
        };
        assert_eq!(crate::mem::usage_now(), before);
        drop(excluded);
        crate::mem::raw_next();
        let raw = ZStr::new(Vec::new());
        assert_eq!(crate::mem::usage_now() - before, 20);
        let ordinary = ZStr::new(Vec::new());
        assert_eq!(crate::mem::usage_now() - before, 20 + 36);
        drop(raw);
        drop(ordinary);
        assert_eq!(crate::mem::usage_now(), before);
    }

    #[test]
    fn old_request_string_headers_do_not_debit_the_current_request() {
        let old = ZStr::new(Vec::new());
        let handle = old.rc();
        crate::mem::reset_request();
        crate::mem::calibrate();
        let current = ZStr::new(Vec::new());
        let live = crate::mem::usage_now();
        drop(old);
        drop(handle);
        assert_eq!(crate::mem::usage_now(), live);
        drop(current);
    }
}
