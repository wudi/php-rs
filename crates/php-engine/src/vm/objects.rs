//! Object handlers (`object_handlers.c`): properties, methods,
//! instantiation, cloning, casts, ArrayAccess.

#![forbid(unsafe_code)]

use crate::array::BoxArray;
use std::rc::Rc;

use super::paths::{FetchMode, Keep, Loc};
use super::{Frame, Vm};
use crate::array::{DeclaredKeyLayout, Key, ZArray};
use crate::class::{ClassEntry, ClassId, DeclaredCastKeys, PropInfo, PropInfoRef, cflags};
use crate::func::{Func, FuncRef, acc};
use crate::object::{Extra, SLOT_REINIT, SLOT_RO_INIT, SLOT_UNSET, ZObj, oflags};
use crate::opcode::{Op, Opcode, Operand, PropertyWrite};
use crate::types::mask;
use crate::zval::{ZRef, ZStr, Zval};

const GUARD_GET: u8 = 1;
const GUARD_SET: u8 = 2;
const GUARD_ISSET: u8 = 4;
const GUARD_UNSET: u8 = 8;

pub(crate) const PROPERTY_CACHE_BLOCKED_FLAGS: u32 =
    oflags::LAZY_GHOST | oflags::LAZY_PROXY | oflags::LAZY_UNINIT | oflags::PROPS_FROZEN;

#[inline(always)]
pub(crate) fn defined_property(o: &ZObj, slot: usize) -> Option<Zval> {
    let props = o.props.borrow();
    match &props[slot] {
        Zval::Undef => None,
        Zval::Long(value) => Some(Zval::Long(*value)),
        Zval::Str(value) => Some(Zval::Str(value.clone())),
        value => Some(value.deref()),
    }
}

/// The cached offset remains valid if the property is unset or bound to
/// a reference. In either case the ordinary read must resolve the value.
#[inline(always)]
pub(super) fn strict_property_identity(o: &ZObj, slot: usize, other: &Zval) -> Option<bool> {
    let props = o.props.borrow();
    match (&props[slot], other) {
        (Zval::Undef | Zval::Ref(_), _) | (_, Zval::Undef | Zval::Ref(_)) => None,
        (Zval::Null, Zval::Null) => Some(true),
        (Zval::Bool(x), Zval::Bool(y)) => Some(x == y),
        (Zval::Long(x), Zval::Long(y)) => Some(x == y),
        (Zval::Str(x), Zval::Str(y)) => Some(x == y),
        (Zval::Null | Zval::Bool(_), _) | (_, Zval::Null | Zval::Bool(_)) => Some(false),
        (Zval::Long(_), Zval::Str(_)) | (Zval::Str(_), Zval::Long(_)) => Some(false),
        _ => None,
    }
}

#[inline]
fn direct_property_receiver(frame: &Frame, operand: Operand) -> Option<&ZObj> {
    property_receiver(frame.this.as_ref(), &frame.slots, operand)
}

#[inline]
pub(super) fn property_receiver<'a>(
    this: Option<&'a ZObj>,
    slots: &'a [Zval],
    operand: Operand,
) -> Option<&'a ZObj> {
    match operand {
        Operand::Unused => this,
        Operand::Cv(cv) => match slots.get(cv as usize)? {
            Zval::Obj(o) => Some(o),
            _ => None,
        },
        _ => None,
    }
}

/// Compound assignments can also carry the result-handling flag.
#[inline(always)]
pub(super) fn cached_write_target<'a>(
    oa: &crate::opcode::OpArray,
    scope: Option<ClassId>,
    this: Option<&'a ZObj>,
    locals: &'a [Zval],
    op: &Op,
) -> Option<(&'a ZObj, usize, PropertyWrite)> {
    let o = property_receiver(this, locals, op.op1)?;
    if o.flags() & PROPERTY_CACHE_BLOCKED_FLAGS != 0 {
        return None;
    }
    let site = op.jmp & !crate::opcode::INTEGER_PROPERTY_UPDATE;
    let (slot, accepted) = oa.property_cache.get_write(site, o.ce().id, scope)?;
    (o.slot_flag(slot) == 0).then_some((o, slot, accepted))
}

/// Update a declared integer only after validating the receiver and the
/// entire calculation. Overflow and references leave the property untouched.
pub(super) fn update_integer_property(
    oa: &crate::opcode::OpArray,
    scope: Option<ClassId>,
    this: Option<&ZObj>,
    slots: &[Zval],
    op: &Op,
    rhs: i64,
) -> Option<i64> {
    let (object, slot, accepted) = cached_write_target(oa, scope, this, slots, op)?;
    if accepted.mask & mask::LONG == 0 {
        return None;
    }
    let mut props = object.props.borrow_mut();
    let Zval::Long(left) = &mut props[slot] else {
        return None;
    };
    let before = *left;
    *left = match op.code {
        Opcode::PreIncObj | Opcode::PostIncObj => before.checked_add(1)?,
        Opcode::PreDecObj | Opcode::PostDecObj => before.checked_sub(1)?,
        Opcode::AssignObjOp => match super::paths::opcode_from_ext(op.ext) {
            Opcode::Add => before.checked_add(rhs)?,
            Opcode::Sub => before.checked_sub(rhs)?,
            Opcode::Mul => before.checked_mul(rhs)?,
            Opcode::BwAnd => before & rhs,
            Opcode::BwOr => before | rhs,
            Opcode::BwXor => before ^ rhs,
            _ => return None,
        },
        _ => return None,
    };
    Some(
        if matches!(op.code, Opcode::PostIncObj | Opcode::PostDecObj) {
            before
        } else {
            *left
        },
    )
}

fn cacheable_property_object(o: &ZObj) -> bool {
    let ce = o.ce();
    !ce.has_internal_property_handlers
        // The FFI handlers dispatch by name before the internal-class check.
        && !matches!(ce.lcname.as_bytes(), b"ffi" | b"ffi\\cdata")
        && o.flags() & PROPERTY_CACHE_BLOCKED_FLAGS == 0
}

/// Only ordinary objects and stdClass expose their dynamic table directly.
/// Declared names (including inherited private and static properties) need
/// scope resolution. Never reuse a bucket position across objects or unsets.
#[inline]
fn dynamic_name<'a>(o: &ZObj, op: &Op, literals: &'a [Zval]) -> Option<&'a ZStr> {
    let Operand::Const(i) = op.op2 else {
        return None;
    };
    let Zval::Str(name) = &literals[i as usize] else {
        return None;
    };
    let ce = o.ce();
    (ce.plain_dynamic_properties
        && o.flags() & PROPERTY_CACHE_BLOCKED_FLAGS == 0
        && name.first() != Some(&0)
        && (ce.props.is_empty() || !ce.props.contains_key(name)))
    .then_some(name)
}

/// A hit returns an owned value before the caller replaces any slot.
/// A miss still has to run the normal magic method and diagnostic paths.
#[inline(never)]
pub(super) fn read_dynamic_property(o: &ZObj, op: &Op, literals: &[Zval]) -> Option<Zval> {
    let props = o.dyn_props.borrow();
    let table = props.as_ref()?;
    let name = dynamic_name(o, op, literals)?;
    table.query_zstr(name, Zval::deref)
}

/// Move a temporary only after checking the existing bucket. Release the
/// previous value after both the table and object borrows have ended.
#[inline(always)]
pub(super) fn overwrite_dynamic_property(
    this: Option<&ZObj>,
    locals: &[Zval],
    op: &Op,
    literals: &[Zval],
    data: Operand,
    temps: &mut [Zval],
) -> Option<()> {
    let o = property_receiver(this, locals, op.op1)?;
    let name = dynamic_name(o, op, literals)?;
    let value = match data {
        Operand::Cv(i) => &locals[i as usize],
        Operand::Const(i) => &literals[i as usize],
        Operand::Tmp(_) => &temps[0],
        _ => return None,
    };
    let mut props = o.dyn_props.borrow_mut();
    let table = props.as_mut()?;
    match value {
        Zval::Undef | Zval::Ref(_) | Zval::Indirect(_) => return None,
        Zval::Long(_) | Zval::Double(_) | Zval::Bool(_) | Zval::Null => {
            if !table.overwrite_string_scalar(name, value.clone()) {
                return None;
            }
            if matches!(data, Operand::Tmp(_)) {
                std::mem::forget(std::mem::take(&mut temps[0]));
            }
        }
        _ => {
            let displaced = table.replace_existing_zstr(name, |old| {
                if !super::execute::can_release_slot(old) {
                    return None;
                }
                Some(match data {
                    Operand::Tmp(_) => std::mem::take(&mut temps[0]),
                    Operand::Cv(i) => locals[i as usize].clone(),
                    Operand::Const(i) => literals[i as usize].clone(),
                    _ => unreachable!(),
                })
            })?;
            drop(props);
            drop(displaced);
        }
    }
    Some(())
}

/// PathObj has a fixed consumer, so a read site cannot authorize a write.
/// Only reuse the declaration offset. Object state can change between hits.
#[inline]
pub(super) fn path_property_slot(
    object: &ZObj,
    scope: Option<ClassId>,
    oa: &crate::opcode::OpArray,
    property: &Op,
    write: bool,
) -> Option<usize> {
    if property.jmp == 0 || object.flags() & PROPERTY_CACHE_BLOCKED_FLAGS != 0 {
        return None;
    }
    let class = object.ce().id;
    let index = match oa.property_cache.get(property.jmp, class, scope) {
        Some(index) => index,
        None => {
            let Operand::Const(i) = property.op2 else {
                return None;
            };
            let Zval::Str(name) = &oa.literals[i as usize] else {
                return None;
            };
            let index = resolve_path_property(object, scope, name, write)?;
            oa.property_cache.insert(property.jmp, class, scope, index);
            index as usize
        }
    };
    (object.slot_flag(index) == 0).then_some(index)
}

fn resolve_path_property(
    object: &ZObj,
    scope: Option<ClassId>,
    name: &ZStr,
    write: bool,
) -> Option<u32> {
    if !cacheable_property_object(object) {
        return None;
    }
    let ce = object.ce();
    let info = ce.props.get(name)?;
    if info.flags & (acc::STATIC | acc::CHANGED) != 0 || info.has_hooks() {
        return None;
    }
    if info.flags & acc::PUBLIC == 0
        && scope != Some(info.ce)
        && !(info.flags & acc::PROTECTED != 0 && scope == Some(ce.id))
    {
        return None;
    }
    if info.is_virtual()
        || (write
            && (info.is_readonly()
                || info.flags & (acc::PROTECTED_SET | acc::PRIVATE_SET) != 0
                || ce.is_internal()))
    {
        return None;
    }
    Some(info.slot)
}

fn property_write_mask(info: &PropInfo) -> u32 {
    match &info.ty {
        None => u32::MAX,
        Some(ty) if ty.is_mixed() => u32::MAX,
        Some(ty) => ty.mask & (mask::ANY | mask::RESOURCE),
    }
}

#[inline]
pub(super) fn accepts_cached_write(mask: u32, value: &Zval) -> bool {
    if mask == u32::MAX {
        return true;
    }
    mask & super::typecheck::plain_type_mask(value) != 0
}

/// A declared slot may skip coercion only on a direct type match.
/// Aliases, inheritance and relative names go through verify_type.
fn accepts_declared_value(info: &PropInfo, value: &Zval) -> bool {
    if matches!(value, Zval::Undef | Zval::Ref(_) | Zval::Indirect(_)) {
        return false;
    }
    if accepts_cached_write(property_write_mask(info), value) {
        return true;
    }
    let (Some(ty), Zval::Obj(object)) = (&info.ty, value) else {
        return false;
    };
    matches!(ty.classes.as_slice(), [crate::types::TypeClass::Name(name)]
        if !name.eq_ignore_ascii_case(b"self")
            && !name.eq_ignore_ascii_case(b"parent")
            && object.ce().lcname.eq_ignore_ascii_case(name))
}

impl PropertyWrite {
    #[inline]
    pub(super) fn accepts(self, value: &Zval) -> bool {
        accepts_cached_write(self.mask, value)
            || matches!((value, self.classes), (Zval::Obj(o), Some(ids)) if ids.contains(&o.ce().id))
    }
}

/// Result of `get_property_offset`.
pub(crate) enum PropLookup {
    Slot(usize, PropInfoRef),
    Dynamic,
    Hooked(PropInfoRef),
    /// visibility violation (info for the message); None is a name starting
    /// with "\0" (`bad_property_name`)
    Wrong(Option<PropInfoRef>),
}

/// Which `PROP_PURPOSE_*` consumer reads the hooked property table;
/// they differ in whether the get hook runs and how a mangled key is named.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum HookedProps {
    /// `PROP_PURPOSE_JSON`: read_property, mangled names skipped
    Json,
    /// `PROP_PURPOSE_VAR_EXPORT`: read_property, unmangled names
    VarExport,
    /// `PROP_PURPOSE_GET_OBJECT_VARS`: read_property, unmangled names
    ObjectVars(Option<ClassId>),
}

pub fn visibility_str(flags: u32) -> &'static str {
    if flags & acc::PRIVATE != 0 {
        "private"
    } else if flags & acc::PROTECTED != 0 {
        "protected"
    } else {
        "public"
    }
}

/// `prop_info->prototype`: the topmost ancestor that declares the same
/// (non-private) property, which is the class the visibility is checked
/// against. A private declaration is its own prototype.
pub(crate) fn prop_prototype_of(info: &PropInfo) -> Rc<ClassEntry> {
    if info.flags & acc::PRIVATE != 0 {
        return crate::class::class_by_id(info.ce);
    }
    let mut best = crate::class::class_by_id(info.ce);
    let mut c = best.parent.clone();
    while let Some(p) = c {
        if let Some(i) = p.props.get(&info.name)
            && i.flags & acc::PRIVATE == 0
        {
            best = crate::class::class_by_id(i.ce);
        }
        c = p.parent.clone();
    }
    best
}

/// `check_protected`.
pub fn check_protected(ce: &ClassEntry, scope: Option<&Rc<ClassEntry>>) -> bool {
    let Some(scope) = scope else { return false };
    let mut c = Some(ce);
    while let Some(x) = c {
        if x.id == scope.id {
            return true;
        }
        c = x.parent.as_deref();
    }
    let mut c = Some(scope.as_ref());
    while let Some(x) = c {
        if x.id == ce.id {
            return true;
        }
        c = x.parent.as_deref();
    }
    false
}

/// Root class declaring a method (`get_function_root_class`).
fn root_class(f: &Func) -> Option<Rc<ClassEntry>> {
    f.scope.map(crate::class::class_by_id)
}

/// `get_function_root_class(fn)` for an inherited method: PHP follows
/// `fn->prototype`, which is the topmost ancestor that declares the method
/// (`child->prototype = parent->prototype ?: parent`). This VM has no
/// prototype field, so walk the parent chain instead.
fn method_root_class(f: &Func) -> Option<Rc<ClassEntry>> {
    let mut root = f.scope.map(crate::class::class_by_id)?;
    loop {
        let Some(parent) = root.parent.clone() else {
            return Some(root);
        };
        if !parent
            .methods
            .contains_key(f.name.as_bytes().to_ascii_lowercase().as_slice())
        {
            return Some(root);
        }
        root = parent;
    }
}

pub(crate) fn plain_stdclass(o: &ZObj) -> bool {
    o.ce().lcname.as_bytes() == b"stdclass"
        && o.flags() & (crate::object::oflags::LAZY_PROXY | crate::object::oflags::LAZY_GHOST) == 0
}

impl Vm<'_> {
    pub(crate) fn frame_strict(&self, fi: usize) -> bool {
        match self.frames.get(fi).and_then(|f| f.oa.as_ref()) {
            Some(oa) => oa.strict_types,
            None => {
                // internal frame: strictness of the calling user code
                self.user_frame_idx()
                    .and_then(|i| self.frames[i].oa.as_ref())
                    .map(|o| o.strict_types)
                    .unwrap_or(false)
            }
        }
    }

    pub(crate) fn scope_of(&self, fi: usize) -> Option<Rc<ClassEntry>> {
        self.frames.get(fi).and_then(|f| f.scope.clone())
    }

    /// `get_property_offset`.
    pub(crate) fn prop_lookup(
        &mut self,
        ce: &Rc<ClassEntry>,
        name: &[u8],
        scope: Option<&Rc<ClassEntry>>,
    ) -> PropLookup {
        self.prop_lookup_inner(ce, name, scope, false)
    }

    /// `get_property_offset`. `silent` is set for `BP_VAR_IS`, `isset`,
    /// and a class that has the corresponding magic method.
    pub(crate) fn prop_lookup_inner(
        &mut self,
        ce: &Rc<ClassEntry>,
        name: &[u8],
        scope: Option<&Rc<ClassEntry>>,
        silent: bool,
    ) -> PropLookup {
        let Some(info) = ce.props.get(name).cloned() else {
            // get_property_offset: an undeclared "\0..." name is never a
            // dynamic property (it would collide with the mangled names)
            if name.first() == Some(&0) {
                return PropLookup::Wrong(None);
            }
            return PropLookup::Dynamic;
        };
        let mut info = info;
        let mut flags = info.flags;
        if flags & (acc::CHANGED | acc::PRIVATE | acc::PROTECTED) != 0
            && scope.map(|s| s.id) != Some(info.ce)
        {
            let mut resolved = false;
            if flags & acc::CHANGED != 0 {
                // a private property of the (ancestor) scope class
                if let Some(s) = scope
                    && ce.instance_of(s)
                    && let Some(p) = s.props.get(name)
                    && p.ce == s.id
                    && p.flags & acc::PRIVATE != 0
                    && (p.flags & acc::STATIC == 0 || flags & acc::STATIC != 0)
                {
                    info = p.clone();
                    flags = info.flags;
                    resolved = true;
                }
                if !resolved && flags & acc::PUBLIC != 0 {
                    resolved = true;
                }
            }
            if !resolved {
                if flags & acc::PRIVATE != 0 {
                    if info.ce != ce.id {
                        return PropLookup::Dynamic;
                    }
                    return PropLookup::Wrong(Some(info));
                } else if flags & acc::PROTECTED != 0 {
                    let proto = crate::class::class_by_id(info.ce);
                    let proto = self.prop_prototype_class(&proto, name);
                    if !check_protected(&proto, scope) {
                        return PropLookup::Wrong(Some(info));
                    }
                }
            }
        }
        if flags & acc::STATIC != 0 {
            // the instance fetch continues as a dynamic property, after the notice
            if !silent {
                self.notice_static_as_instance(ce, name);
            }
            return PropLookup::Dynamic;
        }
        if info.has_hooks() {
            return PropLookup::Hooked(info);
        }
        PropLookup::Slot(info.slot as usize, info)
    }

    /// The topmost ancestor that declares a protected property (its prototype).
    fn prop_prototype_class(&self, ce: &Rc<ClassEntry>, name: &[u8]) -> Rc<ClassEntry> {
        let mut best = ce.clone();
        let mut c = ce.parent.clone();
        while let Some(p) = c {
            if let Some(i) = p.props.get(name)
                && i.flags & acc::PRIVATE == 0
            {
                best = crate::class::class_by_id(i.ce);
            }
            c = p.parent.clone();
        }
        best
    }

    /// The hooked-object iterator's value for one property: read_property's
    /// result, or its reference when iterating by reference.
    pub(crate) fn read_hooked_property_for_iter(
        &mut self,
        o: &ZObj,
        info: &PropInfoRef,
        name: &ZStr,
        by_ref: bool,
    ) -> Option<Zval> {
        let v = self.read_hooked_enumeration_value(o, info, name);
        if self.exception.is_some() {
            return None;
        }
        if v.is_undef() {
            return None;
        }
        if by_ref {
            return Some(match v {
                Zval::Ref(r) => Zval::Ref(r),
                v => Zval::Ref(ZRef::new(v)),
            });
        }
        Some(v.deref())
    }

    fn read_hooked_enumeration_value(&mut self, o: &ZObj, info: &PropInfoRef, name: &ZStr) -> Zval {
        #[cfg(all(unix, feature = "ext-ev"))]
        if name.as_bytes() == b"data"
            && let Some(value) = crate::builtins::ev::native_data(o)
        {
            return value;
        }
        #[cfg(all(unix, feature = "ext-ev"))]
        if let Some(value) = crate::builtins::ev::read_property(self, o, name) {
            return value;
        }
        self.read_hooked_property(o, info, name, true)
    }

    /// `zho_build_properties_ex(zobj, check_access=true, force_ptr=true, false)`:
    /// the hooked-object iterator's declared-property table, as its keys. The
    /// parent-first walk inserts by the *mangled* name, so a private property
    /// redeclared as public in a child contributes only the parent's key.
    pub(crate) fn hooked_iter_prop_names(
        &mut self,
        o: &ZObj,
        scope: Option<&Rc<ClassEntry>>,
    ) -> Vec<super::iter::PropKey> {
        let ce = o.ce().clone();
        let mut chain: Vec<Rc<ClassEntry>> = Vec::new();
        let mut c = Some(ce.clone());
        while let Some(x) = c {
            c = x.parent.clone();
            chain.push(x);
        }
        let mut keys: Vec<super::iter::PropKey> = Vec::new();
        for pce in chain.iter().rev() {
            for info in pce.props.values() {
                if info.is_static() {
                    continue;
                }
                let mut name = mangle_prop_name(info);
                if info.flags & acc::PROTECTED != 0 {
                    let plain = unmangle(name.as_bytes()).1;
                    let unmangled = ZStr::from_slice(plain);
                    let promoted = ce
                        .props
                        .get(&unmangled)
                        .is_some_and(|child| child.flags & acc::PUBLIC != 0);
                    if promoted {
                        name = unmangled;
                    }
                }
                // `check_property_access(zobj, name, false)`; the table
                // uses the *prototype's* visibility, so a private property
                // shadowed by a public one in a child is no longer reachable
                if !self.prop_name_accessible(&ce, &name, scope) {
                    continue;
                }
                // hash_update_ptr: the later (child) declaration replaces
                // the value but keeps the position the key already had
                let display = ZStr::from_slice(unmangle(name.as_bytes()).1);
                if let Some(k) = keys.iter_mut().find(|k| k.key == name) {
                    k.info = Some(info.clone());
                    continue;
                }
                keys.push(super::iter::PropKey {
                    key: name,
                    display,
                    info: Some(info.clone()),
                });
            }
        }
        keys
    }

    /// Dynamic-property names the hooked iterator visits after the declared
    /// ones (`zho_dynamic_it_fetch_current`).
    pub(crate) fn hooked_iter_dynamic_names(&self, o: &ZObj) -> Vec<super::iter::PropKey> {
        let mut out = Vec::new();
        if let Some(d) = o.dyn_props.borrow().as_ref() {
            for (k, v) in d.iter() {
                if v.is_undef() {
                    continue;
                }
                let s = match &*k {
                    Key::Str(s) => s.clone(),
                    Key::Int(i) => ZStr::from(i.to_string()),
                };
                out.push(super::iter::PropKey {
                    key: s.clone(),
                    display: s,
                    info: None,
                });
            }
        }
        out
    }

    /// `check_property_access`: may `scope` see the table entry `name`?
    /// Used by `zho_build_properties_ex(check_access)` and FE_FETCH.
    pub(crate) fn prop_name_accessible(
        &mut self,
        ce: &Rc<ClassEntry>,
        name: &ZStr,
        scope: Option<&Rc<ClassEntry>>,
    ) -> bool {
        if name.as_bytes().first() != Some(&0) {
            // unmangled: `get_property_info` then the public check
            return match self.prop_lookup_inner(ce, name.as_bytes(), scope, true) {
                PropLookup::Dynamic => true,
                PropLookup::Wrong(_) => false,
                PropLookup::Slot(_, info) | PropLookup::Hooked(info) => {
                    info.flags & acc::PUBLIC != 0
                }
            };
        }
        // a mangled name: the plain name resolves through the current scope,
        // and its mangled form must match the one asked for
        let (class, plain) = unmangle(name.as_bytes());
        let Some(class) = class else { return false };
        let info = match self.prop_lookup_inner(ce, plain, scope, true) {
            PropLookup::Dynamic | PropLookup::Wrong(_) => return false,
            PropLookup::Slot(_, info) | PropLookup::Hooked(info) => info,
        };
        if class == b"*" {
            // a protected entry: the plain name must still resolve here
            return info.flags & acc::PRIVATE == 0
                && mangle_prop_name(&info).as_bytes() == name.as_bytes();
        }
        // a private entry: the mangled class must be the one that resolves
        info.flags & acc::PRIVATE != 0 && mangle_prop_name(&info).as_bytes() == name.as_bytes()
    }

    fn guard_active(o: &ZObj, name: &[u8], kind: u8) -> bool {
        o.cold.borrow().as_ref().is_some_and(|c| {
            c.guards
                .iter()
                .any(|(n, k)| n.as_bytes() == name && k & kind != 0)
        })
    }

    fn guard_set(o: &ZObj, name: &ZStr, kind: u8, on: bool) {
        let mut cold = o.cold.borrow_mut();
        if on {
            let g = &mut cold
                .get_or_insert_with(|| Box::new(crate::object::ObjectCold::default()))
                .guards;
            if let Some(e) = g.iter_mut().find(|(n, _)| n == name) {
                e.1 |= kind;
            } else {
                g.push((name.clone(), kind));
            }
        } else if let Some(c) = cold.as_mut() {
            let g = &mut c.guards;
            if let Some(i) = g.iter().position(|(n, _)| n == name) {
                g[i].1 &= !kind;
                if g[i].1 == 0 {
                    g.remove(i);
                }
            }
        }
    }

    fn call_magic(
        &mut self,
        o: &ZObj,
        f: &FuncRef,
        name: &ZStr,
        kind: u8,
        args: Vec<Zval>,
    ) -> Option<Zval> {
        Self::guard_set(o, name, kind, true);
        let r = self.call_method_func(o.clone(), f.clone(), args);
        Self::guard_set(o, name, kind, false);
        r
    }

    fn notice_static_as_instance(&mut self, ce: &ClassEntry, name: &[u8]) {
        let mut m = b"Accessing static property ".to_vec();
        m.extend_from_slice(crate::zval::prefix_nul(ce.name.as_bytes()));
        m.extend_from_slice(b"::$");
        m.extend_from_slice(name);
        m.extend_from_slice(b" as non static");
        let (f, l) = self.current_location();
        self.error_at_bytes(super::E::NOTICE, &m, f, l);
    }

    fn undefined_property(&mut self, o: &ZObj, name: &[u8]) {
        // the static-as-instance notice already ran in `prop_lookup`
        let mut m = b"Undefined property: ".to_vec();
        m.extend_from_slice(crate::zval::prefix_nul(o.class_name().as_bytes()));
        m.extend_from_slice(b"::$");
        m.extend_from_slice(name);
        let (f, l) = self.current_location();
        self.error_at_bytes(super::E::WARNING, &m, f, l);
    }

    fn bad_property_access(&mut self, info: &Option<PropInfoRef>, ce: &ClassEntry, name: &[u8]) {
        let Some(info) = info else {
            self.plain_error("Cannot access property starting with \"\\0\"");
            return;
        };
        self.plain_error(format!(
            "Cannot access {} property {}::${}",
            visibility_str(info.flags),
            ce.name.c_str(),
            String::from_utf8_lossy(name)
        ));
    }

    // ---- read --------------------------------------------------------------------------------

    /// Inspect a cached slot without retaining the receiver or value. The
    /// projection cannot call back into PHP while the property table is borrowed.
    pub(super) fn query_cached_property<R>(
        &self,
        fi: usize,
        op: &Op,
        query: impl FnOnce(&Zval) -> Option<R>,
    ) -> Option<R> {
        let frame = &self.frames[fi];
        let object = direct_property_receiver(frame, op.op1)?;
        if object.flags() & PROPERTY_CACHE_BLOCKED_FLAGS != 0 {
            return None;
        }
        let scope = frame.scope.as_ref().map(|scope| scope.id);
        let offset = frame
            .oa
            .as_ref()?
            .property_cache
            .get(op.ext, object.ce().id, scope)?;
        let props = object.props.borrow();
        query(&props[offset])
    }

    /// Literal FETCH_OBJ_R/IS with a direct object receiver. A pure destination
    /// allows a cache hit to borrow the receiver without pinning it.
    pub(super) fn op_literal_property_read(&mut self, fi: usize, op: &Op) -> bool {
        let is = op.code == Opcode::FetchObjIs;
        let frame = &self.frames[fi];
        let Some(o) = direct_property_receiver(frame, op.op1) else {
            return false;
        };
        let scope = frame.scope.as_ref().map(|scope| scope.id);
        let offset = if o.flags() & PROPERTY_CACHE_BLOCKED_FLAGS == 0 {
            frame
                .oa
                .as_ref()
                .unwrap()
                .property_cache
                .get(op.ext, o.ce().id, scope)
        } else {
            None
        };
        if let (Some(offset), Operand::Tmp(dst)) = (offset, op.result)
            && matches!(frame.slots[dst as usize], Zval::Long(_))
        {
            let integer = match o.props.borrow()[offset] {
                Zval::Long(integer) => Some(integer),
                _ => None,
            };
            if let Some(integer) = integer {
                if self.exception.is_none() {
                    // Neither slot owns a handle; update the payload without
                    // constructing a Zval or dropping the old destination.
                    let Zval::Long(destination) = &mut self.frames[fi].slots[dst as usize] else {
                        unreachable!()
                    };
                    *destination = integer;
                }
                return true;
            }
        }
        let cached = offset.and_then(|slot| defined_property(o, slot));
        // The generic opcode holds a read pin across hooks and destination
        // cleanup. The borrowed hit can omit it only if neither runs.
        if let Some(value) = cached.as_ref()
            && let Operand::Tmp(dst) = op.result
            && matches!(
                frame.slots[dst as usize],
                Zval::Undef
                    | Zval::Null
                    | Zval::Bool(_)
                    | Zval::Long(_)
                    | Zval::Double(_)
                    | Zval::Str(_)
            )
            && !value.is_ref()
        {
            if self.exception.is_none() {
                self.frames[fi].slots[dst as usize] = cached.unwrap();
            }
            return true;
        }

        let o = o.clone();
        let value = cached.unwrap_or_else(|| {
            let scope = self.scope_of(fi);
            let Operand::Const(name) = op.op2 else {
                unreachable!()
            };
            let Zval::Str(name) = self.lit(fi, name) else {
                unreachable!()
            };
            self.read_property_with_site(&o, &name, scope.as_ref(), is, Some((fi, op.ext)))
        });
        if self.exception.is_none() {
            // Preserve the direct-CV and $this opcodes' distinct handling of
            // references returned by property hooks.
            let value = if is || op.op1.is_unused() {
                value.unref()
            } else {
                value
            };
            self.set(fi, op.result, value);
        }
        o.drop_borrow();
        true
    }

    /// FETCH_OBJ_R / FETCH_OBJ_IS on any value.
    pub(crate) fn fetch_obj_read(&mut self, fi: usize, v: &Zval, name: &ZStr, is: bool) -> Zval {
        match v {
            Zval::Obj(o) => {
                let scope = self.scope_of(fi);
                // a `&get` hook returns a reference, and FETCH_OBJ_R
                // leaves it in place (the reference is the fetched zval)
                self.read_property(o, name, scope.as_ref(), is)
            }
            Zval::Ref(r) => {
                let v = r.get();
                self.fetch_obj_read(fi, &v, name, is)
            }
            other => {
                if !is {
                    let t = match other {
                        Zval::Undef | Zval::Null => "null".to_string(),
                        v => v.value_name(),
                    };
                    self.warn(format!(
                        "Attempt to read property \"{}\" on {t}",
                        name.to_string_lossy()
                    ));
                }
                Zval::Null
            }
        }
    }

    /// `std_read_property`.
    pub fn read_property(
        &mut self,
        o: &ZObj,
        name: &ZStr,
        scope: Option<&Rc<ClassEntry>>,
        is: bool,
    ) -> Zval {
        self.read_property_with_site(o, name, scope, is, None)
    }

    fn read_property_with_site(
        &mut self,
        o: &ZObj,
        name: &ZStr,
        scope: Option<&Rc<ClassEntry>>,
        is: bool,
        site: Option<(usize, u32)>,
    ) -> Zval {
        if plain_stdclass(o) && name.first() != Some(&0) {
            if let Some(value) = o
                .dyn_props
                .borrow()
                .as_ref()
                .and_then(|props| props.query_str(name, Zval::deref))
            {
                return value;
            }
            return self.read_property_magic(o, name, is, false, None);
        }
        if let Some(r) = crate::builtins::classes::read_property_hook(self, o, name, is) {
            return r;
        }
        let ce = o.ce().clone();
        // An initialized lazy proxy forwards a read to its real instance when
        // the instance's own magic guard is already set (GH-21478).
        if (ce.magic.get.is_some() || (is && ce.magic.isset.is_some()))
            && let Some(inst) = self.lazy_proxy_instance(o)
        {
            let kind = if is && ce.magic.isset.is_some() {
                GUARD_ISSET
            } else {
                GUARD_GET
            };
            if Self::guard_active(&inst, name, kind) {
                return self.read_property(&inst, name, scope, is);
            }
        }
        let silent = is || ce.magic.get.is_some();
        match self.prop_lookup_inner(&ce, name, scope, silent) {
            PropLookup::Slot(i, info) => {
                if let Some(value) = defined_property(o, i) {
                    if let Some((fi, site)) = site
                        && cacheable_property_object(o)
                    {
                        let scope = scope.map(|scope| scope.id);
                        self.frames[fi]
                            .oa
                            .as_ref()
                            .unwrap()
                            .property_cache
                            .insert(site, ce.id, scope, info.slot);
                    }
                    return value;
                }
                let was_unset = o.slot_flag(i) & SLOT_UNSET != 0;
                // a lazily-initialized slot initializes the object before
                // __get() can see it (std_read_property's uninit_error)
                if Self::must_init_slot(o, Some(&info)) {
                    return self.read_uninit_prop(o, name, scope, is, Some(&info));
                }
                // "Skip __get() for uninitialized typed properties"
                if info.ty.is_some() && !was_unset {
                    return self.read_uninit_prop(o, name, scope, is, Some(&info));
                }
                self.read_property_magic(o, name, is, info.ty.is_some(), Some(&info))
            }
            PropLookup::Dynamic => {
                if let Some(d) = o.dyn_props.borrow().as_ref()
                    && let Some(v) = d.query_str(name, Zval::deref)
                {
                    return v;
                }
                self.read_property_magic(o, name, is, false, None)
            }
            PropLookup::Hooked(info) => {
                // A backed setter without a getter has an ordinary read
                // offset. Undefined slots still need the hooked diagnostics.
                if let Some((fi, site)) = site
                    && info.hooks[0].is_none()
                    && !info.is_virtual()
                    && cacheable_property_object(o)
                    && let Some(value) = defined_property(o, info.slot as usize)
                {
                    self.frames[fi].oa.as_ref().unwrap().property_cache.insert(
                        site,
                        ce.id,
                        scope.map(|s| s.id),
                        info.slot,
                    );
                    return value;
                }
                // read_property returns the reference itself for a `&get` hook
                self.read_hooked_property(o, &info, name, is)
            }
            PropLookup::Wrong(info) => {
                // the magic isset/get sequence runs before the wrong-offset
                // error (std_read_property)
                if is && ce.magic.isset.is_some() && !Self::guard_active(o, name, GUARD_ISSET) {
                    return self.read_property_magic(o, name, is, false, None);
                }
                if let Some(g) = ce.magic.get.clone()
                    && !Self::guard_active(o, name, GUARD_GET)
                {
                    return self
                        .call_magic(o, &g, name, GUARD_GET, vec![Zval::Str(name.clone())])
                        .unwrap_or(Zval::Null);
                }
                if !is {
                    self.bad_property_access(&info, &ce, name);
                }
                Zval::Null
            }
        }
    }

    /// The real instance of an initialized lazy proxy, when `o` has one.
    fn lazy_proxy_instance(&self, o: &ZObj) -> Option<ZObj> {
        if o.flags() & crate::object::oflags::LAZY_PROXY == 0
            || !crate::builtins::lazy::initialized(o)
        {
            return None;
        }
        Some(crate::builtins::lazy::get_instance(o))
    }

    /// `forward_write_to_lazy_object`: initialize, then write to the real
    /// object. When the proxy's own `__set` is running, the instance's guard
    /// is set so its `__set` is not called a second time.
    fn forward_lazy_write(
        &mut self,
        inst: &ZObj,
        name: &ZStr,
        v: Zval,
        scope: Option<&Rc<ClassEntry>>,
        strict: bool,
        guarded: bool,
    ) -> Option<Zval> {
        let use_guard =
            guarded && inst.ce().magic.set.is_some() && !Self::guard_active(inst, name, GUARD_SET);
        if !use_guard {
            return self.write_property_scoped(inst, name, v, scope, strict);
        }
        Self::guard_set(inst, name, GUARD_SET, true);
        let r = self.write_property_scoped(inst, name, v, scope, strict);
        Self::guard_set(inst, name, GUARD_SET, false);
        r
    }

    /// `lazy_object_must_init(obj) && (Z_PROP_FLAG_P(slot) & IS_PROP_LAZY)`:
    /// the slot named by a hooked property still needs initialization, and we
    /// are not inside that property's own hook.
    fn lazy_in_hook(&mut self, o: &ZObj, name: &ZStr) -> bool {
        self.in_property_hook(o, name, false)
    }

    /// The declared slot still carries `IS_PROP_LAZY`.
    fn slot_lazy(o: &ZObj, info: &PropInfoRef) -> bool {
        o.slot_flag(info.slot as usize) & crate::object::SLOT_LAZY != 0
    }

    /// `check_property_access`: a private slot is reachable only from the
    /// class that declares it (the reflection `fake_scope` case).
    fn private_slot_in_scope(
        _o: &ZObj,
        info: &PropInfoRef,
        scope: Option<&Rc<ClassEntry>>,
    ) -> bool {
        if info.flags & crate::func::acc::PRIVATE == 0 {
            return true;
        }
        scope.map(|s| s.id) == Some(info.ce)
    }

    /// `must_init && (!prop_info || slot lazy)`: the read/write/unset paths
    /// initialize only a lazily-tracked slot; a slot handled by
    /// `skipLazyInitialization` acts like a normal uninitialized property.
    fn must_init_slot(o: &ZObj, info: Option<&PropInfoRef>) -> bool {
        crate::builtins::lazy::must_init(o) && info.is_none_or(|i| Self::slot_lazy(o, i))
    }

    /// `uninit_error`: a lazy slot initializes the object (and the read is
    /// retried); otherwise an uninitialized typed property errors and an
    /// untyped one falls through to the undefined-property path.
    fn read_uninit_prop(
        &mut self,
        o: &ZObj,
        name: &ZStr,
        scope: Option<&Rc<ClassEntry>>,
        is: bool,
        info: Option<&PropInfoRef>,
    ) -> Zval {
        if Self::must_init_slot(o, info) {
            // `guard_type` from zobj is re-set on the instance so its own
            // __get/__isset is not re-entered by the retry
            let guard = if Self::guard_active(o, name, GUARD_GET) {
                Some(GUARD_GET)
            } else if is && Self::guard_active(o, name, GUARD_ISSET) {
                Some(GUARD_ISSET)
            } else {
                None
            };
            let Some(inst) = crate::builtins::lazy::init_lazy(self, o) else {
                return Zval::Null;
            };
            let Some(g) = guard else {
                return self.read_property(&inst, name, scope, is);
            };
            if Self::guard_active(&inst, name, g) {
                return self.read_property(&inst, name, scope, is);
            }
            Self::guard_set(&inst, name, g, true);
            let r = self.read_property(&inst, name, scope, is);
            Self::guard_set(&inst, name, g, false);
            return r;
        }
        if !is {
            match info {
                Some(info) if info.ty.is_some() => self.plain_error(format!(
                    "Typed property {}::${} must not be accessed before initialization",
                    crate::class::class_by_id(info.ce).name.c_str(),
                    name.to_string_lossy()
                )),
                // `unset()` on an untyped slot makes it an undefined property
                _ => self.undefined_property(o, name),
            }
        }
        Zval::Null
    }

    /// `info` is the declared slot the lookup found, if any: an uninitialized
    /// typed property is an error, an untyped one an undefined property.
    fn read_property_magic(
        &mut self,
        o: &ZObj,
        name: &ZStr,
        is: bool,
        _declared: bool,
        info: Option<&PropInfoRef>,
    ) -> Zval {
        let ce = o.ce().clone();
        if is && let Some(isset) = ce.magic.isset.clone() {
            if !Self::guard_active(o, name, GUARD_ISSET) {
                let r =
                    self.call_magic(o, &isset, name, GUARD_ISSET, vec![Zval::Str(name.clone())]);
                match r {
                    Some(v) if super::ops::truthy(&v) => {}
                    _ => return Zval::Null,
                }
            } else {
                // std_read_property: an active isset guard skips the
                // issetter; with no (or a guarded) __get it falls through
                // to uninit_error, which initializes a lazy object
            }
        }
        if let Some(g) = ce.magic.get.clone()
            && !Self::guard_active(o, name, GUARD_GET)
        {
            let v = self
                .call_magic(o, &g, name, GUARD_GET, vec![Zval::Str(name.clone())])
                .unwrap_or(Zval::Null);
            // `verify_prop_assignable_by_ref_ex` with the MAGIC_GET
            // context: __get() must return something the unset property's
            // type accepts
            if self.exception.is_none()
                && let Some(info) = info
                && let Some(t) = &info.ty
            {
                let strict = g.op_array().is_some_and(|oa| oa.strict_types);
                let ctx = super::typecheck::TypeCtx {
                    scope: Some(o.ce().clone()),
                    called: None,
                    strict,
                    internal: None,
                    declared: None,
                };
                if t.mask & crate::types::mask::MIXED == 0 && !self.type_accepts(&v, t, &ctx) {
                    // a weakly coercible scalar is converted to the
                    // declared type (`verify_prop_assignable_by_ref_ex`
                    // coerces through i_verify_type_assignable_zval)
                    let saved = self.exception.take();
                    let coerced = self.coerce_prop_value_strict(info, t, v.clone(), strict);
                    self.exception = saved;
                    match coerced {
                        Some(nv) => return nv,
                        None => {
                            self.type_error(format!(
                                    "Value of type {} returned from {}::__get() must be compatible with unset property {}::${} of type {}",
                                    v.type_name(),
                                    crate::class::class_by_id(info.ce).name.c_str(),
                                    crate::class::class_by_id(info.ce).name.c_str(),
                                    name.to_string_lossy(),
                                    t.to_string_plain()
                                ));
                            return Zval::Null;
                        }
                    }
                }
            }
            return v;
        }
        // magic accessors examined the object without initializing it; the
        // lazy property still does (std_read_property uninit_error)
        self.read_uninit_prop(o, name, None, is, info)
    }

    // ---- write -------------------------------------------------------------------------------

    pub(super) fn try_cached_integer_update(&self, fi: usize, op: &Op, rhs: i64) -> Option<i64> {
        let frame = &self.frames[fi];
        update_integer_property(
            frame.oa.as_ref()?,
            frame.scope.as_ref().map(|scope| scope.id),
            frame.this.as_ref(),
            &frame.slots,
            op,
            rhs,
        )
    }

    /// Literal assignment after OP_DATA evaluation. A miss returns the
    /// original RHS so the ordinary handler can continue at property lookup.
    pub(super) fn try_cached_property_write(
        &mut self,
        fi: usize,
        op: &Op,
        rhs: Zval,
    ) -> Result<(), Zval> {
        let frame = &self.frames[fi];
        let Some((o, slot, accepted)) = cached_write_target(
            frame.oa.as_ref().unwrap(),
            frame.scope.as_ref().map(|scope| scope.id),
            frame.this.as_ref(),
            &frame.slots,
            op,
        ) else {
            return Err(rhs);
        };
        if rhs.is_ref() {
            return Err(rhs);
        }
        // An offset-only ASSIGN_OBJ entry identifies the declaration.
        // Whether this is a backing write depends on the live receiver
        // and stack, even at a previously resolved site.
        if accepted.mask == 0 && accepted.classes.is_none() {
            let info = &o.ce().slots[slot];
            let Some(setter) = &info.hooks[1] else {
                return Err(rhs);
            };
            if self.in_property_hook(o, &info.name, true) {
                // Only the setter's own $this write can take this path.
                // Check the actual RHS, since the hook can change its
                // parameter or accept a wider type than the property.
                if op.op1 != Operand::Unused
                    || op.result != Operand::Unused
                    || op.ext != 0
                    || !FuncRef::ptr_eq(&frame.func, setter)
                    || info.is_readonly()
                    || info.is_virtual()
                    || !accepts_declared_value(info, &rhs)
                {
                    return Err(rhs);
                }
                let mut props = o.props.borrow_mut();
                if !super::execute::slot_is_safe_overwrite(&props[slot]) {
                    return Err(rhs);
                }
                props[slot] = rhs;
                return Ok(());
            }
            let o = o.clone();
            let setter = setter.clone();
            if self.call_set_hook(&o, &setter, rhs.clone()).is_some() {
                o.drop_borrow();
                if let Zval::Obj(obj) = rhs {
                    obj.drop_borrow();
                }
            } else {
                drop(rhs);
                o.drop_borrow();
            }
            return Ok(());
        }
        let mut props = o.props.borrow_mut();
        let current = &mut props[slot];
        // A reference without type sources can use the resolved offset.
        // assign_to_declared_slot updates the cell and keeps aliases alive.
        if !accepted.accepts(&rhs)
            || matches!(current, Zval::Ref(reference) if reference.has_sources())
        {
            return Err(rhs);
        }
        if super::execute::slot_is_safe_overwrite(current) {
            // Dropping these values cannot call back into the VM. Move the
            // RHS straight into the slot because the expression result is unused.
            *current = rhs;
            return Ok(());
        }
        drop(props);
        let o = o.clone();
        // Preserve the generic write's old-value and receiver lifetimes
        // across destruction. Internal classes never populate the cache.
        #[cfg(feature = "ext-xsl")]
        let old = o.props.borrow()[slot].clone();
        let result = self.assign_to_declared_slot(&o, slot, rhs);
        #[cfg(feature = "ext-xsl")]
        drop(old);
        o.drop_borrow();
        if let Zval::Obj(obj) = result {
            obj.drop_borrow();
        }
        Ok(())
    }

    fn cache_property_write(
        &self,
        fi: usize,
        site: u32,
        o: &ZObj,
        scope: Option<&Rc<ClassEntry>>,
        info: &PropInfo,
        verified_class: Option<ClassId>,
    ) {
        if site == 0
            || info.is_readonly()
            || info.has_hooks()
            || !Self::has_set_access(info, scope)
            || !cacheable_property_object(o)
        {
            return;
        }
        let mask = property_write_mask(info);
        if mask != 0 || verified_class.is_some() {
            self.frames[fi]
                .oa
                .as_ref()
                .unwrap()
                .property_cache
                .insert_write(
                    site,
                    o.ce().id,
                    scope.map(|scope| scope.id),
                    info.slot,
                    PropertyWrite {
                        mask,
                        classes: verified_class.map(|id| [id; 2]),
                    },
                );
        }
    }

    /// ASSIGN_OBJ still writes the undefined CV's null value when its
    /// warning handler throws. Complete ordinary writes without invoking
    /// a hook, lazy initializer or magic setter under a pending exception.
    #[cold]
    pub(super) fn finish_undefined_property_write(&mut self, fi: usize, op: &Op) {
        let Zval::Str(name) = self.rd_is(fi, op.op2) else {
            return;
        };
        let object = match op.op1 {
            Operand::Unused => self.frames[fi].this.clone(),
            Operand::Cv(_) | Operand::Tmp(_) => match self.rd_is(fi, op.op1) {
                Zval::Obj(o) => Some(o),
                _ => None,
            },
            _ => None,
        };
        let Some(o) = object else { return };
        let ce = o.ce();
        let scope = self.scope_of(fi);
        let ordinary = ce.plain_dynamic_properties
            && o.flags() & PROPERTY_CACHE_BLOCKED_FLAGS == 0
            && match self.prop_lookup_inner(ce, &name, scope.as_ref(), true) {
                // Visibility and type checks still run. An access error
                // chains the warning handler's exception as its previous.
                PropLookup::Slot(i, _) => {
                    ce.magic.set.is_none() || o.slot_flag(i) & SLOT_UNSET == 0
                }
                PropLookup::Wrong(_) => ce.magic.set.is_none(),
                PropLookup::Dynamic => {
                    !ce.props.contains_key(&name)
                        && (o
                            .dyn_props
                            .borrow()
                            .as_ref()
                            .is_some_and(|table| table.find_str_pos(&name).is_some())
                            || (ce.magic.set.is_none() && allows_dynamic(ce)))
                }
                PropLookup::Hooked(_) => false,
            };
        if ordinary {
            self.write_property(fi, &o, &name, Zval::Null);
        }
        o.drop_borrow();
    }

    /// `std_write_property`. Returns the assigned value.
    pub fn write_property(&mut self, fi: usize, o: &ZObj, name: &ZStr, v: Zval) -> Option<Zval> {
        self.write_property_at_site(fi, o, name, v, 0)
    }

    pub(super) fn write_property_at_site(
        &mut self,
        fi: usize,
        o: &ZObj,
        name: &ZStr,
        v: Zval,
        site: u32,
    ) -> Option<Zval> {
        let scope = self.scope_of(fi);
        let strict = self.frame_strict(fi);
        self.write_property_with_site(o, name, v, scope.as_ref(), strict, Some((fi, site)))
    }

    pub fn write_property_scoped(
        &mut self,
        o: &ZObj,
        name: &ZStr,
        v: Zval,
        scope: Option<&Rc<ClassEntry>>,
        strict: bool,
    ) -> Option<Zval> {
        self.write_property_with_site(o, name, v, scope, strict, None)
    }

    fn write_property_with_site(
        &mut self,
        o: &ZObj,
        name: &ZStr,
        v: Zval,
        scope: Option<&Rc<ClassEntry>>,
        strict: bool,
        site: Option<(usize, u32)>,
    ) -> Option<Zval> {
        let v = v.unref();
        if let Some(r) = crate::builtins::classes::write_property_hook(self, o, name, &v) {
            return r;
        }
        let ce = o.ce();
        // For an initialized proxy whose real instance's __set guard is set,
        // we are inside a recursive call from it: forward directly so it is
        // not re-entered (GH-21478).
        if ce.magic.set.is_some()
            && let Some(inst) = self.lazy_proxy_instance(o)
            && Self::guard_active(&inst, name, GUARD_SET)
        {
            return self.write_property_scoped(&inst, name, v, scope, strict);
        }
        let silent = ce.magic.set.is_some();
        match self.prop_lookup_inner(ce, name, scope, silent) {
            PropLookup::Slot(i, info) => {
                let cur_undef = o.props.borrow()[i].is_undef();
                // an uninitialized lazy slot behaves like an unset one for
                // __set(): the guard runs first (std_write_property)
                let lazy_undef = cur_undef && crate::builtins::lazy::must_init(o);
                if ((cur_undef && o.slot_flag(i) & SLOT_UNSET != 0)
                    || (lazy_undef && !Self::guard_active(o, name, GUARD_SET)))
                    && let Some(s) = ce.magic.set.clone()
                    && !Self::guard_active(o, name, GUARD_SET)
                {
                    self.call_magic(
                        o,
                        &s,
                        name,
                        GUARD_SET,
                        vec![Zval::Str(name.clone()), v.clone()],
                    )?;
                    // a lazy property reached through __set() becomes a
                    // plain slot write; an initialized proxy keeps its
                    // slots lazy so they keep forwarding
                    if crate::builtins::lazy::is_lazy_uninit(o) {
                        o.clear_slot_flag(i, crate::object::SLOT_LAZY);
                    }
                    return Some(v);
                }
                // std_write_property's lazy_init: a declared slot that
                // still carries IS_PROP_LAZY initializes the object, then the
                // write is retried on the real instance
                if cur_undef
                    && crate::builtins::lazy::must_init(o)
                    && Self::private_slot_in_scope(o, &info, scope)
                    && Self::slot_lazy(o, &info)
                {
                    let inst = crate::builtins::lazy::init_lazy(self, o)?;
                    return self.forward_lazy_write(&inst, name, v, scope, strict, true);
                }
                if !self.check_write_visibility(&info, ce, name, scope, o, i)? {
                    return None;
                }
                let v = match &info.ty {
                    Some(_) if accepts_declared_value(&info, &v) => v,
                    Some(t) => {
                        // `std_write_property` ADDREFs across type
                        // verification so `__toString()` cannot free the object
                        // out from under the write
                        let before = o.refcount();
                        let v = self.coerce_prop_value_strict(&info, t, v, strict)?;
                        if self.object_released(o, before) {
                            let decl = crate::class::class_by_id(info.ce);
                            self.plain_error(format!(
                                "Object was released while assigning to property {}::${}",
                                decl.name.c_str(),
                                name.to_string_lossy()
                            ));
                            return None;
                        }
                        v
                    }
                    None => v,
                };
                if let Some((fi, site)) = site {
                    // Only a successful type check can authorize this exact
                    // class. A failed write leaves the previous proof intact.
                    let verified_class = match &v {
                        Zval::Obj(value) => Some(value.ce().id),
                        _ => None,
                    };
                    self.cache_property_write(fi, site, o, scope, &info, verified_class);
                }
                if info.is_readonly() {
                    o.set_slot_flag(i, SLOT_RO_INIT);
                }
                o.clear_slot_flag(i, SLOT_UNSET | SLOT_REINIT);
                if crate::builtins::lazy::is_lazy_uninit(o) {
                    o.clear_slot_flag(i, crate::object::SLOT_LAZY);
                }
                // A plain slot with no displaced callback can commit under
                // one borrow. Keep aliases and native validation on the
                // ordinary assignment path, including its old-value lifetime.
                if !ce.has_internal_handlers && !v.is_ref() {
                    let mut props = o.props.borrow_mut();
                    if super::execute::slot_is_safe_overwrite(&props[i]) {
                        props[i] = v.clone();
                        return Some(v);
                    }
                }
                // xsl_objects_write_property_with_validation: validate *after*
                // the typed slot coerced the value, then put the old one back
                #[cfg(feature = "ext-xsl")]
                let old = o.props.borrow()[i].clone();
                // the guard must drop before write_property_rejected re-borrows
                let r = self.assign_to_declared_slot(o, i, v);
                #[cfg(feature = "ext-xsl")]
                if crate::builtins::xsl::write_property_rejected(self, o, name, i) {
                    let rejected = std::mem::replace(&mut o.props.borrow_mut()[i], old);
                    drop(rejected);
                    return None;
                }
                Some(r)
            }
            PropLookup::Dynamic => {
                let position = o
                    .dyn_props
                    .borrow()
                    .as_ref()
                    .and_then(|d| d.find_str_pos(name));
                if let Some(position) = position {
                    let _keep = Keep::obj(o.clone());
                    return Some(self.assign_to_dynamic_slot(o, position, v));
                }
                if let Some(s) = ce.magic.set.clone()
                    && !Self::guard_active(o, name, GUARD_SET)
                {
                    self.call_magic(
                        o,
                        &s,
                        name,
                        GUARD_SET,
                        vec![Zval::Str(name.clone()), v.clone()],
                    )?;
                    return Some(v);
                }
                if crate::builtins::lazy::must_init(o) {
                    let inst = crate::builtins::lazy::init_lazy(self, o)?;
                    let guarded = ce.magic.set.is_some();
                    return self.forward_lazy_write(&inst, name, v, scope, strict, guarded);
                }
                if !self.check_dynamic_creation(o, name)? {
                    return None;
                }
                crate::builtins::lazy::freeze_props(o);
                let mut d = o.dyn_props.borrow_mut();
                let d = d.get_or_insert_with(|| BoxArray::new(ZArray::new()));
                d.set(Key::Str(name.clone()), v.clone());
                Some(v)
            }
            PropLookup::Hooked(info) => self.write_hooked_property(o, &info, name, v, scope, site),
            PropLookup::Wrong(info) => {
                if let Some(s) = ce.magic.set.clone()
                    && !Self::guard_active(o, name, GUARD_SET)
                {
                    self.call_magic(
                        o,
                        &s,
                        name,
                        GUARD_SET,
                        vec![Zval::Str(name.clone()), v.clone()],
                    )?;
                    return Some(v);
                }
                self.bad_property_access(&info, ce, name);
                None
            }
        }
    }

    /// `asymmetric_property_has_set_access`: the declaring class or, for
    /// protected(set), any scope related to the *prototype's* class (the
    /// topmost ancestor declaring the property).
    pub(crate) fn has_set_access(info: &PropInfo, scope: Option<&Rc<ClassEntry>>) -> bool {
        let set_vis = info.flags & acc::PPP_SET_MASK;
        if set_vis == 0 || set_vis == acc::PUBLIC_SET {
            return true;
        }
        let Some(s) = scope else { return false };
        if s.id == info.ce {
            return true;
        }
        if set_vis == acc::PRIVATE_SET {
            return false;
        }
        let proto = crate::vm::objects::prop_prototype_of(info);
        check_protected(&proto, Some(s))
    }

    /// Fetch of a static property for a write that is not a plain assignment
    /// (`++`, `+=`, `&$prop`, `$prop[]`, `$prop =&`). An object value is
    /// separated and the write lands on the object (`fetch_static_prop_helper`).
    /// Unset of an uninitialized value is silent. Anything else is
    /// "indirectly modify".
    pub(crate) fn static_indirect_forbidden(
        &mut self,
        info: &PropInfo,
        scope: Option<&Rc<ClassEntry>>,
        v: &Zval,
        unset: bool,
    ) -> bool {
        if info.flags & acc::PPP_SET_MASK == 0 || Self::has_set_access(info, scope) {
            return false;
        }
        if matches!(v, Zval::Obj(_)) || (unset && v.is_undef()) {
            return false;
        }
        self.asymmetric_visibility_error(info, "indirectly modify", scope);
        true
    }

    pub(crate) fn asymmetric_visibility_error(
        &mut self,
        info: &PropInfo,
        operation: &str,
        scope: Option<&Rc<ClassEntry>>,
    ) {
        let decl = crate::class::class_by_id(info.ce);
        let vis = if info.flags & acc::PRIVATE_SET != 0 {
            "private(set)"
        } else if info.flags & acc::READONLY != 0 {
            "protected(set) readonly"
        } else {
            "protected(set)"
        };
        let from = match scope {
            Some(s) => format!("scope {}", s.name.c_str()),
            None => "global scope".to_string(),
        };
        self.plain_error(format!(
            "Cannot {operation} {vis} property {}::${} from {from}",
            decl.name.c_str(),
            info.name.to_string_lossy()
        ));
    }

    /// Readonly / asymmetric visibility checks for a write. Ok(false) = error raised.
    fn check_write_visibility(
        &mut self,
        info: &PropInfo,
        _ce: &Rc<ClassEntry>,
        _name: &[u8],
        scope: Option<&Rc<ClassEntry>>,
        o: &ZObj,
        slot: usize,
    ) -> Option<bool> {
        if info.is_readonly() {
            let sf = o.slot_flag(slot);
            let reinit = sf & SLOT_REINIT != 0;
            let initialized =
                (!o.props.borrow()[slot].is_undef() || sf & SLOT_RO_INIT != 0) && !reinit;
            if initialized {
                let decl = crate::class::class_by_id(info.ce);
                self.plain_error(format!(
                    "Cannot modify readonly property {}::${}",
                    decl.name.c_str(),
                    info.name.to_string_lossy()
                ));
                return Some(false);
            }
        }
        if !Self::has_set_access(info, scope) {
            self.asymmetric_visibility_error(info, "modify", scope);
            return Some(false);
        }
        Some(true)
    }

    /// Dynamic property creation checks/deprecation. Ok(false) = error.
    fn check_dynamic_creation(&mut self, o: &ZObj, name: &[u8]) -> Option<bool> {
        let ce = o.ce().clone();
        if ce.flags & crate::class::cflags::READONLY != 0
            || ce.is_enum()
            || ce.flags & crate::class::cflags::NO_DYNAMIC_PROPERTIES != 0
        {
            self.plain_error(format!(
                "Cannot create dynamic property {}::${}",
                ce.name.c_str(),
                String::from_utf8_lossy(name)
            ));
            return Some(false);
        }
        if !allows_dynamic(&ce) {
            // `deprecated_dynamic_property` ADDREFs, then throws if the
            // handler released the last user reference
            let before = o.refcount();
            self.deprecated(format!(
                "Creation of dynamic property {}::${} is deprecated",
                String::from_utf8_lossy(crate::builtins::var::display_class_name(o)),
                String::from_utf8_lossy(name)
            ));
            if self.exception.is_some() {
                return None;
            }
            if self.object_released(o, before) {
                self.plain_error(format!(
                    "Cannot create dynamic property {}::${}",
                    ce.name.c_str(),
                    String::from_utf8_lossy(name)
                ));
                return None;
            }
        }
        Some(true)
    }

    /// The caller holds one `Rc` as the guard PHP's `GC_ADDREF` is. A drop
    /// during the callback that leaves only that guard means the object was
    /// released (`GC_DELREF == 0`).
    fn object_released(&self, o: &ZObj, before: usize) -> bool {
        let after = o.refcount();
        after < before && after == 1
    }

    /// Dynamic property creation during unserialize (`process_nested_object_data`).
    pub(crate) fn check_dynamic_creation_unser(&mut self, o: &ZObj, name: &[u8]) -> Option<bool> {
        // object_properties_load reports a property_info it looked up, which
        // is WRONG_PROPERTY_INFO (printed as an empty name) for a name
        // that is not declared; the "::$1" form comes from the integer-key
        // branch, which passes the key through raw.
        let ce = o.ce().clone();
        if ce.flags & crate::class::cflags::READONLY != 0
            || ce.is_enum()
            || ce.flags & crate::class::cflags::NO_DYNAMIC_PROPERTIES != 0
        {
            self.plain_error(format!(
                "Cannot create dynamic property {}::${}",
                ce.name.c_str(),
                String::from_utf8_lossy(name)
            ));
            return Some(false);
        }
        if !allows_dynamic(&ce) {
            self.deprecated(format!(
                "Creation of dynamic property {}::${} is deprecated",
                String::from_utf8_lossy(crate::builtins::var::display_class_name(o)),
                String::from_utf8_lossy(name)
            ));
            if self.exception.is_some() {
                return None;
            }
        }
        Some(true)
    }

    pub(crate) fn write_property_ref(
        &mut self,
        fi: usize,
        o: &ZObj,
        name: &ZStr,
        r: ZRef,
    ) -> Option<Zval> {
        #[cfg(all(unix, feature = "ext-ev"))]
        if let Some(slot) = crate::builtins::ev::hooked_data_slot(o, name) {
            let old = std::mem::replace(&mut o.props.borrow_mut()[slot], Zval::Ref(r.clone()));
            drop(old);
            return Some(r.get());
        }
        let scope = self.scope_of(fi);
        let ce = o.ce().clone();
        match self.prop_lookup(&ce, name, scope.as_ref()) {
            PropLookup::Slot(i, info) => {
                if info.is_readonly() {
                    let decl = crate::class::class_by_id(info.ce);
                    self.plain_error(format!(
                        "Cannot indirectly modify readonly property {}::${}",
                        decl.name.c_str(),
                        name.to_string_lossy()
                    ));
                    return None;
                }
                if !self.check_write_visibility(&info, &ce, name, scope.as_ref(), o, i)? {
                    return None;
                }
                if let Some(t) = &info.ty {
                    let v = r.get();
                    let nv = self.coerce_prop_value_strict(&info, t, v, self.frame_strict(fi))?;
                    r.set(nv);
                    r.bind_property_source(&info);
                }
                if info.is_readonly() {
                    o.set_slot_flag(i, SLOT_RO_INIT);
                }
                let old = std::mem::replace(&mut o.props.borrow_mut()[i], Zval::Ref(r.clone()));
                if let Zval::Ref(previous) = &old
                    && !ZRef::ptr_eq(previous, &r)
                {
                    crate::object::release_property_source(previous, &info);
                }
                drop(old);
                Some(r.get())
            }
            // a hooked property has no bindable slot: read_property's value
            // cannot be the target of the reference (`execute.c:3678`)
            PropLookup::Hooked(info) => {
                if !self.in_property_hook(o, name, true) {
                    let n = info.name.clone();
                    self.read_hooked_property(o, &info, &n, false);
                    if self.exception.is_some() {
                        return None;
                    }
                }
                self.plain_error("Cannot assign by reference to overloaded object");
                None
            }
            _ => {
                if !self.check_dynamic_creation(o, name)? {
                    return None;
                }
                let mut d = o.dyn_props.borrow_mut();
                let d = d.get_or_insert_with(|| BoxArray::new(ZArray::new()));
                d.set(Key::Str(name.clone()), Zval::Ref(r.clone()));
                Some(r.get())
            }
        }
    }

    /// `get_property_ptr_ptr` for W/RW/UNSET fetch chains.
    pub(crate) fn property_location(
        &mut self,
        fi: usize,
        o: &ZObj,
        name: &ZStr,
        mode: FetchMode,
        keep: &mut Vec<Keep>,
    ) -> Loc {
        if crate::builtins::serialize::is_incomplete_obj(o) {
            crate::builtins::serialize::incomplete_throw(self, o, "modify a property");
            return Loc::Err;
        }
        // handlers that implement get_property_ptr_ptr themselves
        if let Some(loc) = crate::builtins::classes::property_location_hook(self, o, name, mode) {
            return loc;
        }
        #[cfg(all(unix, feature = "ext-ev"))]
        if let Some(slot) = crate::builtins::ev::hooked_data_slot(o, name) {
            return Loc::Ptr(super::paths::follow_declared(o, slot, keep));
        }
        crate::builtins::classes::property_ptr_hook(self, o, name);
        if self.exception.is_some() || self.bailout {
            return Loc::Err;
        }
        let scope = self.scope_of(fi);
        let ce = o.ce().clone();
        match self.prop_lookup(&ce, name, scope.as_ref()) {
            PropLookup::Slot(i, info) => {
                // a hooked property resolves through read_property, which runs
                // the get hook instead of exposing the backing slot
                // (object_handlers.c:814)
                if info.has_hooks() {
                    if mode == FetchMode::Ref {
                        return self.hooked_ref_location(o, &info);
                    }
                    let v = self.read_hooked_property(o, &info, name, false);
                    if self.exception.is_some() {
                        return Loc::Err;
                    }
                    if mode == FetchMode::W && !matches!(v, Zval::Obj(_)) {
                        self.plain_error(format!(
                            "Indirect modification of {}::${} is not allowed",
                            ce.name.c_str(),
                            name.to_string_lossy()
                        ));
                        return Loc::Err;
                    }
                    return Loc::Temp(v);
                }
                // `@virtual` properties have no backing slot: get_property_ptr_ptr
                // returns NULL and everything goes through read_property
                if info.is_virtual()
                    && info.hooks[0].is_none()
                    && info.hooks[1].is_none()
                    && let Some(cur) =
                        crate::builtins::classes::read_property_hook(self, o, name, false)
                {
                    if self.exception.is_some() {
                        return Loc::Err;
                    }
                    if mode == FetchMode::Unset {
                        return Loc::Stop;
                    }
                    return Loc::Temp(cur);
                }
                let undef = o.props.borrow()[i].is_undef();
                if undef {
                    let was_unset = o.slot_flag(i) & SLOT_UNSET != 0;
                    // a lazy slot initializes the object before __get() sees
                    // it (std_get_property_ptr_ptr calls lazy_init first)
                    if Self::must_init_slot(o, Some(&info)) {
                        let Some(inst) = crate::builtins::lazy::init_lazy(self, o) else {
                            return Loc::Err;
                        };
                        if ZObj::ptr_eq(&inst, o) {
                            return self.property_location(fi, o, name, mode, keep);
                        }
                        keep.push(Keep::obj(inst.clone()));
                        // same IN_GET hand-off as the dynamic branch below
                        let guard = ce.magic.get.is_some()
                            && Self::guard_active(o, name, GUARD_GET)
                            && !Self::guard_active(&inst, name, GUARD_GET);
                        if guard {
                            Self::guard_set(&inst, name, GUARD_GET, true);
                        }
                        let loc = self.property_location(fi, &inst, name, mode, keep);
                        if guard {
                            Self::guard_set(&inst, name, GUARD_GET, false);
                        }
                        return loc;
                    }
                    if (info.ty.is_none() || was_unset)
                        && ce.magic.get.is_some()
                        && !Self::guard_active(o, name, GUARD_GET)
                    {
                        let quiet = mode == FetchMode::RwQuiet;
                        return self.magic_get_for_write(o, name, quiet);
                    }
                    // a private slot from another scope is not this object's
                    // storage; the magic/visibility path handles it
                    if undef && !Self::private_slot_in_scope(o, &info, scope.as_ref()) {
                        if ce.magic.get.is_some() && !Self::guard_active(o, name, GUARD_GET) {
                            let quiet = mode == FetchMode::RwQuiet;
                            return self.magic_get_for_write(o, name, quiet);
                        }
                        if mode == FetchMode::Unset {
                            return Loc::Stop;
                        }
                        return Loc::Temp(o.props.borrow()[i].deref());
                    }
                    if mode == FetchMode::Unset {
                        return Loc::Stop;
                    }
                    if mode == FetchMode::Rw && info.ty.is_some() {
                        let decl = crate::class::class_by_id(info.ce);
                        self.plain_error(format!(
                            "Typed property {}::${} must not be accessed before initialization",
                            decl.name.c_str(),
                            name.to_string_lossy()
                        ));
                        return Loc::Err;
                    }
                }
                if info.is_readonly() || !Self::has_set_access(&info, scope.as_ref()) {
                    let initialized = !undef || o.slot_flag(i) & SLOT_RO_INIT != 0;
                    let cur = o.props.borrow()[i].deref();
                    if mode == FetchMode::RwQuiet {
                        return Loc::Temp(cur);
                    }
                    if mode == FetchMode::Unset && !initialized {
                        return Loc::Stop;
                    }
                    if matches!(cur, Zval::Obj(_)) {
                        return Loc::Temp(cur);
                    }
                    let decl = crate::class::class_by_id(info.ce);
                    if info.is_readonly() {
                        self.plain_error(format!(
                            "Cannot indirectly modify readonly property {}::${}",
                            decl.name.c_str(),
                            name.to_string_lossy()
                        ));
                    } else {
                        self.asymmetric_visibility_error(
                            &info,
                            "indirectly modify",
                            scope.as_ref(),
                        );
                    }
                    return Loc::Err;
                }
                if undef {
                    if let Some(t) = &info.ty {
                        match mode {
                            // get_property_ptr_ptr never reports an
                            // uninitialized typed property
                            FetchMode::RefAssign => {}
                            // FETCH_REF: only a non-nullable type refuses
                            FetchMode::Ref if !t.allows_null() => {
                                self.plain_error(format!(
                                    "Cannot access uninitialized non-nullable property {}::${} by reference",
                                    crate::class::class_by_id(info.ce).name.c_str(),
                                    name.to_string_lossy()
                                ));
                                return Loc::Err;
                            }
                            FetchMode::Ref => {
                                let old =
                                    std::mem::replace(&mut o.props.borrow_mut()[i], Zval::Null);
                                drop(old);
                            }
                            // typed: auto-init to array only if the type accepts arrays
                            _ if t.mask
                                & (crate::types::mask::ARRAY | crate::types::mask::MIXED)
                                == 0 =>
                            {
                                // `std_get_property_ptr_ptr` promotes only
                                // when the type allows arrays (`check_type_array_assignable`)
                                if t.mask & crate::types::mask::NULL != 0 || mode == FetchMode::W {
                                    crate::vm::typecheck::auto_init_array_error(self, &info);
                                    return Loc::Err;
                                }
                                self.plain_error(format!(
                                    "Typed property {}::${} must not be accessed before initialization",
                                    crate::class::class_by_id(info.ce).name.c_str(),
                                    name.to_string_lossy()
                                ));
                                return Loc::Err;
                            }
                            _ => {}
                        }
                    } else if mode == FetchMode::Rw || mode == FetchMode::RwQuiet {
                        // a compound write reads BP_VAR_RW too, so an unset
                        // plain slot warns as well. The handler may store a
                        // value; only a slot it left undefined becomes null
                        self.undefined_property(o, name);
                        if self.exception.is_some() {
                            return Loc::Err;
                        }
                        if o.props.borrow()[i].is_undef() {
                            o.props.borrow_mut()[i] = Zval::Null;
                        }
                    }
                }
                // a hooked property resolves through read_property, which
                // follows the get hook instead of exposing a slot
                if info.hooks[0].is_some() || info.hooks[1].is_some() {
                    let v = self.read_hooked_property(o, &info, name, false);
                    if self.exception.is_some() {
                        return Loc::Err;
                    }
                    if mode == FetchMode::RefAssign {
                        // get_property_ptr_ptr(BP_VAR_W) gives up on a hooked
                        // property and read_property's value is not bindable
                        // (execute.c:3678) -- but the get hook still runs
                        self.plain_error("Cannot assign by reference to overloaded object");
                        return Loc::Err;
                    }
                    if !matches!(v, Zval::Obj(_)) {
                        self.plain_error(format!(
                            "Indirect modification of {}::${} is not allowed",
                            ce.name.c_str(),
                            name.to_string_lossy()
                        ));
                        return Loc::Err;
                    }
                    return Loc::Temp(v);
                }
                if mode != FetchMode::Unset && info.ty.is_some() {
                    keep.push(crate::vm::paths::Keep::Prop(info.clone()));
                }
                Loc::Ptr(super::paths::follow_declared(o, i, keep))
            }
            PropLookup::Dynamic => {
                let has = o
                    .dyn_props
                    .borrow()
                    .as_ref()
                    .is_some_and(|d| d.query_str(name, |_| ()).is_some());
                if has {
                    let position = o
                        .dyn_props
                        .borrow()
                        .as_ref()
                        .unwrap()
                        .find_str_pos(name)
                        .unwrap();
                    return Loc::Ptr(super::paths::follow_dynamic(o, position, keep));
                }
                // `read_property` handlers own names they expose but that have
                // no storage (DateInterval's fields): writes go through
                // `write_property` instead of creating a dynamic property
                if let Some(cur) =
                    crate::builtins::classes::read_property_hook(self, o, name, false)
                {
                    if self.exception.is_some() {
                        return Loc::Err;
                    }
                    if mode == FetchMode::Unset {
                        return Loc::Stop;
                    }
                    return Loc::Temp(cur);
                }
                // An initialized proxy hands the pointer request to its real
                // instance, which then runs its own __get/__set; the proxy's
                // own magic methods are never reached from here (GH-21478).
                if let Some(inst) = self.lazy_proxy_instance(o)
                    && ce.magic.get.is_some()
                    && (Self::guard_active(&inst, name, GUARD_GET) || ce.magic.set.is_some())
                {
                    // `std_get_property_ptr_ptr` passes its own IN_GET
                    // guard on to the instance: the instance's __get() running
                    // here is a recursive call, so its guard is already set
                    let forward_get = ce.magic.get.is_some()
                        && Self::guard_active(o, name, GUARD_GET)
                        && !Self::guard_active(&inst, name, GUARD_GET);
                    if forward_get {
                        Self::guard_set(&inst, name, GUARD_GET, true);
                    }
                    let v = self.read_property(&inst, name, Some(&ce), false);
                    if forward_get {
                        Self::guard_set(&inst, name, GUARD_GET, false);
                    }
                    if self.exception.is_some() {
                        return Loc::Err;
                    }
                    return Loc::Temp(v);
                }
                if ce.magic.get.is_some() && !Self::guard_active(o, name, GUARD_GET) {
                    let quiet = mode == FetchMode::RwQuiet;
                    return self.magic_get_for_write(o, name, quiet);
                }
                // std_get_property_ptr_ptr's dynamic branch initializes a
                // lazy object before creating the property
                if crate::builtins::lazy::must_init(o) {
                    let Some(inst) = crate::builtins::lazy::init_lazy(self, o) else {
                        return Loc::Err;
                    };
                    keep.push(Keep::obj(inst.clone()));
                    // The IN_GET guard that let us through is set on the
                    // instance too: its own __get() is a recursive call and
                    // must not run again (std_get_property_ptr_ptr).
                    let guard =
                        ce.magic.get.is_some() && !Self::guard_active(&inst, name, GUARD_GET);
                    if guard {
                        Self::guard_set(&inst, name, GUARD_GET, true);
                    }
                    let loc = self.property_location(fi, &inst, name, mode, keep);
                    if guard {
                        Self::guard_set(&inst, name, GUARD_GET, false);
                    }
                    return loc;
                }
                // BP_VAR_UNSET still inserts a null dynamic property, so
                // `unset($a->b->c)` leaves `$a->b` as null. The undefined
                // property warning is R/RW only; the creation deprecation
                // comes from the insert (std_get_property_ptr_ptr).
                match self.check_dynamic_creation(o, name) {
                    Some(true) => {}
                    _ => return Loc::Err,
                }
                if mode == FetchMode::Rw || mode == FetchMode::RwQuiet {
                    self.undefined_property(o, name);
                }
                let position = {
                    let mut properties = o.dyn_props.borrow_mut();
                    properties
                        .get_or_insert_with(|| BoxArray::new(ZArray::new()))
                        .lookup_or_insert(Key::Str(name.clone()), Zval::Null)
                        .0
                };
                Loc::Ptr(super::paths::dynamic_location(o, position, keep))
            }
            PropLookup::Hooked(info) => {
                if info.is_virtual() {
                    if mode == FetchMode::Ref {
                        return self.hooked_ref_location(o, &info);
                    }
                    let v = self.read_hooked_property(o, &info, name, false);
                    if self.exception.is_some() {
                        return Loc::Err;
                    }
                    return self.hooked_read_result(o, name, mode, v);
                }
                // backed property: inside its own hook the backing slot is
                // addressed directly (`should_call_hook` is false),
                // otherwise read_property runs the hook (object_handlers.c:814)
                if self.in_property_hook(o, name, !matches!(mode, FetchMode::RwQuiet)) {
                    let i = info.slot as usize;
                    return Loc::Ptr(super::paths::declared_location(o, i, keep));
                }
                // a `&get` hook's reference: bind the backing slot to it so a
                // write through the reference reaches the slot, and the dump
                // shows the slot as a reference (fetch_reference)
                if mode == FetchMode::Ref {
                    let v = self.read_hooked_property(o, &info, name, false);
                    if self.exception.is_some() {
                        return Loc::Err;
                    }
                    if let Zval::Ref(r) = &v {
                        r.0.allocation.mark_shared_source();
                        let i = info.slot as usize;
                        let old =
                            std::mem::replace(&mut o.props.borrow_mut()[i], Zval::Ref(r.clone()));
                        drop(old);
                        return Loc::Temp(v);
                    }
                    return self.hooked_read_result(o, name, FetchMode::W, v);
                }
                // read_property runs the get hook; nothing bindable comes
                // back. A `&get` hook's reference is the exception
                // (`fetch_reference`: get_property_ptr_ptr gives up and
                // read_property's result is the reference itself).
                let v = self.read_hooked_property(o, &info, name, false);
                if self.exception.is_some() {
                    return Loc::Err;
                }
                // a hooked property is not read here: get_property_ptr_ptr
                // gives up and the caller's read_property runs the get hook
                // (`execute.c:3614`), so no ZVAL_DEREF of a `&get`
                // reference happens on this path
                if mode == FetchMode::RefAssign {
                    self.plain_error("Cannot assign by reference to overloaded object");
                    return Loc::Err;
                }
                // a `&get` hook's reference is the fetched value itself:
                // `MakeRef` turns it into the slot reference; otherwise the
                // reference is the target of the write, so expose its slot
                if let Zval::Ref(r) = v {
                    // the reference is the write target; ASSIGN_REF binds to
                    // it through the kept slot, so nothing else may hold it
                    return Loc::Ptr(super::paths::reference_location(r, keep));
                }
                self.hooked_read_result(o, name, mode, v)
            }
            PropLookup::Wrong(info) => {
                if ce.magic.get.is_some() && !Self::guard_active(o, name, GUARD_GET) {
                    let quiet = mode == FetchMode::RwQuiet;
                    return self.magic_get_for_write(o, name, quiet);
                }
                self.bad_property_access(&info, &ce, name);
                Loc::Err
            }
        }
    }

    /// What `read_property`'s hooked branch leaves for a write-mode fetch
    /// (`object_handlers.c:829`/`:879`): a reference or an object is a
    /// temporary the caller may write through, anything else is the
    /// "Indirect modification" error. Read modes keep the plain value.
    fn hooked_read_result(&mut self, o: &ZObj, name: &ZStr, mode: FetchMode, v: Zval) -> Loc {
        if !matches!(mode, FetchMode::W | FetchMode::Rw | FetchMode::Unset) {
            return Loc::Temp(v);
        }
        if matches!(v, Zval::Obj(_) | Zval::Ref(_)) {
            return Loc::Temp(v);
        }
        self.plain_error(format!(
            "Indirect modification of {}::${} is not allowed",
            o.ce().name.c_str(),
            name.to_string_lossy()
        ));
        Loc::Err
    }

    /// `$x = &$o->p` on a hooked property (FETCH_REF): get_property_ptr_ptr
    /// gives up, so read_property runs the get hook with BP_VAR_W. A `&get`
    /// hook hands its reference back; any other value is the ordinary
    /// write-mode fetch result (`execute.c:3486`).
    fn hooked_ref_location(&mut self, o: &ZObj, info: &PropInfoRef) -> Loc {
        let v = self.read_hooked_property(o, info, &info.name, false);
        if self.exception.is_some() {
            return Loc::Err;
        }
        if info.hooks[0].as_ref().is_some_and(|g| g.returns_ref())
            && let Zval::Ref(r) = v
        {
            return Loc::Temp(Zval::Ref(r));
        }
        self.hooked_read_result(o, &info.name, FetchMode::W, v)
    }

    fn magic_get_for_write(&mut self, o: &ZObj, name: &ZStr, quiet: bool) -> Loc {
        let g = o.ce().magic.get.clone().unwrap();
        let r = self.call_magic(o, &g, name, GUARD_GET, vec![Zval::Str(name.clone())]);
        match r {
            None => Loc::Err,
            Some(Zval::Ref(r)) => Loc::Temp(Zval::Ref(r)),
            Some(v) => {
                if !quiet && !matches!(v, Zval::Obj(_)) {
                    // `%s` of ZSTR_VAL stops at an embedded NUL
                    self.notice(format!(
                        "Indirect modification of overloaded property {}::${} has no effect",
                        o.class_name().c_str(),
                        name.c_str()
                    ));
                }
                Loc::Temp(v)
            }
        }
    }

    /// `$x = &$o->p` (`FETCH_OBJ_W` with `FETCH_REF`): the slot itself,
    /// plus the typed property that will be bound to the new reference.
    pub(crate) fn property_slot_for_ref(
        &mut self,
        fi: usize,
        o: &ZObj,
        name: &ZStr,
        mode: FetchMode,
        keep: &mut Vec<Keep>,
    ) -> (Loc, Option<PropInfoRef>) {
        #[cfg(all(unix, feature = "ext-ev"))]
        if let Some(slot) = crate::builtins::ev::hooked_data_slot(o, name) {
            return (
                Loc::Ptr(super::paths::declared_location(o, slot, keep)),
                None,
            );
        }
        let loc = self.property_location(fi, o, name, mode, keep);
        // property_location follows refs; we need the slot itself
        if let Loc::Ptr(_) = loc {
            // a lazy proxy's own slot is always UNDEF; the reference belongs
            // to the real instance (std_get_property_ptr_ptr -> lazy_init)
            if o.flags() & crate::object::oflags::LAZY_PROXY != 0
                && crate::builtins::lazy::initialized(o)
            {
                let inst = crate::builtins::lazy::get_instance(o);
                keep.push(Keep::obj(inst.clone()));
                return self.property_slot_for_ref(fi, &inst, name, mode, keep);
            }
            let scope = self.scope_of(fi);
            let ce = o.ce().clone();
            // property_location already reported the static-as-instance
            // notice (PHP's get_property_ptr_ptr looks the property up once)
            match self.prop_lookup_inner(&ce, name, scope.as_ref(), true) {
                // a hooked property has no addressable slot: get_property_ptr_ptr
                // gives up and read_property supplies the value, which the
                // caller cannot bind (`execute.c:3678`)
                PropLookup::Slot(_, info) if mode != FetchMode::Ref && info.has_hooks() => {}
                // get_property_ptr_ptr initializes a lazy slot before it hands
                // out a pointer to it
                PropLookup::Slot(i, info) if Self::must_init_slot(o, Some(&info)) => {
                    let Some(inst) = crate::builtins::lazy::init_lazy(self, o) else {
                        return (Loc::Err, None);
                    };
                    if !ZObj::ptr_eq(&inst, o) {
                        keep.push(Keep::obj(inst.clone()));
                        return self.property_slot_for_ref(fi, &inst, name, mode, keep);
                    }
                    return (
                        Loc::Ptr(super::paths::declared_location(o, i, keep)),
                        info.ty.clone().map(|_| info),
                    );
                }
                PropLookup::Slot(i, info) => {
                    return (
                        Loc::Ptr(super::paths::declared_location(o, i, keep)),
                        info.ty.clone().map(|_| info),
                    );
                }
                PropLookup::Dynamic => {
                    let position = {
                        let mut properties = o.dyn_props.borrow_mut();
                        properties
                            .get_or_insert_with(|| BoxArray::new(ZArray::new()))
                            .lookup_or_insert(Key::Str(name.clone()), Zval::Null)
                            .0
                    };
                    return (
                        Loc::Ptr(super::paths::dynamic_location(o, position, keep)),
                        None,
                    );
                }
                // a hooked property has no addressable slot of its own; a
                // `&get` hook's Loc::Ptr points into the reference it
                // returned, which is what the caller must bind to. Inside the
                // property's own hook the backing slot is the target
                // (`should_call_hook` is false there).
                PropLookup::Hooked(info)
                    if mode == FetchMode::Ref
                        || (!info.is_virtual() && self.in_property_hook(o, name, true)) =>
                {
                    if !info.is_virtual()
                        && let Loc::Ptr(p) = loc
                    {
                        return (Loc::Ptr(p), info.ty.clone().map(|_| info));
                    }
                }
                PropLookup::Hooked(_) => return (Loc::Stop, None),
                _ => {}
            }
        }
        // an unset typed property answered by `__get()`: the value read_property
        // returned still carries the property's declared type
        // (`std_read_property`'s prop_info argument)
        if mode != FetchMode::Unset
            && matches!(loc, Loc::Temp(_))
            && let Some(me) = {
                let ce = o.ce().clone();
                let scope = self.scope_of(fi);
                match self.prop_lookup(&ce, name, scope.as_ref()) {
                    PropLookup::Slot(_, info) if !info.has_hooks() => Some(info),
                    _ => None,
                }
            }
            && me.ty.is_some()
        {
            return (loc, Some(me));
        }
        (loc, None)
    }

    pub(crate) fn property_compound_assign(
        &mut self,
        fi: usize,
        o: &ZObj,
        name: &ZStr,
        code: crate::opcode::Opcode,
        v: Zval,
        site: u32,
    ) -> Option<Zval> {
        let mut keep = vec![Keep::obj(o.clone())];
        let scope = self.scope_of(fi);
        let info = match self.prop_lookup(o.ce(), name, scope.as_ref()) {
            PropLookup::Slot(_, i) => {
                self.cache_property_write(fi, site, o, scope.as_ref(), &i, None);
                Some(i)
            }
            _ => None,
        };
        match self.property_location(fi, o, name, FetchMode::RwQuiet, &mut keep) {
            Loc::Ptr(p) => {
                let cur = p.snapshot(self);
                let r = self.binary_op(code, &cur, &v);
                if self.exception.is_some() {
                    return None;
                }
                let typed_ref = keep.iter().rev().find_map(|k| {
                    if let Keep::Ref(r) = k {
                        if p.points_to_reference(r) && r.has_sources() {
                            Some(r.owning_clone())
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                });
                let res = if let Some(ref_obj) = typed_ref {
                    let res = self.assign_to_typed_ref(&ref_obj, r);
                    if self.exception.is_some() {
                        return None;
                    }
                    res
                } else {
                    let r = match info
                        .as_ref()
                        .and_then(|i| i.ty.clone().map(|t| (i.clone(), t)))
                    {
                        Some((i, t)) => {
                            self.coerce_prop_value_strict(&i, &t, r, self.frame_strict(fi))?
                        }
                        None => r,
                    };
                    self.assign_to_slot(p, r)
                };
                Some(res)
            }
            Loc::Temp(cur) => {
                if cur.is_undef() {
                    // resolve_property falls back to read_property for an
                    // undefined property, which warns (BP_VAR_RW) and reads
                    // null; only an uninitialized typed slot refuses
                    if info.is_none() {
                        self.undefined_property(o, name);
                        let r = self.binary_op(code, &Zval::Null, &v);
                        if self.exception.is_some() {
                            return None;
                        }
                        return self.write_property(fi, o, name, r);
                    }
                    let decl = info
                        .as_ref()
                        .map(|i| crate::class::class_by_id(i.ce))
                        .unwrap_or_else(|| o.ce().clone());
                    self.plain_error(format!(
                        "Typed property {}::${} must not be accessed before initialization",
                        decl.name.c_str(),
                        name.to_string_lossy()
                    ));
                    return None;
                }
                let r = self.binary_op(code, &cur.deref(), &v);
                if self.exception.is_some() {
                    return None;
                }
                self.write_property(fi, o, name, r)
            }
            _ => None,
        }
    }

    pub(crate) fn property_incdec(
        &mut self,
        fi: usize,
        o: &ZObj,
        name: &ZStr,
        inc: bool,
        pre: bool,
        site: u32,
    ) -> Option<Zval> {
        let mut keep = vec![Keep::obj(o.clone())];
        let scope = self.scope_of(fi);
        let info = match self.prop_lookup(o.ce(), name, scope.as_ref()) {
            PropLookup::Slot(_, i) => {
                self.cache_property_write(fi, site, o, scope.as_ref(), &i, None);
                Some(i)
            }
            _ => None,
        };
        match self.property_location(fi, o, name, FetchMode::RwQuiet, &mut keep) {
            Loc::Ptr(p) => {
                let old = p.snapshot(self);
                let new = if inc {
                    self.increment(&old)
                } else {
                    self.decrement(&old)
                };
                if self.exception.is_some() {
                    return None;
                }
                let typed_ref = keep.iter().rev().find_map(|k| {
                    if let Keep::Ref(r) = k {
                        if p.points_to_reference(r) && r.has_sources() {
                            Some(r.owning_clone())
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                });
                let new = if let Some(r) = typed_ref {
                    self.coerce_ref_incdec(&r, new, inc)?
                } else {
                    match info
                        .as_ref()
                        .and_then(|i| i.ty.clone().map(|t| (i.clone(), t)))
                    {
                        Some((i, t)) => self.coerce_prop_incdec(&i, &t, new, inc)?,
                        None => new,
                    }
                };
                let stored = self.assign_to_slot(p, new);
                Some(if pre { stored } else { old })
            }
            Loc::Temp(cur) => {
                if cur.is_undef() {
                    let decl = info
                        .as_ref()
                        .map(|i| crate::class::class_by_id(i.ce))
                        .unwrap_or_else(|| o.ce().clone());
                    self.plain_error(format!(
                        "Typed property {}::${} must not be accessed before initialization",
                        decl.name.c_str(),
                        name.to_string_lossy()
                    ));
                    return None;
                }
                let old = cur.deref();
                let new = if inc {
                    self.increment(&old)
                } else {
                    self.decrement(&old)
                };
                // a failed increment leaves the value alone, but the write
                // still runs and its error chains the pending one as
                // `previous` (post_incdec_overloaded_property)
                let new = if self.exception.is_some() {
                    old.clone()
                } else {
                    new
                };
                self.write_property(fi, o, name, new.clone());
                if self.exception.is_some() {
                    return None;
                }
                Some(if pre { new } else { old })
            }
            _ => None,
        }
    }

    // ---- isset / unset --------------------------------------------------------------------------

    /// `has_property` with `PROPERTY_EXISTS`: a declared property counts
    /// even when its value is null (array.c:4700 does the EXISTS check first).
    pub fn property_exists_scoped(
        &mut self,
        o: &ZObj,
        name: &ZStr,
        scope: Option<&Rc<ClassEntry>>,
    ) -> bool {
        if let Some(r) = crate::builtins::classes::property_exists_hook(self, o, name) {
            return r;
        }
        let ce = o.ce().clone();
        match self.prop_lookup(&ce, name, scope) {
            PropLookup::Slot(..) | PropLookup::Hooked(_) => true,
            PropLookup::Dynamic => o
                .dyn_props
                .borrow()
                .as_ref()
                .is_some_and(|d| d.query_str(name, |_| ()).is_some()),
            PropLookup::Wrong(_) => false,
        }
    }

    /// `std_has_property`.
    pub fn isset_property(&mut self, fi: usize, o: &ZObj, name: &ZStr, check_empty: bool) -> bool {
        let scope = self.scope_of(fi);
        self.isset_property_scoped(o, name, scope.as_ref(), check_empty)
    }

    pub fn isset_property_scoped(
        &mut self,
        o: &ZObj,
        name: &ZStr,
        scope: Option<&Rc<ClassEntry>>,
        check_empty: bool,
    ) -> bool {
        if plain_stdclass(o) {
            let value = if name.first() == Some(&0) {
                None
            } else {
                o.dyn_props
                    .borrow()
                    .as_ref()
                    .and_then(|props| props.query_str(name, Zval::clone))
            };
            return if check_empty {
                !value.is_some_and(|value| self.is_true(&value.deref()))
            } else {
                value.is_some_and(|value| !value.deref().is_null())
            };
        }
        if let Some(r) = crate::builtins::classes::isset_property_hook(self, o, name, check_empty) {
            return r;
        }
        let ce = o.ce().clone();
        // an initialized proxy forwards into the instance's own __isset guard
        // (`std_has_property` lazy_init; the instance guard is re-set so
        // its recursive `isset($this->$name)` does not re-enter __isset)
        if ce.magic.isset.is_some()
            && let Some(inst) = self.lazy_proxy_instance(o)
            && Self::guard_active(&inst, name, GUARD_ISSET)
        {
            return self.isset_property_scoped(&inst, name, scope, check_empty);
        }
        let found = match self.prop_lookup_inner(&ce, name, scope, true) {
            PropLookup::Slot(i, info) => {
                let v = o.props.borrow()[i].clone();
                if !v.is_undef() {
                    Some(v.deref())
                } else {
                    let lazy = Self::must_init_slot(o, Some(&info));
                    if (lazy || o.slot_flag(i) & SLOT_UNSET != 0)
                        && ce.magic.isset.is_some()
                        && !Self::guard_active(o, name, GUARD_ISSET)
                    {
                        // magic isset runs before the lazy initialization
                        let v = self.call_magic(
                            o,
                            &ce.magic.isset.clone().unwrap(),
                            name,
                            GUARD_ISSET,
                            vec![Zval::Str(name.clone())],
                        );
                        let set = v.is_some_and(|v| self.is_true(&v));
                        if !set {
                            return check_empty;
                        }
                        if check_empty {
                            return match ce.magic.get.clone() {
                                Some(g) => {
                                    let v = self.call_magic(
                                        o,
                                        &g,
                                        name,
                                        GUARD_GET,
                                        vec![Zval::Str(name.clone())],
                                    );
                                    !v.is_some_and(|v| self.is_true(&v))
                                }
                                // no __get: `retval` stays uninitialized, which
                                // empty() sees as an empty value
                                // (object_handlers.c:928)
                                None => true,
                            };
                        }
                        return true;
                    }
                    if lazy {
                        let Some(inst) = crate::builtins::lazy::init_lazy(self, o) else {
                            return false;
                        };
                        // retry with the same guards, so the instance's own
                        // __isset is not re-entered (std_has_property)
                        let set_guard = Self::guard_active(o, name, GUARD_ISSET);
                        let get_guard = Self::guard_active(o, name, GUARD_GET);
                        if !set_guard && !get_guard {
                            return self.isset_property_scoped(&inst, name, scope, check_empty);
                        }
                        if set_guard && !Self::guard_active(&inst, name, GUARD_ISSET) {
                            Self::guard_set(&inst, name, GUARD_ISSET, true);
                        }
                        if get_guard && !Self::guard_active(&inst, name, GUARD_GET) {
                            Self::guard_set(&inst, name, GUARD_GET, true);
                        }
                        let r = self.isset_property_scoped(&inst, name, scope, check_empty);
                        if get_guard {
                            Self::guard_set(&inst, name, GUARD_GET, false);
                        }
                        if set_guard {
                            Self::guard_set(&inst, name, GUARD_ISSET, false);
                        }
                        return r;
                    }
                    if o.slot_flag(i) & SLOT_UNSET == 0 {
                        return check_empty;
                    }
                    None
                }
            }
            PropLookup::Dynamic => o
                .dyn_props
                .borrow()
                .as_ref()
                .and_then(|d| d.query_str(name, Zval::clone))
                .map(|v| v.deref()),
            PropLookup::Hooked(info) => {
                // `std_has_property` runs the get hook *without* a
                // lazy_init first: a ghost whose hook never touches its own
                // backing slot stays uninitialized by isset()
                // isset()/empty() run the get hook (not guarded, unlike
                // read_property), and only a property without one falls back
                // to its backing slot
                if info.hooks[0].is_none() {
                    if info.is_virtual() {
                        self.plain_error(format!(
                            "Property {}::${} is write-only",
                            o.class_name().c_str(),
                            name.to_string_lossy()
                        ));
                        return false;
                    }
                } else if self.in_property_hook(o, name, false) {
                    // inside this property's own hook, `call_get_hook`
                    // falls back to the backing slot rather than re-entering
                    let i = info.slot as usize;
                    let v = o.props.borrow()[i].clone();
                    return !v.is_undef() && !v.deref().is_null();
                } else {
                    let g = info.hooks[0].clone();
                    let Some(v) = self.call_method_func(o.clone(), g.unwrap(), Vec::new()) else {
                        return false;
                    };
                    if self.exception.is_some() {
                        return false;
                    }
                    return if check_empty {
                        !self.is_true(&v)
                    } else {
                        !v.deref().is_null()
                    };
                }
                // the backing slot (`goto try_again`)
                let i = info.slot as usize;
                let v = o.props.borrow()[i].clone();
                return !v.is_undef() && !v.deref().is_null();
            }
            PropLookup::Wrong(_) => None,
        };
        if let Some(v) = found {
            return if check_empty {
                !self.is_true(&v)
            } else {
                !v.is_null()
            };
        }
        if let Some(is) = ce.magic.isset.clone()
            && !Self::guard_active(o, name, GUARD_ISSET)
        {
            let r = self.call_magic(o, &is, name, GUARD_ISSET, vec![Zval::Str(name.clone())]);
            let set = r.is_some_and(|v| self.is_true(&v));
            if !set {
                return check_empty;
            }
            if check_empty {
                if let Some(g) = ce.magic.get.clone()
                    && !Self::guard_active(o, name, GUARD_GET)
                {
                    let v = self.call_magic(o, &g, name, GUARD_GET, vec![Zval::Str(name.clone())]);
                    return !v.is_some_and(|v| self.is_true(&v));
                }
                // no __get: the result stays uninitialized, so empty()
                // sees an empty value (object_handlers.c:928)
                return true;
            }
            return true;
        }
        if crate::builtins::lazy::must_init(o) {
            let set_guard = Self::guard_active(o, name, GUARD_ISSET);
            let get_guard = Self::guard_active(o, name, GUARD_GET);
            let Some(inst) = crate::builtins::lazy::init_lazy(self, o) else {
                return false;
            };
            let retry = |vm: &mut Self| vm.isset_property_scoped(&inst, name, scope, check_empty);
            if !set_guard && !get_guard {
                return retry(self);
            }
            if set_guard && !Self::guard_active(&inst, name, GUARD_ISSET) {
                Self::guard_set(&inst, name, GUARD_ISSET, true);
            }
            if get_guard && !Self::guard_active(&inst, name, GUARD_GET) {
                Self::guard_set(&inst, name, GUARD_GET, true);
            }
            let r = retry(self);
            if get_guard {
                Self::guard_set(&inst, name, GUARD_GET, false);
            }
            if set_guard {
                Self::guard_set(&inst, name, GUARD_ISSET, false);
            }
            return r;
        }
        check_empty
    }

    /// `std_unset_property`.
    pub fn unset_property(&mut self, fi: usize, o: &ZObj, name: &ZStr) {
        if crate::builtins::serialize::is_incomplete_obj(o) {
            crate::builtins::serialize::incomplete_throw(self, o, "modify a property");
            return;
        }
        if crate::builtins::classes::unset_property_hook(self, o, name) {
            return;
        }
        let scope = self.scope_of(fi);
        let ce = o.ce().clone();
        // an initialized proxy forwards into the instance's own __unset
        if ce.magic.unset.is_some()
            && let Some(inst) = self.lazy_proxy_instance(o)
            && Self::guard_active(&inst, name, GUARD_UNSET)
        {
            let fi = self.frames.len() - 1;
            self.unset_property_at(&inst, name, scope.as_ref(), fi);
            return;
        }
        self.unset_property_at(o, name, scope.as_ref(), fi);
    }

    /// The body of `std_unset_property` (also used for proxy forwarding).
    fn unset_property_at(
        &mut self,
        o: &ZObj,
        name: &ZStr,
        scope: Option<&Rc<ClassEntry>>,
        fi: usize,
    ) {
        let _ = fi;
        let ce = o.ce().clone();
        let silent = ce.magic.unset.is_some();
        match self.prop_lookup_inner(&ce, name, scope, silent) {
            PropLookup::Slot(i, info) => {
                let undef = o.props.borrow()[i].is_undef();
                // a lazy slot under __unset() becomes a plain unset slot
                if undef && o.slot_flag(i) & SLOT_UNSET != 0 {
                    o.clear_slot_flag(i, crate::object::SLOT_LAZY);
                }
                if undef
                    && o.slot_flag(i) & SLOT_UNSET != 0
                    && let Some(u) = ce.magic.unset.clone()
                    && !Self::guard_active(o, name, GUARD_UNSET)
                {
                    self.call_magic(o, &u, name, GUARD_UNSET, vec![Zval::Str(name.clone())]);
                    return;
                }
                if undef && crate::builtins::lazy::must_init(o) && Self::slot_lazy(o, &info) {
                    let Some(inst) = crate::builtins::lazy::init_lazy(self, o) else {
                        return;
                    };
                    self.unset_property_at(&inst, name, scope, fi);
                    return;
                }
                let decl = crate::class::class_by_id(info.ce);
                if info.is_readonly() {
                    let sf = o.slot_flag(i);
                    let reinit = sf & SLOT_REINIT != 0;
                    let initialized = (!undef || sf & SLOT_RO_INIT != 0) && !reinit;
                    if initialized {
                        self.plain_error(format!(
                            "Cannot unset readonly property {}::${}",
                            decl.name.c_str(),
                            info.name.to_string_lossy()
                        ));
                        return;
                    }
                }
                if !Self::has_set_access(&info, scope) {
                    self.asymmetric_visibility_error(&info, "unset", scope);
                    return;
                }
                let old = std::mem::take(&mut o.props.borrow_mut()[i]);
                if let Zval::Ref(r) = &old {
                    crate::object::release_property_source(r, &info);
                }
                o.set_slot_flag(i, SLOT_UNSET);
                o.set_flag(crate::object::oflags::HAS_UNSET_PROP);
                let defined = !old.is_undef();
                // the slot is already undef, but HASH_FLAG_HAS_EMPTY_IND is
                // stored only after zval_ptr_dtor. Destructors of the value
                // must run before that, while the empty slot still counts
                drop(old);
                if defined && o.flags() & crate::object::oflags::PROPS_REBUILT != 0 {
                    if crate::object::dtors_pending() {
                        self.run_dtors();
                    }
                    o.set_flag(crate::object::oflags::PROPS_EMPTY_IND);
                }
            }
            PropLookup::Dynamic => {
                if crate::builtins::classes::unset_property_hook(self, o, name) {
                    return;
                }
                let removed = {
                    let mut d = o.dyn_props.borrow_mut();
                    d.as_mut().and_then(|d| d.remove(&Key::Str(name.clone())))
                };
                if removed.is_some() {
                    #[cfg(all(unix, feature = "ext-ev"))]
                    crate::builtins::ev::notify_dynamic_property_removed(o, name);
                    drop(removed);
                    return;
                }
                if let Some(u) = ce.magic.unset.clone()
                    && !Self::guard_active(o, name, GUARD_UNSET)
                {
                    self.call_magic(o, &u, name, GUARD_UNSET, vec![Zval::Str(name.clone())]);
                    return;
                }
                if crate::builtins::lazy::must_init(o) {
                    let guard = Self::guard_active(o, name, GUARD_UNSET);
                    let Some(inst) = crate::builtins::lazy::init_lazy(self, o) else {
                        return;
                    };
                    if !guard {
                        self.unset_property_at(&inst, name, scope, fi);
                        return;
                    }
                    if !Self::guard_active(&inst, name, GUARD_UNSET) {
                        Self::guard_set(&inst, name, GUARD_UNSET, true);
                        self.unset_property_at(&inst, name, scope, fi);
                        Self::guard_set(&inst, name, GUARD_UNSET, false);
                    }
                }
            }
            PropLookup::Hooked(_) => {
                self.plain_error(format!(
                    "Cannot unset hooked property {}::${}",
                    ce.name.c_str(),
                    name.to_string_lossy()
                ));
            }
            PropLookup::Wrong(info) => {
                if let Some(u) = ce.magic.unset.clone()
                    && !Self::guard_active(o, name, GUARD_UNSET)
                {
                    self.call_magic(o, &u, name, GUARD_UNSET, vec![Zval::Str(name.clone())]);
                    return;
                }
                self.bad_property_access(&info, &ce, name);
            }
        }
    }

    // ---- hooks ------------------------------------------------------------------------------------

    fn read_hooked_property(
        &mut self,
        o: &ZObj,
        info: &PropInfoRef,
        name: &ZStr,
        is: bool,
    ) -> Zval {
        // std_read_property's uninit_error: a lazy backing slot that is
        // neither virtual nor in its own hook initializes the object first
        // (this runs before the get hook, as in std_read_property)
        if !info.is_virtual() && Self::must_init_slot(o, Some(info)) && !self.lazy_in_hook(o, name)
        {
            let Some(inst) = crate::builtins::lazy::init_lazy(self, o) else {
                return Zval::Null;
            };
            return self.read_property(&inst, name, None, is);
        }
        // inside its own get hook, the backing slot is accessed directly
        let in_hook = self.in_property_hook(o, name, false);
        match (&info.hooks[0], in_hook) {
            (Some(g), false) => {
                let ret_ref = g.returns_ref();
                let v = self
                    .call_method_func(o.clone(), g.clone(), Vec::new())
                    .unwrap_or(Zval::Null);
                // a `&get` hook's reference is read_property's result, so
                // `$o->p = &$r` and `$o->p[] = x` reach the backing slot
                if ret_ref && !matches!(v, Zval::Ref(_)) && !v.is_undef() {
                    return Zval::Ref(ZRef::new(v));
                }
                v
            }
            _ => {
                if info.is_virtual() && info.hooks[0].is_none() {
                    self.plain_error(format!(
                        "Property {}::${} is write-only",
                        o.class_name().c_str(),
                        name.to_string_lossy()
                    ));
                    return Zval::Null;
                }
                // `goto try_again` reaches `lazy_init`: a hook reading its own
                // backing slot on a lazy ghost initializes the object
                if Self::must_init_slot(o, Some(info)) {
                    let Some(inst) = crate::builtins::lazy::init_lazy(self, o) else {
                        return Zval::Null;
                    };
                    return self.read_property(&inst, name, None, is);
                }
                let v = o
                    .props
                    .borrow()
                    .get(info.slot as usize)
                    .cloned()
                    .unwrap_or(Zval::Undef);
                if v.is_undef() {
                    if !is && info.ty.is_some() {
                        self.plain_error(format!(
                            "Typed property {}::${} must not be accessed before initialization",
                            crate::class::class_by_id(info.ce).name.c_str(),
                            name.to_string_lossy()
                        ));
                    }
                    return Zval::Null;
                }
                // a backing slot holding a reference is returned as-is: the
                // get hook's by-ref return propagates it
                v
            }
        }
    }

    fn write_hooked_property(
        &mut self,
        o: &ZObj,
        info: &PropInfoRef,
        name: &ZStr,
        v: Zval,
        scope: Option<&Rc<ClassEntry>>,
        site: Option<(usize, u32)>,
    ) -> Option<Zval> {
        let in_hook = self.in_property_hook(o, name, true);
        // std_write_property checks the set visibility before it calls
        // the set hook and before a plain backing-slot write
        if info.flags & acc::PPP_SET_MASK != 0 && !Self::has_set_access(info, scope) {
            self.asymmetric_visibility_error(info, "modify", scope);
            return None;
        }
        // Cache only the resolved declaration. The empty write
        // mask makes all plain-store consumers reject this entry.
        if let Some((fi, site)) = site
            && site != 0
            && let Some(setter) = &info.hooks[1]
            && (!in_hook || FuncRef::ptr_eq(&self.frames[fi].func, setter))
            && !info.is_virtual()
            && cacheable_property_object(o)
            && o.ce()
                .slots
                .get(info.slot as usize)
                .is_some_and(|p| PropInfoRef::ptr_eq(p, info))
        {
            self.frames[fi].oa.as_ref().unwrap().property_cache.insert(
                site,
                o.ce().id,
                scope.map(|s| s.id),
                info.slot,
            );
        }
        // a set hook runs on the lazy proxy shell without initializing it; the
        // hook's own backing-store write is what initializes the object
        match (&info.hooks[1], in_hook) {
            (Some(s), false) => {
                self.call_set_hook(o, s, v.clone())?;
                Some(v)
            }
            _ => {
                // std_write_property's lazy_init: a lazy backing slot
                // initializes the object before the (simple) write
                if !info.is_virtual() && Self::must_init_slot(o, Some(info)) {
                    let inst = crate::builtins::lazy::init_lazy(self, o)?;
                    return self.write_property_scoped(&inst, name, v, scope, false);
                }
                if info.is_virtual() && info.hooks[1].is_none() {
                    self.plain_error(format!(
                        "Property {}::${} is read-only",
                        o.class_name().c_str(),
                        name.to_string_lossy()
                    ));
                    return None;
                }
                let _ = scope;
                let v = match &info.ty {
                    Some(t) => self.coerce_prop_value(info, t, v)?,
                    None => v,
                };
                let i = info.slot as usize;
                Some(self.assign_to_declared_slot(o, i, v))
            }
        }
    }

    /// The parent-hook trampoline's `read_property`: it runs inside the hook
    /// of the overriding property, so the parent property's own hook would be
    /// re-entered; `should_call_hook` sees `$this` and skips it.
    pub(crate) fn read_backing_property(&mut self, o: &ZObj, name: &ZStr) -> Zval {
        let ce = o.ce().clone();
        match self.prop_lookup(&ce, name, Some(&ce)) {
            PropLookup::Hooked(info) => {
                if info.is_virtual() && info.hooks[0].is_none() {
                    self.plain_error(format!(
                        "Property {}::${} is write-only",
                        o.class_name().c_str(),
                        name.to_string_lossy()
                    ));
                    return Zval::Null;
                }
                let v = o
                    .props
                    .borrow()
                    .get(info.slot as usize)
                    .cloned()
                    .unwrap_or(Zval::Undef);
                if v.is_undef() {
                    if info.ty.is_some() {
                        self.plain_error(format!(
                            "Typed property {}::${} must not be accessed before initialization",
                            crate::class::class_by_id(info.ce).name.c_str(),
                            name.to_string_lossy()
                        ));
                    }
                    return Zval::Null;
                }
                v.deref()
            }
            _ => self.read_property(o, name, Some(&ce), false),
        }
    }

    /// The parent-hook trampoline's `write_property` (`should_call_hook`).
    pub(crate) fn write_backing_property(
        &mut self,
        o: &ZObj,
        name: &ZStr,
        v: Zval,
    ) -> Option<Zval> {
        let ce = o.ce().clone();
        match self.prop_lookup(&ce, name, Some(&ce)) {
            PropLookup::Hooked(info) => {
                if info.is_virtual() && info.hooks[1].is_none() {
                    self.plain_error(format!(
                        "Property {}::${} is read-only",
                        o.class_name().to_string_lossy(),
                        name.to_string_lossy()
                    ));
                    return None;
                }
                let v = match &info.ty {
                    Some(t) => self.coerce_prop_value(&info, t, v)?,
                    None => v,
                };
                Some(self.assign_to_declared_slot(o, info.slot as usize, v))
            }
            _ => self.write_property_scoped(o, name, v, Some(&ce), false),
        }
    }

    /// `is_in_hook`: the current frame is any hook of this property
    /// (`prop_info->prototype == parent_info->prototype`) whose `$this` is
    /// this object.
    fn in_property_hook(&self, o: &ZObj, name: &[u8], _set: bool) -> bool {
        self.frames.iter().rev().take(8).any(|f| {
            f.func
                .hook
                .as_ref()
                .is_some_and(|(p, _)| p.as_bytes() == name)
                && f.this.as_ref().is_some_and(|t| {
                    ZObj::ptr_eq(t, o)
                        // a hook running on a lazy proxy's shell also suppresses
                        // the hook on the proxy's real instance
                        || self
                            .lazy_proxy_instance(t)
                            .is_some_and(|inst| ZObj::ptr_eq(&inst, o))
                })
        })
    }

    // ---- static properties ----------------------------------------------------------------------

    /// Resolve a static property cell (`fetch_static_property_address`).
    pub(crate) fn static_prop_cell(
        &mut self,
        fi: usize,
        op: &Op,
        kind: u32,
        silent: bool,
    ) -> Option<(Rc<std::cell::RefCell<Zval>>, PropInfoRef)> {
        let ce = self.resolve_class_operand(fi, op.op1, kind)?;
        let n = self.rd(fi, op.op2);
        let name = self.to_zstr(&n)?;
        let scope = self.scope_of(fi);
        let (cell, info) = self.find_static_prop(&ce, &name, scope.as_ref(), silent)?;
        // Trait access emits a diagnostic every time. Keep the cache free
        // of request-owned cells and resolve the live slot on every hit.
        if op.jmp != 0
            && matches!(
                op.code,
                Opcode::FetchStaticPropR | Opcode::FetchStaticPropIs | Opcode::AssignStaticProp
            )
            && ce.flags & cflags::TRAIT == 0
            && !self.unresolved_variance.contains(&ce.id)
            && !info.has_hooks()
            && (op.code != Opcode::AssignStaticProp
                || (!info.is_readonly() && Self::has_set_access(&info, scope.as_ref())))
        {
            self.frames[fi]
                .oa
                .as_ref()
                .unwrap()
                .property_cache
                .insert_write(
                    op.jmp,
                    ce.id,
                    scope.as_ref().map(|s| s.id),
                    info.slot,
                    PropertyWrite {
                        mask: property_write_mask(&info),
                        classes: None,
                    },
                );
        }
        Some((cell, info))
    }

    pub fn find_static_prop(
        &mut self,
        ce: &Rc<ClassEntry>,
        name: &[u8],
        scope: Option<&Rc<ClassEntry>>,
        silent: bool,
    ) -> Option<(Rc<std::cell::RefCell<Zval>>, PropInfoRef)> {
        if !self.init_statics(ce) {
            return None;
        }
        // `std_get_static_property`: visibility is checked before the
        // static flag, so a private instance property says "cannot access"
        // rather than "undeclared static".
        let info = match ce.props.get(name) {
            Some(i) => i.clone(),
            None => {
                if !silent {
                    self.plain_error(format!(
                        "Access to undeclared static property {}::${}",
                        ce.name.c_str(),
                        String::from_utf8_lossy(name)
                    ));
                }
                return None;
            }
        };
        if info.flags & (acc::PRIVATE | acc::PROTECTED) != 0 && scope.map(|s| s.id) != Some(info.ce)
        {
            let decl = crate::class::class_by_id(info.ce);
            let ok = if info.flags & acc::PRIVATE != 0 {
                false
            } else {
                check_protected(&decl, scope)
            };
            if !ok {
                if !silent {
                    self.plain_error(format!(
                        "Cannot access {} property {}::${}",
                        visibility_str(info.flags),
                        ce.name.c_str(),
                        String::from_utf8_lossy(name)
                    ));
                }
                return None;
            }
        }
        if !info.is_static() {
            if !silent {
                self.plain_error(format!(
                    "Access to undeclared static property {}::${}",
                    ce.name.c_str(),
                    String::from_utf8_lossy(name)
                ));
            }
            return None;
        }
        if ce.flags & cflags::TRAIT != 0 && !self.const_eval_silent {
            // std_read_static_property: a trait has no class storage of
            // its own to read
            self.deprecated(format!(
                "Accessing static trait property {}::${} is deprecated, it should only be accessed on a class using the trait",
                ce.name.c_str(),
                String::from_utf8_lossy(name)
            ));
        }
        let cell = ce.statics[info.slot as usize].clone();
        Some((cell, info))
    }

    /// `typed_property_uninitialized_access` for a static property: a
    /// read (`BP_VAR_R`/`BP_VAR_RW`) of an unset typed static is an Error.
    pub(crate) fn uninit_static_prop(&mut self, info: &PropInfo) {
        let decl = crate::class::class_by_id(info.ce);
        self.plain_error(format!(
            "Typed static property {}::${} must not be accessed before initialization",
            decl.name.c_str(),
            info.name.to_string_lossy()
        ));
    }

    // ---- methods ------------------------------------------------------------------------------------

    /// Apply instance visibility and private ancestor selection to an
    /// entry already found under its lowercase method name.
    pub(crate) fn resolve_known_method(
        &mut self,
        obj_ce: &Rc<ClassEntry>,
        lc: &[u8],
        method: &FuncRef,
        scope: Option<&Rc<ClassEntry>>,
    ) -> MethodLookup {
        self.find_method_with_scope(obj_ce, lc, Some(method), false, |_| scope.cloned())
    }

    pub(super) fn find_method_lowercase(
        &mut self,
        obj_ce: &Rc<ClassEntry>,
        lc: &[u8],
        scope: Option<&Rc<ClassEntry>>,
        late_static: bool,
    ) -> MethodLookup {
        self.find_method_with_scope(obj_ce, lc, obj_ce.methods.get(lc), late_static, |_| {
            scope.cloned()
        })
    }

    pub(super) fn find_instance_method_in_frame(
        &mut self,
        obj_ce: &Rc<ClassEntry>,
        name: &[u8],
        fi: usize,
        cache_info: u32,
    ) -> MethodLookup {
        use crate::opcode::METHOD_NAME_LOWERCASE;

        let mut buffer = [0; 64];
        let lc = if cache_info & METHOD_NAME_LOWERCASE != 0 {
            std::borrow::Cow::Borrowed(name)
        } else {
            super::lowercase_lookup_name(name, &mut buffer)
        };
        let cache_slot = cache_info & !METHOD_NAME_LOWERCASE;
        let method = obj_ce.methods.get_full(lc.as_ref());
        if cache_slot != 0
            && !obj_ce.has_internal_handlers
            && let Some((index, _, f)) = method
            // CHANGED can select a caller's private ancestor method.
            && f.flags & (acc::PPP_MASK | acc::CHANGED | acc::STATIC | acc::ABSTRACT) == acc::PUBLIC
            && let Some(oa) = &self.frames[fi].oa
        {
            oa.method_cache
                .insert_scoped(cache_slot, obj_ce.id, None, index);
            return MethodLookup::Found(f.clone());
        }
        let found =
            self.find_method_with_scope(obj_ce, &lc, method.map(|(_, _, f)| f), false, |vm| {
                vm.scope_of(fi)
            });
        if cache_slot != 0
            && !obj_ce.has_internal_handlers
            && let MethodLookup::Found(ref resolved_f) = found
            && resolved_f.flags & (acc::STATIC | acc::ABSTRACT) == 0
            && let Some((index, _, table_f)) = method
            && std::ptr::eq(&**resolved_f, &**table_f)
            && let Some(caller_scope) = self.frames[fi].scope.as_ref().map(|s| s.id)
            && let Some(oa) = &self.frames[fi].oa
        {
            oa.method_cache
                .insert_scoped(cache_slot, obj_ce.id, Some(caller_scope), index);
        }
        found
    }

    fn find_method_with_scope(
        &mut self,
        obj_ce: &Rc<ClassEntry>,
        lc: &[u8],
        method: Option<&FuncRef>,
        late_static: bool,
        scope: impl FnOnce(&Self) -> Option<Rc<ClassEntry>>,
    ) -> MethodLookup {
        let Some(f) = method.cloned() else {
            if let Some(c) = obj_ce.magic.call.clone() {
                return MethodLookup::Magic(c);
            }
            return MethodLookup::NotFound;
        };
        if f.flags & (acc::PRIVATE | acc::PROTECTED | acc::CHANGED) != 0 {
            let scope = scope(self);
            let scope = scope.as_ref();
            if f.scope != scope.map(|s| s.id) {
                if f.flags & acc::CHANGED != 0 && !late_static {
                    // the calling scope's own private method wins over the
                    // inherited prototype (`get_parent_private_method`)
                    if let Some(s) = scope
                        && obj_ce.instance_of(s)
                        && let Some(pf) = s.methods.get(lc)
                        && pf.flags & acc::PRIVATE != 0
                        && pf.scope == Some(s.id)
                    {
                        return self.check_abstract(pf.clone());
                    }
                    if f.flags & acc::PUBLIC != 0 {
                        return self.check_abstract(f);
                    }
                }
                if f.flags & acc::PRIVATE != 0 {
                    if let Some(c) = obj_ce.magic.call.clone() {
                        return MethodLookup::Magic(c);
                    }
                    return MethodLookup::Inaccessible(f);
                }
                if f.flags & acc::PROTECTED != 0 {
                    let root = root_class(&f);
                    let ok = match &root {
                        Some(r) => check_protected(&self.method_prototype_class(r, lc), scope),
                        None => true,
                    };
                    if !ok {
                        if let Some(c) = obj_ce.magic.call.clone() {
                            return MethodLookup::Magic(c);
                        }
                        return MethodLookup::Inaccessible(f);
                    }
                }
            }
        }
        self.check_abstract(f)
    }

    fn check_abstract(&mut self, f: FuncRef) -> MethodLookup {
        if f.is_abstract() {
            return MethodLookup::Abstract(f);
        }
        MethodLookup::Found(f)
    }

    /// For protected methods, the topmost ancestor declaring the method.
    fn method_prototype_class(&self, ce: &Rc<ClassEntry>, lc: &[u8]) -> Rc<ClassEntry> {
        let mut best = ce.clone();
        let mut c = ce.parent.clone();
        while let Some(p) = c {
            if let Some(m) = p.methods.get(lc)
                && m.flags & acc::PRIVATE == 0
                && let Some(s) = m.scope
            {
                best = crate::class::class_by_id(s);
            }
            c = p.parent.clone();
        }
        best
    }

    pub(crate) fn method_access_error(&mut self, f: &Func, scope: Option<&Rc<ClassEntry>>) {
        let from = match scope {
            Some(s) => format!("scope {}", s.name.c_str()),
            None => "global scope".to_string(),
        };
        let vis = visibility_str(f.flags);
        self.plain_error(format!(
            "Call to {vis} method {}() from {from}",
            super::errors::func_display_name(f)
        ));
    }

    // ---- instantiation / cloning --------------------------------------------------------------------

    /// `zlo_is_iterating`: an in-progress foreach holds the object.
    pub(crate) fn obj_is_iterating(&self, o: &ZObj) -> bool {
        let is_it = |it: &crate::vm::iter::FeIter| match it {
            crate::vm::iter::FeIter::Props { obj, .. } => ZObj::ptr_eq(obj, o),
            _ => false,
        };
        if self
            .frames
            .iter()
            .any(|f| f.iters().iter().any(|(_, i)| is_it(i)))
        {
            return true;
        }
        // an initialized proxy also covers its real instance
        if o.flags() & crate::object::oflags::LAZY_PROXY != 0
            && crate::builtins::lazy::initialized(o)
        {
            let inst = crate::builtins::lazy::get_instance(o);
            return self.obj_is_iterating(&inst);
        }
        false
    }

    /// Allocate an object with default property values (no constructor).
    pub fn instantiate_raw(&mut self, ce: &Rc<ClassEntry>) -> ZObj {
        if !ce.defaults_ready.get() {
            self.init_class_defaults(ce);
        }
        let mut create = ce.builtin.and_then(|b| b.create);
        if create.is_none()
            && ce.builtin.is_some_and(|handlers| {
                self.extension_registry()
                    .class_definition(handlers.name.as_bytes())
                    .is_some()
            })
        {
            let mut parent = ce.parent.clone();
            while let Some(class) = parent {
                create = class.builtin.and_then(|handlers| handlers.create);
                if create.is_some() {
                    break;
                }
                parent = class.parent.clone();
            }
        }
        let o = ZObj::from_defaults_with(ce.clone(), || match create {
            Some(create) => create(self, ce),
            None => Extra::None,
        });
        if !matches!(*o.extra.borrow(), Extra::None) {
            let native_dtor = ce.builtin.is_some_and(|handlers| {
                self.extension_registry()
                    .class_definition(handlers.name.as_bytes())
                    .is_some()
            }) && o.native_destructor().is_some();
            #[cfg(feature = "ext-intl")]
            let native_dtor =
                native_dtor || crate::builtins::intl::uconverter::is_callback_object(&o);
            if native_dtor {
                o.set_flag(crate::object::oflags::NATIVE_DTOR);
            }
            if crate::builtins::classobj::is_weakmap(&o) {
                crate::builtins::classobj::register_map(&o);
            }
        }
        o
    }

    /// `object_init_ex` checks + allocation.
    pub fn instantiate(&mut self, ce: &Rc<ClassEntry>) -> Option<ZObj> {
        if ce.plain_instantiation && ce.defaults_ready.get() && ce.statics_ready.get() {
            let object = ZObj::from_defaults(ce);
            return self.exception.is_none().then_some(object);
        }
        if ce.flags & cflags::NOT_INSTANTIABLE != 0 {
            let what = if ce.is_interface() {
                "interface"
            } else if ce.is_trait() {
                "trait"
            } else if ce.is_enum() {
                "enum"
            } else {
                "abstract class"
            };
            self.plain_error(format!("Cannot instantiate {what} {}", ce.name.c_str()));
            return None;
        }
        if let Some(b) = ce.builtin {
            if let Some(msg) = b.ctor_error {
                self.plain_error(msg);
                return None;
            }
            if b.no_new {
                // `closures.c` vs `generators.c`/`fibers.c`
                if ce.name.as_bytes().eq_ignore_ascii_case(b"closure") {
                    self.plain_error(format!(
                        "Instantiation of class {} is not allowed",
                        ce.name.c_str()
                    ));
                } else {
                    self.plain_error(format!(
                        "The \"{}\" class is reserved for internal use and cannot be manually instantiated",
                        ce.name.c_str()
                    ));
                }
                return None;
            }
        }
        // `row_get_ctor`: looking up the constructor of PDORow throws
        if crate::builtins::pdo::ctor_refusal(self, ce) {
            return None;
        }
        if !self.ensure_class_constants(ce) {
            return None;
        }
        // `update_class_constants` also evaluates static-property ASTs,
        // so `new` reports an undefined constant in the default
        if !self.init_statics(ce) {
            return None;
        }
        let o = self.instantiate_raw(ce);
        if self.exception.is_some() {
            return None;
        }
        if ce.is_subclass_of_name(b"throwable") {
            self.init_exception_object(&o);
        }
        Some(o)
    }

    pub fn new_stdclass(&mut self) -> ZObj {
        let ce = self.find_class_noload(b"stdclass").unwrap();
        ZObj::new(ce, Vec::new(), Extra::None)
    }

    /// A property reference only the source object holds is copied as its
    /// value, so a later write does not alias the original (bug #68262). A
    /// reference something else still aliases is shared. This also applies
    /// to typed properties (variables.c, zval_add_ref).
    #[inline(always)]
    pub(crate) fn separate_clone_prop(v: &Zval) -> Zval {
        crate::kernel::vec::clone_separated_slot(v)
    }

    /// `objects_clone_obj` + __clone.
    pub fn clone_object(&mut self, o: &ZObj) -> Option<ZObj> {
        // Only a non-public __clone needs the executing frame's scope.
        let scope = o.ce().magic.clone.as_ref().and_then(|method| {
            if method.flags & (acc::PRIVATE | acc::PROTECTED) == 0 {
                return None;
            }
            let fi = self.user_frame_idx().unwrap_or(self.frames.len() - 1);
            self.scope_of(fi)
        });
        self.clone_object_scoped(o, scope.as_ref())
    }

    /// CLONE / clone(): `scope` is the executing class scope.
    pub fn clone_object_scoped(
        &mut self,
        o: &ZObj,
        scope: Option<&Rc<ClassEntry>>,
    ) -> Option<ZObj> {
        let ce = o.ce();
        let plain = !ce.has_internal_handlers && matches!(*o.extra.borrow(), Extra::None);
        if ce.is_enum()
            || ce.builtin.is_some_and(|b| b.no_clone)
            || (!plain && crate::builtins::spl_directory::uncloneable(ce))
        {
            self.plain_error(format!(
                "Trying to clone an uncloneable object of class {}",
                ce.name.c_str()
            ));
            return None;
        }
        // the native state is not cloneable (a `CurlHandle` duphandles)
        #[cfg(feature = "ext-curl")]
        if !plain && let Some(e) = crate::builtins::curl::clone_data(self, o) {
            let n = ZObj::from_slice_owned(ce.clone(), o.props.borrow(), e);
            n.clone_slot_flags_from(o);
            if o.flags() & crate::object::oflags::HAS_UNSET_PROP != 0 {
                n.set_flag(crate::object::oflags::HAS_UNSET_PROP);
            }
            *n.dyn_props.borrow_mut() = o.dyn_props.borrow().clone();
            return Some(n);
        }
        if let Some(c) = &ce.magic.clone
            && c.flags & (acc::PRIVATE | acc::PROTECTED) != 0
        {
            let ok = if c.flags & acc::PRIVATE != 0 {
                scope.map(|s| s.id) == c.scope
            } else {
                method_root_class(c).is_some_and(|r| check_protected(&r, scope))
            };
            if !ok {
                self.method_access_error(c, scope);
                return None;
            }
        }
        let lazy = crate::builtins::lazy::is_lazy(o);
        if crate::builtins::lazy::is_lazy_uninit(o) {
            crate::builtins::lazy::init_lazy(self, o)?;
        }
        if lazy {
            // lazy_object_clone: a proxy clones the proxy shell and its
            // real instance, and never calls __clone
            return crate::builtins::lazy::clone_object(self, o);
        }
        let n = if plain {
            o.clone_with_extra(Extra::None)
        } else {
            // Native clone handlers can run user callbacks on the original.
            let extra = crate::builtins::classes::clone_extra(self, o)?;
            let n = o.clone_with_extra(extra);
            let native_dtor = ce.builtin.is_some_and(|handlers| {
                self.extension_registry()
                    .class_definition(handlers.name.as_bytes())
                    .is_some()
            }) && n.native_destructor().is_some();
            #[cfg(feature = "ext-intl")]
            let native_dtor =
                native_dtor || crate::builtins::intl::uconverter::is_callback_object(&n);
            if native_dtor {
                n.set_flag(oflags::NATIVE_DTOR);
            }
            if crate::builtins::classobj::is_weakmap(&n) {
                crate::builtins::classobj::register_map(&n);
            }
            n
        };
        n.clone_slot_flags_from(o);
        if let Some(a) = o.dyn_props.borrow().as_ref() {
            let mut out = ZArray::new();
            for (k, v) in a.iter() {
                out.set(k.clone(), Self::separate_clone_prop(&v));
            }
            *n.dyn_props.borrow_mut() = Some(BoxArray::new(out));
        }
        if o.flags() & crate::object::oflags::PROPS_FROZEN != 0 {
            n.set_flag(crate::object::oflags::PROPS_FROZEN);
        }
        if let Some(c) = ce.magic.clone.clone() {
            crate::builtins::classes::enter_clone(self, &n);
            let r = self.call_method_func(n.clone(), c, Vec::new());
            crate::builtins::classes::leave_clone(self, &n);
            r?;
        }
        Some(n)
    }

    // ---- casts ------------------------------------------------------------------------------------------

    /// `std_cast_object_tostring`.
    pub fn object_to_string(&mut self, o: &ZObj) -> Option<ZStr> {
        if let Some(r) = crate::builtins::classes::object_cast_string(self, o) {
            return r;
        }
        match o.ce().magic.tostring.clone() {
            Some(f) => {
                let r = self.call_method_func(o.clone(), f, Vec::new())?;
                // std_cast_object_tostring unwraps a reference return
                match r.deref() {
                    Zval::Str(s) => Some(s),
                    other => {
                        if self.exception.is_none() {
                            self.plain_error(format!(
                                "{}::__toString(): Return value must be of type string, {} returned",
                                o.class_name().c_str(),
                                other.value_name()
                            ));
                        }
                        None
                    }
                }
            }
            None => {
                // std_cast_object_tostring raises this only while no
                // exception is pending: a comparator that keeps converting
                // after the first failure must not chain a second Error
                if self.exception.is_none() {
                    self.plain_error(format!(
                        "Object of class {} could not be converted to string",
                        o.class_name().c_str()
                    ));
                }
                None
            }
        }
    }

    /// Properties as an array with mangled names (`(array)` cast,
    /// `get_properties`), slots first then dynamic. The cast reads the
    /// handlers' table directly (`PROP_PURPOSE_ARRAY_CAST`), so a hooked
    /// property shows its backing slot, not the get hook's value.
    pub fn object_to_array(&mut self, o: &ZObj, for_debug: bool) -> ZArray {
        // a shadowed private property has one slot per declaring class, so the
        // cast reads the slots rather than the name-keyed hooked table
        let a = if Self::use_standard_hooked_cast(o) {
            self.object_std_props(o, for_debug)
        } else {
            self.object_raw_props(o, for_debug)
        };
        // proptable_to_symtable: a numeric-string property name becomes
        // an integer key on the way into a symtable
        let mut out = ZArray::with_capacity(a.len());
        for (k, v) in a.iter() {
            let k = match &*k {
                Key::Str(s) => Key::from_zstr(s),
                k => k.clone(),
            };
            out.set(k, v.clone());
        }
        out
    }

    /// The property table itself (`PROP_PURPOSE_VAR_EXPORT`): a dynamic
    /// property keeps its name as a string key, even a numeric one.
    pub fn object_raw_props(&mut self, o: &ZObj, for_debug: bool) -> ZArray {
        // a class with hooks builds its own table, and for VAR_EXPORT the
        // consumer reads each hooked entry through read_property
        if for_debug {
            if let Some(a) = crate::builtins::classes::object_properties_hook(self, o, true, false)
            {
                return a;
            }
            return self.object_std_props(o, true);
        }
        if crate::builtins::classes::hooked_props(o) {
            return self.hooked_object_props(o, HookedProps::VarExport);
        }
        // PROP_PURPOSE_VAR_EXPORT initializes a lazy object
        if crate::builtins::lazy::must_init(o) {
            let Some(inst) = crate::builtins::lazy::init_lazy(self, o) else {
                return ZArray::new();
            };
            if let Some(a) =
                crate::builtins::classes::object_properties_hook(self, &inst, false, false)
            {
                return a;
            }
            return self.object_std_props(&inst, false);
        }
        if let Some(a) = crate::builtins::classes::object_properties_hook(self, o, false, false) {
            return a;
        }
        self.object_std_props(o, false)
    }

    /// `convert_to_array` (operators.c:843): a Closure is not unwrapped
    /// into its property table, it becomes element 0; everything else is the
    /// `(array)` cast.
    pub fn convert_to_array(&mut self, v: &Zval) -> ZArray {
        match v.deref() {
            Zval::Arr(a) => (*a).clone(),
            Zval::Undef | Zval::Null => ZArray::new(),
            Zval::Obj(o) if o.ce().lcname.as_bytes() == b"closure" => {
                ZArray::from_list(vec![Zval::Obj(o.clone())])
            }
            Zval::Obj(o) => {
                let o = o.clone();
                self.object_to_array_no_init(&o)
            }
            other => ZArray::from_list(vec![other.clone()]),
        }
    }

    /// `get_properties_no_lazy_init` as a mangled-name array: the
    /// `(array)` cast (`PROP_PURPOSE_ARRAY_CAST`).
    /// The `(array)` cast (`PROP_PURPOSE_ARRAY_CAST`): as
    /// `get_properties_for`, it goes through the object's
    /// `get_properties` handler — SimpleXML's `sxe_get_properties` and the
    /// DOM/XMLReader views are non-std tables that only exist there.
    pub fn object_to_array_no_init(&mut self, o: &ZObj) -> ZArray {
        // PROP_PURPOSE_ARRAY_CAST reads the handlers' table, so a hooked
        // property shows its backing slot rather than the get hook's value
        let a = if Self::use_standard_hooked_cast(o) {
            self.object_slot_table(o)
        } else if let Some(hooked) =
            crate::builtins::classes::object_properties_hook(self, o, false, false)
        {
            hooked
        } else {
            // no properties hash yet: `std_build_object_properties_array`
            return self.std_array_cast(o);
        };
        let mut out = ZArray::with_capacity(a.len());
        for (k, v) in a.iter() {
            let k = match &*k {
                Key::Str(s) => Key::from_zstr(s),
                k => k.clone(),
            };
            out.set(k, v.clone());
        }
        out
    }

    fn use_standard_hooked_cast(o: &ZObj) -> bool {
        #[cfg(all(unix, feature = "ext-ev"))]
        if crate::builtins::ev::has_object_properties(o) {
            return false;
        }
        crate::builtins::classes::hooked_props(o)
    }

    /// `(array)` of a std object whose properties hash was never built.
    /// A reference held only by the property is copied as its value
    /// (`std_build_object_properties_array`).
    fn std_array_cast(&mut self, o: &ZObj) -> ZArray {
        if o.flags() & crate::object::oflags::LAZY_PROXY != 0
            && crate::builtins::lazy::initialized(o)
        {
            let inst = crate::builtins::lazy::get_instance(o);
            return self.std_array_cast(&inst);
        }
        let ce = o.ce();
        // Only a custom order needs to stage and sort the property list.
        if !o.props_materialized() {
            let props = o.props.borrow();
            if let Some(dynamic) = o.dyn_props.borrow().as_deref() {
                return DeclaredCastKeys::with_dynamic(ce, &props, dynamic);
            }
            return declared_properties_array(ce, &props);
        }
        let ce = ce.clone();
        // a dynamic property builds the properties hash, and that path keeps
        // the reference (`proptable_to_symtable`)
        let unwrap_sole = o.dyn_props.borrow().is_none();
        let mut entries = Vec::new();
        let props = o.props.borrow();
        for info in &ce.slots {
            let v = &props[info.slot as usize];
            if v.is_undef() {
                continue;
            }
            let v = match v {
                Zval::Ref(r) if unwrap_sole && r.refcount() == 1 => r.get(),
                v => v.clone(),
            };
            entries.push((Key::Str(mangle_prop_name(info)), v));
        }
        drop(props);
        if let Some(d) = o.dyn_props.borrow().as_ref() {
            for (k, v) in d.iter() {
                entries.push((k.clone(), v.clone()));
            }
        }
        o.order_props(&mut entries);
        let mut out = ZArray::with_capacity(entries.len());
        for (k, v) in entries {
            let k = match k {
                Key::Str(s) => Key::from_zstr(&s),
                k => k,
            };
            out.set(k, v);
        }
        out
    }

    /// `get_properties_no_lazy_init`: the property table without
    /// triggering initialization; an initialized proxy forwards to its
    /// real instance.
    pub fn object_props_no_init(&mut self, o: &ZObj) -> ZArray {
        if o.flags() & crate::object::oflags::LAZY_PROXY != 0
            && crate::builtins::lazy::initialized(o)
        {
            let inst = crate::builtins::lazy::get_instance(o);
            return self.object_props_no_init(&inst);
        }
        // std_get_properties: the object's own declared + dynamic
        // properties, without any `get_properties` handler
        self.object_std_props(o, true)
    }

    /// `rebuild_object_properties_internal`: one entry per slot, mangled name
    /// from the slot's own property info, so a private property redeclared in
    /// a child contributes both slots.
    pub fn object_slot_table(&mut self, o: &ZObj) -> ZArray {
        let ce = o.ce().clone();
        let mut entries = Vec::new();
        let props = o.props.borrow();
        for info in &ce.slots {
            let key = Key::Str(mangle_prop_name(info));
            // a frozen copy of this declared value is already in `dyn_props`
            if o.frozen_prop(&key) {
                continue;
            }
            let v = &props[info.slot as usize];
            if v.is_undef() {
                continue;
            }
            entries.push((key, v.clone()));
        }
        drop(props);
        if let Some(d) = o.dyn_props.borrow().as_ref() {
            for (k, v) in d.iter() {
                entries.push((k.clone(), v.clone()));
            }
        }
        o.order_props(&mut entries);
        ZArray::from_entries(entries)
    }

    /// `zho_build_properties_ex(zobj, check_access=false, ...)`: the
    /// parent-first walk of `properties_info`. The consumers differ in whether
    /// each hooked entry is read through read_property (and so runs the get
    /// hook) and in how a mangled private/protected name is presented.
    pub(crate) fn hooked_object_props(&mut self, o: &ZObj, purpose: HookedProps) -> ZArray {
        let entries = self.hooked_object_prop_entries(o, purpose, true);
        #[cfg(all(unix, feature = "ext-ev"))]
        if crate::builtins::ev::has_object_properties(o) {
            return ZArray::from_property_buckets(entries);
        }
        ZArray::from_entries(entries)
    }

    /// The `(name, value)` pairs of `zho_build_properties_ex`.
    pub(crate) fn hooked_object_prop_entries(
        &mut self,
        o: &ZObj,
        purpose: HookedProps,
        include_dynamic: bool,
    ) -> Vec<(Key, Zval)> {
        let ce = o.ce().clone();
        // parents top to bottom
        let mut chain: Vec<Rc<ClassEntry>> = Vec::new();
        let mut c = Some(ce.clone());
        while let Some(x) = c {
            c = x.parent.clone();
            chain.push(x);
        }
        let mut entries: Vec<(ZStr, Zval)> = Vec::new();
        #[cfg(all(unix, feature = "ext-ev"))]
        let cached = crate::builtins::ev::cached_properties(o);
        for pce in chain.iter().rev() {
            for info in pce.props.values() {
                if info.is_static() {
                    continue;
                }
                let mut name = mangle_prop_name(info);
                // JSON skips every mangled (non-public) member outright
                if purpose == HookedProps::Json && name.as_bytes().first() == Some(&0) {
                    continue;
                }
                // a protected parent property promoted to public keeps the
                // child's unmangled position
                let unmangled = match name.as_bytes().first() {
                    Some(0) => ZStr::from_slice(unmangle(name.as_bytes()).1),
                    _ => name.clone(),
                };
                if let Some(child) = ce.props.get(&unmangled)
                    && child.flags & acc::PUBLIC != 0
                    && info.flags & acc::PROTECTED != 0
                {
                    name = unmangled;
                }
                if info.has_hooks()
                    && let HookedProps::ObjectVars(scope) = purpose
                {
                    let scope = scope.map(crate::class::class_by_id);
                    if !self.prop_name_accessible(&ce, &name, scope.as_ref()) {
                        continue;
                    }
                }
                let val = if info.has_hooks() {
                    if info.is_virtual() {
                        // no backing slot: only the get hook has a value
                        if info.hooks[0].is_none() {
                            continue;
                        }
                        let n = info.name.clone();
                        let v = self.read_hooked_enumeration_value(o, info, &n);
                        if self.exception.is_some() {
                            continue;
                        }
                        v.deref()
                    } else {
                        let v = o.props.borrow()[info.slot as usize].clone();
                        if v.is_undef() {
                            continue;
                        }
                        let n = info.name.clone();
                        let r = self.read_hooked_enumeration_value(o, info, &n);
                        if self.exception.is_some() {
                            continue;
                        }
                        r.deref()
                    }
                } else if info.is_virtual() {
                    // a virtual property has no backing value to report
                    continue;
                } else {
                    #[cfg(all(unix, feature = "ext-ev"))]
                    let v = (info.name.as_bytes() == b"data")
                        .then(|| crate::builtins::ev::declared_data(o, false))
                        .flatten()
                        .unwrap_or_else(|| o.props.borrow()[info.slot as usize].clone());
                    #[cfg(not(all(unix, feature = "ext-ev")))]
                    let v = o.props.borrow()[info.slot as usize].clone();
                    if v.is_undef() {
                        continue;
                    }
                    v.deref()
                };
                if let Some(e) = entries.iter_mut().find(|(n, _)| *n == name) {
                    e.1 = val;
                } else {
                    entries.push((name, val));
                }
            }
        }
        // dynamic properties follow, skipping the indirect backing slots
        #[cfg(all(unix, feature = "ext-ev"))]
        if include_dynamic && let Some(table) = cached {
            for (k, v) in table.iter() {
                if let Key::Str(s) = &*k {
                    entries.push((s.clone(), v.clone()));
                }
            }
        }
        if include_dynamic && let Some(d) = o.dyn_props.borrow().as_ref() {
            for (k, v) in d.iter() {
                if v.is_undef() {
                    continue;
                }
                let Key::Str(s) = &*k else { continue };
                if ce.props.contains_key(s) {
                    continue;
                }
                entries.push((s.clone(), v.clone()));
            }
        }
        entries.into_iter().map(|(n, v)| (Key::Str(n), v)).collect()
    }

    /// The declared + dynamic properties, without any `get_properties` handler.
    ///
    /// `for_debug` selects `PROP_PURPOSE_DEBUG`, which does not
    /// initialize a lazy object; every other purpose does.
    pub fn object_std_props(&mut self, o: &ZObj, for_debug: bool) -> ZArray {
        self.object_std_props_with(o, for_debug, None)
    }

    pub(crate) fn object_std_props_with(
        &mut self,
        o: &ZObj,
        for_debug: bool,
        overlay: Option<&ZArray>,
    ) -> ZArray {
        if crate::builtins::lazy::must_init(o)
            && !for_debug
            && let Some(inst) = crate::builtins::lazy::init_lazy(self, o)
        {
            return self.object_std_props_with(&inst, for_debug, overlay);
        }
        let ce = o.ce().clone();
        let mut entries = Vec::new();
        let props = o.props.borrow();
        for info in &ce.slots {
            let key = Key::Str(mangle_prop_name(info));
            let v = &props[info.slot as usize];
            let value = if v.is_undef() {
                // PHP's standard table retains the bucket for an unset slot.
                let Some(value) = overlay.and_then(|table| table.query(&key, Zval::clone)) else {
                    continue;
                };
                value
            } else {
                v.clone()
            };
            entries.push((key, value));
        }
        drop(props);
        if let Some(d) = o.dyn_props.borrow().as_ref() {
            // integer keys survive here: object_properties_load inserts them
            // with hash_index_update during unserialize
            for (k, v) in d.iter() {
                entries.push((k.clone(), v.clone()));
            }
        }
        o.order_props(&mut entries);
        let mut properties = ZArray::from_entries(entries);
        if let Some(overlay) = overlay {
            for (key, value) in overlay.iter() {
                properties.set(key.clone(), value.clone());
            }
        }
        properties
    }

    // ---- ArrayAccess -------------------------------------------------------------------------------------

    pub(crate) fn array_access_get(&mut self, o: &ZObj, d: &Zval, is: bool) -> Zval {
        if let Some(r) = crate::builtins::classes::dim_read_hook(self, o, d, is) {
            return r;
        }
        if is && let Some(r) = crate::builtins::spl_array::read_dim_is(self, o, d) {
            return r;
        }
        if !o.ce().is_subclass_of_name(b"arrayaccess") {
            self.plain_error(format!(
                "Cannot use object of type {} as array",
                o.class_name().c_str()
            ));
            return Zval::Undef;
        }
        if is {
            let e =
                self.call_method_by_name(&Zval::Obj(o.clone()), b"offsetexists", vec![d.clone()]);
            match e {
                Some(v) if super::ops::truthy(&v) => {}
                _ => return Zval::Null,
            }
        }
        self.call_method_by_name(&Zval::Obj(o.clone()), b"offsetget", vec![d.clone()])
            .map(|v| v.deref())
            .unwrap_or(Zval::Undef)
    }

    /// offsetGet for a W/RW fetch: keeps references; notices on temporaries.
    /// `d` is None for a missing offset (`$a[] = ...`), which handlers see as
    /// a NULL `zval *offset`.
    pub(crate) fn array_access_get_w(
        &mut self,
        o: &ZObj,
        d: Option<&Zval>,
        mode: FetchMode,
    ) -> Zval {
        if let Some(r) = crate::builtins::classes::dim_write_fetch_hook(self, o, d, mode) {
            return r;
        }
        if !o.ce().is_subclass_of_name(b"arrayaccess") {
            self.plain_error(format!(
                "Cannot use object of type {} as array",
                o.class_name().c_str()
            ));
            return Zval::Undef;
        }
        let d = d.cloned().unwrap_or(Zval::Null);
        let r = self.call_method_by_name(&Zval::Obj(o.clone()), b"offsetget", vec![d]);
        match r {
            None => Zval::Undef,
            Some(Zval::Ref(r)) => Zval::Ref(r),
            Some(v) => {
                // the notice fires for every write mode including BP_VAR_UNSET
                if !matches!(v, Zval::Obj(_)) {
                    self.notice(format!(
                        "Indirect modification of overloaded element of {} has no effect",
                        o.class_name().c_str()
                    ));
                }
                v
            }
        }
    }

    pub(crate) fn array_access_set(&mut self, o: &ZObj, d: Option<Zval>, v: Zval) {
        if crate::builtins::classes::dim_write_hook(self, o, d.as_ref(), &v) {
            return;
        }
        if !o.ce().is_subclass_of_name(b"arrayaccess") {
            self.plain_error(format!(
                "Cannot use object of type {} as array",
                o.class_name().c_str()
            ));
            return;
        }
        let _ = self.call_method_by_name(
            &Zval::Obj(o.clone()),
            b"offsetset",
            vec![d.unwrap_or(Zval::Null), v],
        );
    }

    pub(crate) fn array_access_isset(&mut self, o: &ZObj, d: &Zval, empty: bool) -> bool {
        if let Some(r) = crate::builtins::classes::dim_isset_hook(self, o, d, empty) {
            return r;
        }
        if !o.ce().is_subclass_of_name(b"arrayaccess") {
            self.plain_error(format!(
                "Cannot use object of type {} as array",
                o.class_name().c_str()
            ));
            return false;
        }
        let e = self.call_method_by_name(&Zval::Obj(o.clone()), b"offsetexists", vec![d.clone()]);
        let exists = e.is_some_and(|v| super::ops::truthy(&v));
        if !empty {
            return exists;
        }
        if !exists {
            return true;
        }
        let v = self.call_method_by_name(&Zval::Obj(o.clone()), b"offsetget", vec![d.clone()]);
        !v.is_some_and(|v| super::ops::truthy(&v))
    }

    pub(crate) fn array_access_unset(&mut self, o: &ZObj, d: &Zval) {
        if crate::builtins::classes::dim_unset_hook(self, o, d) {
            return;
        }
        if !o.ce().is_subclass_of_name(b"arrayaccess") {
            self.plain_error(format!(
                "Cannot use object of type {} as array",
                o.class_name().c_str()
            ));
            return;
        }
        let _ = self.call_method_by_name(&Zval::Obj(o.clone()), b"offsetunset", vec![d.clone()]);
    }
}

pub(crate) enum MethodLookup {
    Found(FuncRef),
    /// `__call` trampoline
    Magic(FuncRef),
    NotFound,
    Inaccessible(FuncRef),
    Abstract(FuncRef),
}

/// Both callers have ruled out a custom order and dynamic properties.
/// Preserve the declared capacity even for uninitialized slots.
#[inline]
pub(crate) fn declared_properties_array(ce: &ClassEntry, props: &[Zval]) -> ZArray {
    DeclaredCastKeys::for_class(ce).to_array::<true>(props, 0)
}

impl DeclaredCastKeys {
    #[inline]
    fn for_class(ce: &ClassEntry) -> &Self {
        ce.declared_cast_keys
            .get_or_init(|| Box::new(Self::new(&ce.slots)))
    }

    #[cold]
    fn new(slots: &[PropInfoRef]) -> Self {
        let layout =
            DeclaredKeyLayout::new(slots.iter().map(|info| mangle_prop_name(info)).collect());
        if slots
            .iter()
            .enumerate()
            .all(|(i, info)| info.slot as usize == i)
        {
            Self::Dense(layout)
        } else {
            Self::Indexed(layout, slots.iter().map(|info| info.slot).collect())
        }
    }

    // A dynamic property builds the properties hash, which preserves even
    // sole references. Reserve space for the appended keys in the same table.
    #[inline(never)]
    fn with_dynamic(ce: &ClassEntry, props: &[Zval], dynamic: &ZArray) -> ZArray {
        let mut out = if ce.slots.iter().all(|p| props[p.slot as usize].is_undef()) {
            // Numeric dynamic keys can still form a packed array.
            ZArray::with_capacity(dynamic.len())
        } else {
            Self::for_class(ce).to_array::<false>(props, dynamic.len())
        };
        for (key, value) in dynamic.iter() {
            let key = match &*key {
                Key::Str(s) => Key::from_zstr(s),
                key => key.clone(),
            };
            out.set(key, value.clone());
        }
        out
    }

    #[inline]
    fn to_array<const SEPARATE: bool>(&self, props: &[Zval], extra: usize) -> ZArray {
        match self {
            Self::Dense(layout) => ZArray::from_declared_unique_str_keys::<SEPARATE>(
                layout,
                props[..layout.keys().len()].iter(),
                extra,
            ),
            Self::Indexed(layout, slots) => {
                Self::indexed_array::<SEPARATE>(layout, slots, props, extra)
            }
        }
    }

    // Keep the indexed slot bounds checks out of the contiguous copy loop.
    #[inline(never)]
    fn indexed_array<const SEPARATE: bool>(
        layout: &DeclaredKeyLayout,
        slots: &[u32],
        props: &[Zval],
        extra: usize,
    ) -> ZArray {
        ZArray::from_declared_unique_str_keys::<SEPARATE>(
            layout,
            slots.iter().map(|&slot| &props[slot as usize]),
            extra,
        )
    }
}

/// Mangled property name: "\0Class\0name" (private), "\0*\0name" (protected).
#[inline]
pub fn mangle_prop_name(info: &PropInfo) -> ZStr {
    if info.flags & (acc::PRIVATE | acc::PROTECTED) == 0 {
        return info.name.clone();
    }
    info.mangled_name
        .get_or_init(|| build_mangled_name(info))
        .clone()
}

// Only the first lookup needs the declaring class and a name buffer.
#[cold]
fn build_mangled_name(info: &PropInfo) -> ZStr {
    let class;
    let scope = if info.flags & acc::PRIVATE != 0 {
        class = crate::class::class_by_id(info.ce);
        class.name.as_bytes()
    } else {
        b"*"
    };
    let mut s = ZStr::with_capacity(2 + scope.len() + info.name.len());
    s.extend_from_slice(b"\0");
    s.extend_from_slice(scope);
    s.extend_from_slice(b"\0");
    s.extend_from_slice(info.name.as_bytes());
    let _ = s.array_hash();
    s
}

/// Split a mangled name into (class or "*", name).
pub fn unmangle(name: &[u8]) -> (Option<&[u8]>, &[u8]) {
    if name.first() == Some(&0)
        && let Some(p) = name[1..].iter().position(|&c| c == 0)
    {
        let class = &name[1..1 + p];
        let rem = &name[2 + p..];
        if let Some(q) = rem.iter().position(|&c| c == 0) {
            return (Some(class), &rem[q + 1..]);
        }
        return (Some(class), rem);
    }
    (None, name)
}

fn allows_dynamic(ce: &ClassEntry) -> bool {
    let mut c = Some(ce);
    while let Some(x) = c {
        if x.flags & crate::class::cflags::ALLOW_DYNAMIC_PROPERTIES != 0
            || x.lcname.as_bytes() == b"stdclass"
        {
            return true;
        }
        c = x.parent.as_deref();
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dynamic_cast_retains_sole_references_and_packs_numeric_only_keys() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        vm.capture_output();
        let status = vm.run_direct(
            r#"
            #[AllowDynamicProperties]
            class Holder { public int $value; }
            $o = new Holder;
            $o->{'0'} = 'a';
            $o->{'1'} = 'b';
            $a = (array) $o;
            echo (int) array_is_list($a), '/', implode('', $a), '/';
            $o->value = 7;
            $alias =& $o->value;
            unset($alias);
            $b = (array) $o;
            $b['value']++;
            $b[] = 'c';
            echo $o->value, '/', implode(',', array_keys($b)), '/', $b[2];
            "#,
        );
        assert_eq!(status, 0);
        assert_eq!(vm.take_output(), b"1/ab/8/value,0,1,2/c");
    }

    #[test]
    fn declared_cast_tracks_initialization_and_dynamic_property_order() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        vm.capture_output();
        let status = vm.run_direct(
            r#"
            #[AllowDynamicProperties]
            class Row {
                protected string $name;
                public $missing = null, $items = [], $enabled = false;
                function init() { $this->name = 'live'; }
            }
            $row = new Row;
            echo count((array) $row), '/';
            $row->init();
            $a = (array) $row;
            $a['items'][] = 1;
            echo $a["\0*\0name"], '/', count($row->items), '/';
            unset($row->enabled);
            $row->extra = 3;
            $row->{'2'} = 4;
            $b = (array) $row;
            echo str_replace("\0", "-", implode(',', array_keys($b))), '/', $b[2];
            "#,
        );
        assert_eq!(status, 0);
        assert_eq!(
            vm.take_output(),
            b"3/live/0/-*-name,missing,items,extra,2/4"
        );
    }

    #[test]
    fn declared_cast_reuses_shadowed_keys_but_reads_current_slots_and_aliases() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        vm.capture_output();
        let status = vm.run_direct(
            r#"
            class BaseRecord {
                private $key = 1;
                protected $count = 2;
                public $visible = 3;
                public int $unset;
            }
            class Record extends BaseRecord {
                private $key = 4;
                public $shared = 5;
                public $sole = 6;
            }
            $r = new Record;
            $alias =& $r->shared;
            $sole =& $r->sole;
            unset($sole);
            foreach ([1, 2] as $pass) {
                $a = (array) $r;
                foreach ($a as $k => $v) echo str_replace("\0", "/", $k), "=", $v, ";";
                echo "\n";
                $a["shared"]++;
                $a["sole"]++;
                unset($r->visible);
                $r->unset = 7;
            }
            echo $alias, "/", $r->sole;
        "#,
        );
        assert_eq!(
            vm.take_output(),
            b"/BaseRecord/key=1;/*/count=2;visible=3;/Record/key=4;shared=5;sole=6;\n\
              /BaseRecord/key=1;/*/count=2;unset=7;/Record/key=4;shared=6;sole=6;\n7/6"
        );
        assert_eq!(status, 0);
        let ce = &vm.classes[b"record".as_slice()];
        let DeclaredCastKeys::Dense(layout) = ce.declared_cast_keys.get().unwrap().as_ref() else {
            panic!("expected contiguous instance slots");
        };
        let keys = layout.keys();
        assert_eq!(keys.len(), ce.slots.len());
        assert!(keys.iter().all(|key| key.cached_array_hash() != 0));
        assert_eq!(keys[0].as_bytes(), b"\0BaseRecord\0key");
        assert_eq!(keys[1].as_bytes(), b"\0*\0count");
        assert_eq!(keys[2].as_bytes(), b"visible");
        assert_eq!(keys[4].as_bytes(), b"\0Record\0key");
    }

    #[test]
    fn dense_cast_copies_live_owners_and_separates_only_sole_references() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        vm.capture_output();
        let status = vm.run_direct(
            r#"
            class Container {
                public $obj, $list = [1], $text = "ab", $only = 2, $alias = 3;
                public int $pending;
            }
            $o = new Container;
            $o->obj = (object) ['n' => 4];
            $ref =& $o->alias;
            $temp =& $o->only;
            unset($temp);
            $cast = (array) $o;
            $cast['obj']->n++;
            $cast['list'][] = 6;
            $cast['text'][0] = 'z';
            $cast['only']++;
            $cast['alias']++;
            echo count($cast), '/', $o->obj->n, '/', count($o->list), '/',
                $o->text, '/', $o->only, '/', $ref;
            "#,
        );
        assert_eq!(status, 0);
        assert_eq!(vm.take_output(), b"5/5/1/ab/2/4");
    }

    #[test]
    fn complete_declared_casts_keep_shadowed_keys_and_independent_indexes() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        vm.capture_output();
        let status = vm.run_direct(
            r#"
            class ParentRow { private $id = 1; protected $name = 'x'; }
            class ChildRow extends ParentRow { private $id = 2; public int $n = 3; }
            $row = new ChildRow;
            $alias =& $row->n;
            unset($alias);
            $a = (array) $row;
            unset($a["\0ParentRow\0id"]);
            $a['n']++;
            $b = (array) $row;
            echo str_replace("\0", "/", implode(",", array_keys($b))), ":",
                implode(",", $b), ":", $a['n'], ":", (int) array_is_list($b);
            "#,
        );
        assert_eq!(status, 0);
        assert_eq!(
            vm.take_output(),
            b"/ParentRow/id,/*/name,/ChildRow/id,n:1,x,2,3:4:0"
        );
    }

    #[test]
    fn indexed_cast_uses_declared_offsets_and_skips_uninitialized_slots() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        assert_eq!(
            vm.run_direct("class Sample { public $a; public $b; public int $c; public $d; }"),
            0
        );
        let slots = &vm.classes[b"sample".as_slice()].slots;
        let keys = DeclaredCastKeys::new(&[slots[3].clone(), slots[0].clone(), slots[2].clone()]);
        assert!(matches!(keys, DeclaredCastKeys::Indexed(..)));
        let shared = ZRef::new(Zval::Long(42));
        let mut props = [
            Zval::Ref(ZRef::new(Zval::Long(1))),
            Zval::Long(2),
            Zval::Undef,
            Zval::Ref(shared.clone()),
        ];
        let result = keys.to_array::<true>(&props, 0);
        assert_eq!(result.len(), 2);
        assert!(matches!(&*result.get_str(b"a").unwrap(), Zval::Long(1)));
        assert!(matches!(&*result.get_str(b"d").unwrap(), Zval::Ref(_)));
        assert_eq!(shared.refcount(), 3);
        assert!(result.get_str(b"b").is_none() && result.get_str(b"c").is_none());
        let retained = keys.to_array::<false>(&props, 2);
        assert!(matches!(&*retained.get_str(b"a").unwrap(), Zval::Ref(_)));
        assert_eq!(shared.refcount(), 4);
        drop((result, retained));
        props[2] = Zval::Long(9);
        let complete = keys.to_array::<true>(&props, 0);
        for (i, name) in ["d", "a", "c"].iter().enumerate() {
            assert_eq!(complete.find_pos(&Key::from(*name)), Some(i));
        }
        assert!(matches!(&*complete.get_str(b"c").unwrap(), Zval::Long(9)));
        assert!(matches!(&*complete.get_str(b"a").unwrap(), Zval::Long(1)));
    }
}
