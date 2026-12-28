//! Write fetches (FETCH_*_W/RW/UNSET) and the assignment family of
//! opcodes. Frame locations resolve their owner and index on each access.
//! Other containers temporarily use legacy slot pointers with `Keep` pins
//! until their owner storage is migrated. Diagnostics can call PHP; no VM
//! borrow may cross that reentry.

#![forbid(unsafe_code)]

use crate::array::{ArrayHandle, BoxArray};
use std::rc::Rc;

use super::execute::DimCtx;
use super::location::{CellOwner, Kind, ObjectOwner, ReferenceOwner, Slot, TemporaryOwner};
use super::{PathBase, Seg, Vm};
use crate::array::{Key, ZArray};
use crate::class::PropInfoRef;
use crate::object::ZObj;
use crate::opcode::{INTEGER_PROPERTY_UPDATE, Op, Opcode, Operand};
use crate::read_pin::ReadPin;
use crate::zval::{ZRef, ZStr, Zval};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum FetchMode {
    W,
    Rw,
    /// `FETCH_DIM_RW` with `FETCH_DIM_INCDEC`: a string container is
    /// "Cannot increment/decrement string offsets", not an array error.
    IncDec,
    /// `BP_VAR_R` read made on behalf of a compound write (PHP's overloaded
    /// incdec/assign-op helpers): unknown keys and magic properties are read
    /// silently, there is no "Indirect modification" notice.
    RwQuiet,
    Unset,
    /// `FETCH_OBJ_W (ref)` / `FETCH_REF`: the slot itself becomes a
    /// reference (`handle_fetch_obj_flags`).
    Ref,
    /// the target of an `ASSIGN_REF`: the property is fetched with
    /// `get_property_ptr_ptr(BP_VAR_W)`, which unlike a read leaves an
    /// uninitialized typed property alone and never throws.
    RefAssign,
}

// the payloads are never read: holding the reference itself is the point,
// so the kept value survives until the operation finishes
#[allow(dead_code)]
pub(crate) enum Keep {
    Ref(Rc<ReferenceOwner>),
    Obj(ReadPin<ZObj>),
    ObjectSlots(Rc<ObjectOwner>),
    /// Used only while moving an existing keeper into ownership metadata.
    Vacant,
    Cell(Rc<CellOwner>),
    Boxed(Rc<TemporaryOwner>),
    /// An array whose element is addressed by a raw slot pointer. Error
    /// handlers may replace the owner variable while that pointer is live.
    Array(ArrayHandle),
    /// the slot just resolved belongs to this declared property: a following
    /// `[]` write must check whether the type allows an array
    /// (`handle_fetch_obj_flags`' FETCH_DIM_WRITE)
    Prop(PropInfoRef),
}

impl Keep {
    pub(crate) fn obj(o: ZObj) -> Keep {
        // Pinning the addressed container is not a PHP unset when released
        // (`$a->b->a = $a` in bug70805).
        Keep::Obj(o.into_read_pin())
    }
}

pub(crate) enum Loc {
    /// Writable location (references are followed before ordinary writes).
    Ptr(Slot),
    /// a temporary: writes have no lasting effect
    Temp(Zval),
    /// nothing to do (unset of missing container)
    Stop,
    /// exception thrown
    Err,
}

enum ArrayFetch {
    Found(Slot, Option<ArrayHandle>),
    Missing(Key),
    Full,
    Changed,
}

pub(crate) struct WLoc {
    pub loc: Loc,
    pub keep: Vec<Keep>,
}

impl WLoc {
    fn err() -> WLoc {
        WLoc {
            loc: Loc::Err,
            keep: Vec::new(),
        }
    }
}

/// Follow a reference, pinning its owner for the operation.
pub(crate) fn follow(vm: &Vm, p: impl Into<Slot>, keep: &mut Vec<Keep>) -> Slot {
    let p = p.into();
    let reference = {
        p.read(vm, |value| match value {
            Zval::Ref(reference) => Some(reference.clone()),
            _ => None,
        })
    };
    match reference {
        Some(reference) => reference_location(reference, keep),
        None => p,
    }
}

pub(crate) fn reference_location(reference: ZRef, keep: &mut Vec<Keep>) -> Slot {
    let owner = ReferenceOwner::read(reference);
    let slot = Slot::reference(&owner);
    keep.push(Keep::Ref(owner));
    slot
}

/// Promote a pin in place, retaining both its position and its PHP owner count.
fn bind_property_slot(slot: &mut Slot, keep: &mut [Keep]) {
    let Some(identity) = slot.pending_object() else {
        return;
    };
    for keeper in keep.iter_mut().rev() {
        match keeper {
            Keep::ObjectSlots(owner) if Slot::object_identity(owner) == identity => {
                slot.bind_property(owner);
                return;
            }
            Keep::Obj(pin) if Slot::object_identity(pin) == identity => {
                let Keep::Obj(pin) = std::mem::replace(keeper, Keep::Vacant) else {
                    unreachable!();
                };
                let owner = ObjectOwner::new(pin);
                slot.bind_property(&owner);
                *keeper = Keep::ObjectSlots(owner);
                return;
            }
            _ => {}
        }
    }
}

pub(crate) fn declared_location(object: &ZObj, index: usize, keep: &mut [Keep]) -> Slot {
    let mut slot = Slot::pending_declared(object, index);
    bind_property_slot(&mut slot, keep);
    slot
}

pub(crate) fn follow_declared(object: &ZObj, index: usize, keep: &mut Vec<Keep>) -> Slot {
    let reference = match &object.props.borrow()[index] {
        Zval::Ref(reference) => Some(reference.clone()),
        _ => None,
    };
    match reference {
        Some(reference) => reference_location(reference, keep),
        None => declared_location(object, index, keep),
    }
}

/// The caller has already performed lookup/insertion. Capture only the
/// logical PHP buffer/offset; no key or PHP value owner is cloned.
pub(crate) fn dynamic_location(object: &ZObj, position: usize, keep: &mut [Keep]) -> Slot {
    let bucket = object
        .dyn_props
        .borrow_mut()
        .as_mut()
        .expect("dynamic table")
        .bucket_token(position);
    let mut slot = Slot::pending_dynamic(object, bucket);
    bind_property_slot(&mut slot, keep);
    slot
}

pub(crate) fn follow_dynamic(object: &ZObj, position: usize, keep: &mut Vec<Keep>) -> Slot {
    let reference = {
        let properties = object.dyn_props.borrow();
        properties
            .as_ref()
            .unwrap()
            .query_entry_at(position, |_, value| match value {
                Zval::Ref(reference) => Some(reference.clone()),
                _ => None,
            })
            .flatten()
    };
    match reference {
        Some(reference) => reference_location(reference, keep),
        None => dynamic_location(object, position, keep),
    }
}

fn bind_property_location(location: &mut Loc, keep: &mut [Keep]) {
    if let Loc::Ptr(slot) = location {
        bind_property_slot(slot, keep);
    }
}

#[cfg(target_pointer_width = "64")]
const _: () = {
    assert!(size_of::<Keep>() == 16);
    assert!(size_of::<Slot>() == 32);
};

fn temporary_location(value: Zval, keep: &mut Vec<Keep>) -> Slot {
    let owner = TemporaryOwner::new(value);
    let slot = Slot::temporary(&owner);
    keep.push(Keep::Boxed(owner));
    slot
}

impl Vm<'_> {
    /// Pure array mutation; an escaping location retains only the original
    /// buffer identity/offset. The optional PHP pin keeps its native timing.
    fn fetch_array_slot(
        &mut self,
        slot: &Slot,
        key: Option<Key>,
        create: bool,
        pin: bool,
    ) -> ArrayFetch {
        {
            slot.array_update(self, |owner| {
                let array = ArrayHandle::make_mut(owner);
                let position = match key {
                    None => match array.push(Zval::Null) {
                        Some(position) => position,
                        None => return ArrayFetch::Full,
                    },
                    Some(key) if create => array.lookup_or_insert(key, Zval::Null).0,
                    Some(key) => match array.find_pos(&key) {
                        Some(pos) => pos,
                        None => return ArrayFetch::Missing(key),
                    },
                };
                let slot = Slot::Array(array.escaping_bucket_token(position));
                ArrayFetch::Found(slot, pin.then(|| owner.clone()))
            })
        }
        .unwrap_or(ArrayFetch::Changed)
    }

    fn array_fetch_location(
        &mut self,
        fetch: ArrayFetch,
        keep: &mut Vec<Keep>,
        follow_ref: bool,
    ) -> Loc {
        match fetch {
            ArrayFetch::Found(slot, owner) => {
                if let Some(owner) = owner {
                    keep.push(Keep::Array(owner));
                }
                Loc::Ptr(if follow_ref {
                    follow(self, slot, keep)
                } else {
                    slot
                })
            }
            ArrayFetch::Full => {
                self.plain_error(
                    "Cannot add element to the array as the next element is already occupied",
                );
                Loc::Err
            }
            ArrayFetch::Missing(_) => Loc::Stop,
            ArrayFetch::Changed => Loc::Err,
        }
    }

    pub(crate) fn variable_location(&mut self, fi: usize, name: &[u8]) -> Slot {
        let (owner, index) = self.var_owner(fi, name);
        match index {
            Some(index) => Slot::frame(self, owner, index as usize),
            None => {
                let symbols = self.frames[owner]
                    .cold_mut()
                    .sym
                    .get_or_insert_with(|| BoxArray::new(ZArray::new()));
                let (position, _) =
                    symbols.lookup_or_insert(Key::Str(ZStr::from_slice(name)), Zval::Undef);
                Slot::Array(symbols.escaping_bucket_token(position))
            }
        }
    }

    /// Resolve the frame's pending write path.
    pub(crate) fn resolve_path(&mut self, fi: usize, mode: FetchMode) -> WLoc {
        self.resolve_path_in(fi, mode, false)
    }

    /// `container_is_object` is set when this path is the object of
    /// ASSIGN_OBJ / UNSET_OBJ, so its last dim is `FETCH_DIM_OBJ`.
    fn resolve_path_in(&mut self, fi: usize, mode: FetchMode, container_is_object: bool) -> WLoc {
        let path = self.frames[fi].take_path();
        let mut keep: Vec<Keep> = Vec::new();
        let mut loc = match path.base {
            PathBase::None => return WLoc::err(),
            PathBase::Slot(i) => {
                let undef = self.frames[fi].slots[i as usize].is_undef();
                // `_get_zval_ptr_cv`: a plain write is silent; R/RW/UNSET warn
                if undef && !matches!(mode, FetchMode::W | FetchMode::Ref | FetchMode::RefAssign) {
                    let nvars = self.frames[fi]
                        .oa
                        .as_ref()
                        .map(|o| o.vars.len())
                        .unwrap_or(0);
                    if (i as usize) < nvars {
                        self.undefined_cv(fi, i);
                        if self.exception.is_some() {
                            return WLoc::err();
                        }
                    }
                }
                let p = Slot::frame(self, fi, i as usize);
                Loc::Ptr(follow(self, p, &mut keep))
            }
            PathBase::Value(v) => match v {
                Zval::Ref(r) => Loc::Ptr(reference_location(r, &mut keep)),
                v => {
                    let p = temporary_location(v, &mut keep);
                    Loc::Ptr(p)
                }
            },
            PathBase::This => match self.frames[fi].this.clone() {
                Some(t) => {
                    let p = temporary_location(Zval::Obj(t), &mut keep);
                    Loc::Ptr(p)
                }
                None => {
                    self.plain_error("Using $this when not in object context");
                    return WLoc::err();
                }
            },
            PathBase::Static(cell, info) => {
                let v = cell.borrow().clone().deref();
                let scope = self.scope_of(fi);
                if self.static_indirect_forbidden(
                    &info,
                    scope.as_ref(),
                    &v,
                    mode == FetchMode::Unset,
                ) {
                    return WLoc::err();
                }
                let owner = CellOwner::new(cell);
                let p = Slot::cell(&owner);
                keep.push(Keep::Cell(owner));
                if info.ty.is_some() {
                    keep.push(Keep::Prop(info));
                }
                Loc::Ptr(follow(self, p, &mut keep))
            }
            PathBase::VarVar(name) => {
                if name.as_bytes() == b"this" {
                    self.plain_error("Cannot re-assign $this");
                    return WLoc::err();
                }
                let p = self.variable_location(fi, &name);
                if p.read(self, Zval::is_undef)
                    && !matches!(mode, FetchMode::W | FetchMode::Ref | FetchMode::RefAssign)
                {
                    self.warn(format!("Undefined variable ${}", name.to_string_lossy()));
                    if self.exception.is_some() {
                        return WLoc::err();
                    }
                }
                Loc::Ptr(follow(self, p, &mut keep))
            }
            PathBase::Global(name) => {
                let p = self.variable_location(0, &name);
                if p.read(self, Zval::is_undef) && matches!(mode, FetchMode::Rw | FetchMode::IncDec)
                {
                    self.warn(format!(
                        "Undefined global variable ${}",
                        name.to_string_lossy()
                    ));
                    if self.exception.is_some() {
                        return WLoc::err();
                    }
                    drop(p.replace(self, Zval::Null));
                }
                Loc::Ptr(follow(self, p, &mut keep))
            }
        };
        let mut segs = path.segs.into_iter();
        while let Some(seg) = segs.next() {
            let last = segs.as_slice().is_empty();
            // `FETCH_DIM_OBJ`: a dim whose result is fetched as a property
            let as_object = matches!(segs.as_slice().first(), Some(Seg::Obj(_)))
                || (last && container_is_object);
            // PHP frees an IS_VAR temporary as soon as the next fetch consumed
            // it (FREE_OP1), not at the end of the whole chain. The difference
            // is visible in SimpleXML's object handles: a view kept alive until
            // the end of the path gives back its store slot in the opposite
            // order. `Loc::Temp` is the only value here that the next step can
            // stop needing, and a `Ptr` result may point inside it.
            let was_temp = matches!(loc, Loc::Temp(_));
            let mark = keep.len();
            loc = match seg {
                Seg::Dim(k) => self.step_dim(loc, k, mode, &mut keep, last, as_object),
                Seg::DimCv(i) => {
                    let k = self.rd(fi, Operand::Cv(i));
                    if self.exception.is_some() {
                        Loc::Err
                    } else {
                        self.step_dim(loc, Some(k), mode, &mut keep, last, as_object)
                    }
                }
                Seg::Obj(name) => self.step_obj(fi, loc, name, mode, &mut keep),
            };
            if was_temp && !matches!(loc, Loc::Ptr(_)) {
                drop(keep.drain(mark..).collect::<Vec<_>>());
            }
            match loc {
                Loc::Err | Loc::Stop => break,
                _ => {}
            }
        }
        WLoc { loc, keep }
    }

    /// `wrong_string_offset_error`: `FETCH_DIM_OBJ` vs `FETCH_DIM_DIM`.
    fn string_offset_container_error(&mut self, as_object: bool) {
        self.plain_error(if as_object {
            "Cannot use string offset as an object"
        } else {
            "Cannot use string offset as an array"
        });
    }

    /// `check_string_offset` for `BP_VAR_UNSET`. `true` means the key is a
    /// legal offset, so the caller still throws the nested-fetch error. An
    /// illegal key has already thrown "Cannot unset string offsets".
    fn unset_string_key_continues(&mut self, k: Option<&Zval>) -> bool {
        let Some(k) = k else {
            self.plain_error("[] operator not supported for strings");
            return false;
        };
        match k.deref() {
            Zval::Long(_) => true,
            Zval::Str(st) => {
                if let Some(info) = super::ops::is_numeric_str(&st, true)
                    && matches!(info.num, super::ops::Num::Long(_))
                {
                    // trailing data is not warned under BP_VAR_UNSET
                    true
                } else {
                    self.plain_error("Cannot unset string offsets");
                    false
                }
            }
            Zval::Double(_) | Zval::Null | Zval::Bool(_) | Zval::Undef => {
                self.warn("String offset cast occurred");
                true
            }
            _ => {
                self.plain_error("Cannot unset string offsets");
                false
            }
        }
    }

    fn step_dim(
        &mut self,
        loc: Loc,
        k: Option<Zval>,
        mode: FetchMode,
        keep: &mut Vec<Keep>,
        _last: bool,
        as_object: bool,
    ) -> Loc {
        let p = match loc {
            Loc::Ptr(p) => p,
            Loc::Temp(v) => temporary_location(v, keep),
            other => return other,
        };
        // `ZVAL_DEREF(container)`: a temporary reference (a `&get` hook's
        // return, a magic `__get`) is written through to its target
        let mut typed_ref: Option<PropInfoRef> = None;
        for k in keep.iter().rev() {
            if let Keep::Ref(r) = k
                && p.points_to_reference(r)
                && r.has_sources()
            {
                typed_ref = r.0.sources.borrow().first().cloned();
                break;
            }
        }
        // a plain (non-reference) property slot: the promoted value must be
        // allowed by the declared type
        let plain_prop: Option<PropInfoRef> = match keep.last() {
            Some(Keep::Prop(info)) if typed_ref.is_none() => {
                let null_like = matches!(p.kind(self), Kind::Null | Kind::False);
                null_like.then(|| info.clone())
            }
            _ => None,
        };
        if let Some(info) = &plain_prop
            && info.ty.as_ref().is_some_and(|t| {
                t.mask & (crate::types::mask::ARRAY | crate::types::mask::MIXED) == 0
            })
        {
            crate::vm::typecheck::auto_init_array_error(self, info);
            return Loc::Err;
        }
        let p = if p.read(self, Zval::is_ref) {
            follow(self, p, keep)
        } else {
            p
        };
        match p.kind(self) {
            Kind::Null => {
                if mode == FetchMode::Unset {
                    return Loc::Stop;
                }
                if let Some(info) = &typed_ref {
                    crate::vm::typecheck::auto_init_array_in_ref_error(self, info);
                    return Loc::Err;
                }
                drop(p.replace(self, Zval::new_arr()));
            }
            Kind::False => {
                self.deprecated("Automatic conversion of false to array is deprecated");
                if mode == FetchMode::Unset {
                    return Loc::Stop;
                }
                drop(p.replace(self, Zval::new_arr()));
            }
            _ => {}
        }
        match p.kind(self) {
            Kind::Retired => Loc::Stop,
            Kind::Array => {
                // SEPARATE_ARRAY precedes the offset conversion; a write
                // fetch keeps it referenced across the warning so a handler
                // that separates the array abandons the write
                // (slow_index_convert_w's != 1 check)
                let write_fetch = !matches!(mode, FetchMode::Unset | FetchMode::RwQuiet);
                if write_fetch {
                    p.array_update(self, |a| {
                        ArrayHandle::make_mut(a);
                    });
                }
                let slow = write_fetch
                    && k.as_ref().is_some_and(|k| {
                        matches!(
                            k.deref(),
                            Zval::Double(_) | Zval::Null | Zval::Undef | Zval::Resource(_)
                        )
                    });
                let guard = if slow {
                    p.array_read(self, ArrayHandle::clone)
                } else {
                    None
                };
                let key = match &k {
                    Some(k) => match self.dim_to_key(
                        k,
                        if mode == FetchMode::Unset {
                            DimCtx::Unset
                        } else {
                            DimCtx::Write
                        },
                    ) {
                        Some(k) => Some(k),
                        None => return Loc::Err,
                    },
                    None => None,
                };
                if let Some(g) = guard
                    && p.array_read(self, |a| {
                        ArrayHandle::ptr_eq(a, &g) && ArrayHandle::strong_count(a) == 2
                    }) != Some(true)
                {
                    return Loc::Stop;
                }
                let fetch = self.fetch_array_slot(&p, key, false, true);
                match fetch {
                    ArrayFetch::Missing(key) => match mode {
                        FetchMode::Unset => Loc::Stop,
                        FetchMode::Rw | FetchMode::IncDec => {
                            let Some(guard) = p.array_read(self, ArrayHandle::clone) else {
                                return Loc::Err;
                            };
                            self.undefined_key(&key);
                            if self.exception.is_some() {
                                return Loc::Err;
                            }
                            if p.array_read(self, |a| ArrayHandle::ptr_eq(&guard, a)) != Some(true)
                            {
                                return Loc::Err;
                            }
                            drop(guard);
                            let fetch = self.fetch_array_slot(&p, Some(key), true, true);
                            self.array_fetch_location(fetch, keep, false)
                        }
                        _ => {
                            if mode == FetchMode::RwQuiet {
                                self.undefined_key(&key);
                            }
                            let fetch = self.fetch_array_slot(&p, Some(key), true, true);
                            self.array_fetch_location(fetch, keep, false)
                        }
                    },
                    found => self.array_fetch_location(found, keep, true),
                }
            }
            Kind::String => {
                // `check_string_offset`: a numeric prefix warns about the
                // trailing data and then fails as a write target; an unset
                // says "Cannot unset string offsets"; anything else is the
                // "[] operator not supported" error for a read-write fetch and
                // "Cannot use string offset as an array" otherwise
                if mode == FetchMode::Unset {
                    // `check_string_offset` then `wrong_string_offset`.
                    // An illegal key throws "Cannot unset string offsets" and
                    // that exception suppresses the follow-up. A numeric key is
                    // a nested fetch, so the error is about using the offset
                    // as an array.
                    if self.unset_string_key_continues(k.as_ref()) {
                        self.string_offset_container_error(as_object);
                    }
                    return Loc::Err;
                }
                // `fetch_dimension_address` on a string appends nothing,
                // and any other offset is not an array. The offset conversion
                // runs first: its warning or TypeError precedes the error.
                if let Some(k) = &k {
                    let _ = self.string_offset(k, false, true);
                }
                if k.is_none() {
                    self.plain_error("[] operator not supported for strings");
                } else if self.exception.is_none() {
                    // wrong_string_offset_error returns early on a
                    // pending exception (execute.c:1760).
                    if mode == FetchMode::IncDec {
                        self.plain_error("Cannot increment/decrement string offsets");
                    } else if matches!(mode, FetchMode::Ref | FetchMode::RefAssign) {
                        // FETCH_DIM_REF / FETCH_LIST_W
                        self.plain_error("Cannot create references to/from string offsets");
                    } else {
                        self.string_offset_container_error(as_object);
                    }
                }
                Loc::Err
            }
            Kind::Object => {
                let o = p.object(self).expect("object kind");
                keep.push(Keep::obj(o.clone()));
                // a handler that hands back the slot itself (WeakMap's
                // ZVAL_MAKE_REF + immediate ZVAL_UNREF) is addressed directly.
                // A BP_VAR_UNSET fetch must not create a missing element, and
                // an SPL array's INCDEC goes through read_dimension(), which
                // warns about a missing key — both take the read path.
                if mode != FetchMode::Unset
                    && !(mode == FetchMode::IncDec && crate::builtins::spl_array::is_spl_array(&o))
                    && let Some(p) = crate::builtins::classes::dim_ref_slot(self, &o, k.as_ref())
                {
                    return Loc::Ptr(p.into());
                }
                let d = k;
                let r = self.array_access_get_w(&o, d.as_ref(), mode);
                match r {
                    Zval::Undef => Loc::Err,
                    Zval::Ref(r) => Loc::Ptr(reference_location(r, keep)),
                    v => Loc::Temp(v),
                }
            }
            _ => {
                if mode == FetchMode::Unset {
                    self.plain_error("Cannot unset offset in a non-array variable");
                } else {
                    self.plain_error("Cannot use a scalar value as an array");
                }
                Loc::Err
            }
        }
    }

    fn step_obj(
        &mut self,
        fi: usize,
        loc: Loc,
        name: Zval,
        mode: FetchMode,
        keep: &mut Vec<Keep>,
    ) -> Loc {
        let v = match &loc {
            Loc::Ptr(p) => p.snapshot(self),
            Loc::Temp(v) => v.clone(),
            _ => return loc,
        };
        let Some(name) = self.to_zstr(&name) else {
            return Loc::Err;
        };
        match v {
            Zval::Obj(o) => {
                // `fetch_dimension_address` on a hooked property: a
                // read-only fetch only produces a temporary that has no
                // lasting effect, everything else goes to read_property.
                // The keep clone waits until after the fetch: a deprecation
                // handler must be able to drop the last user reference.
                let read_only = matches!(mode, FetchMode::RwQuiet);
                let mut r = self.property_location(fi, &o, &name, mode, keep);
                keep.push(Keep::obj(o.clone()));
                bind_property_location(&mut r, keep);
                let out = if read_only {
                    match r {
                        Loc::Stop | Loc::Err => r,
                        Loc::Ptr(p) => Loc::Temp(p.snapshot(self)),
                        t => t,
                    }
                } else {
                    r
                };
                // `v` was a clone of the container CV. PHP does not incref it.
                o.drop_borrow();
                out
            }
            Zval::Ref(r) => {
                let v = r.get();
                self.step_obj(fi, Loc::Temp(v), Zval::Str(name), mode, keep)
            }
            other => {
                if mode == FetchMode::Unset {
                    return Loc::Stop;
                }
                if matches!(loc, Loc::Ptr(_)) && matches!(other, Zval::Str(_)) && false {
                    self.plain_error("Cannot use string offset as an object");
                    return Loc::Err;
                }
                let t = match &other {
                    Zval::Undef | Zval::Null => "null".to_string(),
                    v => v.value_name(),
                };
                self.plain_error(format!(
                    "Attempt to modify property \"{}\" on {t}",
                    name.to_string_lossy()
                ));
                Loc::Err
            }
        }
    }

    /// Resolve a container operand (CV/TMP/Path) for a dim/obj write op.
    pub(crate) fn container(&mut self, fi: usize, o: Operand, mode: FetchMode) -> WLoc {
        let mut keep = Vec::new();
        match o {
            Operand::Cv(i) => {
                // a read-write fetch (a compound assign) warns about an
                // undefined container; a plain write creates it silently
                if matches!(mode, FetchMode::Rw | FetchMode::RwQuiet)
                    && self.frames[fi].slots[i as usize].is_undef()
                {
                    self.undefined_cv(fi, i);
                }
                let p = Slot::frame(self, fi, i as usize);
                WLoc {
                    loc: Loc::Ptr(follow(self, p, &mut keep)),
                    keep,
                }
            }
            Operand::Tmp(i) => {
                let v = std::mem::take(&mut self.frames[fi].slots[i as usize]);
                match v {
                    Zval::Ref(r) => {
                        let p = reference_location(r, &mut keep);
                        WLoc {
                            loc: Loc::Ptr(p),
                            keep,
                        }
                    }
                    v => {
                        let p = temporary_location(v, &mut keep);
                        WLoc {
                            loc: Loc::Ptr(p),
                            keep,
                        }
                    }
                }
            }
            Operand::Path => self.resolve_path(fi, mode),
            Operand::Unused => match self.frames[fi].this.clone() {
                Some(t) => {
                    let p = temporary_location(Zval::Obj(t), &mut keep);
                    WLoc {
                        loc: Loc::Ptr(p),
                        keep,
                    }
                }
                None => {
                    self.plain_error("Using $this when not in object context");
                    WLoc::err()
                }
            },
            Operand::Const(i) => {
                let v = self.lit(fi, i);
                WLoc {
                    loc: Loc::Temp(v),
                    keep,
                }
            }
        }
    }

    /// The object a property op targets.
    fn obj_container(&mut self, fi: usize, o: Operand, mode: FetchMode) -> Option<Zval> {
        match o {
            Operand::Unused => self.this_or_error(fi).map(Zval::Obj),
            Operand::Path => {
                let w = self.resolve_path_in(fi, mode, true);
                match w.loc {
                    Loc::Ptr(p) => Some(p.deref_value(self)),
                    Loc::Temp(v) => Some(v.deref()),
                    _ => None,
                }
            }
            Operand::Cv(i) => Some(match &self.frames[fi].slots[i as usize] {
                Zval::Undef => {
                    // `_get_zval_ptr_cv`: BP_VAR_W makes the CV null silently,
                    // only R/RW/UNSET report it as undefined
                    if !matches!(mode, FetchMode::W | FetchMode::Ref | FetchMode::RefAssign) {
                        self.undefined_cv(fi, i);
                    }
                    Zval::Null
                }
                v => v.deref(),
            }),
            o => Some(self.rd(fi, o)),
        }
    }

    // ---- ASSIGN family -------------------------------------------------------------------------

    pub(crate) fn op_assign(&mut self, fi: usize, op: &Op) {
        let v = self.rd(fi, op.op2);
        if self.exception.is_some() {
            return;
        }
        let r = match op.op1 {
            Operand::Cv(i) => {
                let slot = Slot::frame(self, fi, i as usize);
                self.assign_to_slot(slot, v)
            }
            Operand::Path => {
                let w = self.resolve_path(fi, FetchMode::W);
                match w.loc {
                    Loc::Ptr(p) => self.assign_to_slot(p, v),
                    Loc::Temp(_) => v,
                    _ => return,
                }
            }
            _ => v,
        };
        if self.exception.is_none() {
            self.set(fi, op.result, r);
        }
    }

    pub(crate) fn op_assign_op(&mut self, fi: usize, op: &Op) {
        let v = self.rd(fi, op.op2);
        let code = opcode_from_ext(op.ext);
        if code == Opcode::Concat
            && op.result.is_unused()
            && let Operand::Cv(i) = op.op1
            && let Zval::Str(suffix) = &v
            && let Zval::Str(current) = &mut self.frames[fi].slots[i as usize]
        {
            current.append(suffix);
            return;
        }
        let (p, _keep) = match op.op1 {
            Operand::Cv(i) => {
                let mut keep = Vec::new();
                let p = Slot::frame(self, fi, i as usize);
                if p.read(self, Zval::is_undef) {
                    self.undefined_cv(fi, i);
                    drop(p.replace(self, Zval::Null));
                }
                (follow(self, p, &mut keep), keep)
            }
            Operand::Path => {
                let w = self.resolve_path(fi, FetchMode::Rw);
                match w.loc {
                    Loc::Ptr(p) => (p, w.keep),
                    Loc::Temp(t) => {
                        let r = self.binary_op(code, &t, &v);
                        self.set(fi, op.result, r);
                        return;
                    }
                    _ => return,
                }
            }
            _ => return,
        };
        let r = self.compound_assign_slot(p, code, v, &_keep);
        if let Some(r) = r {
            self.set(fi, op.result, r);
        }
    }

    /// `$slot op= v` in place.
    pub(crate) fn compound_assign_slot(
        &mut self,
        p: impl Into<Slot>,
        code: Opcode,
        v: Zval,
        keep: &[Keep],
    ) -> Option<Zval> {
        let p = p.into();
        let typed_ref = keep.iter().rev().find_map(|k| {
            if let Keep::Ref(r) = k {
                if p.points_to_reference(r) && r.has_sources() {
                    // Copying a read pin creates an ordinary owning handle.
                    Some(r.owning_clone())
                } else {
                    None
                }
            } else {
                None
            }
        });
        if typed_ref.is_none() {
            // fast path: string append. Snapshot the left string before the
            // right side is converted: that conversion's error handler may
            // replace the slot (bug #81705), and the append still uses the
            // string that was there when the operation started.
            if code == Opcode::Concat && p.kind(self) == Kind::String {
                if let Zval::Str(suffix) = &v {
                    if let Some(value) = {
                        p.update(self, |value| {
                            if let Zval::Str(current) = value {
                                current.append(suffix);
                                Some(value.clone())
                            } else {
                                None
                            }
                        })
                    }
                    .flatten()
                    {
                        return Some(value);
                    }
                } else {
                    let mut left = Some(p.string(self).expect("string kind"));
                    let right = self.to_zstr(&v)?;
                    if let Some(value) = {
                        p.update(self, |value| {
                            if let Zval::Str(current) = value
                                && ZStr::ptr_eq(current, left.as_ref().unwrap())
                            {
                                drop(left.take());
                                current.append(&right);
                                Some(value.clone())
                            } else {
                                None
                            }
                        })
                    }
                    .flatten()
                    {
                        return Some(value);
                    }
                    let left = left.unwrap();
                    let mut bytes = left.as_bytes().to_vec();
                    bytes.extend_from_slice(&right);
                    let string = if left.is_valid_utf8() && right.is_valid_utf8() {
                        ZStr::new_valid_utf8(bytes)
                    } else {
                        ZStr::new(bytes)
                    };
                    return Some(self.assign_to_slot(p, Zval::Str(string)));
                }
            }
        }
        let cur = p.snapshot(self);
        let r = self.binary_op(code, &cur, &v);
        if self.exception.is_some() {
            return None;
        }
        if let Some(ref_obj) = typed_ref {
            let res = self.assign_to_typed_ref(&ref_obj, r);
            if self.exception.is_some() {
                return None;
            }
            Some(res)
        } else {
            Some(self.assign_to_slot(p, r))
        }
    }

    pub(crate) fn op_assign_ref(&mut self, fi: usize, op: &Op) {
        let mut by_value = false;
        // source reference (`GET_OP2_ZVAL_PTR_PTR(BP_VAR_W)`). A call result is
        // a VAR: only a by-ref return reaches here as a reference
        let plain: Option<Zval> = match op.op2 {
            Operand::Cv(i) => Some(Zval::Ref(super::make_ref(
                &mut self.frames[fi].slots[i as usize],
            ))),
            o => match self.rd_raw(fi, o) {
                Zval::Ref(r) => Some(Zval::Ref(r)),
                // ASSIGN_REF's RETURNS_FUNCTION case: the notice
                // comes from wrong_assign_to_variable_reference, which
                // runs only once the LHS resolved, so an LHS error wins
                v if op.ext & 1 != 0 => {
                    by_value = true;
                    Some(v)
                }
                v => Some(Zval::Ref(ZRef::new(v))),
            },
        };
        let Some(src) = plain else { return };
        // a plain source (by-value call result) assigns through the target
        let r: Option<ZRef> = match &src {
            Zval::Ref(r) => Some(r.clone()),
            _ => None,
        };
        let Some(r) = r else {
            match op.op1 {
                Operand::Cv(i) => {
                    if by_value {
                        self.notice("Only variables should be assigned by reference");
                        if self.exception.is_some() {
                            return;
                        }
                    }
                    let slot = Slot::frame(self, fi, i as usize);
                    self.assign_to_slot(slot, src.clone());
                }
                Operand::Path => {
                    let w = self.resolve_path(fi, FetchMode::W);
                    match w.loc {
                        Loc::Ptr(p) => {
                            if by_value {
                                self.notice("Only variables should be assigned by reference");
                                if self.exception.is_some() {
                                    return;
                                }
                            }
                            self.assign_to_slot(p, src.clone());
                        }
                        Loc::Err => return,
                        // the fetch was not a real slot (`execute.c:3678`)
                        _ => {
                            self.plain_error("Cannot assign by reference to overloaded object");
                            return;
                        }
                    }
                }
                _ => {}
            }
            self.set(fi, op.result, src);
            return;
        };
        match op.op1 {
            Operand::Cv(i) => {
                if by_value {
                    self.notice("Only variables should be assigned by reference");
                    if self.exception.is_some() {
                        return;
                    }
                }
                let old =
                    std::mem::replace(&mut self.frames[fi].slots[i as usize], Zval::Ref(r.clone()));
                drop(old);
            }
            Operand::Path => {
                self.ref_prop = None;
                let w = self.resolve_path_for_ref_target(fi, FetchMode::RefAssign);
                if let Some(info) = self.ref_prop.clone()
                    && !self.check_typed_ref_target(fi, &info, &r)
                {
                    return;
                }
                match w.loc {
                    Loc::Ptr(p) => {
                        if by_value {
                            self.notice("Only variables should be assigned by reference");
                            if self.exception.is_some() {
                                return;
                            }
                        }
                        let old = p.replace(self, Zval::Ref(r.clone()));
                        if let Some(info) = &self.ref_prop {
                            let old = old.into_value();
                            if let Zval::Ref(previous) = &old
                                && !ZRef::ptr_eq(previous, &r)
                            {
                                crate::object::release_property_source(previous, info);
                            }
                        } else {
                            drop(old);
                        }
                        if let Some(info) = &self.ref_prop
                            && !r
                                .0
                                .sources
                                .borrow()
                                .iter()
                                .any(|s| PropInfoRef::ptr_eq(s, info))
                        {
                            r.0.sources.borrow_mut().push(info.clone());
                        }
                    }
                    _ => {
                        if self.exception.is_some() {
                            return;
                        }
                        // ASSIGN_REF: the fetch left a NULL (not an
                        // indirect) in a VAR operand
                        if matches!(w.loc, Loc::Err) {
                            self.plain_error(
                                "Cannot assign by reference to an array dimension of an object",
                            );
                            return;
                        }
                        self.plain_error("Cannot assign by reference to overloaded object");
                        return;
                    }
                }
            }
            _ => {}
        }
        // The source and an unused result are extra handles around the
        // reference the slot already owns. Dropping them the ordinary way
        // would root the cycle at creation (`gc_023`); PHP roots it on unset.
        if matches!(op.result, Operand::Unused) {
            r.drop_borrow();
        } else {
            self.set(fi, op.result, Zval::Ref(r));
        }
        if op.ext & 1 == 0
            && let Zval::Ref(sr) = src
        {
            sr.drop_borrow();
        }
    }

    /// Like resolve_path(W) but the final location's own Ref is not followed
    /// (the reference itself is replaced).
    fn resolve_path_for_ref_target(&mut self, fi: usize, mode: FetchMode) -> WLoc {
        // split off the last segment so we can address the slot itself
        let mut path = self.frames[fi].take_path();
        let last = path.segs.pop();
        match last {
            None => {
                // the base variable itself
                match path.base {
                    PathBase::Slot(i) => {
                        let p = Slot::frame(self, fi, i as usize);
                        WLoc {
                            loc: Loc::Ptr(p),
                            keep: Vec::new(),
                        }
                    }
                    PathBase::VarVar(name) => {
                        if name.as_bytes() == b"this" {
                            self.plain_error("Cannot re-assign $this");
                            return WLoc::err();
                        }
                        let p = self.variable_location(fi, &name);
                        WLoc {
                            loc: Loc::Ptr(p),
                            keep: Vec::new(),
                        }
                    }
                    PathBase::Global(name) => {
                        let p = self.variable_location(0, &name);
                        WLoc {
                            loc: Loc::Ptr(p),
                            keep: Vec::new(),
                        }
                    }
                    PathBase::Static(cell, info) => {
                        let v = cell.borrow().clone().deref();
                        let scope = self.scope_of(fi);
                        if self.static_indirect_forbidden(
                            &info,
                            scope.as_ref(),
                            &v,
                            mode == FetchMode::Unset,
                        ) {
                            return WLoc::err();
                        }
                        let owner = CellOwner::new(cell);
                        let p = Slot::cell(&owner);
                        // `fetch_reference`: the ref keeps the typed
                        // property as a source so writes are checked
                        self.ref_prop = Some(info);
                        WLoc {
                            loc: Loc::Ptr(p),
                            keep: vec![Keep::Cell(owner)],
                        }
                    }
                    other => {
                        self.frames[fi].cold_mut().path.base = other;
                        self.resolve_path(fi, FetchMode::W)
                    }
                }
            }
            Some(seg) => {
                self.frames[fi].cold_mut().path = path;
                // the popped segment is the write; a property means the
                // prefix was fetched as an object (`FETCH_DIM_OBJ`)
                let as_obj = matches!(seg, Seg::Obj(_));
                let mut w = self.resolve_path_in(fi, FetchMode::W, as_obj);
                let loc = std::mem::replace(&mut w.loc, Loc::Stop);
                let loc = match seg {
                    Seg::Dim(k) => {
                        let l = self.step_dim_noref(loc, k, &mut w.keep);
                        // an ArrayAccess offsetGet leaves a plain temporary,
                        // and ASSIGN_REF's VAR operand is not an indirect
                        if mode == FetchMode::RefAssign
                            && matches!(l, Loc::Temp(_))
                            && self.exception.is_none()
                        {
                            self.plain_error(
                                "Cannot assign by reference to an array dimension of an object",
                            );
                            Loc::Err
                        } else {
                            l
                        }
                    }
                    Seg::DimCv(i) => {
                        let k = self.rd(fi, Operand::Cv(i));
                        if self.exception.is_some() {
                            Loc::Err
                        } else {
                            let l = self.step_dim_noref(loc, Some(k), &mut w.keep);
                            if mode == FetchMode::RefAssign
                                && matches!(l, Loc::Temp(_))
                                && self.exception.is_none()
                            {
                                self.plain_error(
                                    "Cannot assign by reference to an array dimension of an object",
                                );
                                Loc::Err
                            } else {
                                l
                            }
                        }
                    }
                    Seg::Obj(name) => {
                        // an `$a->p =& $r` target holds the property in the
                        // path alone, so property_slot_for_ref's refusal never
                        // runs; the assign stores into a value, not a slot
                        let loc2 = self.step_obj_ref_target(fi, loc, &name, mode, &mut w.keep);
                        if mode == FetchMode::RefAssign
                            && self.exception.is_none()
                            && !matches!(loc2, Loc::Ptr(_) | Loc::Err)
                        {
                            self.plain_error("Cannot assign by reference to overloaded object");
                            Loc::Err
                        } else {
                            loc2
                        }
                    }
                };
                w.loc = loc;
                w
            }
        }
    }

    fn step_dim_noref(&mut self, loc: Loc, k: Option<Zval>, keep: &mut Vec<Keep>) -> Loc {
        let p = match loc {
            Loc::Ptr(p) => p,
            // a magic `__get` yields a temporary (often a reference to the
            // real array). The dimension is taken on that value, not on the
            // temporary as a whole (`$retval =& $this->settings[$property]`).
            Loc::Temp(v) => temporary_location(v, keep),
            other => return other,
        };
        let p = if p.read(self, Zval::is_ref) {
            follow(self, p, keep)
        } else {
            p
        };
        match p.kind(self) {
            Kind::Null => {
                drop(p.replace(self, Zval::new_arr()));
            }
            Kind::False => {
                self.deprecated("Automatic conversion of false to array is deprecated");
                drop(p.replace(self, Zval::new_arr()));
            }
            _ => {}
        }
        match p.kind(self) {
            Kind::Retired => Loc::Stop,
            Kind::Array => {
                let key = match &k {
                    Some(k) => match self.dim_to_key(k, DimCtx::Write) {
                        Some(k) => Some(k),
                        None => return Loc::Err,
                    },
                    None => None,
                };
                let fetch = self.fetch_array_slot(&p, key, true, false);
                self.array_fetch_location(fetch, keep, false)
            }
            Kind::Object => {
                let o = p.object(self).expect("object kind");
                keep.push(Keep::obj(o.clone()));
                if let Some(p) = crate::builtins::classes::dim_ref_slot(self, &o, k.as_ref()) {
                    return Loc::Ptr(p.into());
                }
                // fetch_dimension_address: read_dimension sees the NULL
                // offset of `&$a[]`, and a non-reference result only warns
                match self.array_access_get_w(&o, k.as_ref(), FetchMode::Ref) {
                    Zval::Undef => Loc::Err,
                    Zval::Ref(r) => Loc::Ptr(reference_location(r, keep)),
                    v => Loc::Temp(v),
                }
            }
            Kind::String => {
                // `fetch_dimension_address`: the offset is checked before
                // the reference error, so an illegal offset warns first
                if let Some(k) = &k {
                    let _ = self.string_offset(k, false, true);
                    if self.exception.is_none() {
                        self.plain_error("Cannot create references to/from string offsets");
                    }
                } else {
                    self.plain_error("[] operator not supported for strings");
                }
                Loc::Err
            }
            _ => {
                self.plain_error("Cannot use a scalar value as an array");
                Loc::Err
            }
        }
    }

    fn step_obj_ref_target(
        &mut self,
        fi: usize,
        loc: Loc,
        name: &Zval,
        mode: FetchMode,
        keep: &mut Vec<Keep>,
    ) -> Loc {
        let v = match &loc {
            Loc::Ptr(p) => p.deref_value(self),
            Loc::Temp(v) => v.clone(),
            _ => return loc,
        };
        let Some(name) = self.to_zstr(name) else {
            return Loc::Err;
        };
        match v {
            Zval::Obj(o) => {
                #[cfg(not(target_os = "wasi"))]
                if mode == FetchMode::Ref
                    && let Some(value) = crate::builtins::ffi::property_lvalue(self, &o, &name)
                {
                    return if self.exception.is_some() {
                        Loc::Err
                    } else {
                        Loc::Temp(value)
                    };
                }
                // Hold the extra keep until the fetch returns. A deprecation
                // handler has to be able to drop the last user reference
                // (`dynamic_prop_deprecation_002`).
                let (mut loc, info) = self.property_slot_for_ref(fi, &o, &name, mode, keep);
                keep.push(Keep::obj(o.clone()));
                bind_property_location(&mut loc, keep);
                if mode == FetchMode::RefAssign || mode == FetchMode::Ref {
                    self.ref_prop.clone_from(&info);
                }
                // FETCH_REF binds the property to the reference
                if mode == FetchMode::Ref
                    && let (Loc::Ptr(p), Some(info)) = (&loc, info)
                {
                    let r = p.make_ref(self);
                    if !r
                        .0
                        .sources
                        .borrow()
                        .iter()
                        .any(|s| PropInfoRef::ptr_eq(s, &info))
                    {
                        r.0.sources.borrow_mut().push(info.clone());
                    }
                }
                o.drop_borrow();
                loc
            }
            other => {
                let t = match &other {
                    Zval::Undef | Zval::Null => "null".to_string(),
                    v => v.value_name(),
                };
                self.plain_error(format!(
                    "Attempt to modify property \"{}\" on {t}",
                    name.to_string_lossy()
                ));
                Loc::Err
            }
        }
    }

    /// Make the location of the pending path a reference.
    pub(crate) fn path_make_ref(&mut self, fi: usize) -> Option<ZRef> {
        self.ref_prop = None;
        let w = self.resolve_path_for_ref_target(fi, FetchMode::Ref);
        let info = self.ref_prop.take();
        match w.loc {
            Loc::Ptr(p) => {
                if let Some(info) = &info
                    && let Some(t) = &info.ty
                    && p.read(self, Zval::is_undef)
                    && !t.allows_null()
                {
                    // `FETCH_REF` refuses an uninitialized non-nullable
                    // typed static
                    self.plain_error(format!(
                        "Cannot access uninitialized non-nullable property {}::${} by reference",
                        crate::class::class_by_id(info.ce).name.c_str(),
                        info.name.to_string_lossy()
                    ));
                    return None;
                }
                let r = p.make_ref(self);
                if let Some(info) = info
                    && info.ty.is_some()
                    && !r
                        .0
                        .sources
                        .borrow()
                        .iter()
                        .any(|s| PropInfoRef::ptr_eq(s, &info))
                {
                    r.0.sources.borrow_mut().push(info);
                }
                Some(r)
            }
            // a `&get` hook or a `&__get()` already produced the reference:
            // use it as-is, but a typed property it answers for still checks
            // the value (`verify_prop_assignable_by_ref_ex`, MAGIC_GET)
            Loc::Temp(Zval::Ref(r)) => {
                if let Some(info) = info
                    && let Some(t) = &info.ty
                    && !self.exception.is_some()
                {
                    let v = r.get().deref();
                    let strict = self.frame_strict(fi);
                    if r.has_sources() {
                        let decl = crate::class::class_by_id(info.ce);
                        let ctx = super::typecheck::TypeCtx {
                            scope: Some(decl),
                            called: None,
                            strict,
                            internal: None,
                            declared: None,
                        };
                        let held = r.0.sources.borrow().first().cloned();
                        let verdict = self.ref_assignable(&v, t, strict, &ctx);
                        if let Some(held) = held {
                            match verdict {
                                super::typecheck::RefAssign::Accept => {}
                                super::typecheck::RefAssign::Coerce => {
                                    self.ref_type_error_type(&held, &info, &v);
                                    return None;
                                }
                                super::typecheck::RefAssign::Reject => {
                                    self.ref_assign_type_error(&info, t, &v);
                                    return None;
                                }
                            }
                        }
                    } else if !self.type_accepts(
                        &v,
                        t,
                        &super::typecheck::TypeCtx {
                            scope: Some(crate::class::class_by_id(info.ce)),
                            called: None,
                            strict,
                            internal: None,
                            declared: None,
                        },
                    ) {
                        // the reference's value is coerced in place
                        match self.coerce_prop_value_strict(&info, t, v.clone(), strict) {
                            Some(nv) => {
                                r.set(nv);
                            }
                            None => {
                                if self.exception.is_none() {
                                    self.__get_type_inconsistency_error(&info, t, &v);
                                }
                                return None;
                            }
                        }
                    }
                    // no type source is added: `std_read_property` only
                    // verifies (and coerces) the MAGIC_GET value
                }
                Some(r)
            }
            Loc::Temp(v) => {
                // `verify_prop_assignable_by_ref_ex` (MAGIC_GET): a
                // `__get()`-supplied value bound to an unset typed property is
                // coerced to that property's type
                if let Some(info) = info
                    && let Some(t) = &info.ty
                    && !self.exception.is_some()
                    && let Some(nv) =
                        self.coerce_prop_value_strict(&info, t, v.clone(), self.frame_strict(fi))
                {
                    let r = ZRef::new(nv);
                    r.0.sources.borrow_mut().push(info);
                    return Some(r);
                }
                Some(ZRef::new(v))
            }
            Loc::Stop => Some(ZRef::new(Zval::Null)),
            Loc::Err => None,
        }
    }

    /// `ASSIGN_REF` to a typed property: verify the value against the
    /// property type (coercing weakly) before the reference is bound
    /// (`assign_to_typed_property_reference`).
    fn check_typed_ref_target(
        &mut self,
        fi: usize,
        info: &crate::class::PropInfoRef,
        r: &ZRef,
    ) -> bool {
        let Some(t) = &info.ty else { return true };
        let v = r.get().deref();
        let strict = self.frame_strict(fi);
        // `verify_prop_assignable_by_ref_ex`: a reference already held by
        // typed properties is checked, not coerced, against this one
        let held = r.0.sources.borrow().first().cloned();
        if let Some(held) = held {
            let decl = crate::class::class_by_id(info.ce);
            let ctx = super::typecheck::TypeCtx {
                scope: Some(decl),
                called: None,
                strict,
                internal: None,
                declared: None,
            };
            match self.ref_assignable(&v, t, strict, &ctx) {
                super::typecheck::RefAssign::Accept => {}
                // coercible in principle: only an actual conflicting coercion
                // names the holding property; a failed conversion does not
                super::typecheck::RefAssign::Coerce => {
                    if self.weak_ref_scalar(&v, t.mask).is_some() {
                        self.ref_type_error_type(&held, info, &v);
                    } else {
                        self.prop_assign_type_error(info, t, &v);
                    }
                    return false;
                }
                super::typecheck::RefAssign::Reject => {
                    self.prop_assign_type_error(info, t, &v);
                    return false;
                }
            }
            r.bind_property_source(info);
            return true;
        }
        match self.coerce_prop_value_strict(info, t, v, strict) {
            Some(nv) => {
                r.set(nv);
                r.bind_property_source(info);
                true
            }
            None => false,
        }
    }

    /// A `[]` write would promote `p` to an array: refuse when a typed
    /// property constrains it (`verify_ref_array_assignable` /
    /// `check_type_array_assignable`). Raises the TypeError and returns true.
    fn promotion_forbidden(&mut self, keep: &[Keep], p: &Slot) -> bool {
        let mut prop: Option<PropInfoRef> = None;
        for k in keep.iter().rev() {
            match k {
                Keep::Prop(info) => {
                    prop = Some(info.clone());
                    break;
                }
                Keep::Ref(r) if p.points_to_reference(r) && r.has_sources() => {
                    let sources = r.0.sources.borrow().clone();
                    for info in &sources {
                        if info.ty.as_ref().is_some_and(|t| {
                            t.mask & (crate::types::mask::ARRAY | crate::types::mask::MIXED) == 0
                        }) {
                            crate::vm::typecheck::auto_init_array_in_ref_error(self, info);
                            return true;
                        }
                    }
                    break;
                }
                _ => {}
            }
        }
        if let Some(info) = prop
            && info.ty.as_ref().is_some_and(|t| {
                t.mask & (crate::types::mask::ARRAY | crate::types::mask::MIXED) == 0
            })
        {
            crate::vm::typecheck::auto_init_array_error(self, &info);
            return true;
        }
        false
    }

    pub(crate) fn op_assign_dim(&mut self, fi: usize, op: &Op, ip: usize) {
        let data = self.frames[fi].oa.as_ref().unwrap().ops[ip + 1].op1;
        let compound = op.code == Opcode::AssignDimOp;
        let plain_write = !compound && op.result == Operand::Unused;
        // Defined integer CVs and literals have no fetch diagnostics or
        // temporary to consume. Read them after resolving a path that can
        // reenter PHP and change those CVs.
        let operands = |frame: &super::Frame| {
            let long = |operand| {
                match operand {
                    Operand::Cv(i) => frame.slots.get(i as usize),
                    Operand::Const(i) => frame.oa.as_ref()?.literals.get(i as usize),
                    _ => None,
                }
                .and_then(|value| match value {
                    Zval::Long(long) => Some(*long),
                    _ => None,
                })
            };
            Some((usize::try_from(long(op.op2)?).ok()?, long(data)?))
        };
        let overwrite = |target: &mut Zval, index, value| {
            if let Zval::Arr(owner) = target {
                ArrayHandle::get_mut(owner)
                    .is_some_and(|array| array.overwrite_packed_scalar(index, Zval::Long(value)))
            } else {
                false
            }
        };
        // The frame already owns a CV reference. A guarded scalar overwrite
        // cannot reenter PHP, so it can borrow the reference in place.
        let frame = &self.frames[fi];
        if plain_write
            && self.exception.is_none()
            && let Operand::Cv(i) = op.op1
            && let Some(Zval::Ref(reference)) = frame.slots.get(i as usize)
            && let Some((index, value)) = operands(frame)
            && overwrite(&mut reference.borrow_mut(), index, value)
        {
            return;
        }
        // A direct array temporary has no escaping location. With defined
        // integer operands, keep its owner on the stack through separation
        // and the normal bucket assignment, including any reference write.
        if plain_write
            && self.exception.is_none()
            && let Operand::Tmp(i) = op.op1
            && matches!(frame.slots[i as usize], Zval::Arr(_))
            && let Some((index, value)) = operands(frame)
        {
            let Zval::Arr(mut owner) = std::mem::take(&mut self.frames[fi].slots[i as usize])
            else {
                unreachable!()
            };
            let array = ArrayHandle::make_mut(&mut owner);
            if array.overwrite_packed_scalar(index, Zval::Long(value)) {
                return;
            }
            let (position, _) = array.lookup_or_insert(Key::Int(index as i64), Zval::Null);
            self.assign_to_array_slot(array, position, Zval::Long(value));
            return;
        }
        // ASSIGN_DIM reads the container (op1) first and the offset
        // (op2) second, which is the order the undefined-variable warnings use
        let w = self.container(
            fi,
            op.op1,
            if compound {
                FetchMode::Rw
            } else {
                FetchMode::W
            },
        );
        if plain_write
            && self.exception.is_none()
            && let Loc::Ptr(slot) = &w.loc
            && matches!(
                slot,
                Slot::Reference(_)
                    | Slot::NativeReference(_)
                    | Slot::Declared { .. }
                    | Slot::NativeDeclared { .. }
            )
            && let Some((index, value)) = operands(&self.frames[fi])
            && slot.update(self, |target| overwrite(target, index, value)) == Some(true)
        {
            return;
        }
        let consume_tmp = |vm: &mut Self, operand: Operand| {
            if let Operand::Tmp(i) = operand {
                let _ = std::mem::take(&mut vm.frames[fi].slots[i as usize]);
            }
        };
        let read_op_data = |vm: &mut Self| match data {
            Operand::Cv(i) => match &vm.frames[fi].slots[i as usize] {
                Zval::Undef => {
                    vm.undefined_cv(fi, i);
                    Zval::Null
                }
                v => v.clone(),
            },
            d if !compound && matches!(d, Operand::Tmp(_)) => vm.rd_raw(fi, d),
            d => vm.rd(fi, d),
        };
        if !compound && let Loc::Ptr(p) = &w.loc {
            match p.kind(self) {
                Kind::Other => {
                    self.plain_error("Cannot use a scalar value as an array");
                    consume_tmp(self, op.op2);
                    consume_tmp(self, data);
                    return;
                }
                Kind::String if matches!(op.op2, Operand::Unused) => {
                    self.plain_error("[] operator not supported for strings");
                    consume_tmp(self, data);
                    return;
                }
                Kind::Null | Kind::False => {
                    if self.promotion_forbidden(&w.keep, p) {
                        consume_tmp(self, op.op2);
                        consume_tmp(self, data);
                        return;
                    }
                    let was_false = p.kind(self) == Kind::False;
                    let promoted = ArrayHandle::new(crate::array::ZArray::new());
                    drop(p.replace(self, Zval::Arr(ArrayHandle::clone(&promoted))));
                    if was_false {
                        self.deprecated("Automatic conversion of false to array is deprecated");
                        if self.exception.is_some() {
                            consume_tmp(self, op.op2);
                            consume_tmp(self, data);
                            return;
                        }
                        if ArrayHandle::strong_count(&promoted) == 1 {
                            consume_tmp(self, op.op2);
                            consume_tmp(self, data);
                            self.set(fi, op.result, Zval::Null);
                            return;
                        }
                    }
                }
                _ => {}
            }
            if p.kind(self) == Kind::Array {
                p.array_update(self, |array| {
                    ArrayHandle::make_mut(array);
                });
                let mut arr_guard = p.array_read(self, ArrayHandle::clone);
                let resolved_key = if matches!(op.op2, Operand::Unused) {
                    None
                } else {
                    let key_val = self.rd(fi, op.op2);
                    if self.exception.is_some() {
                        consume_tmp(self, data);
                        return;
                    }
                    if arr_guard
                        .as_ref()
                        .is_some_and(|g| ArrayHandle::strong_count(g) == 1)
                    {
                        consume_tmp(self, data);
                        self.set(fi, op.result, Zval::Null);
                        return;
                    }
                    let slow = matches!(
                        key_val.deref(),
                        Zval::Double(_) | Zval::Null | Zval::Undef | Zval::Resource(_)
                    );
                    let Some(k) = self.dim_to_key(&key_val, DimCtx::Write) else {
                        consume_tmp(self, data);
                        return;
                    };
                    if slow
                        && let Some(g) = &arr_guard
                        && p.array_read(self, |array| {
                            ArrayHandle::ptr_eq(array, g) && ArrayHandle::strong_count(array) == 2
                        }) != Some(true)
                    {
                        consume_tmp(self, data);
                        if self.exception.is_none() {
                            self.set(fi, op.result, Zval::Null);
                        }
                        return;
                    }
                    Some(k)
                };
                let v = read_op_data(self);
                if self.exception.is_some() {
                    return;
                }
                // Guarded prototype for the common declared-property append:
                // ordinary receiver/property resolution has already rejected
                // hooks, lazy objects, references and visibility failures.
                // Keep every uncertain shape on the normal path.
                let fast_candidate = matches!(op.op2, Operand::Unused)
                    && plain_write
                    // Native slots can carry container-specific write semantics;
                    // keep this prototype restricted to ordinary user properties.
                    && matches!(&p, Slot::Declared { .. })
                    // A readonly property's [] write is an indirect modification
                    // error, even when its current value is a unique packed array.
                    && !w.keep.iter().any(|keep| {
                        matches!(keep, Keep::Prop(info) if info.is_readonly())
                    })
                    && matches!(&v, Zval::Bool(_) | Zval::Long(_) | Zval::Double(_) | Zval::Str(_));
                if fast_candidate {
                    drop(arr_guard.take());
                }
                #[cfg(feature = "vm-profile")]
                if fast_candidate {
                    crate::vm_profile::count(|c| &c.guarded_declared_append_attempts);
                }
                if fast_candidate {
                    let hit = p.update(self, |target| {
                        let Zval::Arr(owner) = target else {
                            return false;
                        };
                        ArrayHandle::get_mut(owner)
                            .is_some_and(|array| array.push_reserved(|| v.clone()))
                    }) == Some(true);
                    #[cfg(feature = "vm-profile")]
                    crate::vm_profile::count_select(
                        hit,
                        |c| &c.guarded_declared_append_hits,
                        |c| &c.guarded_declared_append_misses,
                    );
                    if hit {
                        return;
                    }
                }
                if arr_guard
                    .as_ref()
                    .is_some_and(|g| ArrayHandle::strong_count(g) == 1)
                {
                    self.set(fi, op.result, Zval::Null);
                    return;
                }
                drop(arr_guard);
                let Loc::Ptr(p) = w.loc else { unreachable!() };
                let r = self.assign_dim_array_entry(
                    p,
                    resolved_key,
                    v,
                    !matches!(op.result, Operand::Unused),
                );
                drop(w.keep);
                if let Some(r) = r
                    && self.exception.is_none()
                {
                    self.set(fi, op.result, r);
                }
                return;
            }
        }
        // FETCH_DIM_WRITE promotes false before OP2 is read. Its deprecation
        // handler may replace the owner, in which case the outer write is
        // abandoned and the offset expression is never evaluated.
        if let Loc::Ptr(p) = &w.loc
            && (p.kind(self) == Kind::False)
        {
            self.deprecated("Automatic conversion of false to array is deprecated");
            if self.exception.is_some() {
                return;
            }
            let owner_released = w.keep.iter().rev().find_map(|k| match k {
                Keep::Array(a) => Some(ArrayHandle::strong_count(a) == 1),
                _ => None,
            }) == Some(true);
            if owner_released || !(p.kind(self) == Kind::False) {
                return;
            }
            drop(p.replace(self, Zval::new_arr()));
        }
        // A string container is captured before the offset is read.
        // `assign_to_string_offset` addrefs the string, then the
        // undefined-offset warning may replace the variable; a refcount of
        // one afterwards means that owner dropped it and the write is
        // abandoned. An interned string stays shared, so also notice when
        // the slot no longer holds this string.
        let held_str: Option<ZStr> = match &w.loc {
            Loc::Ptr(p) => p.string(self),
            Loc::Temp(Zval::Str(s)) => Some(s.clone()),
            _ => None,
        };
        let key = match op.op2 {
            Operand::Unused => None,
            o => Some(self.rd(fi, o)),
        };
        // OP_DATA keeps its reference until the array has been separated:
        // PHP dereferences it after SEPARATE_ARRAY, so `$a[] = $tmp` with
        // `$tmp` a reference to `$a` appends `$a` itself, not a copy.
        let v = read_op_data(self);
        if self.exception.is_some() {
            return;
        }
        if let Some(snap) = &held_str {
            let released = snap.rc_count() == 1;
            let replaced = !released
                && match &w.loc {
                    Loc::Ptr(p) => !{
                        p.read(
                            self,
                            |value| matches!(value, Zval::Str(s) if ZStr::ptr_eq(s, snap)),
                        )
                    },
                    Loc::Temp(Zval::Str(s)) => !ZStr::ptr_eq(s, snap),
                    _ => true,
                };
            if released || replaced {
                match &key {
                    None => self.plain_error("[] operator not supported for strings"),
                    Some(k) => {
                        let _ = self.string_offset(k, false, true);
                    }
                }
                if self.exception.is_none() {
                    self.set(fi, op.result, Zval::Null);
                }
                return;
            }
        }
        // The offset and RHS have been evaluated. Release the guard before
        // writing so a uniquely owned string can be changed in place.
        drop(held_str);
        // `handle_fetch_obj_flags`' FETCH_DIM_WRITE: a NULL/false/undef
        // container is promoted to an array, which a typed property (or a
        // reference held by one) may forbid
        if let Loc::Ptr(p) = &w.loc
            && matches!(p.kind(self), Kind::Null | Kind::False)
            && self.promotion_forbidden(&w.keep, p)
        {
            return;
        }
        let p = match w.loc {
            Loc::Ptr(p) => p,
            Loc::Temp(Zval::Ref(r)) => {
                // a magic `__get` returns a reference to the real container;
                // the write goes through it (ZVAL_DEREF), not into a copy
                let owner = ReferenceOwner::value(r);
                let p = Slot::reference(&owner);
                let r = if compound {
                    self.assign_dim_op_at(p, key, v, opcode_from_ext(op.ext))
                } else {
                    self.assign_dim_at(p, key, v, !matches!(op.result, Operand::Unused))
                };
                if let Some(r) = r
                    && self.exception.is_none()
                {
                    self.set(fi, op.result, r);
                }
                return;
            }
            Loc::Temp(t) => {
                // writes to a temporary still go through objects
                let owner = TemporaryOwner::new(t);
                let p = Slot::temporary(&owner);
                let r = if compound {
                    self.assign_dim_op_at(p, key, v, opcode_from_ext(op.ext))
                } else {
                    self.assign_dim_at(p, key, v, !matches!(op.result, Operand::Unused))
                };
                if let Some(r) = r {
                    self.set(fi, op.result, r);
                }
                return;
            }
            _ => return,
        };
        let r = if compound {
            self.assign_dim_op_at(p, key, v, opcode_from_ext(op.ext))
        } else {
            self.assign_dim_at(p, key, v, !matches!(op.result, Operand::Unused))
        };
        drop(w.keep);
        if let Some(r) = r
            && self.exception.is_none()
        {
            self.set(fi, op.result, r);
        }
    }

    /// `assign_to_dim` on the container at `p`.
    pub(crate) fn assign_dim_at(
        &mut self,
        p: impl Into<Slot>,
        key: Option<Zval>,
        v: Zval,
        produce_result: bool,
    ) -> Option<Zval> {
        let p = p.into();
        match p.kind(self) {
            Kind::Null => {
                drop(p.replace(self, Zval::new_arr()));
            }
            Kind::False => {
                self.deprecated("Automatic conversion of false to array is deprecated");
                drop(p.replace(self, Zval::new_arr()));
            }
            _ => {}
        }
        match p.kind(self) {
            Kind::Retired => None,
            Kind::Array => {
                // SEPARATE_ARRAY precedes the offset conversion. A slow
                // conversion whose warning handler captured the array
                // abandons the write (slow_index_convert_w's != 1 check).
                p.array_update(self, |array| {
                    ArrayHandle::make_mut(array);
                });
                let slow = key.as_ref().is_some_and(|k| {
                    matches!(
                        k.deref(),
                        Zval::Double(_) | Zval::Null | Zval::Undef | Zval::Resource(_)
                    )
                });
                // the conversion's temporary addref: a handler that separates
                // the array (a write through the same reference) loses the
                // pointer check below; a read-only or copying handler is fine
                let guard = if slow {
                    p.array_read(self, ArrayHandle::clone)
                } else {
                    None
                };
                let k = match &key {
                    Some(k) => Some(self.dim_to_key(k, DimCtx::Write)?),
                    None => None,
                };
                if let Some(g) = guard
                    && {
                        p.array_read(self, |array| {
                            ArrayHandle::ptr_eq(array, &g) && ArrayHandle::strong_count(array) == 2
                        })
                    } != Some(true)
                {
                    return None;
                }
                // PHP dereferences a CV/TMP OP_DATA only after SEPARATE_ARRAY,
                // so a reference to the container itself appends the very
                // same array (`$a[] = &$a`), not a copy.
                self.assign_dim_array_entry(p, k, v, produce_result)
            }
            Kind::String => self.assign_string_offset(p, key, v),
            Kind::Object => {
                let o = p.object(self).expect("object kind");
                // a missing offset stays NULL: SplFixedArray's write handler
                // distinguishes `$a[] = v` from `$a[null] = v`
                self.array_access_set(&o, key, v.clone());
                Some(v)
            }
            _ => {
                self.plain_error("Cannot use a scalar value as an array");
                None
            }
        }
    }

    fn assign_dim_array_entry(
        &mut self,
        p: Slot,
        k: Option<Key>,
        v: Zval,
        produce_result: bool,
    ) -> Option<Zval> {
        let self_ref = {
            p.array_read(self, |array| match &v {
                Zval::Ref(reference) => match &*reference.borrow() {
                    Zval::Arr(value) => ArrayHandle::ptr_eq(array, value),
                    _ => false,
                },
                _ => false,
            })
        }
        .unwrap_or(false);
        let mut slot = p.replace(self, Zval::Undef).into_value();
        let Zval::Arr(rc) = &mut slot else {
            return None;
        };
        let a = ArrayHandle::make_mut(rc);
        if self_ref {
            let position = match k {
                None => match a.push(Zval::Null) {
                    Some(position) => position,
                    None => {
                        self.plain_error(
                            "Cannot add element to the array as the next element is already occupied",
                        );
                        drop(p.replace(self, slot));
                        return None;
                    }
                },
                Some(k) => {
                    let (pos, _) = a.lookup_or_insert(k, Zval::Null);
                    pos
                }
            };
            let value = Zval::Arr(ArrayHandle::clone(rc));
            drop(rc.native_replace_at(position, value));
            drop(p.replace(self, slot));
            return Some(Zval::Null);
        }
        let v = v.unref();
        let out = match k {
            // an unused result moves the value in. Cloning it and
            // freeing the result would `gc_possible_root` the object
            None if !produce_result => match a.push(v) {
                Some(_) => None,
                None => {
                    self.plain_error(
                        "Cannot add element to the array as the next element is already occupied",
                    );
                    None
                }
            },
            None => match a.push(v.clone()) {
                Some(_) => Some(v),
                None => {
                    self.plain_error(
                        "Cannot add element to the array as the next element is already occupied",
                    );
                    None
                }
            },
            Some(k) => {
                let (pos, _) = a.lookup_or_insert(k, Zval::Null);
                Some(self.assign_to_array_slot(a, pos, v))
            }
        };
        drop(p.replace(self, slot));
        out
    }

    fn assign_string_offset(
        &mut self,
        p: impl Into<Slot>,
        key: Option<Zval>,
        v: Zval,
    ) -> Option<Zval> {
        let p = p.into();
        let Some(k) = key else {
            self.plain_error("[] operator not supported for strings");
            return None;
        };
        let off = self.string_offset(&k, false, true)?;
        let vs = match &v {
            Zval::Str(s) => s.clone(),
            other => {
                // non-string values are converted (8.x: with type checks)
                match other {
                    Zval::Arr(_) | Zval::Obj(_) if !matches!(other, Zval::Obj(o) if o.ce().magic.tostring.is_some()) =>
                    {
                        self.plain_error(
                            "Cannot assign array to a string offset"
                                .replace("array", &other.value_name()),
                        );
                        let _ = other;
                        return None;
                    }
                    _ => self.to_zstr(other)?,
                }
            }
        };
        if vs.is_empty() {
            self.plain_error("Cannot assign an empty string to a string offset");
            return None;
        }
        let len = {
            p.read(self, |value| match value {
                Zval::Str(string) => Some(string.len() as i64),
                _ => None,
            })
        }?;
        let real = if off < 0 { len + off } else { off };
        if real < 0 {
            self.warn(format!("Illegal string offset {off}"));
            return Some(Zval::Null);
        }
        if vs.len() > 1 {
            self.warn("Only the first byte will be assigned to the string offset");
        }
        {
            p.update(self, |value| {
                let Zval::Str(string) = value else {
                    return None;
                };
                string.set_byte_padded(real as usize, vs[0], b' ');
                Some(Zval::Str(ZStr::from_slice(&vs[..1])))
            })
        }
        .flatten()
    }

    fn assign_dim_op_at(
        &mut self,
        p: impl Into<Slot>,
        key: Option<Zval>,
        v: Zval,
        code: Opcode,
    ) -> Option<Zval> {
        let p = p.into();
        match p.kind(self) {
            Kind::Null => {
                drop(p.replace(self, Zval::new_arr()));
            }
            Kind::False => {
                self.deprecated("Automatic conversion of false to array is deprecated");
                drop(p.replace(self, Zval::new_arr()));
            }
            _ => {}
        }
        match p.kind(self) {
            Kind::Retired => None,
            Kind::Array => {
                let k = match &key {
                    Some(k) => Some(self.dim_to_key(k, DimCtx::Write)?),
                    None => None,
                };
                let mut keep = Vec::new();
                let fetch = self.fetch_array_slot(&p, k, false, false);
                let loc = match fetch {
                    ArrayFetch::Missing(key) => {
                        let guard = p.array_read(self, ArrayHandle::clone)?;
                        self.undefined_key(&key);
                        if self.exception.is_some() {
                            return None;
                        }
                        if p.array_read(self, |array| ArrayHandle::ptr_eq(&guard, array))
                            != Some(true)
                        {
                            return None;
                        }
                        drop(guard);
                        let fetch = self.fetch_array_slot(&p, Some(key), true, false);
                        self.array_fetch_location(fetch, &mut keep, false)
                    }
                    fetch => self.array_fetch_location(fetch, &mut keep, true),
                };
                let Loc::Ptr(slot) = loc else {
                    return None;
                };
                self.compound_assign_slot(slot, code, v, &keep)
            }
            Kind::String => {
                // `binary_assign_op_dim_slow`: convert the offset first
                // (its warning or TypeError comes first), then fail with the
                // assign-op error unless that conversion threw
                if let Some(k) = &key {
                    let _ = self.string_offset(k, false, true);
                    if self.exception.is_none() {
                        self.plain_error("Cannot use assign-op operators with string offsets");
                    }
                } else {
                    self.plain_error("[] operator not supported for strings");
                }
                None
            }
            Kind::Object => {
                let o = p.object(self).expect("object kind");
                let d = key.unwrap_or(Zval::Null);
                let cur = self.array_access_get(&o, &d, false);
                if self.exception.is_some() {
                    return None;
                }
                let r = self.binary_op(code, &cur, &v);
                if self.exception.is_some() {
                    return None;
                }
                self.array_access_set(&o, Some(d), r.clone());
                Some(r)
            }
            _ => {
                self.plain_error("Cannot use a scalar value as an array");
                None
            }
        }
    }

    pub(crate) fn op_assign_obj(&mut self, fi: usize, op: &Op, ip: usize) {
        let frame = &self.frames[fi];
        let data = frame.oa.as_ref().unwrap().ops[ip + 1].op1;
        if op.op1 == Operand::Unused
            && let Some((name, true)) = &frame.func.hook
            && let Operand::Cv(cv) = data
            && self.exception.is_none()
            && Self::write_setter_local(frame, op, name, &frame.slots[cv as usize]).is_some()
        {
            return;
        }
        self.assign_obj_slow(fi, op, data);
    }

    /// The current setter on its own $this proves hook recursion without
    /// searching callers. A cached offset alone never authorizes a store.
    fn write_setter_local(frame: &super::Frame, op: &Op, name: &ZStr, rhs: &Zval) -> Option<()> {
        if op.code != Opcode::AssignObj
            || op.ext != 0
            || !op.result.is_unused()
            || op.jmp == 0
            || matches!(rhs, Zval::Undef | Zval::Ref(_) | Zval::Indirect(_))
        {
            return None;
        }
        let (object, slot, accepted) = super::objects::cached_write_target(
            frame.oa.as_ref()?,
            frame.scope.as_ref().map(|scope| scope.id),
            frame.this.as_ref(),
            &frame.slots,
            op,
        )?;
        let info = &object.ce().slots[slot];
        if accepted.mask != 0
            || accepted.classes.is_some()
            || !crate::func::FuncRef::ptr_eq(&frame.func, info.hooks[1].as_ref()?)
            || info.name != *name
            || info.is_readonly()
            || info.is_virtual()
        {
            return None;
        }
        // The setter can accept a wider type or reassign its parameter.
        // Only exact matches avoid ordinary verification and coercion.
        if let Some(ty) = &info.ty
            && !ty.accepts_scalar(rhs.ty())
            && !matches!((ty.classes.as_slice(), rhs),
                ([crate::types::TypeClass::Name(class)], Zval::Obj(value))
                    if value.ce().name == *class
                        && !class.eq_ignore_ascii_case(b"self")
                        && !class.eq_ignore_ascii_case(b"parent"))
        {
            return None;
        }
        let mut props = object.props.borrow_mut();
        if !super::execute::slot_is_safe_overwrite(&props[slot]) {
            return None;
        }
        props[slot] = rhs.clone();
        Some(())
    }

    #[inline(never)]
    fn assign_obj_slow(&mut self, fi: usize, op: &Op, data: Operand) {
        let compound = op.code == Opcode::AssignObjOp;
        // promoted ctor params use ext=1 for by-ref assignment
        let by_ref = !compound && op.ext == 1;
        // `ASSIGN_OBJ` reads OP_DATA before OP2, so `$this->$p = $v`
        // warns about `$v` before `$p`
        let v = if by_ref {
            self.rd_raw(fi, data)
        } else {
            self.rd(fi, data)
        };
        if self.exception.is_some() {
            if !compound && !by_ref && matches!(data, Operand::Cv(_)) && v.is_null() {
                self.finish_undefined_property_write(fi, op);
            }
            return;
        }
        let v = if compound && op.jmp != 0 {
            if let Zval::Long(rhs) = v
                && let Some(result) = self.try_cached_integer_update(fi, op, rhs)
            {
                self.set(fi, op.result, Zval::Long(result));
                return;
            }
            v
        } else if op.jmp != 0 {
            match self.try_cached_property_write(fi, op, v) {
                Ok(()) => return,
                Err(v) => v,
            }
        } else {
            v
        };
        let n = self.rd(fi, op.op2);
        let c_mode = if compound {
            FetchMode::Rw
        } else {
            FetchMode::W
        };
        let Some(obj) = self.obj_container(fi, op.op1, c_mode) else {
            return;
        };
        let Some(name) = self.to_zstr(&n) else { return };
        if self.exception.is_some() {
            return;
        }
        let o = match obj {
            Zval::Obj(o) => o,
            other => {
                let t = match &other {
                    Zval::Undef | Zval::Null => "null".to_string(),
                    v => v.value_name(),
                };
                self.plain_error(format!(
                    "Attempt to assign property \"{}\" on {t}",
                    name.to_string_lossy()
                ));
                return;
            }
        };
        let r = if compound {
            let code = opcode_from_ext(op.ext);
            self.property_compound_assign(fi, &o, &name, code, v, op.jmp & !INTEGER_PROPERTY_UPDATE)
        } else if by_ref {
            let r = match v {
                Zval::Ref(r) => r,
                v => ZRef::new(v),
            };
            self.write_property_ref(fi, &o, &name, r)
        } else {
            self.write_property_at_site(fi, &o, &name, v, op.jmp)
        };
        // the container was cloned to read it; PHP uses the CV in place
        o.drop_borrow();
        if let Some(r) = r {
            if self.exception.is_none() && !matches!(op.result, Operand::Unused) {
                self.set(fi, op.result, r);
            } else if let Zval::Obj(obj) = r {
                // unused result: the property already holds the value
                obj.drop_borrow();
            }
        }
    }

    pub(crate) fn op_assign_static_prop(&mut self, fi: usize, op: &Op, ip: usize) {
        let data = self.frames[fi].oa.as_ref().unwrap().ops[ip + 1].op1;
        let compound = op.code == Opcode::AssignStaticPropOp;
        let cext = if compound {
            (op.ext >> 8) & 0xff
        } else {
            op.ext & 0xff
        };
        let v = self.rd(fi, data);
        let Some((cell, info)) = self.static_prop_cell(fi, op, cext, false) else {
            return;
        };
        let scope = self.scope_of(fi);
        if info.flags & crate::func::acc::PPP_SET_MASK != 0
            && !Self::has_set_access(&info, scope.as_ref())
            && (compound || info.ty.is_some())
        {
            // compound ops are "indirectly modify"; a typed plain assign is
            // `assign_to_typed_prop`'s "modify"
            let operation = if compound {
                "indirectly modify"
            } else {
                "modify"
            };
            self.asymmetric_visibility_error(&info, operation, scope.as_ref());
            return;
        }
        let owner = CellOwner::new(cell.clone());
        let cell_slot = Slot::cell(&owner);
        // a reference stored in the static slot keeps its type sources, so the
        // assignment must go through `assign_to_variable_ex` on the slot
        let mut keep = vec![Keep::Cell(owner)];
        let held = {
            cell_slot.read(self, |value| match value {
                Zval::Ref(reference) if reference.has_sources() => Some(reference.clone()),
                _ => None,
            })
        };
        let p = follow(self, cell_slot, &mut keep);
        let r = if compound {
            let code = opcode_from_ext(op.ext & 0xff);
            let cur = p.snapshot(self);
            let nv = self.binary_op(code, &cur, &v);
            if self.exception.is_some() {
                return;
            }
            let nv = match (&held, &info.ty) {
                (_, Some(t)) => {
                    // `assign_to_typed_prop` checks the declared type first
                    let nv = match self.coerce_prop_value(&info, t, nv) {
                        Some(v) => v,
                        None => return,
                    };
                    match &held {
                        Some(r) => self.assign_to_typed_ref(r, nv),
                        None => nv,
                    }
                }
                (Some(r), None) => self.assign_to_typed_ref(r, nv),
                (None, None) => nv,
            };
            if self.exception.is_some() {
                return;
            }
            self.assign_to_slot(p, nv)
        } else {
            let v = match &info.ty {
                Some(t) => match self.coerce_prop_value(&info, t, v) {
                    Some(v) => v,
                    None => return,
                },
                None => v,
            };
            let v = match &held {
                Some(r) => {
                    let v = self.assign_to_typed_ref(r, v);
                    if self.exception.is_some() {
                        return;
                    }
                    v
                }
                None => v,
            };
            self.assign_to_slot(p, v)
        };
        self.set(fi, op.result, r);
    }

    // ---- ++/-- ----------------------------------------------------------------------------------

    pub(crate) fn op_incdec_var(&mut self, fi: usize, op: &Op) {
        let mut keep = Vec::new();
        let p: Slot = match op.op1 {
            Operand::Cv(i) => {
                let p = Slot::frame(self, fi, i as usize);
                if p.read(self, Zval::is_undef) {
                    self.undefined_cv(fi, i);
                    drop(p.replace(self, Zval::Null));
                }
                follow(self, p, &mut keep)
            }
            Operand::Tmp(i) => {
                // `++$this` increments the fetched object. A type error
                // leaves `$this` itself alone.
                let old = std::mem::take(&mut self.frames[fi].slots[i as usize]).unref();
                let inc = matches!(op.code, Opcode::PreInc | Opcode::PostInc);
                let new = if inc {
                    self.increment(&old)
                } else {
                    self.decrement(&old)
                };
                if self.exception.is_some() {
                    return;
                }
                let r = match op.code {
                    Opcode::PreInc | Opcode::PreDec => new,
                    _ => old,
                };
                self.set(fi, op.result, r);
                return;
            }
            Operand::Path => {
                let w = self.resolve_path(fi, FetchMode::IncDec);
                keep = w.keep;
                match w.loc {
                    Loc::Ptr(p) => p,
                    _ => return,
                }
            }
            _ => return,
        };
        let old = p.snapshot(self);
        let inc = matches!(op.code, Opcode::PreInc | Opcode::PostInc);
        let new = if inc {
            self.increment(&old)
        } else {
            self.decrement(&old)
        };
        if self.exception.is_some() {
            return;
        }
        let typed_ref = keep.iter().rev().find_map(|k| {
            if let Keep::Ref(r) = k {
                if p.points_to_reference(r) && r.has_sources() {
                    // Copying a read pin creates an ordinary owning handle.
                    Some(r.owning_clone())
                } else {
                    None
                }
            } else {
                None
            }
        });
        let stored = if let Some(r) = typed_ref {
            match self.coerce_ref_incdec(&r, new, inc) {
                Some(v) => v,
                None => old.clone(),
            }
        } else {
            self.assign_to_slot(p, new)
        };
        let r = match op.code {
            Opcode::PreInc | Opcode::PreDec => stored,
            _ => old,
        };
        drop(keep);
        self.set(fi, op.result, r);
    }

    pub(crate) fn op_incdec_dim(&mut self, fi: usize, op: &Op) {
        let key = match op.op2 {
            Operand::Unused => None,
            o => Some(self.rd(fi, o)),
        };
        let w = self.container(fi, op.op1, FetchMode::Rw);
        let p = match w.loc {
            Loc::Ptr(p) => p,
            _ => return,
        };
        let mut seg_keep = Vec::new();
        let loc = self.step_dim(
            Loc::Ptr(p),
            key,
            FetchMode::IncDec,
            &mut seg_keep,
            true,
            false,
        );
        let (slot, temp) = match loc {
            Loc::Ptr(s) => (s, None),
            Loc::Temp(t) => {
                let owner = TemporaryOwner::new(t);
                (Slot::temporary(&owner), Some(owner))
            }
            _ => return,
        };
        let old = slot.snapshot(self);
        let pre = matches!(
            op.ext,
            crate::compile::expr::INC_PRE | crate::compile::expr::DEC_PRE
        );
        let inc = matches!(
            op.ext,
            crate::compile::expr::INC_PRE | crate::compile::expr::INC_POST
        );
        let new = if inc {
            self.increment(&old)
        } else {
            self.decrement(&old)
        };
        if self.exception.is_some() {
            return;
        }
        let typed_ref = seg_keep.iter().rev().find_map(|k| {
            if let Keep::Ref(r) = k {
                if slot.points_to_reference(r) && r.has_sources() {
                    // Copying a read pin creates an ordinary owning handle.
                    Some(r.owning_clone())
                } else {
                    None
                }
            } else {
                None
            }
        });
        let stored = if let Some(r) = typed_ref {
            match self.coerce_ref_incdec(&r, new, inc) {
                Some(v) => v,
                None => old.clone(),
            }
        } else {
            self.assign_to_slot(slot, new)
        };
        drop(temp);
        drop(seg_keep);
        drop(w.keep);
        self.set(fi, op.result, if pre { stored } else { old });
    }

    pub(crate) fn op_incdec_obj(&mut self, fi: usize, op: &Op) {
        let inc = matches!(op.code, Opcode::PreIncObj | Opcode::PostIncObj);
        let pre = matches!(op.code, Opcode::PreIncObj | Opcode::PreDecObj);
        if op.jmp != 0
            && self.exception.is_none()
            && let Some(value) = self.try_cached_integer_update(fi, op, 1)
        {
            self.set(fi, op.result, Zval::Long(value));
            return;
        }
        let n = self.rd(fi, op.op2);
        let Some(obj) = self.obj_container(fi, op.op1, FetchMode::Rw) else {
            return;
        };
        let Some(name) = self.to_zstr(&n) else { return };
        let o = match obj {
            Zval::Obj(o) => o,
            other => {
                let t = match &other {
                    Zval::Undef | Zval::Null => "null".to_string(),
                    v => v.value_name(),
                };
                self.plain_error(format!(
                    "Attempt to increment/decrement property \"{}\" on {t}",
                    name.to_string_lossy()
                ));
                return;
            }
        };
        if let Some(r) = self.property_incdec(fi, &o, &name, inc, pre, op.jmp) {
            self.set(fi, op.result, r);
        }
    }

    pub(crate) fn op_incdec_static_prop(&mut self, fi: usize, op: &Op) {
        let Some((cell, info)) = self.static_prop_cell(fi, op, op.ext & 0xff, false) else {
            return;
        };
        let scope = self.scope_of(fi);
        if info.flags & crate::func::acc::PPP_SET_MASK != 0
            && !Self::has_set_access(&info, scope.as_ref())
        {
            self.asymmetric_visibility_error(&info, "indirectly modify", scope.as_ref());
            return;
        }
        let owner = CellOwner::new(cell.clone());
        let slot = Slot::cell(&owner);
        let mut keep = vec![Keep::Cell(owner)];
        let p = follow(self, slot, &mut keep);
        let old = p.snapshot(self);
        let inc = matches!(
            op.code,
            Opcode::PreIncStaticProp | Opcode::PostIncStaticProp
        );
        let new = if inc {
            self.increment(&old)
        } else {
            self.decrement(&old)
        };
        if self.exception.is_some() {
            return;
        }
        let new = match &info.ty {
            Some(t) => match self.coerce_prop_incdec(&info, t, new, inc) {
                Some(v) => v,
                None => return,
            },
            None => new,
        };
        let stored = self.assign_to_slot(p, new);
        let pre = matches!(op.code, Opcode::PreIncStaticProp | Opcode::PreDecStaticProp);
        self.set(fi, op.result, if pre { stored } else { old });
    }

    // ---- unset ----------------------------------------------------------------------------------

    pub(crate) fn op_unset_dim(&mut self, fi: usize, op: &Op) {
        fn remove(array: &mut ArrayHandle, key: &Key) -> Option<Zval> {
            // A miss must not separate the table. Copying a nonempty
            // table preserves positions, including holes.
            let pos = array.find_pos(key)?;
            Some(ArrayHandle::make_mut(array).remove_at(pos))
        }

        let key = self.rd(fi, op.op2);
        // A plain local needs no persistent frame location when converting
        // the key cannot enter PHP. Read the key before borrowing the slot.
        if let Operand::Cv(i) = op.op1
            && let Zval::Arr(array) = &mut self.frames[fi].slots[i as usize]
            && matches!(
                key,
                Zval::Long(_) | Zval::Str(_) | Zval::Bool(_) | Zval::Null
            )
            && let Some(key) = super::ops::zval_to_key_silent(&key)
        {
            if !matches!(key, Key::Int(0)) || !array.try_unset_shared_singleton() {
                drop(remove(array, &key));
            }
            return;
        }
        let w = match op.op1 {
            Operand::Cv(i) => {
                if self.frames[fi].slots[i as usize].is_undef() {
                    // ZVAL_UNDEFINED_OP1: warn, then the null container is a no-op
                    self.undefined_cv(fi, i);
                    return;
                }
                self.container(fi, op.op1, FetchMode::Unset)
            }
            o => self.container(fi, o, FetchMode::Unset),
        };
        let p = match w.loc {
            Loc::Ptr(p) => p,
            // UNSET_DIM on a temporary container: an object goes through
            // unset_dimension, and any other value that could not give up a
            // slot is the "non-array variable" error (execute.c:3027)
            Loc::Temp(t) => {
                match t {
                    Zval::Obj(o) => self.array_access_unset(&o, &key),
                    Zval::Undef | Zval::Null | Zval::Arr(_) => {}
                    Zval::Bool(false) => {
                        self.deprecated("Automatic conversion of false to array is deprecated");
                    }
                    Zval::Str(_) => self.plain_error("Cannot unset string offsets"),
                    _ => self.plain_error("Cannot unset offset in a non-array variable"),
                }
                return;
            }
            _ => return,
        };
        match p.kind(self) {
            Kind::Retired => {}
            Kind::Array => {
                let Some(key) = self.dim_to_key(&key, DimCtx::UnsetFinal) else {
                    return;
                };
                let removed = p.array_update(self, |array| remove(array, &key)).flatten();
                if removed.is_some() {
                    drop(w.keep);
                    drop(removed);
                }
            }
            Kind::Object => {
                let object = p.object(self).expect("object kind");
                self.array_access_unset(&object, &key);
            }
            Kind::String => self.plain_error("Cannot unset string offsets"),
            Kind::Null => {}
            Kind::False => {
                self.deprecated("Automatic conversion of false to array is deprecated");
            }
            _ => self.plain_error("Cannot unset offset in a non-array variable"),
        }
    }

    pub(crate) fn op_unset_obj(&mut self, fi: usize, op: &Op) {
        let n = self.rd(fi, op.op2);
        let obj = match op.op1 {
            Operand::Unused => match self.this_or_error(fi) {
                Some(t) => Zval::Obj(t),
                None => return,
            },
            Operand::Path => {
                let w = self.resolve_path_in(fi, FetchMode::Unset, true);
                match w.loc {
                    Loc::Ptr(p) => p.deref_value(self),
                    Loc::Temp(v) => v,
                    _ => return,
                }
            }
            o => self.rd_is(fi, o),
        };
        let Some(name) = self.to_zstr(&n) else { return };
        if let Zval::Obj(o) = obj {
            self.unset_property(fi, &o, &name);
        }
    }
}

/// AssignOp ext → binary opcode.
pub fn opcode_from_ext(ext: u32) -> Opcode {
    // ext stores `Opcode as u32`
    let all = [
        Opcode::Add,
        Opcode::Sub,
        Opcode::Mul,
        Opcode::Div,
        Opcode::Mod,
        Opcode::Sl,
        Opcode::Sr,
        Opcode::Concat,
        Opcode::BwOr,
        Opcode::BwAnd,
        Opcode::BwXor,
        Opcode::Pow,
    ];
    for c in all {
        if c as u32 == ext {
            return c;
        }
    }
    Opcode::Add
}

#[allow(dead_code)]
fn _keep_types(_: ZArray, _: Key) {}

#[cfg(test)]
mod declared_location_tests {
    use super::*;
    use crate::object::{Extra, NativeData};
    use std::cell::Cell;

    fn object(values: Vec<Zval>, extra: Extra) -> ZObj {
        ZObj::new(
            crate::class::class_by_id(crate::class::reserve_class_id(&ZStr::from(
                "DeclaredLocation",
            ))),
            values,
            extra,
        )
    }

    #[test]
    fn dynamic_locations_reject_retired_storage_without_keeping_values_alive() {
        let mut vm = Vm::new();
        let object = object(Vec::new(), Extra::None);
        let mut table = ZArray::new();
        table.set(Key::from("x"), Zval::Long(1));
        *object.dyn_props.borrow_mut() = Some(BoxArray::new(table));
        let mut keep = vec![Keep::obj(object.clone())];
        let slot = dynamic_location(&object, 0, &mut keep);
        assert_eq!(object.refcount(), 2);
        assert!(matches!(slot.snapshot(&vm), Zval::Long(1)));
        for i in 0..20 {
            object
                .dyn_props
                .borrow_mut()
                .as_mut()
                .unwrap()
                .set(Key::from_bytes(format!("k{i}").as_bytes()), Zval::Long(i));
        }
        assert!(matches!(slot.kind(&vm), Kind::Retired));
        assert!(matches!(
            slot.replace(&mut vm, Zval::Long(9)).into_value(),
            Zval::Long(9)
        ));
        assert!(matches!(
            object
                .dyn_props
                .borrow()
                .as_ref()
                .unwrap()
                .get_str(b"x")
                .as_deref(),
            Some(Zval::Long(1))
        ));
        drop(keep);
        assert_eq!(object.refcount(), 1);
    }

    #[test]
    fn promotion_preserves_pin_count_vector_capacity_and_php_charges() {
        let mut vm = Vm::new();
        let object = object(vec![Zval::Long(1)], Extra::None);
        let mut keep = vec![Keep::obj(object.clone())];
        let capacity = keep.capacity();
        crate::mem::calibrate();
        let charge = crate::mem::usage_now();
        let slot = declared_location(&object, 0, &mut keep);
        assert_eq!(crate::mem::usage_now(), charge);
        assert_eq!(object.refcount(), 2);
        assert_eq!(keep.capacity(), capacity);
        slot.read(&vm, |value| {
            assert!(matches!(value, Zval::Long(1)));
            assert_eq!(object.refcount(), 2);
        });
        assert!(matches!(
            slot.replace(&mut vm, Zval::Long(2)).into_value(),
            Zval::Long(1)
        ));
        drop(keep);
        assert_eq!(object.refcount(), 1);
        assert_eq!(object.gc_idx.get(), 0);
    }

    #[test]
    fn delayed_keeper_binding_resolves_fresh_property_storage() {
        let mut vm = Vm::new();
        let object = object(vec![Zval::Long(1)], Extra::None);
        let mut keep = Vec::new();
        let mut slot = declared_location(&object, 0, &mut keep);
        assert!(slot.pending_object().is_some());
        assert_eq!(object.refcount(), 1);
        assert_eq!(keep.capacity(), 0);
        // A callback may replace/grow the property vector before the fetch's
        // original caller adds its keeper. The descriptor stores no address.
        let previous = std::mem::take(&mut *object.props.borrow_mut());
        let mut values = Vec::with_capacity(previous.capacity() + 128);
        values.push(Zval::Long(2));
        *object.props.borrow_mut() =
            crate::object::ObjectProps::from_exact_iter(values.into_iter());
        drop(previous);
        keep.push(Keep::obj(object.clone()));
        bind_property_slot(&mut slot, &mut keep);
        assert!(slot.pending_object().is_none());
        assert_eq!(object.refcount(), 2);
        assert!(matches!(slot.snapshot(&vm), Zval::Long(2)));
        drop(slot.replace(&mut vm, Zval::Long(3)));
        assert!(matches!(&object.props.borrow()[0], Zval::Long(3)));
    }

    #[test]
    fn weak_declared_location_does_not_extend_keeper_payload_release() {
        struct Released(Rc<Cell<bool>>);
        impl NativeData for Released {
            fn trace(&self, _: &mut dyn FnMut(&Zval)) {}
        }
        impl Drop for Released {
            fn drop(&mut self) {
                self.0.set(true);
            }
        }
        let _request = crate::RequestGuard::begin();
        let _vm = Vm::new();
        let released = Rc::new(Cell::new(false));
        let object = object(
            vec![Zval::Null],
            Extra::Native(Box::new(Released(released.clone()))),
        );
        let mut keep = vec![Keep::obj(object.clone())];
        let slot = declared_location(&object, 0, &mut keep);
        drop(object);
        assert!(!released.get());
        drop(keep);
        assert!(released.get());
        let Slot::Declared { owner, .. } = slot else {
            panic!("declared location");
        };
        assert!(owner.upgrade().is_none());
    }

    #[test]
    fn immediate_array_assignment_needs_no_escaping_location_allocation() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        for referenced in [false, true] {
            let reference = ZRef::new(Zval::Long(1));
            let value = if referenced {
                Zval::Ref(reference.clone())
            } else {
                Zval::Long(1)
            };
            let array = ZArray::from_list(vec![value]);
            let (value, allocated) =
                crate::mem::measure_untracked(|| vm.assign_to_array_slot(&array, 0, Zval::Long(2)));
            assert_eq!(
                allocated, 0,
                "ordinary writes must not promote an escaping body"
            );
            assert!(matches!(value, Zval::Long(2)));
            assert_eq!(
                array.query(&Key::Int(0), |value| matches!(value.deref(), Zval::Long(2))),
                Some(true)
            );
            if referenced {
                assert_eq!(reference.refcount(), 2);
            }
        }
    }

    #[test]
    fn immediate_array_assignment_releases_storage_before_cleanup() {
        struct Reenter {
            bucket: crate::array::BucketToken,
            seen: Rc<Cell<i64>>,
        }
        impl NativeData for Reenter {
            fn trace(&self, _visit: &mut dyn FnMut(&Zval)) {}
        }
        impl Drop for Reenter {
            fn drop(&mut self) {
                let old = self.bucket.replace(Zval::Long(3)).unwrap().into_value();
                let Zval::Long(value) = old else {
                    panic!("replacement visible before cleanup")
                };
                self.seen.set(value);
            }
        }
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        let array = ZArray::from_list(vec![Zval::Null]);
        let bucket = array.escaping_bucket_token(0);
        let seen = Rc::new(Cell::new(0));
        let value = object(
            Vec::new(),
            Extra::Native(Box::new(Reenter {
                bucket,
                seen: seen.clone(),
            })),
        );
        drop(vm.assign_to_array_slot(&array, 0, Zval::Obj(value)));
        drop(vm.assign_to_array_slot(&array, 0, Zval::Long(2)));
        assert_eq!(seen.get(), 2);
        assert_eq!(
            array.query(&Key::Int(0), |v| matches!(v, Zval::Long(3))),
            Some(true)
        );
    }

    #[test]
    fn borrowed_declared_assignment_releases_storage_before_cleanup() {
        struct Reenter {
            object: ZObj,
            seen: Rc<Cell<i64>>,
        }
        impl NativeData for Reenter {
            fn trace(&self, visit: &mut dyn FnMut(&Zval)) {
                visit(&Zval::Obj(self.object.clone()));
            }
        }
        impl Drop for Reenter {
            fn drop(&mut self) {
                let old = std::mem::replace(&mut self.object.props.borrow_mut()[0], Zval::Long(3));
                let Zval::Long(value) = old else {
                    panic!("replacement visible before cleanup");
                };
                self.seen.set(value);
            }
        }
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        let target = object(vec![Zval::Null], Extra::None);
        let seen = Rc::new(Cell::new(0));
        let value = object(
            Vec::new(),
            Extra::Native(Box::new(Reenter {
                object: target.clone(),
                seen: seen.clone(),
            })),
        );
        drop(vm.assign_to_declared_slot(&target, 0, Zval::Obj(value)));
        assert_eq!(target.refcount(), 2);
        drop(vm.assign_to_declared_slot(&target, 0, Zval::Long(2)));
        assert_eq!(seen.get(), 2);
        assert_eq!(target.refcount(), 1);
        assert!(matches!(&target.props.borrow()[0], Zval::Long(3)));
    }

    #[test]
    fn borrowed_dynamic_assignment_releases_storage_before_cleanup() {
        struct Reenter {
            object: ZObj,
            seen: Rc<Cell<i64>>,
        }
        impl NativeData for Reenter {
            fn trace(&self, visit: &mut dyn FnMut(&Zval)) {
                visit(&Zval::Obj(self.object.clone()));
            }
        }
        impl Drop for Reenter {
            fn drop(&mut self) {
                let old = self
                    .object
                    .dyn_props
                    .borrow_mut()
                    .as_mut()
                    .unwrap()
                    .replace_at(0, Zval::Long(3))
                    .into_value();
                let Zval::Long(value) = old else {
                    panic!("replacement visible before cleanup");
                };
                self.seen.set(value);
            }
        }
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        let target = object(Vec::new(), Extra::None);
        *target.dyn_props.borrow_mut() = Some(BoxArray::new(ZArray::from_entries(vec![(
            Key::from("x"),
            Zval::Null,
        )])));
        let seen = Rc::new(Cell::new(0));
        let value = object(
            Vec::new(),
            Extra::Native(Box::new(Reenter {
                object: target.clone(),
                seen: seen.clone(),
            })),
        );
        drop(vm.assign_to_dynamic_slot(&target, 0, Zval::Obj(value)));
        assert_eq!(target.refcount(), 2);
        drop(vm.assign_to_dynamic_slot(&target, 0, Zval::Long(2)));
        assert_eq!(seen.get(), 2);
        assert_eq!(target.refcount(), 1);
        assert!(matches!(
            target
                .dyn_props
                .borrow()
                .as_ref()
                .unwrap()
                .get_str(b"x")
                .as_deref(),
            Some(Zval::Long(3))
        ));
    }
}
