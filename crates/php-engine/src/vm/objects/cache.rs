//! Fast paths for declared and dynamic property reads, writes and updates.

use std::rc::Rc;

use super::PROPERTY_CACHE_BLOCKED_FLAGS;
use crate::class::{ClassEntry, ClassId, PropInfo};
use crate::func::{FuncRef, acc};
use crate::object::ZObj;
use crate::opcode::{Op, Opcode, Operand, PropertyWrite};
use crate::types::mask;
use crate::vm::{Frame, Vm, execute, paths, typecheck};
use crate::zval::{ZStr, Zval};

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
pub(in crate::vm) fn strict_property_identity(o: &ZObj, slot: usize, other: &Zval) -> Option<bool> {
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
pub(in crate::vm) fn property_receiver<'a>(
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
pub(in crate::vm) fn cached_write_target<'a>(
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
pub(in crate::vm) fn update_integer_property(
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
        Opcode::AssignObjOp => match paths::opcode_from_ext(op.ext) {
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

pub(super) fn cacheable_property_object(o: &ZObj) -> bool {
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
pub(in crate::vm) fn read_dynamic_property(o: &ZObj, op: &Op, literals: &[Zval]) -> Option<Zval> {
    let props = o.dyn_props.borrow();
    let table = props.as_ref()?;
    let name = dynamic_name(o, op, literals)?;
    table.query_zstr(name, Zval::deref)
}

/// Move a temporary only after checking the existing bucket. Release the
/// previous value after both the table and object borrows have ended.
#[inline(always)]
pub(in crate::vm) fn overwrite_dynamic_property(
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
                if !execute::can_release_slot(old) {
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
pub(in crate::vm) fn path_property_slot(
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

pub(super) fn property_write_mask(info: &PropInfo) -> u32 {
    match &info.ty {
        None => u32::MAX,
        Some(ty) if ty.is_mixed() => u32::MAX,
        Some(ty) => ty.mask & (mask::ANY | mask::RESOURCE),
    }
}

#[inline]
pub(in crate::vm) fn accepts_cached_write(mask: u32, value: &Zval) -> bool {
    if mask == u32::MAX {
        return true;
    }
    mask & typecheck::plain_type_mask(value) != 0
}

/// A declared slot may skip coercion only on a direct type match.
/// Aliases, inheritance and relative names go through verify_type.
pub(super) fn accepts_declared_value(info: &PropInfo, value: &Zval) -> bool {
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
    pub(in crate::vm) fn accepts(self, value: &Zval) -> bool {
        accepts_cached_write(self.mask, value)
            || matches!((value, self.classes), (Zval::Obj(o), Some(ids)) if ids.contains(&o.ce().id))
    }
}

impl Vm<'_> {
    /// Inspect a cached slot without retaining the receiver or value. The
    /// projection cannot call back into PHP while the property table is borrowed.
    pub(in crate::vm) fn query_cached_property<R>(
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
        let scope = frame.scope();
        let offset = frame
            .oa()?
            .property_cache
            .get(op.ext, object.ce().id, scope)?;
        let props = object.props.borrow();
        query(&props[offset])
    }

    /// Literal FETCH_OBJ_R/IS with a direct object receiver. A pure destination
    /// allows a cache hit to borrow the receiver without pinning it.
    pub(in crate::vm) fn op_literal_property_read(&mut self, fi: usize, op: &Op) -> bool {
        let is = op.code == Opcode::FetchObjIs;
        let frame = &self.frames[fi];
        let Some(o) = direct_property_receiver(frame, op.op1) else {
            return false;
        };
        let scope = frame.scope();
        let offset = if o.flags() & PROPERTY_CACHE_BLOCKED_FLAGS == 0 {
            frame
                .oa()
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

    pub(in crate::vm) fn try_cached_integer_update(
        &self,
        fi: usize,
        op: &Op,
        rhs: i64,
    ) -> Option<i64> {
        let frame = &self.frames[fi];
        update_integer_property(
            frame.oa()?,
            frame.scope(),
            frame.this.as_ref(),
            &frame.slots,
            op,
            rhs,
        )
    }

    /// Literal assignment after OP_DATA evaluation. A miss returns the
    /// original RHS so the ordinary handler can continue at property lookup.
    pub(in crate::vm) fn try_cached_property_write(
        &mut self,
        fi: usize,
        op: &Op,
        rhs: Zval,
    ) -> Result<(), Zval> {
        let frame = &self.frames[fi];
        let Some((o, slot, accepted)) = cached_write_target(
            frame.oa().unwrap(),
            frame.scope(),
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
                    || !FuncRef::ptr_eq(frame.func.as_func_ref(), setter)
                    || info.is_readonly()
                    || info.is_virtual()
                    || !accepts_declared_value(info, &rhs)
                {
                    return Err(rhs);
                }
                let mut props = o.props.borrow_mut();
                if !execute::slot_is_safe_overwrite(&props[slot]) {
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
        if execute::slot_is_safe_overwrite(current) {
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

    pub(super) fn cache_property_write(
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
            self.frames[fi].oa().unwrap().property_cache.insert_write(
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
}
