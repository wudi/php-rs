//! `zval` and friends (`zend_types.h`): the tagged value, byte strings and
//! `zend_reference` boxes. Arrays live in `array.rs`, objects in `object.rs`.

#![forbid(unsafe_code)]

use std::cell::RefCell;
use std::fmt;
use std::mem::ManuallyDrop;
use std::ptr::NonNull;
use std::rc::Rc;

use crate::array::ZArray;
use crate::object::ZObj;
use crate::read_pin::ReadPin;
use crate::resource::Resource;

const ZSTR_VALID_UTF8: usize = 1 << 0;
const ZSTR_INTERNED: usize = 1 << 1;
const ZSTR_FLAG_MASK: usize = ZSTR_VALID_UTF8 | ZSTR_INTERNED;

/// A refcounted, copy-on-write byte string (`zend_string`), packed into a
/// single tagged `Rc<Vec<u8>>` pointer so `size_of::<ZStr>() == 8` and
/// `size_of::<Zval>() == 16`.
///
/// `Vec<u8>` is pointer-aligned (>= 8 bytes on 64-bit), so the low two bits
/// of `Rc::into_raw` are always zero and carry `IS_STR_VALID_UTF8` / `IS_STR_INTERNED`.
pub struct ZStr(NonNull<Vec<u8>>);

impl Clone for ZStr {
    #[inline(always)]
    fn clone(&self) -> Self {
        // SAFETY: `self.raw_ptr()` is a live `Rc<Vec<u8>>` pointer.
        unsafe { Rc::increment_strong_count(self.raw_ptr()) };
        ZStr(self.0)
    }
}

impl Drop for ZStr {
    #[inline(always)]
    fn drop(&mut self) {
        // SAFETY: `self` owns one strong reference to `self.raw_ptr()`.
        unsafe { Rc::decrement_strong_count(self.raw_ptr()) };
    }
}

impl Default for ZStr {
    #[inline]
    fn default() -> Self {
        thread_local!(static DEFAULT_EMPTY: ZStr = ZStr::from_parts(Rc::new(Vec::new()), false, false));
        DEFAULT_EMPTY.with(|e| e.clone())
    }
}

/// The bytes a `%s` conversion prints: everything before the first NUL.
pub fn prefix_nul(b: &[u8]) -> &[u8] {
    &b[..b.iter().position(|&c| c == 0).unwrap_or(b.len())]
}

impl ZStr {
    #[inline(always)]
    fn from_parts(rc: Rc<Vec<u8>>, valid_utf8: bool, interned: bool) -> Self {
        let raw = Rc::into_raw(rc) as *mut Vec<u8>;
        debug_assert!(raw.addr() & ZSTR_FLAG_MASK == 0);
        let flags = (valid_utf8 as usize) | ((interned as usize) << 1);
        // SAFETY: `raw` is non-null from `Rc::into_raw`; `map_addr` preserves provenance.
        ZStr(unsafe { NonNull::new_unchecked(raw.map_addr(|a| a | flags)) })
    }

    #[inline(always)]
    fn raw_ptr(&self) -> *const Vec<u8> {
        self.0.as_ptr().map_addr(|a| a & !ZSTR_FLAG_MASK) as *const Vec<u8>
    }

    #[inline(always)]
    fn set_flags(&mut self, valid_utf8: bool, interned: bool) {
        let flags = (valid_utf8 as usize) | ((interned as usize) << 1);
        // SAFETY: clearing/setting low tag bits on a non-null aligned pointer stays non-null.
        self.0 = unsafe {
            NonNull::new_unchecked(self.0.as_ptr().map_addr(|a| (a & !ZSTR_FLAG_MASK) | flags))
        };
    }

    /// Rebuild an immutable compiler-template string with its original flags.
    /// The caller supplies a request-local buffer, either freshly instantiated
    /// or explicitly bound to a validated current-request constant.
    pub(crate) fn from_template(bytes: Rc<Vec<u8>>, valid_utf8: bool, interned: bool) -> Self {
        Self::from_parts(bytes, valid_utf8, interned)
    }

    #[inline]
    pub fn new(v: Vec<u8>) -> ZStr {
        // the interned empty string carries IS_STR_VALID_UTF8
        let valid = v.is_empty();
        Self::from_parts(Rc::new(v), valid, false)
    }
    /// A string known to be valid UTF-8 (`IS_STR_VALID_UTF8`).
    #[inline]
    pub fn new_valid_utf8(v: Vec<u8>) -> ZStr {
        Self::from_parts(Rc::new(v), true, false)
    }
    #[inline]
    pub fn from_slice(b: &[u8]) -> ZStr {
        // the interned empty string carries IS_STR_VALID_UTF8
        Self::from_parts(Rc::new(b.to_vec()), b.is_empty(), false)
    }
    #[inline]
    pub fn empty() -> ZStr {
        thread_local!(static EMPTY: ZStr = ZStr::from_parts(Rc::new(Vec::new()), true, false));
        EMPTY.with(|e| e.clone())
    }
    /// Zend's static interned empty string (`ZSTR_EMPTY_ALLOC()`).
    #[inline]
    pub fn interned_empty() -> ZStr {
        thread_local! {
            static INTERNED_EMPTY: ZStr = {
                let _pause = crate::mem::pause();
                ZStr::from_parts(Rc::new(Vec::new()), true, true)
            };
        }
        INTERNED_EMPTY.with(|e| e.clone())
    }
    /// Zend's static 256-entry interned one-byte string table (`ZSTR_CHAR(b)`).
    /// Zero heap allocation per `$str[$i]` fetch and exact `interned` parity with PHP 8.5.
    #[inline]
    pub fn one_byte(b: u8) -> ZStr {
        thread_local! {
            static CHARS: [ZStr; 256] = {
                let _pause = crate::mem::pause();
                std::array::from_fn(|i| ZStr::interned(Rc::new(vec![i as u8])))
            };
        }
        CHARS.with(|t| t[b as usize].clone())
    }
    /// `zend_string_finit_fast`: the empty string and one-byte strings are
    /// interned, longer ones are ordinary strings.
    pub fn finit_fast(v: Vec<u8>) -> ZStr {
        match v.as_slice() {
            [] => ZStr::interned_empty(),
            [b] => ZStr::one_byte(*b),
            _ => ZStr::new(v),
        }
    }
    /// `ZSTR_IS_VALID_UTF8`: a flag on the string, copied along with it.
    #[inline(always)]
    pub fn is_valid_utf8(&self) -> bool {
        (self.0.as_ptr().addr() & ZSTR_VALID_UTF8) != 0
    }
    #[inline(always)]
    pub fn as_bytes(&self) -> &[u8] {
        // SAFETY: `self.raw_ptr()` points to a live `Vec<u8>` owned by this `Rc`.
        unsafe { (*self.raw_ptr()).as_slice() }
    }
    /// Mutable access, separating first if shared (`zend_string_separate`).
    #[inline]
    pub fn make_mut(&mut self) -> &mut Vec<u8> {
        let ptr = self.raw_ptr();
        // Check uniqueness without taking ownership of the Rc (panic-safe).
        let unique = {
            let md = ManuallyDrop::new(unsafe { Rc::from_raw(ptr) });
            Rc::strong_count(&md) == 1 && Rc::weak_count(&md) == 0
        };
        if !unique {
            let cloned = unsafe { (*ptr).clone() };
            *self = Self::from_parts(Rc::new(cloned), false, false);
        } else {
            // the result is never an interned string (`zend_string_separate`
            // allocates a copy), so drop both flags
            self.set_flags(false, false);
        }
        // SAFETY: `self` is now the sole strong/weak owner of `self.raw_ptr()`.
        unsafe { &mut *(self.raw_ptr() as *mut Vec<u8>) }
    }
    /// String concatenation carries UTF-8 validity when both operands have it.
    pub(crate) fn append(&mut self, suffix: &Self) {
        if self.is_empty() {
            *self = suffix.clone();
        } else if !suffix.is_empty() {
            let valid = self.is_valid_utf8() && suffix.is_valid_utf8();
            self.make_mut().extend_from_slice(suffix);
            self.set_flags(valid, false);
        }
    }
    pub fn into_vec(self) -> Vec<u8> {
        let md = ManuallyDrop::new(self);
        // SAFETY: `md` transfers its one strong reference into `Rc::from_raw`.
        let rc = unsafe { Rc::from_raw(md.raw_ptr()) };
        Rc::try_unwrap(rc).unwrap_or_else(|rc| (*rc).clone())
    }
    #[inline(always)]
    pub fn ptr_eq(a: &ZStr, b: &ZStr) -> bool {
        std::ptr::eq(a.raw_ptr(), b.raw_ptr())
    }
    /// How many zvals share these bytes (`Z_REFCOUNT_P` on a `zend_string`).
    #[inline]
    pub fn rc_count(&self) -> usize {
        let md = ManuallyDrop::new(unsafe { Rc::from_raw(self.raw_ptr()) });
        Rc::strong_count(&md)
    }
    /// The shared byte buffer, for `ZStr::interned`.
    #[inline]
    pub fn rc(&self) -> Rc<Vec<u8>> {
        let ptr = self.raw_ptr();
        // SAFETY: incrementing strong count creates a new owned `Rc` handle.
        unsafe {
            Rc::increment_strong_count(ptr);
            Rc::from_raw(ptr)
        }
    }
    /// Raw pointer to the underlying immutable `Vec<u8>` buffer for read-only JIT pinning.
    #[cfg(feature = "jit")]
    #[inline(always)]
    pub(crate) fn as_vec_ptr(&self) -> *const Vec<u8> {
        self.raw_ptr()
    }
    /// Mark these bytes as one of Zend's interned strings.
    pub fn interned(rc: Rc<Vec<u8>>) -> ZStr {
        // Zend flags only the empty string, the ASCII one-char strings and
        // the known strings IS_STR_VALID_UTF8 (zend_string.c:105)
        let valid = rc.len() <= 1 && rc.first().is_none_or(|c| *c < 0x80);
        Self::from_parts(rc, valid, true)
    }
    /// `Z_REFCOUNTED_P`: an interned string has no refcount to print.
    #[inline(always)]
    pub fn is_interned(&self) -> bool {
        (self.0.as_ptr().addr() & ZSTR_INTERNED) != 0
    }
    /// Lossy UTF-8 view for messages.
    pub fn to_string_lossy(&self) -> String {
        String::from_utf8_lossy(self.as_bytes()).into_owned()
    }
    /// A `%s` argument in a diagnostic: Zend prints the bytes up to the first
    /// NUL (anonymous class names carry their file after one).
    pub fn c_str(&self) -> String {
        let bytes = self.as_bytes();
        let end = bytes.iter().position(|&c| c == 0).unwrap_or(bytes.len());
        String::from_utf8_lossy(&bytes[..end]).into_owned()
    }
    pub fn to_ascii_lowercase(&self) -> ZStr {
        let bytes = self.as_bytes();
        if bytes.iter().any(|c| c.is_ascii_uppercase()) {
            ZStr::new(bytes.to_ascii_lowercase())
        } else {
            self.clone()
        }
    }
}

impl std::ops::Deref for ZStr {
    type Target = [u8];
    #[inline(always)]
    fn deref(&self) -> &[u8] {
        self.as_bytes()
    }
}

impl PartialEq for ZStr {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        ZStr::ptr_eq(self, other) || self.as_bytes() == other.as_bytes()
    }
}
impl Eq for ZStr {}

impl std::hash::Hash for ZStr {
    #[inline]
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.as_bytes().hash(state)
    }
}

impl std::borrow::Borrow<[u8]> for ZStr {
    #[inline(always)]
    fn borrow(&self) -> &[u8] {
        self.as_bytes()
    }
}

impl fmt::Debug for ZStr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}", String::from_utf8_lossy(self.as_bytes()))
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
    pub sources: RefCell<Vec<Rc<crate::class::PropInfo>>>,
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

/// Explicit discriminant byte tags for `#[repr(C, u8)] enum Zval`, read
/// directly by the Cranelift Tier-11 Hybrid JIT at byte offset 0 of each slot
/// (with payload at byte offset 8, total size 16 bytes).
pub mod ztag {
    pub const UNDEF: u8 = 0;
    pub const NULL: u8 = 1;
    pub const BOOL: u8 = 2;
    pub const LONG: u8 = 3;
    pub const DOUBLE: u8 = 4;
    pub const STR: u8 = 5;
    pub const ARR: u8 = 6;
    pub const OBJ: u8 = 7;
    pub const REF: u8 = 8;
    pub const RESOURCE: u8 = 9;
}

/// The PHP value (`zval`). `Undef` marks unset CVs, holes and uninitialized
/// typed properties, exactly like `IS_UNDEF`.
#[repr(C, u8)]
#[derive(Clone, Default)]
pub enum Zval {
    #[default]
    Undef = ztag::UNDEF,
    Null = ztag::NULL,
    Bool(bool) = ztag::BOOL,
    Long(i64) = ztag::LONG,
    Double(f64) = ztag::DOUBLE,
    Str(ZStr) = ztag::STR,
    Arr(Rc<ZArray>) = ztag::ARR,
    Obj(ZObj) = ztag::OBJ,
    Ref(ZRef) = ztag::REF,
    Resource(Rc<Resource>) = ztag::RESOURCE,
}

#[cfg(target_pointer_width = "64")]
const _: () = {
    assert!(std::mem::size_of::<ZStr>() == 8);
    assert!(std::mem::size_of::<Option<ZStr>>() == 8);
    assert!(std::mem::size_of::<Zval>() == 16);
    assert!(std::mem::align_of::<Zval>() == 8);
};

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
}

impl Zval {
    #[inline]
    pub fn str(b: impl Into<ZStr>) -> Zval {
        Zval::Str(b.into())
    }
    pub fn empty_str() -> Zval {
        Zval::Str(ZStr::empty())
    }
    pub fn new_arr() -> Zval {
        Zval::Arr(Rc::new(ZArray::new()))
    }
    pub fn arr(a: ZArray) -> Zval {
        Zval::Arr(Rc::new(a))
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
    #[inline]
    pub fn unref(self) -> Zval {
        match self {
            Zval::Ref(r) => r.get(),
            v => v,
        }
    }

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
        }
    }

    pub fn as_obj(&self) -> Option<&ZObj> {
        match self {
            Zval::Obj(o) => Some(o),
            _ => None,
        }
    }
    pub fn as_arr(&self) -> Option<&Rc<ZArray>> {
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
            Zval::Ref(r) => write!(f, "&{:?}", &*r.borrow()),
            Zval::Resource(r) => write!(f, "resource({})", r.id),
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
        Zval::Arr(Rc::new(a))
    }
}
impl From<ZObj> for Zval {
    fn from(o: ZObj) -> Zval {
        Zval::Obj(o)
    }
}
