//! Class entries, property info and class constants.

#![forbid(unsafe_code)]

use std::cell::{Cell, Ref, RefCell, RefMut};
use std::rc::Rc;

use crate::array::FastIndexMap as IndexMap;

use crate::constexpr::CExpr;
use crate::func::{AttrDecl, FuncRef};
use crate::heap_allocation::{FixedHeader, legacy_rc_request};
use crate::types::TypeDecl;
use crate::zval::{ZStr, Zval};

/// Index into the class arena (`classes()`), stable for the whole run.
pub type ClassId = u32;

/// `ACC_*` class flags.
pub mod cflags {
    pub const INTERFACE: u32 = 1 << 0;
    pub const TRAIT: u32 = 1 << 1;
    pub const ENUM: u32 = 1 << 2;
    pub const ABSTRACT: u32 = 1 << 3;
    pub const FINAL: u32 = 1 << 4;
    pub const READONLY: u32 = 1 << 5;
    pub const ANON: u32 = 1 << 6;
    /// has abstract methods without being declared abstract (interfaces)
    pub const IMPLICIT_ABSTRACT: u32 = 1 << 7;
    pub const ALLOW_DYNAMIC_PROPERTIES: u32 = 1 << 8;
    pub const NOT_SERIALIZABLE: u32 = 1 << 9;
    /// builtin (internal) class
    pub const INTERNAL: u32 = 1 << 10;
    pub const DEPRECATED: u32 = 1 << 11;
    /// `#[\Attribute]` class
    pub const ATTRIBUTE: u32 = 1 << 12;
    /// declared with `enum Foo: int|string`
    pub const BACKED_ENUM: u32 = 1 << 13;
    pub const NO_DYNAMIC_PROPERTIES: u32 = 1 << 14;
    /// Set when the class has internal property handlers, property hooks, or virtual properties.
    pub const NONPLAIN_PROPS: u32 = 1 << 15;
    pub(crate) const NOT_INSTANTIABLE: u32 =
        INTERFACE | TRAIT | ENUM | ABSTRACT | IMPLICIT_ABSTRACT;
}

#[derive(Debug, Clone)]
pub struct PropInfo {
    pub name: ZStr,
    pub flags: u32,
    /// instance slot, or static table index for static properties
    pub slot: u32,
    pub ty: Option<TypeDecl>,
    /// declaring class
    pub ce: ClassId,
    /// Taken into `ce.defaults` once it is materialized (`compile.c`
    /// consumes the literal, so the default table is its only holder).
    pub default: RefCell<Option<CExpr>>,
    pub has_default: bool,
    /// property hooks: [get, set]
    pub hooks: [Option<FuncRef>; 2],
    pub attrs: Vec<AttrDecl>,
    pub doc: Option<ZStr>,
    /// class that literally declared this property (see `ClassConst::origin`)
    pub origin: ClassId,
    /// Cached mangled property name (`\0*\0name` / `\0Class\0name`) for `(array)$obj`.
    pub mangled_name: std::cell::OnceCell<ZStr>,
}

const PROP_INFO_REQUEST: usize = legacy_rc_request(std::alloc::Layout::new::<PropInfo>());

struct SharedPropInfo {
    property: PropInfo,
    _allocation: FixedHeader<PROP_INFO_REQUEST>,
}

/// Shared property metadata used by classes, slots, and typed references.
#[derive(Clone)]
#[repr(transparent)]
pub struct PropInfoRef(Rc<SharedPropInfo>);

impl PropInfoRef {
    pub(crate) fn new(property: PropInfo) -> Self {
        let allocation = FixedHeader::new();
        let _physical = allocation.physical_scope();
        Self(Rc::new(SharedPropInfo {
            property,
            _allocation: allocation,
        }))
    }

    pub(crate) fn as_ptr(&self) -> *const PropInfo {
        std::ptr::from_ref(&self.0.property)
    }

    pub(crate) fn ptr_eq(left: &Self, right: &Self) -> bool {
        Rc::ptr_eq(&left.0, &right.0)
    }
}

impl std::ops::Deref for PropInfoRef {
    type Target = PropInfo;

    fn deref(&self) -> &PropInfo {
        &self.0.property
    }
}

impl AsRef<PropInfo> for PropInfoRef {
    fn as_ref(&self) -> &PropInfo {
        self
    }
}

impl std::fmt::Debug for PropInfoRef {
    fn fmt(&self, fmt: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Debug::fmt(self.as_ref(), fmt)
    }
}

impl PropInfo {
    pub fn is_static(&self) -> bool {
        self.flags & crate::func::acc::STATIC != 0
    }
    pub fn is_readonly(&self) -> bool {
        self.flags & crate::func::acc::READONLY != 0
    }
    pub fn is_virtual(&self) -> bool {
        self.flags & crate::func::acc::VIRTUAL != 0
    }
    pub fn visibility(&self) -> u32 {
        self.flags & crate::func::acc::PPP_MASK
    }
    pub fn has_hooks(&self) -> bool {
        self.hooks[0].is_some() || self.hooks[1].is_some()
    }
}

#[derive(Debug)]
pub struct ClassConst {
    pub name: ZStr,
    pub flags: u32,
    /// evaluated value (Undef until evaluated)
    pub value: RefCell<Zval>,
    pub expr: Option<CExpr>,
    /// set while evaluating (detects self-referencing constants)
    pub evaluating: Cell<bool>,
    pub ce: ClassId,
    pub ty: Option<TypeDecl>,
    pub attrs: Vec<AttrDecl>,
    pub doc: Option<ZStr>,
    /// class that literally declared this member; for a trait composition the
    /// using class, which is what collision messages name first
    pub origin: ClassId,
}

/// Magic method cache.
#[derive(Default, Debug, Clone)]
pub struct Magic {
    pub ctor: Option<FuncRef>,
    pub dtor: Option<FuncRef>,
    pub clone: Option<FuncRef>,
    pub get: Option<FuncRef>,
    pub set: Option<FuncRef>,
    pub isset: Option<FuncRef>,
    pub unset: Option<FuncRef>,
    pub call: Option<FuncRef>,
    pub callstatic: Option<FuncRef>,
    pub tostring: Option<FuncRef>,
    pub invoke: Option<FuncRef>,
    pub debug_info: Option<FuncRef>,
    pub serialize: Option<FuncRef>,
    pub unserialize: Option<FuncRef>,
}

/// Linked entries use the tracked table. The linker and preload reader
/// supply an ordinary cell until ownership transfers to the class.
pub struct ClassEntryData<D = DefaultTable> {
    pub id: ClassId,
    pub name: ZStr,
    pub lcname: ZStr,
    pub flags: u32,
    pub parent: Option<Rc<ClassEntry>>,
    /// The declared parent's name while this class is mid-link: its parent
    /// entry is not resolved yet, but `unlinked_instanceof` follows it by name.
    pub pending_parent: Option<ZStr>,
    /// all implemented interfaces (inherited first, then own)
    pub interfaces: Vec<Rc<ClassEntry>>,
    /// Unresolved interface names while linking, or declared aliases after linking.
    pub extra_interface_names: Vec<ZStr>,
    pub traits: Vec<Rc<ClassEntry>>,
    /// `as` aliases: alias => "Trait::method" (declaration order)
    pub trait_aliases: Vec<(ZStr, ZStr)>,
    pub consts: IndexMap<ZStr, Rc<ClassConst>>,
    /// instance and static properties by name
    pub props: IndexMap<ZStr, PropInfoRef>,
    /// instance properties in slot order
    pub slots: Vec<PropInfoRef>,
    /// default values per slot (lazily evaluated from `PropInfo::default`)
    pub defaults: D,
    pub defaults_ready: Cell<bool>,
    /// static property storage; inherited statics share the parent's cell
    pub statics: Vec<Rc<RefCell<Zval>>>,
    pub statics_ready: Cell<bool>,
    /// methods by lowercase name
    pub methods: IndexMap<ZStr, FuncRef>,
    pub magic: Magic,
    /// enum backing type mask (types::mask::LONG / STRING), 0 if pure
    pub enum_backing: u32,
    pub attrs: Vec<AttrDecl>,
    pub doc: Option<ZStr>,
    pub filename: Option<ZStr>,
    pub line_start: u32,
    pub line_end: u32,
    pub builtin: Option<&'static crate::builtins::BuiltinClass>,
    /// The class or an ancestor may provide internal object handlers.
    pub(crate) has_internal_handlers: bool,
    /// enum case objects (by case name), created lazily
    pub enum_cases: RefCell<IndexMap<ZStr, Zval>>,
    /// `enum_build_backed_enum_table` succeeded for this class
    pub backed_ok: Cell<bool>,
}

type ClassDeclaration = ClassEntryData<RefCell<Vec<Zval>>>;

// The copy strategy is engine metadata, outside the PHP class charge.
const CLASS_ENTRY_REQUEST: usize = legacy_rc_request(std::alloc::Layout::new::<ClassDeclaration>());
const INTERFACE_BUCKETS: usize = 8;
const INDEXED_INTERFACES: usize = u8::BITS as usize - 1;
const CHECK_HIERARCHY: u8 = 1 << INDEXED_INTERFACES;

/// A linked class publishes its defaults and their copy strategy together.
/// Keep the declaration input unchanged for the linker and preload snapshots.
pub struct DefaultsReady {
    data: ClassEntryData,
}

pub struct DefaultTable {
    values: RefCell<Vec<Zval>>,
    plain_defaults: Cell<bool>,
}

impl DefaultTable {
    #[inline]
    pub fn borrow(&self) -> Ref<'_, Vec<Zval>> {
        self.values.borrow()
    }

    #[inline]
    pub fn try_borrow(&self) -> Result<Ref<'_, Vec<Zval>>, std::cell::BorrowError> {
        self.values.try_borrow()
    }

    pub fn borrow_mut(&self) -> RefMut<'_, Vec<Zval>> {
        let values = self.values.borrow_mut();
        self.plain_defaults.set(false);
        values
    }

    pub fn replace(&self, values: Vec<Zval>) -> Vec<Zval> {
        std::mem::replace(&mut *self.borrow_mut(), values)
    }

    #[inline]
    pub(crate) fn is_plain(&self) -> bool {
        self.plain_defaults.get()
    }
}

impl DefaultsReady {
    fn new(data: ClassDeclaration) -> Self {
        let ready = data.defaults_ready.get();
        let state = Self {
            data: ClassEntryData {
                id: data.id,
                name: data.name,
                lcname: data.lcname,
                flags: data.flags,
                parent: data.parent,
                pending_parent: data.pending_parent,
                interfaces: data.interfaces,
                extra_interface_names: data.extra_interface_names,
                traits: data.traits,
                trait_aliases: data.trait_aliases,
                consts: data.consts,
                props: data.props,
                slots: data.slots,
                defaults: DefaultTable {
                    values: data.defaults,
                    plain_defaults: Cell::new(false),
                },
                defaults_ready: data.defaults_ready,
                statics: data.statics,
                statics_ready: data.statics_ready,
                methods: data.methods,
                magic: data.magic,
                enum_backing: data.enum_backing,
                attrs: data.attrs,
                doc: data.doc,
                filename: data.filename,
                line_start: data.line_start,
                line_end: data.line_end,
                builtin: data.builtin,
                has_internal_handlers: data.has_internal_handlers,
                enum_cases: data.enum_cases,
                backed_ok: data.backed_ok,
            },
        };
        state.set(ready);
        state
    }

    #[inline]
    pub fn get(&self) -> bool {
        self.data.defaults_ready.get()
    }

    pub fn set(&self, ready: bool) {
        // Only wider tables use slab storage. A mutable borrow invalidates
        // this proof even if a caller edits an already published table.
        let plain = ready && {
            let values = self.data.defaults.borrow();
            values.len() > 2 && values.iter().all(crate::object::inert_property)
        };
        self.data.defaults.plain_defaults.set(plain);
        self.data.defaults_ready.set(ready);
    }

    pub fn replace(&self, ready: bool) -> bool {
        let old = self.get();
        self.set(ready);
        old
    }
}

/// The arena and all live handles keep one shared allocation per class entry.
pub struct ClassEntry {
    pub defaults_ready: DefaultsReady,
    pub(crate) has_internal_property_handlers: bool,
    /// Existing undeclared names can use the object's dynamic table directly.
    pub(crate) plain_dynamic_properties: bool,
    /// Immutable eligibility only. Defaults and statics are request-local.
    pub(crate) plain_instantiation: bool,
    pub(crate) object_handlers: Option<&'static crate::builtins::classes::ObjectHandlers>,
    _allocation: FixedHeader<CLASS_ENTRY_REQUEST>,
    /// Candidate interface bits by name length. The high bit covers the
    /// remaining interfaces, class names and declared aliases.
    interface_slots: [u8; INTERFACE_BUCKETS],
    pub(crate) default_kind: DefaultKind,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum DefaultKind {
    Null,
    Undef,
    General,
}

impl DefaultKind {
    // Only uniform implicit defaults can bypass the evaluated table.
    fn for_table(data: &ClassDeclaration) -> Self {
        if data.slots.len() <= 2 || data.has_internal_handlers || data.flags & cflags::INTERNAL != 0
        {
            return Self::General;
        }
        let classify = |p: &PropInfoRef| {
            if p.ty.is_none() && !p.is_virtual() {
                Self::Null
            } else {
                Self::Undef
            }
        };
        let kind = classify(&data.slots[0]);
        if data
            .slots
            .iter()
            .all(|p| !p.has_default && classify(p) == kind)
        {
            kind
        } else {
            Self::General
        }
    }
}

impl std::ops::Deref for ClassEntry {
    type Target = ClassEntryData;

    fn deref(&self) -> &ClassEntryData {
        &self.defaults_ready.data
    }
}

impl std::fmt::Debug for ClassEntry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "class {}", self.name.to_string_lossy())
    }
}

impl ClassEntry {
    pub(crate) fn shared(mut data: ClassDeclaration) -> Rc<Self> {
        // PhpToken and its subclasses use ordinary declared properties.
        let uses_token_properties = match data.builtin {
            Some(builtin) => std::ptr::eq(builtin, &crate::builtins::tokenizer::PHP_TOKEN),
            // Preloaded user classes can have no builtin descriptor of their own.
            None => {
                data.flags & cflags::INTERNAL == 0
                    && data.parent.as_ref().is_some_and(|parent| {
                        parent.has_internal_handlers && !parent.has_internal_property_handlers
                    })
            }
        };
        let has_internal_property_handlers = data.has_internal_handlers && !uses_token_properties;
        if has_internal_property_handlers
            || data.slots.iter().any(|p| p.has_hooks() || p.is_virtual())
        {
            data.flags |= cflags::NONPLAIN_PROPS;
        }
        // FFI dispatches by name even before the internal handler check.
        let plain_dynamic_properties = if data.has_internal_handlers {
            data.lcname.as_bytes() == b"stdclass"
        } else {
            !matches!(data.lcname.as_bytes(), b"ffi" | b"ffi\\cdata")
        };
        let object_handlers = data
            .builtin
            .and_then(crate::builtins::extensions::registered_object_handlers);
        let interface_slots = Self::hierarchy_index(&data);
        let default_kind = DefaultKind::for_table(&data);
        let allocation = FixedHeader::new();
        let _physical = allocation.physical_scope();
        let mut entry = Self {
            defaults_ready: DefaultsReady::new(data),
            has_internal_property_handlers,
            plain_dynamic_properties,
            plain_instantiation: false,
            object_handlers,
            _allocation: allocation,
            interface_slots,
            default_kind,
        };
        entry.plain_instantiation = entry.builtin.is_none()
            && entry.flags & cflags::NOT_INSTANTIABLE == 0
            && entry.lcname.as_bytes() != b"pdorow"
            && !entry.is_subclass_of_name(b"throwable");
        Rc::new(entry)
    }

    pub(crate) fn placeholder(id: ClassId, name: ZStr) -> ClassDeclaration {
        ClassEntryData {
            id,
            lcname: name.to_ascii_lowercase(),
            name,
            flags: 0,
            parent: None,
            pending_parent: None,
            interfaces: Vec::new(),
            extra_interface_names: Vec::new(),
            traits: Vec::new(),
            trait_aliases: Vec::new(),
            consts: IndexMap::default(),
            props: IndexMap::default(),
            slots: Vec::new(),
            defaults: RefCell::new(Vec::new()),
            defaults_ready: Cell::new(true),
            statics: Vec::new(),
            statics_ready: Cell::new(true),
            methods: IndexMap::default(),
            magic: Magic::default(),
            enum_backing: 0,
            attrs: Vec::new(),
            doc: None,
            filename: None,
            line_start: 0,
            line_end: 0,
            builtin: None,
            has_internal_handlers: false,
            enum_cases: RefCell::new(IndexMap::default()),
            backed_ok: Cell::new(false),
        }
    }

    pub fn is_interface(&self) -> bool {
        self.flags & cflags::INTERFACE != 0
    }
    pub fn is_trait(&self) -> bool {
        self.flags & cflags::TRAIT != 0
    }
    pub fn is_enum(&self) -> bool {
        self.flags & cflags::ENUM != 0
    }
    pub fn is_abstract(&self) -> bool {
        self.flags & (cflags::ABSTRACT | cflags::IMPLICIT_ABSTRACT) != 0
    }
    pub fn is_final(&self) -> bool {
        self.flags & cflags::FINAL != 0
    }
    pub fn is_internal(&self) -> bool {
        self.flags & cflags::INTERNAL != 0
    }

    /// `instanceof_function`: same class, a parent, or an implemented interface.
    pub fn instance_of(&self, other: &ClassEntry) -> bool {
        if self.id == other.id {
            return true;
        }
        if other.is_interface() {
            return self.interfaces.iter().any(|i| i.id == other.id);
        }
        let mut p = self.parent.as_ref();
        while let Some(c) = p {
            if c.id == other.id {
                return true;
            }
            p = c.parent.as_ref();
        }
        false
    }

    pub fn instance_of_id(&self, id: ClassId) -> bool {
        self.instance_of(&class_by_id(id))
    }

    fn hierarchy_index(data: &ClassDeclaration) -> [u8; INTERFACE_BUCKETS] {
        // Inherited interfaces already have positions in this class's table.
        // Only the fallback bits for ancestor names carry over unchanged.
        let mut buckets = data
            .parent
            .as_ref()
            .map_or([0; INTERFACE_BUCKETS], |parent| {
                parent.interface_slots.map(|mask| mask & CHECK_HIERARCHY)
            });
        for name in std::iter::once(&data.lcname)
            .chain(&data.pending_parent)
            .chain(&data.extra_interface_names)
        {
            buckets[name.len() % INTERFACE_BUCKETS] |= CHECK_HIERARCHY;
        }
        for (index, interface) in data.interfaces.iter().enumerate() {
            buckets[interface.lcname.len() % INTERFACE_BUCKETS] |=
                1 << index.min(INDEXED_INTERFACES);
        }
        buckets
    }

    /// Compare against an ASCII-lowercased class or interface name.
    #[inline]
    pub fn is_subclass_of_name(&self, lcname: &[u8]) -> bool {
        let mask = self.interface_slots[lcname.len() % INTERFACE_BUCKETS];
        let mut candidates = mask & !CHECK_HIERARCHY;
        while candidates != 0 {
            let index = candidates.trailing_zeros() as usize;
            if self.interfaces[index].lcname.as_bytes() == lcname {
                return true;
            }
            candidates &= candidates - 1;
        }
        mask & CHECK_HIERARCHY != 0 && self.matches_hierarchy(lcname)
    }

    fn matches_hierarchy(&self, lcname: &[u8]) -> bool {
        let matches = |name: &ZStr| name.len() == lcname.len() && name.as_bytes() == lcname;
        if matches(&self.lcname)
            || self
                .interfaces
                .iter()
                .skip(INDEXED_INTERFACES)
                .any(|i| matches(&i.lcname))
        {
            return true;
        }
        let mut class = self;
        loop {
            if (class.pending_parent.is_some() || !class.extra_interface_names.is_empty())
                && class.matches_declared_name(lcname)
            {
                return true;
            }
            let Some(parent) = class.parent.as_deref() else {
                return false;
            };
            if matches(&parent.lcname) {
                return true;
            }
            class = parent;
        }
    }

    // Mid-link parents and declared interface aliases can retain their
    // original spelling. Keep case folding out of the linked hierarchy walk.
    #[cold]
    fn matches_declared_name(&self, lcname: &[u8]) -> bool {
        self.pending_parent
            .iter()
            .chain(&self.extra_interface_names)
            .any(|name| name.eq_ignore_ascii_case(lcname))
    }

    pub fn find_method(&self, lcname: &[u8]) -> Option<&FuncRef> {
        self.methods.get(lcname)
    }
}

impl std::hash::Hash for ClassEntry {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.id.hash(state)
    }
}

#[cfg(test)]
mod hierarchy_tests {
    use super::*;

    #[test]
    fn length_buckets_cover_collisions_overflow_and_unlinked_ancestors() {
        let _request = crate::RequestGuard::begin();
        let mut parent = ClassEntry::placeholder(0, "Base".into());
        parent.pending_parent = Some("PeNdInG".into());
        parent.extra_interface_names.push("DeclaredAlias".into());
        let mut child = ClassEntry::placeholder(1, "Child".into());
        child.parent = Some(ClassEntry::shared(parent));
        for i in 0..12 {
            child
                .interfaces
                .push(ClassEntry::shared(ClassEntry::placeholder(
                    i + 2,
                    format!("Iface{i}").into(),
                )));
        }
        let child = ClassEntry::shared(child);
        for name in ["base", "pending", "declaredalias", "child"] {
            assert!(child.is_subclass_of_name(name.as_bytes()), "{name}");
        }
        for i in 0..12 {
            assert!(child.is_subclass_of_name(format!("iface{i}").as_bytes()));
        }
        for name in ["", "none", "ifacex", "iface12", "otheralias"] {
            assert!(!child.is_subclass_of_name(name.as_bytes()), "{name}");
        }
    }
}

#[cfg(all(test, feature = "heap-accounting-shadow"))]
mod ownership_tests {
    use super::*;
    use crate::mem;

    #[test]
    fn class_entry_matches_the_original_shared_request() {
        mem::reset_request();
        mem::calibrate();
        let empty = mem::usage_now();
        let data = ClassEntry::placeholder(0, ZStr::from_slice(b"Example"));
        let before = mem::usage_now();
        let legacy = Rc::new(data);
        let charge = mem::usage_now() - before;
        assert!(charge > 0);
        drop(legacy);
        assert_eq!(mem::usage_now(), empty);

        let data = ClassEntry::placeholder(0, ZStr::from_slice(b"Example"));
        let before = mem::usage_now();
        let current = ClassEntry::shared(data);
        assert_eq!(mem::usage_now() - before, charge);
        let alias = current.clone();
        assert!(Rc::ptr_eq(&current, &alias));
        drop(current);
        assert_eq!(mem::usage_now() - before, charge);
        drop(alias);
        assert_eq!(mem::usage_now(), empty);
        let (owned, observed) = mem::accounting_comparison();
        assert_eq!(owned, observed);
    }
}

thread_local! {
    static CLASSES: RefCell<Vec<Rc<ClassEntry>>> = const { RefCell::new(Vec::new()) };
}

/// Reserve a class id for a class being linked. Until `register_class`
/// fills it, the slot holds a name-only placeholder (so diagnostics raised
/// while linking, or after a failed link, can still name the class).
pub fn reserve_class_id(name: &ZStr) -> ClassId {
    CLASSES.with(|c| {
        let mut c = c.borrow_mut();
        let id = c.len() as ClassId;
        c.push(ClassEntry::shared(ClassEntry::placeholder(
            id,
            name.clone(),
        )));
        id
    })
}

/// Roll back a reserved class id if no subsequent classes were registered.
pub fn rollback_class_id(id: ClassId) {
    CLASSES.with(|c| {
        let mut c = c.borrow_mut();
        if c.len() == id as usize + 1 {
            c.pop();
        }
    })
}

/// Fill a reserved slot with the linked entry.
pub fn register_class(ce: Rc<ClassEntry>) {
    CLASSES.with(|c| {
        let id = ce.id as usize;
        c.borrow_mut()[id] = ce;
    })
}

/// Push a cached linked class entry directly at its exact `ClassId` slot.
pub fn register_next_class(ce: Rc<ClassEntry>) -> bool {
    CLASSES.with(|c| {
        let mut c = c.borrow_mut();
        if c.len() == ce.id as usize {
            c.push(ce);
            true
        } else {
            false
        }
    })
}

/// The *unlinked* view of a class being linked (`lookup_class_ex` with
/// `FETCH_CLASS_ALLOW_UNLINKED`): own name, parent and declared
/// interfaces, but no methods or properties. `instanceof` on it is what lets a
/// covariant `self`/own-class return type satisfy a signature check mid-link.
pub fn register_unlinked(
    id: ClassId,
    name: &ZStr,
    parent: Option<Rc<ClassEntry>>,
    interfaces: Vec<Rc<ClassEntry>>,
    flags: u32,
) {
    let mut ce = ClassEntry::placeholder(id, name.clone());
    ce.parent = parent;
    ce.interfaces = interfaces;
    ce.flags = flags;
    CLASSES.with(|c| c.borrow_mut()[id as usize] = ClassEntry::shared(ce));
}

/// The pre-link view: like `register_unlinked`, but the parent is only known
/// by name (`ce->parent_name`) and interfaces by their declared names
/// (`ce->interface_names`). `unlinked_instanceof` resolves both on demand —
/// including while the parent fetch of this class is still running, so a
/// variance check that sees this CE mid-link can already honour `implements I`.
pub fn register_unlinked_pending(
    id: ClassId,
    name: &ZStr,
    parent_name: Option<&ZStr>,
    interface_names: &[ZStr],
) {
    let mut ce = ClassEntry::placeholder(id, name.clone());
    ce.pending_parent = parent_name.cloned();
    ce.extra_interface_names = interface_names.to_vec();
    CLASSES.with(|c| c.borrow_mut()[id as usize] = ClassEntry::shared(ce));
}

#[inline]
pub fn class_by_id(id: ClassId) -> Rc<ClassEntry> {
    CLASSES.with(|c| c.borrow()[id as usize].clone())
}

/// Read an arena entry without retaining it. The query must not invoke PHP
/// or mutate the class arena while the borrow is live.
pub(crate) fn query_class_by_id<R>(id: ClassId, query: impl FnOnce(&ClassEntry) -> R) -> Option<R> {
    CLASSES.with(|classes| {
        let classes = classes.borrow();
        classes.get(id as usize).map(|class| query(class))
    })
}

/// Number of entries currently registered in this thread's class arena.
pub fn class_count() -> usize {
    CLASSES.with(|c| c.borrow().len())
}

/// Snapshot of all class entries registered since `base` (in exact `ClassId` order).
pub fn classes_since(base: usize) -> Vec<Rc<ClassEntry>> {
    CLASSES.with(|c| {
        let c = c.borrow();
        if base >= c.len() {
            Vec::new()
        } else {
            c[base..].to_vec()
        }
    })
}

/// Reserve capacity in this thread's class arena before bulk hydration.
pub fn reserve_classes_capacity(additional: usize) {
    CLASSES.with(|c| c.borrow_mut().reserve(additional));
}

/// Drop every registered class. A worker thread reusing this thread for the
/// next request must not let stale ids resolve (the previous Vm is gone).
pub fn reset_classes() {
    // Even after the object store has dismantled properties and native
    // payloads, each object still owns its class. Break the reverse edges
    // from static properties and enum singletons before releasing the arena.
    // Drop values outside the TLS borrow and retain the arena's capacity.
    let mut classes = CLASSES.take();
    for ce in classes.drain(..) {
        for cell in &ce.statics {
            cell.replace(Zval::Undef);
        }
        ce.statics_ready.set(false);
        if ce.is_enum() {
            ce.enum_cases.borrow_mut().clear();
            ce.backed_ok.set(false);
            for constant in ce.consts.values() {
                if constant.expr.is_some() {
                    constant.value.replace(Zval::Undef);
                }
            }
        }
    }
    CLASSES.set(classes);
}
