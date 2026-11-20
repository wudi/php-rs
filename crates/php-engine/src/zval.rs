//! `zval` and friends (`zend_types.h`): the tagged value, byte strings and
//! `zend_reference` boxes. Arrays live in `array.rs`, objects in `object.rs`.

use std::cell::RefCell;
use std::fmt;
use std::rc::Rc;

use crate::array::ZArray;
use crate::object::ZObj;
use crate::resource::Resource;

/// A refcounted, copy-on-write byte string (`zend_string`).
#[derive(Clone, Default)]
pub struct ZStr(Rc<Vec<u8>>, bool, bool);

/// The bytes a `%s` conversion prints: everything before the first NUL.
pub fn prefix_nul(b: &[u8]) -> &[u8] {
    &b[..b.iter().position(|&c| c == 0).unwrap_or(b.len())]
}

impl ZStr {
    /// Rebuild an immutable compiler-template string with its original flags.
    /// The caller supplies a request-local buffer, either freshly instantiated
    /// or explicitly bound to a validated current-request constant.
    pub(crate) fn from_template(bytes: Rc<Vec<u8>>, valid_utf8: bool, interned: bool) -> Self {
        Self(bytes, valid_utf8, interned)
    }

    pub fn new(v: Vec<u8>) -> ZStr {
        // the interned empty string carries IS_STR_VALID_UTF8
        let valid = v.is_empty();
        ZStr(Rc::new(v), valid, false)
    }
    /// A string known to be valid UTF-8 (`IS_STR_VALID_UTF8`).
    pub fn new_valid_utf8(v: Vec<u8>) -> ZStr {
        ZStr(Rc::new(v), true, false)
    }
    pub fn from_slice(b: &[u8]) -> ZStr {
        // the interned empty string carries IS_STR_VALID_UTF8
        ZStr(Rc::new(b.to_vec()), b.is_empty(), false)
    }
    pub fn empty() -> ZStr {
        thread_local!(static EMPTY: ZStr = ZStr(Rc::new(Vec::new()), true, false));
        EMPTY.with(|e| e.clone())
    }
    /// `zend_string_finit_fast`: the empty string and one-byte strings are
    /// interned, longer ones are ordinary strings.
    pub fn finit_fast(v: Vec<u8>) -> ZStr {
        if v.len() <= 1 {
            ZStr::interned(Rc::new(v))
        } else {
            ZStr::new(v)
        }
    }
    /// `ZSTR_IS_VALID_UTF8`: a flag on the string, copied along with it.
    #[inline]
    pub fn is_valid_utf8(&self) -> bool {
        self.1
    }
    #[inline]
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
    /// Mutable access, separating first if shared (`zend_string_separate`).
    #[inline]
    pub fn make_mut(&mut self) -> &mut Vec<u8> {
        // the result is never an interned string (`zend_string_separate`
        // allocates a copy), so drop both flags
        self.1 = false;
        self.2 = false;
        Rc::make_mut(&mut self.0)
    }
    /// Empty the value for a caller that writes its replacement, keeping the
    /// buffer when this is the only holder. `None` leaves the value unchanged:
    /// a shared or interned string must not be rewritten under its holders.
    pub fn rewrite(&mut self) -> Option<&mut Vec<u8>> {
        if self.is_interned() || self.rc_count() != 1 {
            return None;
        }
        let v = self.make_mut();
        v.clear();
        Some(v)
    }
    /// Set the UTF-8 validity of bytes the caller wrote after [`ZStr::rewrite`].
    pub fn set_valid(&mut self, valid: bool) {
        self.1 = valid;
    }
    /// String concatenation carries UTF-8 validity when both operands have it.
    pub(crate) fn append(&mut self, suffix: &Self) {
        if self.is_empty() {
            *self = suffix.clone();
        } else if !suffix.is_empty() {
            let valid = self.is_valid_utf8() && suffix.is_valid_utf8();
            self.make_mut().extend_from_slice(suffix);
            self.1 = valid;
        }
    }
    pub fn into_vec(self) -> Vec<u8> {
        Rc::try_unwrap(self.0).unwrap_or_else(|rc| (*rc).clone())
    }
    /// The bytes as a mutable buffer without copying, when this is the only
    /// holder; a shared string has to be cloned by the caller instead.
    pub fn try_into_vec(self) -> Option<Vec<u8>> {
        Rc::try_unwrap(self.0).ok()
    }
    pub fn ptr_eq(a: &ZStr, b: &ZStr) -> bool {
        Rc::ptr_eq(&a.0, &b.0)
    }
    /// How many zvals share these bytes (`Z_REFCOUNT_P` on a `zend_string`).
    pub fn rc_count(&self) -> usize {
        Rc::strong_count(&self.0)
    }
    /// The shared byte buffer, for `ZStr::interned`.
    pub fn rc(&self) -> Rc<Vec<u8>> {
        self.0.clone()
    }
    /// Mark these bytes as one of Zend's interned strings.
    pub fn interned(rc: Rc<Vec<u8>>) -> ZStr {
        // Zend flags only the empty string, the ASCII one-char strings and
        // the known strings IS_STR_VALID_UTF8 (zend_string.c:105)
        let valid = rc.len() <= 1 && rc.first().is_none_or(|c| *c < 0x80);
        ZStr(rc, valid, true)
    }
    /// `Z_REFCOUNTED_P`: an interned string has no refcount to print.
    pub fn is_interned(&self) -> bool {
        self.2
    }
    /// Lossy UTF-8 view for messages.
    pub fn to_string_lossy(&self) -> String {
        String::from_utf8_lossy(&self.0).into_owned()
    }
    /// A `%s` argument in a diagnostic: Zend prints the bytes up to the first
    /// NUL (anonymous class names carry their file after one).
    pub fn c_str(&self) -> String {
        let end = self.0.iter().position(|&c| c == 0).unwrap_or(self.0.len());
        String::from_utf8_lossy(&self.0[..end]).into_owned()
    }
    pub fn to_ascii_lowercase(&self) -> ZStr {
        if self.0.iter().any(|c| c.is_ascii_uppercase()) {
            ZStr::new(self.0.to_ascii_lowercase())
        } else {
            self.clone()
        }
    }
}

impl std::ops::Deref for ZStr {
    type Target = [u8];
    #[inline]
    fn deref(&self) -> &[u8] {
        &self.0
    }
}

impl PartialEq for ZStr {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0) || self.0 == other.0
    }
}
impl Eq for ZStr {}

impl std::hash::Hash for ZStr {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.0.hash(state)
    }
}

impl std::borrow::Borrow<[u8]> for ZStr {
    fn borrow(&self) -> &[u8] {
        &self.0
    }
}

impl fmt::Debug for ZStr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}", String::from_utf8_lossy(&self.0))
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
        let md = std::mem::ManuallyDrop::new(self);
        // SAFETY: `md` is not dropped, so this is the only copy of its Rc.
        let rc = unsafe { std::ptr::read(&md.0) };
        if Rc::strong_count(&rc) == 1 {
            drop(ZRef(rc));
        } else {
            drop(rc);
        }
    }

    pub fn new(v: Zval) -> ZRef {
        ZRef(Rc::new(Reference {
            val: RefCell::new(v),
            sources: RefCell::new(Vec::new()),
            gc_idx: std::cell::Cell::new(0),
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
#[derive(Clone, Default)]
pub enum Zval {
    #[default]
    Undef,
    Null,
    Bool(bool),
    Long(i64),
    Double(f64),
    Str(ZStr),
    Arr(Rc<ZArray>),
    Obj(ZObj),
    Ref(ZRef),
    Resource(Rc<Resource>),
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
