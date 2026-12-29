//! `zval` and friends (`types.h`): the tagged value, byte strings and
//! `reference` boxes. Arrays live in `array.rs`, objects in `object.rs`.

#![forbid(unsafe_code)]

use crate::array::ArrayHandle;
use std::cell::RefCell;
use std::fmt;
use std::rc::Rc;

use crate::array::ZArray;
use crate::byte_buffer::ByteBuffer;
use crate::kernel::rc::KernelRc;
use crate::object::{WeakZObj, ZObj};
use crate::read_pin::ReadPin;
use crate::resource::Resource;

pub use crate::kernel::string::StringHandle;

mod string_table;
pub(crate) use string_table::StringTable;

/// A refcounted, copy-on-write byte string.
#[derive(Clone)]
pub struct ZStr(StringHandle);

#[cfg(target_pointer_width = "64")]
const _: () = {
    assert!(std::mem::size_of::<ZStr>() == 16);
    assert!(std::mem::size_of::<StringHandle>() == 16);
    assert!(std::mem::size_of::<Zval>() == 16);
};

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
        bytes.set_metadata(u8::from(valid_utf8) | (u8::from(interned) << 1));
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
    #[inline]
    pub fn from_slice(b: &[u8]) -> ZStr {
        Self::from_template(StringHandle::from_slice(b), b.is_empty(), false)
    }
    #[inline]
    pub(crate) fn from_mapped_bytes(src: &[u8], prefix: usize, map: &[u8; 256]) -> ZStr {
        Self::from_template(
            StringHandle::from_mapped_bytes(src, prefix, map),
            src.is_empty(),
            false,
        )
    }
    /// Empty, uniquely owned storage for a result with a known byte length.
    pub(crate) fn with_capacity(capacity: usize) -> Self {
        Self(StringHandle::with_capacity(capacity))
    }
    /// string_init_fast reuses the empty and single-byte strings.
    #[inline(always)]
    pub(crate) fn from_slice_fast(bytes: &[u8]) -> Self {
        match bytes {
            [] => Self::interned_empty(),
            [byte] => Self::one_byte(*byte),
            _ => Self::from_slice(bytes),
        }
    }
    pub(crate) fn try_from_slice(bytes: &[u8]) -> Option<Self> {
        if crate::mem::overflow_pending() || crate::mem::demand_string_bytes(bytes.len()) {
            return None;
        }
        let string = Self::from_slice(bytes);
        (!crate::mem::overflow_pending()).then_some(string)
    }
    #[inline(always)]
    pub fn empty() -> ZStr {
        ZStr(StringHandle::static_empty(false))
    }
    /// PHP uses a permanent empty string and one interned string per byte.
    #[inline(always)]
    pub(crate) fn interned_empty() -> ZStr {
        ZStr(StringHandle::static_empty(true))
    }

    #[inline(always)]
    pub(crate) fn one_byte(byte: u8) -> ZStr {
        ZStr(StringHandle::static_byte(byte))
    }

    /// Empty and one-byte strings are interned (`string_finit_fast`).
    pub fn finit_fast(v: Vec<u8>) -> ZStr {
        match v.as_slice() {
            [] => Self::interned_empty(),
            [b] => Self::one_byte(*b),
            _ => Self::new(v),
        }
    }
    #[inline]
    pub fn is_valid_utf8(&self) -> bool {
        self.0.metadata() & 1 != 0
    }
    /// Keep validation shared by byte owners separate from the flags of
    /// individual compiler, interned and mbstring views.
    #[inline]
    pub(crate) fn known_utf8(&self) -> bool {
        self.is_valid_utf8() || self.0.checked_utf8()
    }
    pub(crate) fn check_utf8(&self) -> bool {
        if self.known_utf8() {
            return true;
        }
        if std::str::from_utf8(self.as_bytes()).is_err() {
            return false;
        }
        if !self.is_interned() {
            self.0.mark_checked_utf8();
        }
        true
    }
    #[inline(always)]
    pub fn len(&self) -> usize {
        self.0.byte_len()
    }
    #[inline(always)]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    #[inline]
    pub fn as_bytes(&self) -> &[u8] {
        self.0.as_bytes()
    }
    #[inline(always)]
    pub(crate) fn array_hash(&self) -> u64 {
        let cached = self.0.cached_hash();
        if cached != 0 {
            return cached;
        }
        self.compute_array_hash()
    }

    /// Zero until hashed. An indexed key keeps its cached word because
    /// mutation must separate from the table's string owner.
    #[inline(always)]
    pub(crate) fn cached_array_hash(&self) -> u64 {
        self.0.cached_hash()
    }

    // Keep byte storage selection and hashing out of the cached path.
    #[inline(never)]
    fn compute_array_hash(&self) -> u64 {
        let hash = crate::array::hash_bytes(self.0.as_bytes());
        self.0.set_cached_hash(hash);
        hash
    }
    #[inline]
    pub(crate) fn extend_from_slice(&mut self, suffix: &[u8]) {
        self.0.extend_from_slice(suffix);
    }
    #[inline]
    pub(crate) fn extend_exact(&mut self, suffix: &[u8]) {
        self.0.extend_exact(suffix);
    }

    /// long_to_str shares the ten digit strings.
    #[inline]
    pub(crate) fn from_integer(value: i64) -> Self {
        let bytes = match value {
            0..=9 => return Self::one_byte(b'0' + value as u8),
            10..=99 => {
                let n = value as u8;
                StringHandle::from_slice(&[b'0' + n / 10, b'0' + n % 10])
            }
            100..=9999 => {
                let n = value as u16;
                let hi = (n / 100) as u8;
                let lo = (n % 100) as u8;
                let digits = [
                    b'0' + hi / 10,
                    b'0' + hi % 10,
                    b'0' + lo / 10,
                    b'0' + lo % 10,
                ];
                StringHandle::from_slice(&digits[usize::from(hi < 10)..])
            }
            _ => return Self::from_signed_decimal(value),
        };
        Self::from_template(bytes, true, false)
    }

    // Keep the general formatter's buffer off the small integer path.
    #[inline(never)]
    fn from_signed_decimal(value: i64) -> Self {
        let mut buffer = itoa::Buffer::new();
        let bytes = buffer.format(value).as_bytes();
        Self::from_template(StringHandle::from_slice(bytes), true, false)
    }

    /// Only the final PHP string owns storage. The input spans may also
    /// borrow integer digits in the caller's stack buffers.
    #[inline]
    pub(crate) fn concat_bytes(left: &[u8], right: &[u8], valid_utf8: bool) -> Self {
        Self::from_template(StringHandle::concat(left, right), valid_utf8, false)
    }

    #[inline]
    pub(crate) fn try_overwrite_concat_bytes(
        &mut self,
        left: &[u8],
        right: &[u8],
        valid_utf8: bool,
    ) -> bool {
        self.0.try_overwrite_concat(left, right, valid_utf8)
    }

    #[inline]
    pub(crate) fn concat_exact(left: &Self, right: &Self) -> Self {
        Self(StringHandle::concat_handles(&left.0, &right.0))
    }

    #[inline]
    pub(crate) fn set_byte_padded(&mut self, index: usize, byte: u8, pad: u8) {
        self.0.set_byte_padded(index, byte, pad);
    }
    #[inline]
    pub(crate) fn unique_bytes_mut(&mut self) -> &mut [u8] {
        self.0.unique_bytes_mut()
    }
    #[inline]
    pub(crate) fn make_ascii_lowercase_mut(&mut self) {
        self.0.make_ascii_lowercase_mut();
    }
    #[inline]
    pub(crate) fn append(&mut self, suffix: &Self) {
        self.0.append_handle(&suffix.0);
    }
    pub fn into_buffer(self) -> ByteBuffer {
        self.0.into_buffer()
    }
    pub fn ptr_eq(a: &ZStr, b: &ZStr) -> bool {
        StringHandle::ptr_eq(&a.0, &b.0)
    }
    #[inline(always)]
    pub(crate) fn counted(&self) -> Option<crate::kernel::string::CountedString<'_>> {
        self.0.counted()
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
        self.0.metadata() & 2 != 0
    }
    pub fn to_string_lossy(&self) -> String {
        String::from_utf8_lossy(self).into_owned()
    }
    pub fn c_str(&self) -> String {
        let end = self.iter().position(|&c| c == 0).unwrap_or(self.len());
        String::from_utf8_lossy(&self[..end]).into_owned()
    }
    #[inline]
    pub(crate) fn ascii_uppercase(&self) -> ZStr {
        self.changed_ascii_case::<false>()
            .unwrap_or_else(|| self.clone())
    }
    #[inline]
    pub fn to_ascii_lowercase(&self) -> ZStr {
        self.changed_ascii_case::<true>()
            .unwrap_or_else(|| self.clone())
    }

    /// Borrowed and owned callers can each reuse their input on a miss.
    pub(crate) fn changed_ascii_case<const LOWER: bool>(&self) -> Option<Self> {
        let bytes = self.as_bytes();
        match bytes {
            [] => return None,
            [byte] => {
                let mapped = if LOWER {
                    byte.to_ascii_lowercase()
                } else {
                    byte.to_ascii_uppercase()
                };
                // A changed byte is a counted string, observable via debug_zval_dump.
                return (mapped != *byte).then(|| Self::from_slice(&[mapped]));
            }
            _ => {}
        }

        let low = if LOWER { b'A' } else { b'a' };
        let high = low + 25;
        let in_range = |b: &u8| (low..=high).contains(b);
        let start = if bytes.len() < 8 {
            bytes.iter().position(in_range)
        } else {
            // Clear high bits before adding so bytes cannot carry into neighbors.
            // The thresholds select the source case, excluding non-ASCII bytes.
            let mask = u64::from_le_bytes([0x80; 8]);
            let (words, tail) = bytes.as_chunks::<8>();
            let first = words.iter().enumerate().find_map(|(i, &bytes)| {
                let word = u64::from_le_bytes(bytes);
                let ascii = word & !mask;
                let ge = ascii + u64::from_le_bytes([0x80 - low; 8]);
                let gt = ascii + u64::from_le_bytes([0x7f - high; 8]);
                let hits = ge & !gt & !word & mask;
                (hits != 0).then(|| i * 8 + hits.trailing_zeros() as usize / 8)
            });
            first.or_else(|| tail.iter().position(in_range).map(|i| words.len() * 8 + i))
        }?;
        let mut result = Self::from_slice(bytes);
        let suffix = &mut result.unique_bytes_mut()[start..];
        if LOWER {
            suffix.make_ascii_lowercase();
        } else {
            suffix.make_ascii_uppercase();
        }
        Some(result)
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
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        Self::ptr_eq(self, other)
            || (self.len() == other.len() && self.as_bytes() == other.as_bytes())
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

/// `reference`: a shared box that several variables alias.
pub struct Reference {
    pub val: RefCell<Zval>,
    /// Typed properties this reference is bound to (`REF_TYPE_SOURCES`).
    pub sources: RefCell<Vec<crate::class::PropInfoRef>>,
    pub(crate) allocation: crate::heap_allocation::ReferenceAllocation,
    /// 1-based slot in the GC root buffer, 0 when not buffered
    pub gc_idx: std::cell::Cell<u32>,
}

impl Drop for Reference {
    fn drop(&mut self) {
        // the owner is gone: its GC root buffer slot goes too
        crate::vm::gc::remove_root(&self.gc_idx);
    }
}

#[derive(Clone)]
pub struct ZRef(pub(crate) KernelRc<Reference>);

impl Drop for ZRef {
    #[inline(always)]
    fn drop(&mut self) {
        // refcount decremented to non-zero: possible cycle root
        if KernelRc::strong_count(&self.0) > 1 && self.0.gc_idx.get() == 0 {
            self.drop_possible_root();
        }
    }
}

impl ZRef {
    #[cold]
    #[inline(never)]
    fn drop_possible_root(&self) {
        crate::vm::gc::possible_ref_root(&self.0);
    }

    /// Release a handle that exists only because a read cloned the reference.
    /// PHP does not incref it, so this must not mark a possible GC root.
    #[inline]
    pub fn drop_borrow(self) {
        crate::kernel::rc::release_reference_read(self);
    }

    pub(crate) fn into_read_pin(self) -> ReadPin<Self> {
        ReadPin::new(self)
    }

    pub(crate) fn from_rc(rc: KernelRc<Reference>) -> Self {
        Self(rc)
    }

    pub fn new(v: Zval) -> ZRef {
        #[cfg(test)]
        let observation =
            crate::mem::SlabObservation::new(crate::heap_allocation::REFERENCE_REQUEST, true);
        let owner = KernelRc::new(Reference {
            val: RefCell::new(v),
            sources: RefCell::new(Vec::new()),
            allocation: crate::heap_allocation::ReferenceAllocation::new(),
            gc_idx: std::cell::Cell::new(0),
        });
        #[cfg(test)]
        observation.attach(KernelRc::as_ptr(&owner) as usize);
        Self::from_rc(owner)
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
        KernelRc::ptr_eq(&a.0, &b.0)
    }
    pub fn refcount(&self) -> usize {
        KernelRc::strong_count(&self.0)
    }
    #[inline]
    pub fn id(&self) -> usize {
        KernelRc::as_ptr(&self.0) as usize
    }
    /// Install an existing reference in a typed property. Rebinding an
    /// already recorded declaration can add another owner. Repeated reads
    /// of a slot do not install it again and need no ownership check.
    pub(crate) fn bind_property_source(&self, info: &crate::class::PropInfoRef) {
        let mut sources = self.0.sources.borrow_mut();
        if sources
            .iter()
            .any(|s| crate::class::PropInfoRef::ptr_eq(s, info))
        {
            self.0.allocation.mark_shared_source();
        } else {
            sources.push(info.clone());
        }
    }

    pub fn has_sources(&self) -> bool {
        !self.0.sources.borrow().is_empty()
    }
}

/// The PHP value (`zval`). `Undef` marks unset CVs, holes and uninitialized
/// typed properties, exactly like `IS_UNDEF`.
#[derive(Default)]
pub enum Zval {
    // The string flags supply the tag niche. Keep this variant first so
    // decoding a tag for drop doesn't need a gap in the scalar range.
    Str(ZStr),
    #[default]
    Undef,
    Null,
    Bool(bool),
    Long(i64),
    Double(f64),
    Arr(ArrayHandle),
    Obj(ZObj),
    Ref(ZRef),
    Resource(Rc<Resource>),
    /// An indirect property bucket copied out of PHP's hooked iterator.
    Indirect(Rc<IndirectProperty>),
}

impl Clone for Zval {
    #[inline(always)]
    fn clone(&self) -> Self {
        crate::kernel::vec::clone_slot(self)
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
        let initial_type = object.props.borrow()[slot as usize].type_bits();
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
            .map_or(self.initial_type, Zval::type_bits)
    }
}

/// `IS_*` type codes, for `get_type_by_const` style dispatch.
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
    /// PHP's zval type tag and flags. An indirect iterator value can expose
    /// these bits through a cast without accessing the original slot address.
    fn type_bits(&self) -> u32 {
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
            v => crate::kernel::vec::clone_slot(v),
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
            Zval::Ref(r) => Self::ty_ref(r),
        }
    }

    #[cold]
    #[inline(never)]
    fn ty_ref(r: &ZRef) -> Ty {
        r.borrow().ty()
    }

    /// `get_type_by_const`/`zval_type_name`: "int", "string", ...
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

    /// `zval_value_name`: like `type_name` but objects give their class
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
    fn integer_strings_preserve_digits_and_ownership() {
        let _request = crate::RequestGuard::begin();
        for n in (0..=10_000).chain([i64::MIN, -10_000, -99, -1, 10_001, i64::MAX]) {
            let s = ZStr::from_integer(n);
            assert_eq!(s.as_bytes(), n.to_string().as_bytes());
            assert!(s.is_valid_utf8());
            if (0..=9).contains(&n) {
                assert!(s.is_interned() && s.counted().is_none());
                assert!(ZStr::ptr_eq(&s, &ZStr::one_byte(b'0' + n as u8)));
            } else {
                assert!(!s.is_interned());
                assert_eq!(s.rc_count(), 1);
            }
        }
    }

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
    fn slice_copies_and_ascii_conversions_preserve_the_source() {
        let source = ZStr::from_slice(b"A\0z\xff");
        let lower = source.to_ascii_lowercase();
        let upper = source.ascii_uppercase();
        assert_eq!(source.as_bytes(), b"A\0z\xff");
        assert_eq!(lower.as_bytes(), b"a\0z\xff");
        assert_eq!(upper.as_bytes(), b"A\0Z\xff");
        assert!(ZStr::ptr_eq(&lower, &lower.to_ascii_lowercase()));
        assert!(ZStr::ptr_eq(&upper, &upper.ascii_uppercase()));
        assert!(ZStr::from_slice(b"").is_valid_utf8());
        assert!(!source.is_valid_utf8());
        assert!(!source.is_interned());
        assert!(ZStr::from_slice_fast(b"\xff").is_interned());
        assert!(!ZStr::from_slice_fast(b"\xff").is_valid_utf8());
    }

    #[test]
    fn ascii_case_preserves_unchanged_owners_and_counts_changed_bytes() {
        let _request = crate::RequestGuard::begin();
        for bytes in [
            b"".as_slice(),
            b"a",
            b"A",
            b"\xff",
            b"ALL UPPER",
            "Été-Δ".as_bytes(),
        ] {
            for input in [ZStr::from_slice(bytes), ZStr::from_slice_fast(bytes)] {
                for (result, expected) in [
                    (input.ascii_uppercase(), bytes.to_ascii_uppercase()),
                    (input.to_ascii_lowercase(), bytes.to_ascii_lowercase()),
                ] {
                    assert_eq!(result.as_bytes(), expected);
                    assert_eq!(ZStr::ptr_eq(&input, &result), bytes == expected);
                    if bytes != expected {
                        assert!(!result.is_interned());
                    }
                }
            }
        }
    }

    #[test]
    fn short_ascii_case_reuses_misses_and_counts_changes_at_every_position() {
        let _request = crate::RequestGuard::begin();
        for len in 0..=16 {
            let mut bytes = vec![0xff; len];
            let unchanged = ZStr::from_slice_fast(&bytes);
            assert!(ZStr::ptr_eq(&unchanged, &unchanged.ascii_uppercase()));
            assert!(ZStr::ptr_eq(&unchanged, &unchanged.to_ascii_lowercase()));
            for i in 0..len {
                for (from, to) in [(b'A', b'a'), (b'z', b'Z')] {
                    bytes[i] = from;
                    let input = ZStr::from_slice_fast(&bytes);
                    let changed = if from.is_ascii_uppercase() {
                        input.changed_ascii_case::<true>()
                    } else {
                        input.changed_ascii_case::<false>()
                    }
                    .unwrap();
                    assert_eq!(input.as_bytes(), bytes);
                    bytes[i] = to;
                    assert_eq!(changed.as_bytes(), bytes);
                    assert!(changed.counted().is_some());
                    assert_eq!(changed.rc_count(), 1);
                }
                bytes[i] = 0xff;
            }
        }
    }

    #[test]
    fn ascii_case_finds_changes_at_block_and_tail_boundaries() {
        for prefix in 0..=32 {
            let mut bytes = vec![b'-'; prefix];
            bytes.extend_from_slice(b"\xffaBC-xyz\0");
            let input = ZStr::from_slice(&bytes);
            assert_eq!(
                input.ascii_uppercase().as_bytes(),
                bytes.to_ascii_uppercase()
            );
            assert_eq!(
                input.to_ascii_lowercase().as_bytes(),
                bytes.to_ascii_lowercase()
            );
            assert_eq!(input.as_bytes(), bytes);
        }
    }

    #[test]
    fn exact_concat_preserves_empty_operand_identity_and_intersects_utf8_views() {
        let _request = crate::RequestGuard::begin();
        let empty = ZStr::empty();
        let inputs = [
            ZStr::one_byte(b'x'),
            ZStr::one_byte(0xff),
            ZStr::from_slice(b"slab\0"),
            ZStr::new_valid_utf8(b"transferred".to_vec()),
            ZStr::interned_empty(),
        ];
        for left in &inputs {
            assert!(ZStr::ptr_eq(&ZStr::concat_exact(&empty, left), left));
            for right in &inputs {
                let result = ZStr::concat_exact(left, right);
                if left.is_empty() || right.is_empty() {
                    let kept = if left.is_empty() { right } else { left };
                    assert!(ZStr::ptr_eq(&result, kept));
                    assert_eq!(result.0.metadata(), kept.0.metadata());
                } else {
                    assert_eq!(
                        result.as_bytes(),
                        [left.as_bytes(), right.as_bytes()].concat()
                    );
                    assert_eq!(
                        result.is_valid_utf8(),
                        left.is_valid_utf8() && right.is_valid_utf8()
                    );
                    assert!(!result.is_interned());
                    assert_eq!(result.rc_count(), 1);
                    assert_eq!(result.cached_array_hash(), 0);
                }
            }
        }
    }

    #[test]
    fn utf8_validation_follows_unchanged_bytes() {
        let mut s = ZStr::from_slice(b"abc");
        let mut alias = s.clone();
        assert!(s.check_utf8());
        assert!(alias.known_utf8());
        assert!(!alias.is_valid_utf8());
        alias.set_byte_padded(0, 0xff, b' ');
        assert!(!alias.check_utf8());
        assert!(s.known_utf8());
        s.set_byte_padded(0, 0xff, b' ');
        assert!(!s.check_utf8());
        s.set_byte_padded(0, b'a', b' ');
        assert!(s.check_utf8());
        s.extend_exact(b"\xff");
        assert!(!s.check_utf8());

        let interned = ZStr::interned(StringHandle::from_slice(b"abc"));
        assert!(interned.check_utf8());
        assert!(!interned.known_utf8());
    }

    #[test]
    fn copy_on_write_preserves_original_bytes_and_flags() {
        let mut bytes = Vec::with_capacity(64);
        bytes.extend_from_slice(b"abc");
        let original = ZStr::new_valid_utf8(bytes);
        let handle = original.rc();
        let mut copy = original.clone();
        assert!(ZStr::ptr_eq(&original, &copy));
        copy.extend_from_slice(b"d");
        assert_eq!(original.as_bytes(), b"abc");
        assert_eq!(handle.as_bytes(), b"abc");
        assert_eq!(copy.as_bytes(), b"abcd");
        assert!(!ZStr::ptr_eq(&original, &copy));
        assert!(original.is_valid_utf8());
        assert!(!copy.is_valid_utf8());
        drop(handle);
        assert_eq!(&*original.into_buffer(), b"abc");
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
