//! The dispatch loop and simple opcode handlers (`vm_def.h`).

#![forbid(unsafe_code)]

use crate::array::ArrayHandle;
use std::rc::Rc;

use super::{E, PathBase, Seg, Vm, fflags};
use crate::compile::expr::{SC_EMPTY, SC_EXPR, SC_ISSET};
use crate::opcode::{Op, OpArray, OpArrayRef, Opcode, Operand, fetch_class, path_base};
#[cfg(feature = "vm-profile")]
use crate::vm_profile::{DispatchStage, dispatch};
use crate::zval::{ZStr, Zval};

/// Class constant cache indices normally address the declaration table.
/// Initialized enum cases instead address the request's singleton table.
const ENUM_CASE_INDEX: usize = 1 << (usize::BITS - 1);

#[cfg(all(
    test,
    not(target_os = "wasi"),
    any(target_arch = "aarch64", target_arch = "x86_64")
))]
thread_local! {
    pub(super) static GENERATOR_JIT_RESUMES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

enum OpcodeContinuation {
    RunTail,
    NextCatch,
    Leave,
}

pub(crate) struct DispatchCursor<'a> {
    pub(crate) ops: &'a [Op],
    pub(crate) op: &'a Op,
    pub(crate) ip: usize,
    pub(crate) timeout_countdown: u32,
    pub(crate) can_fuse: bool,
    pub(crate) fast_pure: bool,
    pub(crate) direct_fuse_tried: bool,
}

#[inline(always)]
pub(crate) fn query_plain_dimension_predicate(
    array: &crate::array::ZArray,
    key: &Zval,
    empty: bool,
) -> Option<bool> {
    if empty {
        // A missing key is empty. A present value may still need a
        // diagnostic or an internal handler, so preserve that fallback.
        query_plain_dimension(array, key, |value| {
            let truthy = match value {
                Zval::Ref(reference) => super::ops::pure_truthy(&reference.borrow()),
                value => super::ops::pure_truthy(value),
            };
            truthy.map(|b| !b)
        })?
        .unwrap_or(Some(true))
    } else {
        query_plain_dimension_isset(array, key)
    }
}

#[inline]
pub(crate) fn query_plain_dimension_isset(
    array: &crate::array::ZArray,
    key: &Zval,
) -> Option<bool> {
    let found = query_plain_dimension(array, key, |value| match value {
        Zval::Ref(reference) => !reference.borrow().is_null(),
        value => !value.is_null(),
    })?;
    Some(found.unwrap_or(false))
}

#[inline(always)]
pub(crate) fn query_plain_dimension_get(
    arr: &crate::array::ZArray,
    key: &Zval,
) -> Option<Option<Zval>> {
    arr.read_dimension(key)
}

/// A successful lookup cannot emit a diagnostic or invoke PHP. A missing
/// ordinary read must leave both operands intact for the warning handler.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum DimensionRead {
    Read,
    Silent,
    Isset,
    Empty,
}

impl DimensionRead {
    #[inline]
    pub(crate) fn for_op(op: &Op) -> Self {
        match op.code {
            Opcode::FetchDimIs => Self::Silent,
            Opcode::IssetIsEmptyDimObj if op.ext & 1 != 0 => Self::Empty,
            Opcode::IssetIsEmptyDimObj => Self::Isset,
            _ => Self::Read,
        }
    }

    #[inline(always)]
    pub(crate) fn query(self, container: &Zval, key: &Zval) -> Option<Zval> {
        // Plain reads need neither reference borrows nor predicate handling.
        // A missing ordinary offset still reaches diagnostics with both inputs intact.
        if matches!(self, Self::Read | Self::Silent) {
            let found = match (container, key) {
                (Zval::Arr(array), _) => match array.read_dimension(key) {
                    Some(value) => value,
                    None => return self.query_general(container, key),
                },
                (Zval::Str(string), Zval::Long(offset)) => {
                    string_byte(string, *offset).map(|byte| Zval::Str(ZStr::one_byte(byte)))
                }
                _ => return self.query_general(container, key),
            };
            return found.or_else(|| (self == Self::Silent).then_some(Zval::Null));
        }
        self.query_general(container, key)
    }

    fn query_general(self, container: &Zval, key: &Zval) -> Option<Zval> {
        let inner;
        let container = if let Zval::Ref(r) = container {
            inner = r.borrow();
            &*inner
        } else {
            container
        };
        let index;
        let key = if let Zval::Ref(r) = key {
            index = r.borrow();
            &*index
        } else {
            key
        };
        let found = match (container, key) {
            (Zval::Arr(array), _) => match self {
                Self::Isset | Self::Empty => {
                    return query_plain_dimension_predicate(array, key, self == Self::Empty)
                        .map(Zval::Bool);
                }
                _ => array.read_dimension(key)?,
            },
            (Zval::Str(string), Zval::Long(offset)) => {
                string_byte(string, *offset).map(|byte| match self {
                    Self::Isset => Zval::Bool(true),
                    Self::Empty => Zval::Bool(byte == b'0'),
                    _ => Zval::Str(ZStr::one_byte(byte)),
                })
            }
            _ => return None,
        };
        found.or_else(|| match self {
            Self::Read => None,
            Self::Silent => Some(Zval::Null),
            Self::Isset | Self::Empty => Some(Zval::Bool(self == Self::Empty)),
        })
    }
}

#[inline]
fn string_byte(string: &ZStr, offset: i64) -> Option<u8> {
    let index = if offset < 0 {
        string.len() as i64 + offset
    } else {
        offset
    };
    string.get(usize::try_from(index).ok()?).copied()
}

#[inline(always)]
fn fused_plain_array_scalar_write(slots: &mut [Zval], arr_slot: u32, value_slot: u32) -> bool {
    let value = match slots.get(value_slot as usize) {
        Some(Zval::Long(value)) => *value,
        _ => return false,
    };
    let Some(Zval::Arr(owner)) = slots.get_mut(arr_slot as usize) else {
        return false;
    };
    let Some(array) = ArrayHandle::get_mut(owner) else {
        return false;
    };
    array.overwrite_packed_long(0, value)
}

#[inline(always)]
fn fused_plain_array_append_scalar_write(
    slots: &mut [Zval],
    arr_slot: u32,
    value_slot: u32,
) -> bool {
    let value = match slots.get(value_slot as usize) {
        Some(Zval::Long(value)) => *value,
        _ => return false,
    };
    let Some(Zval::Arr(owner)) = slots.get_mut(arr_slot as usize) else {
        return false;
    };
    let Some(array) = ArrayHandle::get_mut(owner) else {
        return false;
    };
    array.push_reserved(|| Zval::Long(value))
}

#[inline(always)]
fn fused_reference_array_scalar_write(slots: &mut [Zval], arr_slot: u32, value_slot: u32) -> bool {
    let value = match slots.get(value_slot as usize) {
        Some(Zval::Long(value)) => *value,
        _ => return false,
    };
    let Some(Zval::Ref(reference)) = slots.get(arr_slot as usize) else {
        return false;
    };
    let Ok(mut target) = reference.0.val.try_borrow_mut() else {
        return false;
    };
    let Zval::Arr(owner) = &mut *target else {
        return false;
    };
    let Some(array) = ArrayHandle::get_mut(&mut *owner) else {
        return false;
    };
    array.overwrite_packed_scalar(0, Zval::Long(value))
}

#[inline(always)]
fn fused_reference_array_append_scalar_write(
    slots: &mut [Zval],
    arr_slot: u32,
    value_slot: u32,
) -> bool {
    let value = match slots.get(value_slot as usize) {
        Some(Zval::Long(value)) => *value,
        _ => return false,
    };
    let Some(Zval::Ref(reference)) = slots.get(arr_slot as usize) else {
        return false;
    };
    let Ok(mut target) = reference.0.val.try_borrow_mut() else {
        return false;
    };
    let Zval::Arr(owner) = &mut *target else {
        return false;
    };
    let Some(array) = ArrayHandle::get_mut(owner) else {
        return false;
    };
    array.push_reserved(|| Zval::Long(value))
}

#[inline(always)]
fn fused_property_array_scalar_write(
    scope: Option<crate::class::ClassId>,
    slots: &mut [Zval],
    oa: &OpArray,
    ops: &[Op],
    ip: usize,
) -> bool {
    let begin = &ops[ip];
    let Some(property) = ops.get(ip + 1) else {
        return false;
    };
    let Some(dim) = ops.get(ip + 2) else {
        return false;
    };
    let Some(data) = ops.get(ip + 3) else {
        return false;
    };
    let Operand::Cv(object_slot) = begin.op1 else {
        return false;
    };
    let Operand::Cv(value_slot) = data.op1 else {
        return false;
    };
    if begin.ext != crate::opcode::path_base::VAR
        || property.code != Opcode::PathObj
        || dim.code != Opcode::AssignDim
        || dim.op1 != Operand::Path
        || !dim.result.is_unused()
        || data.code != Opcode::OpData
        || !matches!(
            dim.op2,
            Operand::Const(index)
                if matches!(oa.literals.get(index as usize), Some(Zval::Long(0)))
        )
    {
        return false;
    }
    let Some(Zval::Long(value)) = slots.get(value_slot as usize) else {
        return false;
    };
    let value = *value;
    let Some(Zval::Obj(object)) = slots.get(object_slot as usize) else {
        return false;
    };
    let Some(slot) = super::objects::path_property_slot(object, scope, oa, property, true) else {
        return false;
    };
    let mut props = object.props.borrow_mut();
    let Zval::Arr(owner) = &mut props[slot] else {
        return false;
    };
    let Some(array) = ArrayHandle::get_mut(owner) else {
        return false;
    };
    array.overwrite_packed_scalar(0, Zval::Long(value))
}

/// The caller checks the result slot and decides whether to fuse a branch.
/// Only consume temporaries that cannot run a destructor on their last drop.
#[inline]
pub(crate) fn read_dimension_slots(slots: &mut [Zval], literals: &[Zval], op: &Op) -> Option<Zval> {
    let container = match op.op1 {
        Operand::Const(i) => &literals[i as usize],
        Operand::Cv(i) => &slots[i as usize],
        Operand::Tmp(i) => match &slots[i as usize] {
            v @ Zval::Str(_) => v,
            v @ Zval::Arr(a) if ArrayHandle::strong_count(a) > 1 => v,
            _ => return None,
        },
        _ => return None,
    };
    let key = match op.op2 {
        Operand::Const(i) => &literals[i as usize],
        Operand::Cv(i) => &slots[i as usize],
        Operand::Tmp(i) => match &slots[i as usize] {
            v @ (Zval::Long(_) | Zval::Str(_)) => v,
            _ => return None,
        },
        _ => return None,
    };
    let result = DimensionRead::for_op(op).query(container, key)?;
    for operand in [op.op2, op.op1] {
        if let Operand::Tmp(i) = operand {
            write_slot_fast(&mut slots[i as usize], Zval::Undef);
        }
    }
    Some(result)
}

#[inline(never)]
fn fused_bitand_dimension(
    slots: &[Zval],
    literals: &[Zval],
    ops: &[Op],
    ip: usize,
) -> Option<(u32, u32, Zval)> {
    let op = ops.get(ip)?;
    let fetch = ops.get(ip + 1)?;
    if fetch.code != Opcode::FetchDimR || !matches!(fetch.ext, 0 | 1) || fetch.op2 != op.result {
        return None;
    }
    let read = |operand| match operand {
        Operand::Cv(i) | Operand::Tmp(i) => slots.get(i as usize),
        Operand::Const(i) => literals.get(i as usize),
        _ => None,
    };
    let (Zval::Long(left), Zval::Long(right)) = (read(op.op1)?, read(op.op2)?) else {
        return None;
    };
    let Operand::Tmp(key_slot) = op.result else {
        return None;
    };
    let Operand::Tmp(result) = fetch.result else {
        return None;
    };
    if key_slot == result
        || !slot_is_safe_overwrite(slots.get(key_slot as usize)?)
        || !slot_is_safe_overwrite(slots.get(result as usize)?)
    {
        return None;
    }
    let array = match fetch.op1 {
        Operand::Cv(i) => match slots.get(i as usize)? {
            Zval::Arr(array) => array,
            _ => return None,
        },
        Operand::Const(i) => match literals.get(i as usize)? {
            Zval::Arr(array) => array,
            _ => return None,
        },
        _ => return None,
    };
    let value = array.query_int(left & right, Zval::deref)?;
    Some((key_slot, result, value))
}

#[inline(always)]
fn fused_bitand_dimension_add(
    slots: &[Zval],
    literals: &[Zval],
    ops: &[Op],
    ip: usize,
) -> Option<(u32, u32, u32, u32, i64, bool)> {
    let op = ops.get(ip)?;
    let fetch = ops.get(ip + 1)?;
    let add = ops.get(ip + 2)?;
    let Operand::Tmp(key_slot) = op.result else {
        return None;
    };
    let Operand::Tmp(result) = fetch.result else {
        return None;
    };
    let Operand::Cv(acc) = add.op1 else {
        return None;
    };
    let Operand::Tmp(add_temp) = add.result else {
        return None;
    };
    if key_slot == result
        || key_slot == add_temp
        || key_slot == acc
        || result == add_temp
        || result == acc
        || add_temp == acc
    {
        return None;
    }
    let temps_undef = slots.get(key_slot as usize)?.is_undef()
        && slots.get(result as usize)?.is_undef()
        && slots.get(add_temp as usize)?.is_undef();
    if !temps_undef
        && (!slot_is_safe_overwrite(slots.get(key_slot as usize)?)
            || !slot_is_safe_overwrite(slots.get(result as usize)?)
            || !slot_is_safe_overwrite(slots.get(add_temp as usize)?))
    {
        return None;
    }
    let left = local_or_literal_int(slots, literals, op.op1)?;
    let right = local_or_literal_int(slots, literals, op.op2)?;
    let array = match fetch.op1 {
        Operand::Cv(i) => match slots.get(i as usize)? {
            Zval::Arr(array) => array,
            _ => return None,
        },
        Operand::Const(i) => match literals.get(i as usize)? {
            Zval::Arr(array) => array,
            _ => return None,
        },
        _ => return None,
    };
    let Zval::Long(value) = array.query_int(left & right, Zval::deref)? else {
        return None;
    };
    let Zval::Long(current) = slots.get(acc as usize)? else {
        return None;
    };
    let sum = current.checked_add(value)?;
    Some((key_slot, result, add_temp, acc, sum, temps_undef))
}

#[inline(always)]
fn fused_foreach_add(
    slots: &[Zval],
    cold: Option<&mut super::FrameCold>,
    ops: &[Op],
    ip: usize,
) -> Option<(u32, u32, u32, i64, i64)> {
    let fetch = ops.get(ip)?;
    let add = ops.get(ip + 1)?;
    let Operand::Tmp(iter) = fetch.op1 else {
        return None;
    };
    let Operand::Cv(dst) = fetch.op2 else {
        return None;
    };
    let Operand::Cv(acc) = add.op1 else {
        return None;
    };
    let Operand::Tmp(add_temp) = add.result else {
        return None;
    };
    if dst == acc
        || dst == add_temp
        || acc == add_temp
        || !slot_is_safe_overwrite(slots.get(dst as usize)?)
        || !slot_is_safe_overwrite(slots.get(add_temp as usize)?)
    {
        return None;
    }
    let cold = cold?;
    let (next, value) = {
        let (id, iterator) = cold.iters.last_mut()?;
        if *id != iter {
            return None;
        }
        let super::iter::FeIter::Arr { arr, pos } = iterator else {
            return None;
        };
        let (next, _, value) = arr.next_valid_entry(*pos, false)?;
        let Zval::Long(value) = value else {
            return None;
        };
        (next, value)
    };
    let Zval::Long(current) = slots.get(acc as usize)? else {
        return None;
    };
    let sum = current.checked_add(value)?;
    let (id, super::iter::FeIter::Arr { pos, .. }) = cold.iters.last_mut()? else {
        return None;
    };
    if *id != iter {
        return None;
    }
    *pos = next;
    Some((dst, add_temp, acc, value, sum))
}

#[inline(always)]
fn fused_property_add(
    this: Option<&crate::object::ZObj>,
    scope: Option<crate::class::ClassId>,
    slots: &[Zval],
    oa: &OpArray,
    ops: &[Op],
    ip: usize,
) -> Option<(u32, u32, u32, i64)> {
    let fetch = ops.get(ip)?;
    let add = ops.get(ip + 1)?;
    let Operand::Tmp(result) = fetch.result else {
        return None;
    };
    let Operand::Cv(acc) = add.op1 else {
        return None;
    };
    let Operand::Tmp(add_temp) = add.result else {
        return None;
    };
    if result == acc
        || result == add_temp
        || acc == add_temp
        || !slot_is_safe_overwrite(slots.get(result as usize)?)
        || !slot_is_safe_overwrite(slots.get(add_temp as usize)?)
    {
        return None;
    }
    let object = super::objects::property_receiver(this, slots, fetch.op1)?;
    if object.flags() & super::objects::PROPERTY_CACHE_BLOCKED_FLAGS != 0 {
        return None;
    }
    let offset = oa.property_cache.get(fetch.ext, object.ce().id, scope)?;
    let value = match object.props.borrow().get(offset)? {
        Zval::Long(value) => *value,
        _ => return None,
    };
    let Zval::Long(current) = slots.get(acc as usize)? else {
        return None;
    };
    let sum = current.checked_add(value)?;
    Some((result, add_temp, acc, sum))
}

#[inline(always)]
fn fused_count_add(slots: &mut [Zval], ops: &[Op], ip: usize) -> Option<()> {
    let count = &ops[ip];
    let add = &ops[ip + 1];
    let assign = &ops[ip + 2];
    let Operand::Cv(array_slot) = count.op1 else {
        return None;
    };
    let Operand::Tmp(count_temp) = count.result else {
        return None;
    };
    let (Operand::Cv(acc), Operand::Tmp(add_temp)) = (add.op1, add.result) else {
        return None;
    };
    if add.op2 != count.result
        || assign.op1 != add.op1
        || assign.op2 != add.result
        || count_temp == add_temp
        || count_temp == acc
        || add_temp == acc
        || !slot_is_safe_overwrite(slots.get(count_temp as usize)?)
        || !slot_is_safe_overwrite(slots.get(add_temp as usize)?)
    {
        return None;
    }
    let Zval::Arr(array) = slots.get(array_slot as usize)? else {
        return None;
    };
    let Zval::Long(current) = slots.get(acc as usize)? else {
        return None;
    };
    let size = i64::try_from(array.len()).ok()?;
    let sum = current.checked_add(size)?;
    write_slot_fast(&mut slots[acc as usize], Zval::Long(sum));
    write_slot_fast(&mut slots[count_temp as usize], Zval::Undef);
    write_slot_fast(&mut slots[add_temp as usize], Zval::Undef);
    Some(())
}

/// A case compares against a retained subject. Only the condition and the
/// branch's temporary are consumed. Keep the original two instructions
/// available for warnings, references and user-defined comparisons.
#[inline]
pub(crate) fn case_target(ops: &[Op], ip: usize) -> Option<usize> {
    let op = &ops[ip];
    let branch = ops.get(ip + 1)?;
    (matches!(op.result, Operand::Tmp(_))
        && branch.code == Opcode::JmpNz
        && branch.op1 == op.result
        && branch.jmp as usize > ip + 1)
        .then_some(branch.jmp as usize)
}

#[inline]
pub(crate) fn scalar_case(slots: &mut [Zval], literals: &[Zval], op: &Op) -> Option<bool> {
    let Operand::Tmp(dst) = op.result else {
        return None;
    };
    if !slot_is_safe_overwrite(&slots[dst as usize]) {
        return None;
    }
    let read = |operand| match operand {
        Operand::Const(i) => Some(&literals[i as usize]),
        Operand::Cv(i) | Operand::Tmp(i) => Some(&slots[i as usize]),
        _ => None,
    };
    let a = read(op.op1)?;
    let b = read(op.op2)?;
    let matched = scalar_case_matches(a, b, op.code == Opcode::CaseStrict)?;
    #[cfg(feature = "vm-profile")]
    crate::vm_profile::count(|c| &c.case_comparisons);
    if let Operand::Tmp(i) = op.op2 {
        slots[i as usize] = Zval::Undef;
    }
    slots[dst as usize] = Zval::Undef;
    Some(matched)
}

#[inline]
pub(crate) fn scalar_case_matches(a: &Zval, b: &Zval, strict: bool) -> Option<bool> {
    Some(match (a, b) {
        (Zval::Bool(x), Zval::Bool(y)) => x == y,
        (Zval::Long(x), Zval::Long(y)) => x == y,
        (Zval::Double(x), Zval::Double(y)) => x == y,
        (Zval::Null, Zval::Null) => true,
        (Zval::Str(x), Zval::Str(y)) => {
            // Distinct byte strings can compare equal only as numbers.
            // Every numeric prefix, including whitespace, is at most '9'.
            x == y
                || (!strict
                    && x.first().is_some_and(|&c| c <= b'9')
                    && y.first().is_some_and(|&c| c <= b'9')
                    && super::ops::smart_strcmp(x, y) == 0)
        }
        _ if strict
            && slot_is_safe_overwrite(a)
            && slot_is_safe_overwrite(b)
            && !a.is_undef()
            && !b.is_undef() =>
        {
            false
        }
        _ => return None,
    })
}

/// The compiler has already verified the internal target. Borrow only
/// stable inputs here. Temporaries need FREE_OP2 before FREE_OP1 and a
/// diagnostic may change either operand before the handler resumes.
#[inline]
fn borrowed_key_test(slots: &[Zval], literals: &[Zval], op: &Op) -> Option<bool> {
    let read = |operand| match operand {
        Operand::Cv(i) => Some(&slots[i as usize]),
        Operand::Tmp(i) => {
            let v = &slots[i as usize];
            can_release_slot(v).then_some(v)
        }
        Operand::Const(i) => Some(&literals[i as usize]),
        _ => None,
    };
    let key = read(op.op1)?;
    let array = read(op.op2)?;
    // The query releases both reference borrows before returning. On
    // failure the ordinary handler can report errors and reenter PHP.
    let found = array_key_exists_fast(array, key)?;
    #[cfg(feature = "vm-profile")]
    if matches!(array, Zval::Ref(_)) || matches!(key, Zval::Ref(_)) {
        crate::vm_profile::count(|c| &c.borrowed_key_references);
    }
    Some(found)
}

/// Boolean conversion that cannot warn or invoke PHP. Temporary containers
/// still need normal destruction and NAN must report its conversion warning.
#[inline(always)]
fn plain_truth(slots: &[Zval], literals: &[Zval], operand: Operand) -> Option<bool> {
    let value = match operand {
        Operand::Tmp(i) | Operand::Cv(i) => &slots[i as usize],
        Operand::Const(i) => &literals[i as usize],
        _ => return None,
    };
    match value {
        Zval::Bool(b) => Some(*b),
        Zval::Null => Some(false),
        Zval::Long(n) => Some(*n != 0),
        Zval::Double(n) if !n.is_nan() => Some(*n != 0.0),
        Zval::Str(s) => Some(!s.is_empty() && s.as_bytes() != b"0"),
        Zval::Arr(a) if !matches!(operand, Operand::Tmp(_)) => Some(!a.is_empty()),
        Zval::Obj(o) if matches!(operand, Operand::Cv(_)) && !o.ce().has_internal_handlers => {
            Some(true)
        }
        _ => None,
    }
}

/// Predicate inputs may be borrowed until the test completes. A temporary
/// must also be safe to release without entering a user handler.
#[inline]
fn predicate_input<'a>(
    slots: &'a [Zval],
    literals: &'a [Zval],
    operand: Operand,
) -> Option<&'a Zval> {
    match operand {
        Operand::Const(i) => Some(&literals[i as usize]),
        Operand::Cv(i) => match &slots[i as usize] {
            Zval::Undef | Zval::Ref(_) => None,
            v => Some(v),
        },
        Operand::Tmp(i) => {
            let v = &slots[i as usize];
            (slot_is_safe_overwrite(v) && !v.is_undef()).then_some(v)
        }
        _ => None,
    }
}

/// A plain predicate can supply the next boolean conversion or
/// short-circuit jump directly. Other uses follow the usual temporary
/// store, including its guarded move to an immediately assigned local.
#[inline(always)]
fn store_predicate(slots: &mut [Zval], ops: &[Op], ip: usize, dst: u32, test: bool) -> usize {
    if let Some(next) = ops.get(ip + 1)
        && next.op1 == Operand::Tmp(dst)
        && let Some(target) = store_truth(slots, ops, ip + 1, test)
    {
        return target;
    }
    store_temporary(slots, ops, ip, dst, Zval::Bool(test))
}

/// Consume a plain condition, preserving the boolean result of a
/// short-circuit expression even when the right operand is skipped.
#[inline(always)]
fn store_truth(slots: &mut [Zval], ops: &[Op], ip: usize, test: bool) -> Option<usize> {
    let op = &ops[ip];
    let Operand::Tmp(dst) = op.result else {
        return None;
    };
    let (next, target) = match op.code {
        Opcode::JmpZEx | Opcode::JmpNzEx if test == (op.code == Opcode::JmpNzEx) => {
            (op.jmp as usize, op.ext)
        }
        Opcode::JmpZEx | Opcode::JmpNzEx => (ip + 1, 0),
        Opcode::Bool | Opcode::BoolNot => (ip + 1, if test { op.jmp } else { op.ext }),
        _ => return None,
    };
    if next <= ip || !slot_is_safe_overwrite(&slots[dst as usize]) {
        return None;
    }
    if let Operand::Tmp(i) = op.op1
        && i != dst
    {
        write_slot_fast(&mut slots[i as usize], Zval::Undef);
    }
    // The prepared target consumes this temporary on a forward branch.
    // Backedges still poll in the ordinary conditional jump handler.
    if target != 0 {
        write_slot_fast(&mut slots[dst as usize], Zval::Undef);
        return Some(target as usize);
    }
    let value = Zval::Bool(test ^ (op.code == Opcode::BoolNot));
    if matches!(op.code, Opcode::Bool | Opcode::BoolNot) {
        return Some(store_temporary(slots, ops, ip, dst, value));
    }
    write_slot_fast(&mut slots[dst as usize], value);
    Some(next)
}

/// Construct a by-value element without materializing the intermediate
/// array in a second owner. Leave diagnostic and reference reads to rd().
fn try_array_element(slots: &mut [Zval], literals: &[Zval], op: &Op) -> bool {
    use crate::array::Key;

    let Operand::Tmp(dst) = op.result else {
        return false;
    };
    let init = op.code == Opcode::InitArray;
    let target = &slots[dst as usize];
    if init {
        if !slot_is_safe_overwrite(target) {
            return false;
        }
    } else if !matches!(target, Zval::Arr(_)) {
        return false;
    }
    let key = match op.op2 {
        Operand::Unused => None,
        Operand::Const(i) => match &literals[i as usize] {
            Zval::Long(k) => Some(Key::Int(*k)),
            Zval::Str(k) => Some(Key::from_zstr(k)),
            _ => return false,
        },
        _ => return false,
    };
    let value = match op.op1 {
        Operand::Const(i) => literals[i as usize].clone(),
        Operand::Cv(i) if !matches!(slots[i as usize], Zval::Undef | Zval::Ref(_)) => {
            slots[i as usize].clone()
        }
        Operand::Tmp(i) if i != dst && !slots[i as usize].is_ref() => {
            std::mem::take(&mut slots[i as usize])
        }
        _ => return false,
    };
    if init && key.is_none() && op.ext == 0 {
        let array = crate::array::ZArray::from_exact_values(std::iter::once(value));
        write_slot_fast(&mut slots[dst as usize], Zval::arr(array));
        return true;
    }
    if init {
        write_slot_fast(
            &mut slots[dst as usize],
            Zval::arr(crate::array::ZArray::for_literal((op.ext >> 1) as usize)),
        );
    }
    let Zval::Arr(array) = &mut slots[dst as usize] else {
        unreachable!();
    };
    let array = ArrayHandle::make_mut(array);
    if let Some(key) = key {
        array.set(key, value);
    } else if let Err(value) = array.native_push(value) {
        // A saturated next index can still be occupied. Restore the operand
        // before letting the ordinary handler issue the error.
        if let Operand::Tmp(i) = op.op1 {
            slots[i as usize] = value;
        }
        return false;
    }
    true
}

/// Borrow a disjoint suffix while consuming a temporary prefix. If both
/// operands name the same slot, keep both reads live until concat finishes.
#[inline]
fn concat_operands(slots: &mut [Zval], literals: &[Zval], op: &Op) -> Option<ZStr> {
    if let Operand::Tmp(i) = op.op1 {
        let pair = match op.op2 {
            Operand::Const(j) => Some((&mut slots[i as usize], &literals[j as usize])),
            Operand::Cv(j) | Operand::Tmp(j) => slots
                .get_disjoint_mut([i as usize, j as usize])
                .ok()
                .map(|[left, right]| (left, &*right)),
            _ => None,
        };
        if let Some((left @ Zval::Str(_), Zval::Str(suffix))) = pair {
            let Zval::Str(mut text) = std::mem::take(left) else {
                unreachable!()
            };
            text.append(suffix);
            return Some(text);
        }
    }
    let read = |operand| match operand {
        Operand::Const(i) => Some(&literals[i as usize]),
        Operand::Cv(i) | Operand::Tmp(i) => Some(&slots[i as usize]),
        _ => None,
    };
    let result = super::ops::plain_concat(read(op.op1)?, read(op.op2)?)?;
    if let Operand::Tmp(i) = op.op1 {
        write_slot_fast(&mut slots[i as usize], Zval::Undef);
    }
    Some(result)
}

/// Interpolation evaluates each part in order. Extend the existing
/// accumulator only for parts that cannot issue conversion diagnostics.
fn try_rope(slots: &mut [Zval], literals: &[Zval], op: &Op) -> bool {
    let Operand::Tmp(dst) = op.result else {
        return false;
    };
    let init = op.code == Opcode::RopeInit;
    let part = if init { op.op1 } else { op.op2 };
    let (target, source) = match part {
        Operand::Const(i) => (&mut slots[dst as usize], &literals[i as usize]),
        Operand::Cv(i) | Operand::Tmp(i) => {
            let Ok([target, source]) = slots.get_disjoint_mut([dst as usize, i as usize]) else {
                return false;
            };
            (target, &*source)
        }
        _ => return false,
    };
    if init && slot_is_safe_overwrite(target) {
        let value = match source {
            Zval::Str(s) => s.clone(),
            Zval::Long(n) => ZStr::from_integer(*n),
            _ => return false,
        };
        write_slot_fast(target, Zval::Str(value));
    } else if !init
        && op.op1 == op.result
        && let Zval::Str(acc) = target
    {
        match source {
            Zval::Str(s) => acc.extend_from_slice(s),
            Zval::Long(n) => acc.extend_from_slice(itoa::Buffer::new().format(*n).as_bytes()),
            _ => return false,
        }
    } else {
        return false;
    }
    if let Operand::Tmp(i) = part {
        write_slot_fast(&mut slots[i as usize], Zval::Undef);
    }
    true
}

/// Recycled frames retain their iterator capacity. Check for a free
/// cursor before moving a temporary array into the snapshot.
#[inline(never)]
fn start_array_iteration(
    slots: &mut [Zval],
    literals: &[Zval],
    op: &Op,
    ip: usize,
    cold: &mut Option<Box<super::FrameCold>>,
    recycle: impl FnOnce() -> Option<Box<super::FrameCold>>,
) -> Option<usize> {
    let Operand::Tmp(iter) = op.result else {
        return None;
    };
    let source = match op.op1 {
        Operand::Cv(i) | Operand::Tmp(i) => &slots[i as usize],
        Operand::Const(i) => &literals[i as usize],
        _ => return None,
    };
    let Zval::Arr(arr) = source else {
        return None;
    };
    if arr.is_empty() {
        if let Operand::Tmp(i) = op.op1 {
            if ArrayHandle::strong_count(arr) == 1 {
                return None;
            }
            slots[i as usize] = Zval::Undef;
        }
        return Some(op.jmp as usize);
    }
    if !slot_is_safe_overwrite(&slots[iter as usize]) {
        return None;
    }
    if cold.is_none() {
        *cold = recycle();
    }
    let iters = &mut cold.as_deref_mut()?.iters;
    if iters.len() == iters.capacity() || iters.iter().any(|(id, _)| *id == iter) {
        return None;
    }
    let arr = if let Operand::Tmp(i) = op.op1 {
        let Zval::Arr(value) = std::mem::take(&mut slots[i as usize]) else {
            unreachable!()
        };
        value
    } else {
        arr.clone()
    };
    iters.push((iter, super::iter::FeIter::Arr { arr, pos: 0 }));
    write_slot_fast(&mut slots[iter as usize], Zval::Long(0));
    Some(ip + 1)
}

/// Only retire OP_DATA after a successful write. The ordinary handler
/// still needs the original source if the integer operation overflows.
#[inline(never)]
fn try_integer_property_update(
    oa: &OpArray,
    scope: Option<crate::class::ClassId>,
    this: Option<&crate::object::ZObj>,
    slots: &mut [Zval],
    ip: usize,
) -> Option<usize> {
    let op = &oa.ops[ip];
    let result = match op.result {
        Operand::Unused => None,
        Operand::Tmp(i) if slot_is_safe_overwrite(&slots[i as usize]) => Some(i),
        _ => return None,
    };
    let (last, source, rhs) = if op.code == Opcode::AssignObjOp {
        let data = oa.ops[ip + 1].op1;
        let value = match data {
            Operand::Cv(i) | Operand::Tmp(i) => &slots[i as usize],
            Operand::Const(i) => &oa.literals[i as usize],
            _ => return None,
        };
        let Zval::Long(n) = value else {
            return None;
        };
        (ip + 1, data, *n)
    } else {
        (ip, Operand::Unused, 1)
    };
    let value = super::objects::update_integer_property(oa, scope, this, slots, op, rhs)?;
    if let Operand::Tmp(i) = source {
        write_slot_fast(&mut slots[i as usize], Zval::Undef);
    }
    Some(match result {
        Some(i) => store_temporary(slots, &oa.ops, last, i, Zval::Long(value)),
        None => last + 1,
    })
}

/// Only borrow inputs that do not have to be consumed by the comparison.
#[inline(always)]
pub(super) fn local_or_literal_int(
    slots: &[Zval],
    literals: &[Zval],
    operand: Operand,
) -> Option<i64> {
    let value = match operand {
        Operand::Cv(i) => &slots[i as usize],
        Operand::Const(i) => &literals[i as usize],
        _ => return None,
    };
    match value {
        Zval::Long(n) => Some(*n),
        _ => None,
    }
}

#[inline]
fn paired_property_integer_operands(
    first: Option<i64>,
    second: Option<i64>,
    op1: Operand,
    op2: Operand,
    first_tmp: u32,
    second_tmp: u32,
) -> Option<(i64, i64)> {
    if first_tmp == second_tmp {
        return None;
    }
    let (first, second) = (first?, second?);
    match (op1, op2) {
        (Operand::Tmp(left), Operand::Tmp(right)) if left == first_tmp && right == second_tmp => {
            Some((first, second))
        }
        (Operand::Tmp(left), Operand::Tmp(right)) if left == second_tmp && right == first_tmp => {
            Some((second, first))
        }
        _ => None,
    }
}

/// Borrow a declared integer for a comparison. Both temporary slots may
/// still contain unrelated scalars from earlier branches. The fused path
/// can skip writing either slot, so neither may hold a live owner.
#[inline(always)]
fn integer_property_operands(
    property: &Zval,
    slots: &[Zval],
    literals: &[Zval],
    cmp: &Op,
    dst: u32,
) -> Option<(i64, i64, u32, Option<u32>)> {
    let (Zval::Long(value), Operand::Tmp(result)) = (property, cmp.result) else {
        return None;
    };
    if !slot_has_no_owner(&slots[dst as usize]) || !slot_has_no_owner(&slots[result as usize]) {
        return None;
    }
    let other = if cmp.op1 == Operand::Tmp(dst) {
        cmp.op2
    } else if cmp.op2 == Operand::Tmp(dst) {
        cmp.op1
    } else {
        return None;
    };
    let (n, consumed) = match other {
        Operand::Tmp(i) if i != dst && i != result => match slots[i as usize] {
            Zval::Long(n) => (n, Some(i)),
            _ => return None,
        },
        _ => (local_or_literal_int(slots, literals, other)?, None),
    };
    let (x, y) = if other == cmp.op2 {
        (*value, n)
    } else {
        (n, *value)
    };
    Some((x, y, result, consumed))
}

/// An implicit append to a unique packed local has no displaced value.
/// Resolve the destination before copying or moving the source. Self-appends
/// need the usual separation and reference handling.
#[inline(never)]
fn append_dimension(slots: &mut [Zval], literals: &[Zval], target: u32, data: Operand) -> bool {
    let target = target as usize;
    if let Operand::Const(i) = data {
        let Zval::Arr(owner) = &mut slots[target] else {
            return false;
        };
        return ArrayHandle::get_mut(owner)
            .is_some_and(|array| array.push_reserved(|| literals[i as usize].clone()));
    }
    let (Operand::Cv(i) | Operand::Tmp(i)) = data else {
        return false;
    };
    let Ok([Zval::Arr(owner), source]) = slots.get_disjoint_mut([target, i as usize]) else {
        return false;
    };
    if matches!(source, Zval::Undef | Zval::Ref(_) | Zval::Indirect(_)) {
        return false;
    }
    ArrayHandle::get_mut(owner).is_some_and(|array| {
        array.push_reserved(|| match data {
            Operand::Tmp(_) => std::mem::take(source),
            _ => source.clone(),
        })
    })
}

/// Overwrite an existing scalar without separating, promoting or growing
/// the table. Leave both operands untouched if normal assignment is needed.
#[inline]
fn overwrite_dimension(
    slots: &mut [Zval],
    literals: &[Zval],
    target: u32,
    offset: Operand,
    data: Operand,
) -> bool {
    if offset.is_unused() {
        return append_dimension(slots, literals, target, data);
    }
    let value = match data {
        Operand::Cv(i) | Operand::Tmp(i) => &slots[i as usize],
        Operand::Const(i) => &literals[i as usize],
        _ => return false,
    };
    if !matches!(
        value,
        Zval::Long(_) | Zval::Double(_) | Zval::Bool(_) | Zval::Null
    ) {
        return false;
    }
    let value = value.clone();
    let key = match offset {
        Operand::Cv(i) | Operand::Tmp(i) => &slots[i as usize],
        Operand::Const(i) => &literals[i as usize],
        _ => return false,
    };
    let updated = match key {
        Zval::Long(i) => {
            let i = *i;
            let replace = |slot: &mut Zval| {
                let Zval::Arr(owner) = slot else {
                    return false;
                };
                let Some(array) = ArrayHandle::get_mut(owner) else {
                    return false;
                };
                array.overwrite_int_scalar(i, value)
            };
            match &mut slots[target as usize] {
                Zval::Ref(reference) => replace(&mut reference.borrow_mut()),
                slot => replace(slot),
            }
        }
        Zval::Str(name) => {
            let int_key = crate::array::numeric_key(name.as_bytes());
            if let Some(i) = int_key {
                let replace = |slot: &mut Zval| {
                    let Zval::Arr(owner) = slot else {
                        return false;
                    };
                    let Some(array) = ArrayHandle::get_mut(owner) else {
                        return false;
                    };
                    array.overwrite_int_scalar(i, value)
                };
                match &mut slots[target as usize] {
                    Zval::Ref(reference) => replace(&mut reference.borrow_mut()),
                    slot => replace(slot),
                }
            } else {
                // Avoid cloning `ZStr` on string-keyed overwrite!
                let key_idx = match offset {
                    Operand::Cv(i) | Operand::Tmp(i) if i != target => Some(i as usize),
                    _ => None,
                };
                if let Some(ki) = key_idx {
                    let (target_slot, key_slot) = if (target as usize) < ki {
                        let (lo, hi) = slots.split_at_mut(ki);
                        (&mut lo[target as usize], &hi[0])
                    } else {
                        let (lo, hi) = slots.split_at_mut(target as usize);
                        (&mut hi[0], &lo[ki])
                    };
                    let Zval::Str(name_ref) = key_slot else {
                        unreachable!()
                    };
                    let replace = |slot: &mut Zval| {
                        let Zval::Arr(owner) = slot else {
                            return false;
                        };
                        let Some(array) = ArrayHandle::get_mut(owner) else {
                            return false;
                        };
                        array.overwrite_string_scalar(name_ref, value)
                    };
                    match target_slot {
                        Zval::Ref(reference) => replace(&mut reference.borrow_mut()),
                        slot => replace(slot),
                    }
                } else if let Operand::Const(ci) = offset {
                    let Zval::Str(name_ref) = &literals[ci as usize] else {
                        unreachable!()
                    };
                    let replace = |slot: &mut Zval| {
                        let Zval::Arr(owner) = slot else {
                            return false;
                        };
                        let Some(array) = ArrayHandle::get_mut(owner) else {
                            return false;
                        };
                        array.overwrite_string_scalar(name_ref, value)
                    };
                    match &mut slots[target as usize] {
                        Zval::Ref(reference) => replace(&mut reference.borrow_mut()),
                        slot => replace(slot),
                    }
                } else {
                    let cloned = name.clone();
                    let replace = |slot: &mut Zval| {
                        let Zval::Arr(owner) = slot else {
                            return false;
                        };
                        let Some(array) = ArrayHandle::get_mut(owner) else {
                            return false;
                        };
                        array.overwrite_string_scalar(&cloned, value)
                    };
                    match &mut slots[target as usize] {
                        Zval::Ref(reference) => replace(&mut reference.borrow_mut()),
                        slot => replace(slot),
                    }
                }
            }
        }
        _ => return false,
    };
    if updated {
        for operand in [offset, data] {
            if let Operand::Tmp(i) = operand {
                write_slot_fast(&mut slots[i as usize], Zval::Undef);
            }
        }
    }
    updated
}

/// The outer bucket and both array owners must remain exclusive. Only
/// the reserved push may move a temporary, after the last fallible check.
/// Aliases of either owner force separation by the ordinary handler.
#[inline(never)]
fn append_nested(
    slots: &mut [Zval],
    literals: &[Zval],
    target: u32,
    key: &crate::array::Key,
    data: Operand,
) -> Option<bool> {
    fn push(
        root: &mut Zval,
        key: &crate::array::Key,
        scalar: bool,
        value: impl FnOnce() -> Zval,
    ) -> Option<bool> {
        let Zval::Arr(root) = root else { return None };
        ArrayHandle::get_mut(root)?.try_update_unshared(key, |bucket| {
            let mut cell;
            let inner = match bucket {
                Zval::Arr(inner) => inner,
                // The ordinary path uses ReferenceOwner::read, whose pin
                // releases without a GC notification. Borrowing the cell
                // has the same effect while appending a scalar, which
                // cannot introduce a cycle or invoke a callback.
                Zval::Ref(r) if scalar && !r.has_sources() => {
                    cell = r.0.val.try_borrow_mut().ok()?;
                    let Zval::Arr(inner) = &mut *cell else {
                        return None;
                    };
                    inner
                }
                _ => return None,
            };
            Some(ArrayHandle::get_mut(inner)?.push_reserved(value))
        })
    }

    let target = target as usize;
    if let Operand::Const(i) = data {
        let value = &literals[i as usize];
        return push(
            &mut slots[target],
            key,
            slot_is_safe_overwrite(value),
            || value.clone(),
        );
    }
    let (Operand::Cv(i) | Operand::Tmp(i)) = data else {
        return None;
    };
    let [root, source] = slots.get_disjoint_mut([target, i as usize]).ok()?;
    if !matches!(
        source,
        Zval::Null | Zval::Long(_) | Zval::Double(_) | Zval::Bool(_) | Zval::Str(_) | Zval::Arr(_)
    ) {
        return None;
    }
    push(root, key, !matches!(source, Zval::Arr(_)), || match data {
        Operand::Tmp(_) => std::mem::take(source),
        _ => source.clone(),
    })
}

/// Update a local array, optionally through one nested dimension. Only
/// borrows of live, unshared slots are permitted. The general write path
/// handles separation, key conversions, references and overflow.
fn try_dimension_update(
    frame: &mut super::Frame,
    literals: &[Zval],
    ops: &[Op],
    ip: usize,
) -> Option<u32> {
    use crate::array::Key;
    use crate::compile::expr::{DEC_POST, DEC_PRE, INC_POST, INC_PRE};

    let begin = &ops[ip];
    let Operand::Cv(target) = begin.op1 else {
        return None;
    };
    let read = |operand| match operand {
        Operand::Cv(i) => Some(&frame.slots[i as usize]),
        Operand::Const(i) => Some(&literals[i as usize]),
        _ => None,
    };
    let key = |operand| match read(operand)? {
        Zval::Long(i) => Some(Key::Int(*i)),
        Zval::Str(s) => Some(Key::from_zstr(s)),
        _ => None,
    };
    let (outer, op, mut consumed) = if begin.code == Opcode::PathBegin {
        let dim = ops.get(ip + 1)?;
        let op = ops.get(ip + 2)?;
        if begin.ext != path_base::VAR
            || dim.code != Opcode::PathDim
            || dim.op1 != Operand::Path
            || op.op1 != Operand::Path
            || !matches!(op.code, Opcode::IncDecDim | Opcode::AssignDim)
            || frame.cold.as_ref().is_some_and(|cold| {
                !matches!(cold.path.base, PathBase::None) || !cold.path.segs.is_empty()
            })
        {
            return None;
        }
        (Some(key(dim.op2)?), op, 3)
    } else {
        (None, begin, 1)
    };
    if op.code == Opcode::AssignDim && op.op2.is_unused() && op.result.is_unused() {
        let data = ops.get(ip + 3)?;
        if data.code != Opcode::OpData {
            return None;
        }
        let applied = append_nested(
            &mut frame.slots,
            literals,
            target,
            outer.as_ref()?,
            data.op1,
        );
        #[cfg(feature = "vm-profile")]
        crate::vm_profile::count(match applied {
            Some(true) => |c| &c.nested_append_hits,
            Some(false) => |c| &c.nested_append_storage_misses,
            None => |c| &c.nested_append_guard_misses,
        });
        return (applied == Some(true)).then_some(4);
    }
    let inner = key(op.op2)?;
    let dest = match op.result {
        Operand::Tmp(i) if slot_is_safe_overwrite(&frame.slots[i as usize]) => Some(i),
        Operand::Unused => None,
        _ => return None,
    };
    let replacement = if op.code == Opcode::AssignDim {
        let data = ops.get(ip + 3)?;
        if dest.is_some() || data.code != Opcode::OpData {
            return None;
        }
        consumed += 1;
        match read(data.op1)? {
            v @ (Zval::Long(_) | Zval::Double(_) | Zval::Bool(_) | Zval::Null) => Some(v.clone()),
            _ => return None,
        }
    } else {
        None
    };
    let update = |container: &mut Zval| {
        let Zval::Arr(owner) = container else {
            return None;
        };
        let array = ArrayHandle::get_mut(owner)?;
        if let Some(value) = replacement {
            let written = match inner {
                Key::Int(i) => usize::try_from(i)
                    .is_ok_and(|index| array.overwrite_packed_scalar(index, value)),
                Key::Str(name) => array.overwrite_string_scalar(&name, value),
            };
            return written.then_some(0);
        }
        array.try_update_unshared(&inner, |slot| {
            let Zval::Long(current) = slot else {
                return None;
            };
            let old = *current;
            *current = match op.ext {
                INC_PRE | INC_POST => old.checked_add(1)?,
                DEC_PRE | DEC_POST => old.checked_sub(1)?,
                _ => return None,
            };
            Some(if matches!(op.ext, INC_PRE | DEC_PRE) {
                *current
            } else {
                old
            })
        })
    };
    let root = &mut frame.slots[target as usize];
    let result = if let Some(outer) = outer {
        let Zval::Arr(owner) = root else {
            return None;
        };
        ArrayHandle::get_mut(owner)?.try_update_unshared(&outer, update)?
    } else {
        update(root)?
    };
    if let Some(i) = dest {
        write_slot_fast(&mut frame.slots[i as usize], Zval::Long(result));
    }
    Some(consumed)
}

/// The regular numeric handlers check operands, overflow and references.
/// Only the fused comparison may run here, never its general result store.
/// Disallow even shared containers on FREE and ASSIGN while parents are absent.
// Keep the opcode filter visible to run_ops::<true> so the compiler
// can eliminate unreachable handlers from that specialization.
#[inline(always)]
pub(super) fn parked_scalar(op: &Op, slots: &[Zval], literals: &[Zval]) -> bool {
    match op.code {
        Opcode::AssignOp | Opcode::PreInc | Opcode::PostInc | Opcode::PreDec | Opcode::PostDec => {
            true
        }
        Opcode::IsSmaller | Opcode::IsSmallerOrEqual => op.ext == crate::opcode::FUSE_NEXT_BRANCH,
        Opcode::Free => {
            matches!(op.op1, Operand::Tmp(i) if matches!(slots[i as usize], Zval::Null))
        }
        Opcode::Assign => {
            op.result.is_unused()
                && matches!(op.op1, Operand::Cv(i) if matches!(slots[i as usize], Zval::Undef | Zval::Null | Zval::Long(_)))
                && matches!(op.op2, Operand::Const(i) if matches!(literals[i as usize], Zval::Long(_)))
        }
        _ => false,
    }
}

#[inline(always)]
fn checked_integer_result(code: Opcode, x: i64, y: i64) -> Option<i64> {
    match code {
        Opcode::Add => x.checked_add(y),
        Opcode::Sub => x.checked_sub(y),
        Opcode::Mul => x.checked_mul(y),
        _ => None,
    }
}

/// Validate both inputs before retiring any temporary. References and
/// user conversions need the ordinary read and assignment handlers.
#[inline(always)]
fn try_numeric(slots: &mut [Zval], literals: &[Zval], ops: &[Op], ip: usize) -> Option<usize> {
    let op = &ops[ip];
    let (code, dst) = match (op.code, op.result) {
        (Opcode::BwAnd | Opcode::BwOr | Opcode::BwXor, Operand::Tmp(dst)) => (op.code, dst),
        _ => op.numeric_target()?,
    };
    let read = |operand| match operand {
        Operand::Cv(i) | Operand::Tmp(i) => Some(&slots[i as usize]),
        Operand::Const(i) => Some(&literals[i as usize]),
        _ => None,
    };
    let (Some(a), Some(b)) = (read(op.op1), read(op.op2)) else {
        return None;
    };
    // A compound assignment overwrites its integer left operand. A
    // separate result slot must be checked before consuming either input.
    // Overflow falls through to the usual floating-point promotion.
    if let (Zval::Long(x), Zval::Long(y)) = (a, b)
        && let Some(n) = checked_integer_result(code, *x, *y)
    {
        let assign = op.code == Opcode::AssignOp;
        if !assign && !slot_is_safe_overwrite(&slots[dst as usize]) {
            return None;
        }
        if !assign
            && let Some(next) = ops.get(ip + 1)
            && next.code == Opcode::Assign
            && next.op1 == op.op1
            && next.op2 == op.result
            && next.result.is_unused()
            && let Operand::Cv(target) = op.op1
            && target != dst
        {
            // `CV = CV + scalar` has no observable state between ADD and
            // ASSIGN. Keep the temporary undefined and commit directly to
            // the original CV, matching the existing compound-assignment
            // fast path while preserving all overflow/reference fallbacks.
            write_slot_fast(&mut slots[target as usize], Zval::Long(n));
            return Some(ip + 2);
        }
        for operand in [op.op1, op.op2] {
            if let Operand::Tmp(i) = operand
                && i != dst
            {
                write_slot_fast(&mut slots[i as usize], Zval::Undef);
            }
        }
        if assign {
            write_slot_fast(&mut slots[dst as usize], Zval::Long(n));
            return Some(ip + 1);
        }
        return Some(store_temporary(slots, ops, ip, dst, Zval::Long(n)));
    }
    if !slot_is_safe_overwrite(&slots[dst as usize]) {
        return None;
    }
    let bitwise = matches!(code, Opcode::BwAnd | Opcode::BwOr | Opcode::BwXor);
    let value = if bitwise {
        let (Zval::Long(x), Zval::Long(y)) = (a, b) else {
            return None;
        };
        Zval::Long(match code {
            Opcode::BwAnd => x & y,
            Opcode::BwOr => x | y,
            _ => x ^ y,
        })
    } else {
        super::ops::plain_numeric_result(code, a, b)?
    };
    for operand in [op.op1, op.op2] {
        if let Operand::Tmp(i) = operand
            && i != dst
        {
            write_slot_fast(&mut slots[i as usize], Zval::Undef);
        }
    }
    if bitwise {
        // A bit test often feeds a conditional directly. Only consume a
        // forward jump here so the backedge still polls interrupts.
        if let Some(branch) = ops.get(ip + 1)
            && branch.op1 == op.result
            && let Zval::Long(bits) = value
        {
            if matches!(branch.code, Opcode::JmpZ | Opcode::JmpNz) && branch.jmp as usize > ip + 1 {
                write_slot_fast(&mut slots[dst as usize], Zval::Undef);
                return Some(if (bits != 0) == (branch.code == Opcode::JmpNz) {
                    branch.jmp as usize
                } else {
                    ip + 2
                });
            }
            if let Some(next) = store_truth(slots, ops, ip + 1, bits != 0) {
                return Some(next);
            }
        }
    } else if !op.result.is_unused() {
        return Some(store_temporary(slots, ops, ip, dst, value));
    }
    write_slot_fast(&mut slots[dst as usize], value);
    Some(ip + 1)
}

#[inline(always)]
fn fused_integer_loop(
    slots: &[Zval],
    literals: &[Zval],
    ops: &[Op],
    ip: usize,
) -> Option<(u32, i64, u32, i64, bool, usize)> {
    let add = ops.get(ip)?;
    if add.ext != crate::opcode::FUSE_INTEGER_LOOP {
        return None;
    }
    let increment = ops.get(ip + 2)?;
    let compare = ops.get(ip + 3)?;
    let branch = ops.get(ip + 4)?;
    let Operand::Cv(acc) = add.op1 else {
        return None;
    };
    let Operand::Cv(counter) = increment.op1 else {
        return None;
    };
    let Operand::Tmp(add_temp) = add.result else {
        return None;
    };
    let Operand::Tmp(compare_temp) = compare.result else {
        return None;
    };
    if !slots.get(add_temp as usize)?.is_undef() || !slots.get(compare_temp as usize)?.is_undef() {
        return None;
    }
    let Zval::Long(left) = slots.get(acc as usize)? else {
        return None;
    };
    let right = local_or_literal_int(slots, literals, add.op2)?;
    let sum = left.checked_add(right)?;
    let Zval::Long(current) = slots.get(counter as usize)? else {
        return None;
    };
    let next = current.checked_add(1)?;
    let limit = match compare.op2 {
        Operand::Cv(i) if i == acc => sum,
        Operand::Cv(i) if i == counter => next,
        operand => local_or_literal_int(slots, literals, operand)?,
    };
    Some((acc, sum, counter, next, next < limit, branch.jmp as usize))
}

#[inline(always)]
fn fused_integer_accum_loop(
    slots: &[Zval],
    literals: &[Zval],
    ops: &[Op],
    ip: usize,
) -> Option<(u32, i64, u32, i64, bool, usize)> {
    let add = ops.get(ip)?;
    if add.ext != crate::opcode::FUSE_INTEGER_ACCUM_LOOP {
        return None;
    }
    let assign = ops.get(ip + 1)?;
    let increment = ops.get(ip + 2)?;
    let compare = ops.get(ip + 3)?;
    let branch = ops.get(ip + 4)?;
    let Operand::Cv(acc) = assign.op1 else {
        return None;
    };
    let Operand::Cv(counter) = increment.op1 else {
        return None;
    };
    let Operand::Tmp(add_temp) = add.result else {
        return None;
    };
    let Operand::Tmp(compare_temp) = compare.result else {
        return None;
    };
    if !slots.get(add_temp as usize)?.is_undef() || !slots.get(compare_temp as usize)?.is_undef() {
        return None;
    }
    let Zval::Long(left) = slots.get(acc as usize)? else {
        return None;
    };
    let Zval::Long(current) = slots.get(counter as usize)? else {
        return None;
    };
    let addend = local_or_literal_int(slots, literals, add.op2)?;
    let term = current.checked_add(addend)?;
    let sum = left.checked_add(term)?;
    let next = current.checked_add(1)?;
    let limit = match compare.op2 {
        Operand::Cv(i) if i == acc => sum,
        Operand::Cv(i) if i == counter => next,
        operand => local_or_literal_int(slots, literals, operand)?,
    };
    Some((acc, sum, counter, next, next < limit, branch.jmp as usize))
}

#[inline(always)]
pub(crate) fn slot_is_safe_overwrite(slot: &Zval) -> bool {
    matches!(
        slot,
        Zval::Undef | Zval::Null | Zval::Bool(_) | Zval::Long(_) | Zval::Double(_) | Zval::Str(_)
    )
}

/// Shared arrays retain their elements. A shared object already in the GC
/// buffer cannot enqueue a destructor or trigger a new root collection.
#[inline(always)]
pub(crate) fn can_release_slot(slot: &Zval) -> bool {
    match slot {
        Zval::Arr(a) => ArrayHandle::strong_count(a) > 1,
        Zval::Obj(o) => o.is_buffered_and_shared(),
        _ => slot_is_safe_overwrite(slot),
    }
}

/// Continue a run of declared writes while the receiver and its storage
/// cannot change. A miss leaves the first uncommitted assignment intact.
fn write_adjacent_properties(
    oa: &OpArray,
    scope: Option<crate::class::ClassId>,
    object: &crate::object::ZObj,
    props: &mut [Zval],
    locals: &[Zval],
    mut ip: usize,
) -> usize {
    let class = object.ce().id;
    // mark_adjacent_property_consumers proved the next instruction pair
    // uses the same receiver, a literal property and a local or literal RHS.
    while oa.ops[ip - 1].jmp != 0 {
        let assign = &oa.ops[ip];
        let data = &oa.ops[ip + 1];
        let Some((slot, accepted)) = oa.property_cache.get_write(assign.jmp, class, scope) else {
            break;
        };
        // Only the original handler may consume temporaries or update a
        // reference. No callback can run while the property table is borrowed.
        let value = match data.op1 {
            Operand::Const(i) => &oa.literals[i as usize],
            Operand::Cv(i) => &locals[i as usize],
            _ => break,
        };
        if object.slot_flag(slot) != 0
            || matches!(value, Zval::Undef | Zval::Ref(_) | Zval::Indirect(_))
            || !accepted.accepts(value)
            || !can_release_slot(&props[slot])
        {
            break;
        }
        write_slot_fast(&mut props[slot], value.clone());
        ip += 2;
    }
    ip
}

/// The caller has checked the incoming value and the property site. A
/// reference can still carry type constraints from other declarations.
/// Releasing a reference handle after a scalar write cannot add a GC root.
#[inline(never)]
fn overwrite_property_reference(
    reference: &crate::zval::ZRef,
    source: Operand,
    locals: &[Zval],
    literals: &[Zval],
    temps: &mut [Zval],
) -> bool {
    if reference.has_sources() {
        return false;
    }
    let mut current = reference.borrow_mut();
    if !can_release_slot(&current) {
        return false;
    }
    let value = match source {
        Operand::Cv(i) => &locals[i as usize],
        Operand::Const(i) => &literals[i as usize],
        Operand::Tmp(_) => &temps[0],
        _ => return false,
    };
    if reference.0.gc_idx.get() == 0 && !slot_is_safe_overwrite(value) {
        return false;
    }
    let value = if matches!(source, Operand::Tmp(_)) {
        std::mem::take(&mut temps[0])
    } else {
        value.clone()
    };
    write_slot_fast(&mut current, value);
    true
}

/// Like zval_ptr_dtor_nogc, release the outer handle without registering
/// a possible root. A final release still destroys nested values normally.
fn release_operand_nogc(value: Zval) {
    match value {
        Zval::Obj(object) => object.drop_borrow(),
        Zval::Ref(reference) => reference.drop_borrow(),
        value => drop(value),
    }
}

#[inline(always)]
fn can_return_inline(fi: usize, base: usize, flags: u32, safepoint: u8) -> bool {
    fi > base
        && flags & (fflags::MAIN | fflags::GENERATOR | fflags::NESTED | fflags::CTOR) == 0
        && safepoint == 0
}

/// The result slot is empty. Only forward through an immediate by-value
/// return, optionally preceded by a type check requiring no conversion.
/// Any intervening cleanup or handler resumes ordinary execution.
#[inline]
fn forwards_return(frame: &super::Frame, code: &OpArray, next: &Op, value: &Zval) -> bool {
    if next.code == Opcode::Return {
        return true;
    }
    if next.code == Opcode::VerifyReturnType
        && let Operand::Tmp(dst) = next.result
        && frame.slots[dst as usize].is_undef()
        && let Some(ret) = code.ops.get(frame.ip as usize + 1)
        && ret.code == Opcode::Return
        && ret.op1 == next.result
    {
        return frame.func.ret_type.as_ref().is_none_or(|ty| {
            super::calls::accepts_plain_value_cached(ty, value, Some(&code.ret_ce_cache))
        });
    }
    false
}

#[inline(always)]
fn immediate_assignment(slots: &[Zval], next: &Op, tmp: u32) -> Option<u32> {
    if next.code == Opcode::Assign
        && next.op2 == Operand::Tmp(tmp)
        && next.result.is_unused()
        && let Operand::Cv(dst) = next.op1
        && can_release_slot(&slots[dst as usize])
    {
        Some(dst)
    } else {
        None
    }
}

/// The caller has validated the temporary and produced a non-reference value.
/// An immediately consumed result can move straight to an ordinary local.
#[inline(always)]
fn store_temporary(slots: &mut [Zval], ops: &[Op], ip: usize, tmp: u32, value: Zval) -> usize {
    if let Some(next) = ops.get(ip + 1)
        && let Some(dst) = immediate_assignment(slots, next, tmp)
    {
        write_slot_fast(&mut slots[tmp as usize], Zval::Undef);
        write_slot_fast(&mut slots[dst as usize], value);
        ip + 2
    } else {
        write_slot_fast(&mut slots[tmp as usize], value);
        ip + 1
    }
}

/// The lookup has already consumed its operands. Leave an empty temporary
/// untouched when the next opcode can use the value directly. Otherwise
/// materialize it and resume at the consumer, never repeat the lookup.
#[inline(always)]
fn store_dimension(slots: &mut [Zval], ops: &[Op], ip: usize, tmp: u32, value: Zval) -> usize {
    if matches!(value, Zval::Ref(_) | Zval::Undef) {
        write_slot_fast(&mut slots[tmp as usize], value);
        return ip + 1;
    }
    if let Some(next) = ops.get(ip + 1) {
        if next.code == Opcode::AssignOp
            && next.op2 == Operand::Tmp(tmp)
            && let Zval::Long(rhs) = value
            && slots[tmp as usize].is_undef()
            && let Some((code, dst)) = next.numeric_target()
            && let Zval::Long(lhs) = &mut slots[dst as usize]
            && let Some(n) = checked_integer_result(code, *lhs, rhs)
        {
            *lhs = n;
            return ip + 2;
        }
        if next.code == Opcode::Coalesce
            && next.op1 == Operand::Tmp(tmp)
            && next.jmp as usize > ip + 1
            && slots[tmp as usize].is_undef()
            && let Operand::Tmp(dst) = next.result
            && slots[dst as usize].is_undef()
        {
            if matches!(value, Zval::Null) {
                return ip + 2;
            }
            write_slot_fast(&mut slots[dst as usize], value);
            return next.jmp as usize;
        }
    }
    store_temporary(slots, ops, ip, tmp, value)
}

#[inline(always)]
fn slot_has_no_owner(slot: &Zval) -> bool {
    matches!(
        slot,
        Zval::Undef | Zval::Null | Zval::Bool(_) | Zval::Long(_) | Zval::Double(_)
    )
}

#[inline(always)]
fn write_slot_fast(slot: &mut Zval, val: Zval) {
    if slot_has_no_owner(slot) {
        std::mem::forget(std::mem::replace(slot, val));
    } else {
        *slot = val;
    }
}

/// Look up a previously resolved literal property. Late static binding and
/// closure rebinding can change the receiver and visibility independently.
#[inline]
fn cached_static_property(
    frame: &super::Frame,
    op: &Op,
) -> Option<(Rc<std::cell::RefCell<Zval>>, u32)> {
    let cache = &frame.oa.as_ref()?.property_cache;
    let scope = frame.scope.as_deref();
    let scope_id = scope.map(|s| s.id);
    let cell = |class: &crate::class::ClassEntry, index: usize, mask: u32| {
        if !class.statics_ready.get() {
            return None;
        }
        Some((class.statics.get(index)?.clone(), mask))
    };
    if matches!(op.op1, Operand::Const(_)) {
        let (id, index, mask) = cache.named_static(op.jmp, scope_id)?;
        return crate::class::query_class_by_id(id, |class| cell(class, index, mask))?;
    }
    let class = match op.ext & 0xff {
        fetch_class::SELF => scope?,
        fetch_class::PARENT => scope?.parent.as_deref()?,
        _ => frame.called_scope.as_deref()?,
    };
    let (index, write) = cache.get_write(op.jmp, class.id, scope_id)?;
    cell(class, index, write.mask)
}

impl Vm<'_> {
    // ---- operand access ---------------------------------------------------------------------

    #[inline(always)]
    pub(crate) fn lit(&self, fi: usize, i: u32) -> Zval {
        self.frames[fi].oa.as_ref().unwrap().literals[i as usize].clone()
    }

    pub(crate) fn undefined_cv(&mut self, fi: usize, i: u32) {
        let name = self.frames[fi].oa.as_ref().unwrap().vars[i as usize].clone();
        // an auto-global that was unset is reported as a global variable
        // (execute.c:undefined_offset_names / `$GLOBALS` fetch)
        if crate::compile::walk::is_auto_global(name.as_bytes()) {
            self.warn(format!(
                "Undefined global variable ${}",
                name.to_string_lossy()
            ));
        } else {
            self.warn(format!("Undefined variable ${}", name.to_string_lossy()));
        }
    }

    /// BP_VAR_R read (dereferenced).
    #[inline(always)]
    pub(crate) fn rd(&mut self, fi: usize, o: Operand) -> Zval {
        match o {
            Operand::Const(i) => self.lit(fi, i),
            Operand::Cv(i) => {
                let attached = self.frames[fi].flags & fflags::ATTACHED != 0;
                let (v, undef) = match &self.frames[fi].slots[i as usize] {
                    Zval::Undef => (Zval::Null, true),
                    // an attached CV aliases the caller's storage; while that
                    // cell is UNDEF the variable is still undefined
                    Zval::Ref(r) => {
                        let v = r.get();
                        let undef = attached && v.is_undef();
                        (v, undef)
                    }
                    v => (v.clone(), false),
                };
                if undef {
                    self.undefined_cv(fi, i);
                    return Zval::Null;
                }
                v
            }
            Operand::Tmp(i) => std::mem::take(&mut self.frames[fi].slots[i as usize]).unref(),
            Operand::Unused | Operand::Path => Zval::Null,
        }
    }

    /// BP_VAR_IS read: no undefined warning.
    #[inline]
    pub(crate) fn rd_is(&mut self, fi: usize, o: Operand) -> Zval {
        match o {
            Operand::Cv(i) => self.frames[fi].slots[i as usize].deref(),
            o => self.rd(fi, o),
        }
    }

    /// Raw read: keeps references (TMPs taken).
    #[inline]
    pub(crate) fn rd_raw(&mut self, fi: usize, o: Operand) -> Zval {
        match o {
            Operand::Const(i) => self.lit(fi, i),
            Operand::Cv(i) => self.frames[fi].slots[i as usize].clone(),
            Operand::Tmp(i) => std::mem::take(&mut self.frames[fi].slots[i as usize]),
            _ => Zval::Null,
        }
    }

    /// Read without consuming a TMP.
    #[inline]
    pub(crate) fn peek(&mut self, fi: usize, o: Operand) -> Zval {
        match o {
            Operand::Const(i) => self.lit(fi, i),
            Operand::Cv(i) | Operand::Tmp(i) => self.frames[fi].slots[i as usize].deref(),
            _ => Zval::Null,
        }
    }

    /// Include and eval share a cell with the same named variable in
    /// their caller. Count those transparent handles without cloning the
    /// cell. A second name or a typed property is a real PHP reference.
    fn match_subject_is_reference(&self, mut fi: usize, operand: Operand) -> bool {
        let Zval::Ref(cell) = self.slot(fi, operand) else {
            return false;
        };
        let Operand::Cv(mut cv) = operand else {
            return true;
        };
        if cell.has_sources() || self.frames[fi].flags & fflags::ATTACHED == 0 {
            return true;
        }
        let mut holders = 1;
        while fi > 0 && self.frames[fi].flags & fflags::ATTACHED != 0 {
            let code = self.frames[fi].oa.as_ref().unwrap();
            let name = code.vars[cv as usize].as_bytes();
            let caller = if code.auto_globals.contains(&cv) {
                0
            } else {
                fi - 1
            };
            if self.var_read(
                caller,
                name,
                |v| matches!(v, Zval::Ref(r) if crate::zval::ZRef::ptr_eq(r, cell)),
            ) != Some(true)
            {
                break;
            }
            holders += 1;
            let (owner, Some(slot)) = self.var_owner(caller, name) else {
                break;
            };
            fi = owner;
            cv = slot;
        }
        holders == 1 || cell.refcount() > holders
    }

    /// Borrow of a CV/TMP slot, no dereference and no warning.
    #[inline(always)]
    fn slot(&self, fi: usize, o: Operand) -> &Zval {
        match o {
            Operand::Cv(i) | Operand::Tmp(i) => &self.frames[fi].slots[i as usize],
            _ => &Zval::Undef,
        }
    }

    /// Borrow a plain integer operand without warnings, reference following or
    /// temporary ownership. Other types retain the ordinary operand read path.
    #[inline(always)]
    fn int_operand(&self, fi: usize, operand: Operand) -> Option<i64> {
        let value = match operand {
            Operand::Cv(_) | Operand::Tmp(_) => self.slot(fi, operand),
            Operand::Const(i) => &self.frames[fi].oa.as_ref().unwrap().literals[i as usize],
            _ => return None,
        };
        match value {
            Zval::Long(n) => Some(*n),
            _ => None,
        }
    }

    /// Borrow a plain numeric operand (Long or Double) as `(f64, is_double)`.
    #[inline(always)]
    fn num_operand(&self, fi: usize, operand: Operand) -> Option<(f64, bool)> {
        let value = match operand {
            Operand::Cv(_) | Operand::Tmp(_) => self.slot(fi, operand),
            Operand::Const(i) => &self.frames[fi].oa.as_ref().unwrap().literals[i as usize],
            _ => return None,
        };
        match value {
            Zval::Double(d) => Some((*d, true)),
            Zval::Long(n) => Some((*n as f64, false)),
            _ => None,
        }
    }

    #[inline(always)]
    fn borrowed_string(&self, fi: usize, operand: Operand) -> Option<&ZStr> {
        let value = match operand {
            Operand::Cv(_) => self.slot(fi, operand),
            Operand::Const(i) => &self.frames[fi].oa.as_ref().unwrap().literals[i as usize],
            _ => return None,
        };
        match value {
            Zval::Str(s) => Some(s),
            _ => None,
        }
    }

    #[inline(always)]
    pub(crate) fn set(&mut self, fi: usize, o: Operand, v: Zval) {
        #[cfg(feature = "vm-profile")]
        if matches!(o, Operand::Tmp(_)) {
            crate::vm_profile::count(|c| &c.tmp_writes);
        }
        match o {
            Operand::Tmp(i) | Operand::Cv(i) => {
                write_slot_fast(&mut self.frames[fi].slots[i as usize], v);
            }
            _ => {}
        }
    }

    /// Assign by value to a variable slot (assign_to_variable).
    #[inline(always)]
    pub(crate) fn assign_to_slot(
        &mut self,
        slot: impl Into<super::location::Slot>,
        v: Zval,
    ) -> Zval {
        let slot = slot.into();
        self.assign_to_location(
            v,
            |vm| {
                slot.read(vm, |value| match value {
                    Zval::Ref(reference) => Some(reference.clone()),
                    _ => None,
                })
            },
            |vm, value| slot.replace(vm, value),
        )
    }

    /// A direct property write already has a borrowed live object. Do not add
    /// a PHP owner solely to address its declared slot across type checks.
    pub(crate) fn assign_to_declared_slot(
        &mut self,
        object: &crate::object::ZObj,
        index: usize,
        value: Zval,
    ) -> Zval {
        self.assign_to_location(
            value,
            |_| match &object.props.borrow()[index] {
                Zval::Ref(reference) => Some(reference.clone()),
                _ => None,
            },
            |_, value| std::mem::replace(&mut object.props.borrow_mut()[index], value),
        )
    }

    /// A direct dynamic write does not retain the bucket across a callback:
    /// the reference branch retains the reference instead, and the plain
    /// branch replaces immediately. Keep its caller's existing object pin,
    /// without allocating metadata for an escaping location.
    pub(crate) fn assign_to_dynamic_slot(
        &mut self,
        object: &crate::object::ZObj,
        position: usize,
        value: Zval,
    ) -> Zval {
        self.assign_to_location(
            value,
            |_| {
                object
                    .dyn_props
                    .borrow()
                    .as_ref()
                    .unwrap()
                    .query_entry_at(position, |_, value| match value {
                        Zval::Ref(reference) => Some(reference.clone()),
                        _ => None,
                    })
                    .flatten()
            },
            |_, value| {
                object
                    .dyn_props
                    .borrow_mut()
                    .as_mut()
                    .unwrap()
                    .replace_at(position, value)
            },
        )
    }

    /// ASSIGN_DIM already owns a separated header and its RHS. A plain
    /// element replacement is immediate; a reference captures that reference
    /// before coercion. Neither path needs an escaping bucket descriptor.
    pub(crate) fn assign_to_array_slot(
        &mut self,
        array: &crate::array::ZArray,
        position: usize,
        value: Zval,
    ) -> Zval {
        self.assign_to_location(
            value,
            |_| {
                array
                    .query_entry_at(position, |_, value| match value {
                        Zval::Ref(reference) => Some(reference.clone()),
                        _ => None,
                    })
                    .flatten()
            },
            |_, value| array.native_replace_at(position, value),
        )
    }

    fn assign_to_location<R>(
        &mut self,
        value: Zval,
        reference: impl FnOnce(&Vm) -> Option<crate::zval::ZRef>,
        replace: impl FnOnce(&mut Vm, Zval) -> R,
    ) -> Zval {
        let value = value.unref();
        if let Some(reference) = reference(self) {
            if reference.has_sources() {
                return self.assign_to_typed_ref(&reference, value);
            }
            drop(reference.set(value.clone()));
        } else {
            drop(replace(self, value.clone()));
        }
        value
    }

    pub(crate) fn this_or_error(&mut self, fi: usize) -> Option<crate::object::ZObj> {
        match &self.frames[fi].this {
            Some(t) => Some(t.clone()),
            None => {
                self.plain_error("Using $this when not in object context");
                None
            }
        }
    }

    // ---- the loop -----------------------------------------------------------------------------

    /// Run until the frame stack shrinks to `base` frames.
    pub fn execute(&mut self, base: usize) {
        self.depth += 1;
        while self.frames.len() > base {
            if self.abandoning {
                self.bailout = true;
                self.exiting = true;
            }
            if self.main_finished
                && self
                    .frames
                    .last()
                    .is_some_and(|f| f.flags & fflags::MAIN != 0)
            {
                break;
            }
            if self.exiting || self.bailout {
                while self.frames.len() > base
                    && !self
                        .frames
                        .last()
                        .is_some_and(|f| f.flags & fflags::MAIN != 0)
                {
                    self.pop_frame_silent();
                }
                break;
            }
            if self.exception.is_some() {
                // control moved to a catch/finally op, which runs with the
                // exception still pending (like HANDLE_EXCEPTION)
                if !self.handle_exception(base) {
                    break;
                }
            }
            let fi = self.frames.len() - 1;
            let oa = match &self.frames[fi].oa {
                Some(o) => o.clone(),
                None => break,
            };
            // Coverage and diagnostic overrides require individual opcode boundaries.
            #[cfg(any(feature = "ext-pcov", feature = "ext-xdebug"))]
            let observe = !self.can_skip_dispatch_for_coverage();
            #[cfg(not(any(feature = "ext-pcov", feature = "ext-xdebug")))]
            let observe = false;
            if observe || self.const_expr_loc.is_some() || self.delayed_oom.is_some() {
                self.run_observed_ops(fi, &oa, !observe);
            } else {
                self.run_ops::<false>(base, fi, oa);
            }
        }
        self.depth -= 1;
    }

    /// Deliver a plain by-value return. Keep real frames until their own
    /// RETURN, including the point where an unused result must be dropped.
    #[inline(always)]
    fn deliver_return(
        &mut self,
        base: usize,
        mut fi: usize,
        mut oa: OpArrayRef,
        mut untouched: u32,
        value: Zval,
    ) -> Option<(usize, OpArrayRef)> {
        loop {
            let ret = self.frames[fi].ret_op;
            let used = (oa.num_slots - untouched) as usize;
            if ret.is_unused() {
                drop(value);
                if self.safepoint.get() & crate::safepoint::DTORS != 0 {
                    self.run_dtors_safe();
                }
                self.pop_or_recycle_frame_used(fi, used);
                break;
            }

            self.pop_or_recycle_frame_used(fi, used);
            let state = &mut **self;
            let expected_depth = state.frames.len() == fi;
            let caller = &mut state.frames[fi - 1];
            // An empty temporary can stay empty if the next instruction
            // consumes this value without callbacks.
            if fi > base
                && let Operand::Tmp(i) = ret
                && state.safepoint.get() == 0
                && !matches!(value, Zval::Undef | Zval::Ref(_))
                && let Some(code) = caller.oa.as_ref()
                && let Some(next) = code.ops.get(caller.ip as usize)
                && caller.slots[i as usize].is_undef()
            {
                if let Some(dst) = immediate_assignment(&caller.slots, next, i) {
                    write_slot_fast(&mut caller.slots[dst as usize], value);
                    caller.ip += 1;
                    break;
                }
                if next.op1 == ret
                    && state.exception.is_none()
                    && !state.exiting
                    && !state.bailout
                    && !state.abandoning
                    && state.delayed_oom.is_none()
                    && !crate::builtins::pcntl::interrupt_requested()
                {
                    if next.code == Opcode::SendVarEx
                        && let Some(call) = caller.calls.last_mut()
                        && call.accepts_return_value(next)
                    {
                        call.push_positional(&mut state.slot_pool, value);
                        caller.ip += 1;
                        break;
                    }
                    if expected_depth
                        && can_return_inline(fi - 1, base, caller.flags, state.safepoint.get())
                        && forwards_return(caller, code, next, &value)
                    {
                        fi -= 1;
                        oa = code.clone();
                        // The bound belongs only to the returning callee.
                        untouched = 0;
                        // Releasing the previous code can queue a destructor.
                        // Resume the caller with the value in its original slot.
                        if state.safepoint.get() != 0 {
                            write_slot_fast(&mut caller.slots[i as usize], value);
                            return Some((fi, oa));
                        }
                        continue;
                    }
                }
            }
            if let Operand::Tmp(i) | Operand::Cv(i) = ret {
                write_slot_fast(&mut caller.slots[i as usize], value);
            }
            break;
        }
        if self.safepoint.get() & crate::safepoint::DTORS != 0 {
            self.run_dtors_safe();
        }
        if fi > base
            && self.exception.is_none()
            && !self.exiting
            && !self.bailout
            && !self.abandoning
            && self.frames.len() == fi
        {
            return Some((fi - 1, self.frames[fi - 1].oa.clone()?));
        }
        None
    }

    /// A parked leaf uses the same opcode handlers, but must stop before
    /// any operation that may observe the stack, allocate or invoke PHP.
    pub(super) fn run_ops<const PARKED: bool>(
        &mut self,
        base: usize,
        mut fi: usize,
        mut oa: OpArrayRef,
    ) {
        let mut remaining = 16;
        let mut timeout_countdown = crate::timer::POLL_INTERVAL;
        'frame: loop {
            let ops: &[Op] = &oa.ops;
            let literals: &[Zval] = &oa.literals;
            let depth = fi + 1;
            let mut ip = self.frames[fi].ip as usize;

            // Loop metadata is fixed for this op array. Calls and safepoints
            // can change at each dispatch, so only hoist the structural test.
            #[cfg(all(
                not(target_os = "wasi"),
                any(target_arch = "aarch64", target_arch = "x86_64")
            ))]
            let has_loops = !PARKED && oa.jit().has_loops();

            // RECVs precede GENERATOR_CREATE, so a nonzero IP alone does
            // not identify a resume. Only a lifted frame owns a generator.
            // Its YIELD and GENERATOR_RETURN handlers must pop the real frame.
            #[cfg(all(
                not(target_os = "wasi"),
                any(target_arch = "aarch64", target_arch = "x86_64")
            ))]
            let method_frame = !oa.is_generator || self.frames[fi].flags & fflags::GENERATOR != 0;

            #[cfg(all(
                not(target_os = "wasi"),
                any(target_arch = "aarch64", target_arch = "x86_64")
            ))]
            if !PARKED
                && method_frame
                && !self.jit_has_local_events()
                && !crate::builtins::pcntl::asynchronous_interrupts_enabled()
                && self.frames[fi].flags
                    & (fflags::SHARED_SYMBOLS
                        | fflags::ATTACHED
                        | fflags::MAIN
                        | fflags::EVAL
                        | fflags::INCLUDE)
                    == 0
                && self.frames[fi].calls.is_empty()
            {
                let can_inline_ret = !oa.is_generator
                    && (fi > 0 || self.frames[fi].flags & fflags::NESTED != 0)
                    && !self.frames[fi].func.returns_ref();
                if let Some(outcome) = oa.jit().try_method_jit(
                    self,
                    fi,
                    &oa,
                    ip,
                    can_inline_ret,
                    &mut timeout_countdown,
                ) {
                    #[cfg(test)]
                    if oa.is_generator {
                        GENERATOR_JIT_RESUMES.set(GENERATOR_JIT_RESUMES.get() + 1);
                        assert!(!matches!(
                            outcome,
                            crate::jit::MethodRunOutcome::Returned(_)
                        ));
                    }
                    match outcome {
                        crate::jit::MethodRunOutcome::Returned(output) => {
                            let val = output.value;
                            let flags = self.frames[fi].flags;
                            if flags & fflags::NESTED != 0 {
                                let result = if flags & fflags::CTOR != 0 {
                                    drop(val);
                                    Zval::Null
                                } else {
                                    val
                                };
                                self.leave_frame(fi, result);
                                return;
                            }
                            if flags & fflags::CTOR != 0 {
                                let used = (oa.num_slots - output.untouched) as usize;
                                drop(val);
                                self.pop_or_recycle_frame_used(fi, used);
                                if self.safepoint.get() & crate::safepoint::DTORS != 0 {
                                    self.run_dtors_safe();
                                }
                                if fi > base
                                    && self.exception.is_none()
                                    && !self.exiting
                                    && !self.bailout
                                    && !self.abandoning
                                    && self.frames.len() == fi
                                    && let Some(next_oa) = self.frames[fi - 1].oa.clone()
                                {
                                    fi -= 1;
                                    oa = next_oa;
                                    continue 'frame;
                                }
                                return;
                            }
                            if let Some((next_fi, next_oa)) =
                                self.deliver_return(base, fi, oa, output.untouched, val)
                            {
                                fi = next_fi;
                                oa = next_oa;
                                continue 'frame;
                            }
                            return;
                        }
                        crate::jit::MethodRunOutcome::FrameDone => {
                            if self.frames.len() > base
                                && self.exception.is_none()
                                && !self.exiting
                                && !self.bailout
                                && !self.abandoning
                            {
                                let top = self.frames.len() - 1;
                                if let Some(next_oa) = self.frames[top].oa.clone() {
                                    fi = top;
                                    oa = next_oa;
                                    continue 'frame;
                                }
                            }
                            return;
                        }
                        crate::jit::MethodRunOutcome::ResumeAt(next_ip) => {
                            ip = next_ip;
                            if timeout_countdown == 0 {
                                timeout_countdown = crate::timer::POLL_INTERVAL;
                                self.frames[fi].ip = ip as u32;
                                if !self.timer_tick_at(true) {
                                    return;
                                }
                            }
                            if self.jit_has_local_events() {
                                self.frames[fi].ip = ip as u32;
                                return;
                            }
                            if ip >= ops.len() {
                                self.frames[fi].ip = ip as u32;
                                return;
                            }
                        }
                    }
                }
            }

            loop {
                #[cfg(all(
                    not(target_os = "wasi"),
                    any(target_arch = "aarch64", target_arch = "x86_64")
                ))]
                if has_loops
                    && !self.jit_has_local_events()
                    && !crate::builtins::pcntl::asynchronous_interrupts_enabled()
                    && self.frames[fi].flags & (fflags::SHARED_SYMBOLS | fflags::ATTACHED) == 0
                {
                    if let Some(next_ip) =
                        oa.jit().try_osr(self, fi, &oa, ip, &mut timeout_countdown)
                    {
                        ip = next_ip;
                        if timeout_countdown == 0 {
                            timeout_countdown = crate::timer::POLL_INTERVAL;
                            self.frames[fi].ip = ip as u32;
                            if !self.timer_tick_at(true) {
                                return;
                            }
                        }
                        continue;
                    }
                    if method_frame
                        && !self.main_finished
                        && self.frames[fi].calls.is_empty()
                        && self.frames[fi].flags
                            & (fflags::SHARED_SYMBOLS
                                | fflags::ATTACHED
                                | fflags::EVAL
                                | fflags::INCLUDE)
                            == 0
                        && let Some(outcome) =
                            oa.jit()
                                .try_method_jit_osr(self, fi, &oa, ip, &mut timeout_countdown)
                    {
                        match outcome {
                            crate::jit::MethodRunOutcome::Returned(_)
                            | crate::jit::MethodRunOutcome::FrameDone => {
                                return;
                            }
                            crate::jit::MethodRunOutcome::ResumeAt(next_ip) => {
                                ip = next_ip;
                                if timeout_countdown == 0 {
                                    timeout_countdown = crate::timer::POLL_INTERVAL;
                                    self.frames[fi].ip = ip as u32;
                                    if !self.timer_tick_at(true) {
                                        return;
                                    }
                                }
                                if self.main_finished
                                    || self.frames.len() != depth
                                    || self.jit_has_pending_events()
                                    || ip >= ops.len()
                                {
                                    self.frames[fi].ip = ip as u32;
                                    return;
                                }
                                continue;
                            }
                        }
                    }
                }
                let mut verified_source = None;
                #[cfg(all(
                    not(target_os = "wasi"),
                    any(target_arch = "aarch64", target_arch = "x86_64")
                ))]
                let mut osr_jump = false;
                // Keep the frame and its slots borrowed across pure opcodes.
                // Read signature and scope metadata only where it is used.
                {
                    let state = &mut **self;
                    // A reentrant helper always leaves this loop. Check stable
                    // control state once, but poll for heap work, asynchronous
                    // signals and the timer at each batched event boundary.
                    let mut checked_control = false;
                    macro_rules! can_batch_event_check {
                        () => {{
                            if !checked_control {
                                checked_control = state.exception.is_none()
                                    && !state.exiting
                                    && !state.bailout
                                    && !state.abandoning
                                    && state.delayed_oom.is_none();
                            }
                            checked_control
                                && timeout_countdown > 1
                                && state.safepoint.get() == 0
                                && !crate::builtins::pcntl::asynchronous_interrupts_enabled()
                        }};
                    }
                    #[cfg(all(
                        not(target_os = "wasi"),
                        any(target_arch = "aarch64", target_arch = "x86_64")
                    ))]
                    // A looping generator's first resume is already past
                    // the parameter prefix. Warm its framed method at a
                    // backedge once the dedicated loop JIT has declined it.
                    let allow_method_osr = has_loops
                        && state.frames[fi].flags & (fflags::MAIN | fflags::GENERATOR) != 0
                        && state.frames[fi].flags
                            & (fflags::SHARED_SYMBOLS
                                | fflags::ATTACHED
                                | fflags::EVAL
                                | fflags::INCLUDE)
                            == 0
                        && method_frame
                        && !state.main_finished
                        && state.frames[fi].calls.is_empty();
                    // Keep ip at the first unconsumed instruction until
                    // the branch is known to be safe to consume.
                    macro_rules! integer_branch {
                        ($at:expr, $code:expr, $x:expr, $y:expr) => {{
                            let at = $at;
                            let branch = &ops[at + 1];
                            let test = if $code == Opcode::IsSmaller {
                                $x < $y
                            } else {
                                $x <= $y
                            };
                            if test == (branch.code == Opcode::JmpNz) {
                                let target = branch.jmp as usize;
                                if target <= at + 1 {
                                    if !can_batch_event_check!() {
                                        break;
                                    }
                                    timeout_countdown -= 1;
                                    #[cfg(all(
                                        not(target_os = "wasi"),
                                        any(target_arch = "aarch64", target_arch = "x86_64")
                                    ))]
                                    if !PARKED
                                        && oa.jit().should_osr_at_backedge(target, allow_method_osr)
                                    {
                                        ip = target;
                                        osr_jump = true;
                                        break;
                                    }
                                }
                                ip = target;
                            } else {
                                ip = at + 2;
                            }
                        }};
                    }
                    let frame = &mut state.frames[fi];
                    let property_this = frame.this.as_ref();
                    let property_scope = frame.scope.as_ref().map(|scope| scope.id);
                    let slots: &mut [Zval] = &mut frame.slots;
                    'pure: loop {
                        let op = &ops[ip];
                        if PARKED {
                            if remaining == 0 || !parked_scalar(op, slots, literals) {
                                break;
                            }
                            remaining -= 1;
                        }
                        #[cfg(feature = "vm-profile")]
                        dispatch(op.code, DispatchStage::Inner);
                        match op.code {
                            Opcode::IsSmaller | Opcode::IsSmallerOrEqual
                                if op.ext == crate::opcode::FUSE_NEXT_BRANCH
                                    && let Some(x) =
                                        local_or_literal_int(slots, literals, op.op1)
                                    && let Some(y) =
                                        local_or_literal_int(slots, literals, op.op2)
                                    && let Operand::Tmp(dst) = op.result
                                    && matches!(
                                        slots[dst as usize],
                                        Zval::Undef
                                            | Zval::Bool(_)
                                            | Zval::Long(_)
                                            | Zval::Double(_)
                                            | Zval::Null
                                    ) =>
                            {
                                integer_branch!(ip, op.code, x, y);
                                continue;
                            }
                            Opcode::FusedBitAndFetchDimAdd
                                if let Some((
                                    key_slot,
                                    result,
                                    add_temp,
                                    acc,
                                    sum,
                                    temps_undef,
                                )) = fused_bitand_dimension_add(slots, literals, ops, ip) =>
                            {
                                if !temps_undef {
                                    write_slot_fast(&mut slots[key_slot as usize], Zval::Undef);
                                    write_slot_fast(&mut slots[result as usize], Zval::Undef);
                                    write_slot_fast(&mut slots[add_temp as usize], Zval::Undef);
                                }
                                write_slot_fast(&mut slots[acc as usize], Zval::Long(sum));
                                ip += 4;
                                continue;
                            }
                            Opcode::FusedBitAndFetchDim
                                if let Some((key_slot, result, value)) =
                                    fused_bitand_dimension(slots, literals, ops, ip) =>
                            {
                                write_slot_fast(&mut slots[key_slot as usize], Zval::Undef);
                                if matches!(value, Zval::Ref(_) | Zval::Undef) {
                                    write_slot_fast(&mut slots[result as usize], value);
                                    ip += 2;
                                } else {
                                    ip = store_temporary(slots, ops, ip + 1, result, value);
                                }
                                continue;
                            }
                            Opcode::FusedFeFetchAdd
                                if let Some((dst, add_temp, acc, value, sum)) =
                                    fused_foreach_add(
                                        slots,
                                        frame.cold.as_deref_mut(),
                                        ops,
                                        ip,
                                    ) =>
                            {
                                write_slot_fast(&mut slots[dst as usize], Zval::Long(value));
                                write_slot_fast(&mut slots[add_temp as usize], Zval::Undef);
                                let target = ops[ip + 3].jmp as usize;
                                write_slot_fast(&mut slots[acc as usize], Zval::Long(sum));
                                if !can_batch_event_check!() {
                                    ip = target;
                                    break;
                                }
                                timeout_countdown -= 1;
                                ip = target;
                                #[cfg(all(
                                    not(target_os = "wasi"),
                                    any(target_arch = "aarch64", target_arch = "x86_64")
                                ))]
                                if !PARKED
                                    && oa.jit().should_osr_at_backedge(target, allow_method_osr)
                                {
                                    osr_jump = true;
                                    break;
                                }
                                continue;
                            }
                            Opcode::FetchObjR
                                if op.jmp == crate::opcode::FUSE_PROPERTY_REDUCTION
                                    && let Some((result, add_temp, acc, sum)) =
                                        fused_property_add(
                                            property_this,
                                            property_scope,
                                            slots,
                                            &oa,
                                            ops,
                                            ip,
                                        ) =>
                            {
                                write_slot_fast(&mut slots[result as usize], Zval::Undef);
                                write_slot_fast(&mut slots[add_temp as usize], Zval::Undef);
                                write_slot_fast(&mut slots[acc as usize], Zval::Long(sum));
                                ip += 3;
                                continue;
                            }
                            Opcode::Add
                                if let Some((acc, sum, counter, next, repeat, target)) =
                                    fused_integer_loop(slots, literals, ops, ip) =>
                            {
                                write_slot_fast(&mut slots[acc as usize], Zval::Long(sum));
                                write_slot_fast(&mut slots[counter as usize], Zval::Long(next));
                                if repeat {
                                    if !can_batch_event_check!() {
                                        break;
                                    }
                                    timeout_countdown -= 1;
                                    ip = target;
                                    #[cfg(all(
                                        not(target_os = "wasi"),
                                        any(target_arch = "aarch64", target_arch = "x86_64")
                                    ))]
                                    if !PARKED
                                        && oa.jit().should_osr_at_backedge(target, allow_method_osr)
                                    {
                                        osr_jump = true;
                                        break;
                                    }
                                } else {
                                    ip += 5;
                                }
                                continue;
                            }
                            Opcode::Add
                                if let Some((acc, sum, counter, next, repeat, target)) =
                                    fused_integer_accum_loop(slots, literals, ops, ip) =>
                            {
                                write_slot_fast(&mut slots[acc as usize], Zval::Long(sum));
                                write_slot_fast(&mut slots[counter as usize], Zval::Long(next));
                                if repeat {
                                    if !can_batch_event_check!() {
                                        break;
                                    }
                                    timeout_countdown -= 1;
                                    ip = target;
                                    #[cfg(all(
                                        not(target_os = "wasi"),
                                        any(target_arch = "aarch64", target_arch = "x86_64")
                                    ))]
                                    if !PARKED
                                        && oa.jit().should_osr_at_backedge(target, allow_method_osr)
                                    {
                                        osr_jump = true;
                                        break;
                                    }
                                } else {
                                    ip += 5;
                                }
                                continue;
                            }
                            Opcode::Add
                            | Opcode::BwAnd
                            | Opcode::BwOr
                            | Opcode::BwXor
                            | Opcode::Sub
                            | Opcode::Mul
                            | Opcode::AssignOp
                            | Opcode::IsSmaller
                            | Opcode::IsSmallerOrEqual
                                if (!PARKED || op.code == Opcode::AssignOp)
                                    && let Some(next) = try_numeric(slots, literals, ops, ip) =>
                            {
                                ip = next;
                                continue;
                            }
                            Opcode::PathBegin
                                if state.exception.is_none()
                                    && state.safepoint.get() == 0
                                    && state.delayed_oom.is_none()
                                    && frame.cold.as_ref().is_none_or(|cold| {
                                        matches!(cold.path.base, PathBase::None)
                                            && cold.path.segs.is_empty()
                                    })
                                    && fused_property_array_scalar_write(
                                        property_scope,
                                        slots,
                                        &oa,
                                        ops,
                                        ip,
                                    ) =>
                            {
                                ip += 4;
                                continue;
                            }
                            Opcode::AssignDim
                                if op.result.is_unused()
                                    && op.op2.is_unused()
                                    && let Operand::Cv(arr_slot) = op.op1
                                    && let Some(data_op) = ops
                                        .get(ip + 1)
                                        .filter(|next| next.code == Opcode::OpData)
                                    && let Operand::Cv(value_slot) = data_op.op1
                                    && (fused_plain_array_append_scalar_write(
                                        slots, arr_slot, value_slot,
                                    ) || fused_reference_array_append_scalar_write(
                                        slots, arr_slot, value_slot,
                                    )) =>
                            {
                                ip += 2;
                                continue;
                            }
                            Opcode::AssignDim
                                if op.result.is_unused()
                                    && let Operand::Cv(arr_slot) = op.op1
                                    && let Operand::Const(key) = op.op2
                                    && matches!(
                                        literals.get(key as usize),
                                        Some(Zval::Long(0))
                                    )
                                    && let Some(data_op) = ops
                                        .get(ip + 1)
                                        .filter(|next| next.code == Opcode::OpData)
                                        .map(|next| next.op1)
                                    && let Operand::Cv(value_slot) = data_op
                                    && (fused_plain_array_scalar_write(
                                        slots, arr_slot, value_slot,
                                    ) || fused_reference_array_scalar_write(
                                        slots, arr_slot, value_slot,
                                    )) =>
                            {
                                ip += 2;
                                continue;
                            }
                            Opcode::PreInc | Opcode::PostInc | Opcode::PreDec | Opcode::PostDec
                                if op.result.is_unused()
                                    && let Operand::Cv(i) = op.op1
                                    && let Zval::Long(n) = &mut slots[i as usize] =>
                            {
                                let step = if matches!(op.code, Opcode::PreInc | Opcode::PostInc) {
                                    1
                                } else {
                                    -1
                                };
                                let Some(next) = n.checked_add(step) else {
                                    break;
                                };
                                *n = next;
                                ip += 1;
                                // The update is committed. Read the current bound
                                // every time and resume at the comparison on a miss.
                                if op.ext == crate::opcode::FUSE_NEXT_BRANCH {
                                    let cmp = &ops[ip];
                                    let bound = if step > 0 { cmp.op2 } else { cmp.op1 };
                                    let Some(limit) = local_or_literal_int(slots, literals, bound)
                                    else {
                                        continue;
                                    };
                                    let Operand::Tmp(dst) = cmp.result else {
                                        continue;
                                    };
                                    if !matches!(
                                        slots[dst as usize],
                                        Zval::Undef
                                            | Zval::Bool(_)
                                            | Zval::Long(_)
                                            | Zval::Double(_)
                                            | Zval::Null
                                    ) {
                                        continue;
                                    }
                                    let (x, y) = if step > 0 {
                                        (next, limit)
                                    } else {
                                        (limit, next)
                                    };
                                    if x < y || (x == y && cmp.code == Opcode::IsSmallerOrEqual) {
                                        if !can_batch_event_check!() {
                                            break;
                                        }
                                        timeout_countdown -= 1;
                                        let target = op.jmp as usize;
                                        ip = target;
                                        #[cfg(all(
                                            not(target_os = "wasi"),
                                            any(target_arch = "aarch64", target_arch = "x86_64")
                                        ))]
                                        if !PARKED
                                            && oa
                                                .jit()
                                                .should_osr_at_backedge(target, allow_method_osr)
                                        {
                                            osr_jump = true;
                                            break;
                                        }
                                    } else {
                                        ip += 2;
                                    }
                                }
                                continue;
                            }
                            Opcode::PreInc | Opcode::PostInc | Opcode::PreDec | Opcode::PostDec
                                if op.result.is_unused()
                                    && let Operand::Cv(i) = op.op1
                                    && let Zval::Double(n) = &mut slots[i as usize] =>
                            {
                                if matches!(op.code, Opcode::PreInc | Opcode::PostInc) {
                                    *n += 1.0;
                                } else {
                                    *n -= 1.0;
                                }
                                ip += 1;
                                continue;
                            }
                            Opcode::Case | Opcode::CaseStrict => {
                                // A table is indexed only at the first comparison. If the
                                // pair straddles an idle timer poll, renew its budget here
                                // instead of losing the index for the rest of the chain.
                                if timeout_countdown <= 2 {
                                    #[cfg(feature = "ext-parallel")]
                                    let parallel = state.parallel_interrupt.is_some();
                                    #[cfg(not(feature = "ext-parallel"))]
                                    let parallel = false;
                                    if !parallel
                                        && !state.timer.armed()
                                        && oa.case_dispatch.has_site(ip)
                                        && state.safepoint.get() == 0
                                        && state.exception.is_none()
                                        && state.delayed_oom.is_none()
                                        && !state.exiting
                                        && !state.bailout
                                        && !state.abandoning
                                        && !crate::builtins::pcntl::asynchronous_interrupts_enabled(
                                        )
                                        && !crate::builtins::pcntl::interrupt_requested()
                                    {
                                        timeout_countdown = crate::timer::POLL_INTERVAL;
                                        #[cfg(feature = "vm-profile")]
                                        crate::vm_profile::count(|c| &c.idle_case_polls);
                                    } else if timeout_countdown == 1 {
                                        break;
                                    }
                                }
                                // Compare the first label normally.  This preserves loose
                                // comparison semantics and lets a hit avoid hashing entirely;
                                // only a safe miss proceeds to the immutable dispatch table.
                                if let Some(target) = case_target(ops, ip)
                                    && let Some(matched) = scalar_case(slots, literals, op)
                                {
                                    timeout_countdown -= 1;
                                    if matched {
                                        ip = target;
                                    } else if !oa.case_dispatch.is_empty()
                                        && let Some(subject) = match op.op1 {
                                            Operand::Cv(i) | Operand::Tmp(i) => {
                                                Some(&slots[i as usize])
                                            }
                                            Operand::Const(i) => literals.get(i as usize),
                                            _ => None,
                                        }
                                        && !matches!(subject, Zval::Undef | Zval::Ref(_))
                                        && {
                                            #[cfg(feature = "vm-profile")]
                                            crate::vm_profile::count(|c| {
                                                &c.immutable_case_lookup_attempts
                                            });
                                            true
                                        }
                                    {
                                        let dispatch = oa.case_dispatch.lookup(ip, subject);
                                        #[cfg(feature = "vm-profile")]
                                        crate::vm_profile::count_select(
                                            dispatch.is_some(),
                                            |c| &c.immutable_case_lookup_hits,
                                            |c| &c.immutable_case_lookup_misses,
                                        );
                                        if let Some(dispatch) = dispatch
                                            && can_batch_event_check!()
                                        {
                                            ip = dispatch;
                                            continue;
                                        }
                                        ip += 2;
                                    } else {
                                        ip += 2;
                                    }
                                    continue;
                                }
                            }
                            Opcode::OpData | Opcode::Nop => {
                                ip += 1;
                                continue;
                            }
                            Opcode::FeResetR
                                if let Some(next) = start_array_iteration(
                                    slots,
                                    literals,
                                    op,
                                    ip,
                                    &mut frame.cold,
                                    || state.frame_pool.cold.pop(),
                                ) =>
                            {
                                ip = next;
                                continue;
                            }
                            Opcode::FeFree
                                if let Operand::Tmp(iter) = op.op1
                                    && slot_is_safe_overwrite(&slots[iter as usize])
                                    && let Some(cold) = frame.cold.as_deref_mut()
                                    && let Some((id, super::iter::FeIter::Arr { arr, .. })) =
                                        cold.iters.last()
                                    && *id == iter
                                    && ArrayHandle::strong_count(arr) > 1 =>
                            {
                                cold.iters.drop_last();
                                write_slot_fast(&mut slots[iter as usize], Zval::Undef);
                                ip += 1;
                                continue;
                            }
                            Opcode::FeFetchR
                                if let (Operand::Tmp(iter), Operand::Cv(dst)) =
                                    (op.op1, op.op2)
                                    && can_release_slot(&slots[dst as usize])
                                    && (op.result.is_unused()
                                        || matches!(op.result, Operand::Tmp(key) if slot_is_safe_overwrite(&slots[key as usize])))
                                    && let Some(cold) = frame.cold.as_deref_mut()
                                    && let Some((id, super::iter::FeIter::Arr { arr, pos })) =
                                        cold.iters.last_mut()
                                    && *id == iter =>
                            {
                                // Validate both destinations before advancing the
                                // snapshot. Aliases and destructors use op_fe_fetch.
                                let Some((next, key, value)) =
                                    arr.next_valid_entry(*pos, !op.result.is_unused())
                                else {
                                    ip = op.jmp as usize;
                                    continue;
                                };
                                *pos = next;
                                write_slot_fast(&mut slots[dst as usize], value.unref());
                                ip = match op.result {
                                    Operand::Tmp(i) => store_temporary(slots, ops, ip, i, key),
                                    _ => ip + 1,
                                };
                                continue;
                            }
                            Opcode::Count
                                if op.jmp == crate::opcode::FUSE_COUNT_ADD
                                    && fused_count_add(slots, ops, ip).is_some() =>
                            {
                                ip += 3;
                                continue;
                            }
                            Opcode::Strlen | Opcode::Count
                                if let Operand::Cv(src) | Operand::Tmp(src) = op.op1
                                    && let Operand::Tmp(dst) = op.result
                                    && (src == dst
                                        || slot_is_safe_overwrite(&slots[dst as usize])) =>
                            {
                                let size = match (op.code, &slots[src as usize]) {
                                    (Opcode::Strlen, Zval::Str(s)) => s.len(),
                                    (Opcode::Count, Zval::Arr(a))
                                        if matches!(op.op1, Operand::Cv(_))
                                            || ArrayHandle::strong_count(a) > 1 =>
                                    {
                                        a.len()
                                    }
                                    _ => break,
                                };
                                if matches!(op.op1, Operand::Tmp(_)) && src != dst {
                                    slots[src as usize] = Zval::Undef;
                                }
                                write_slot_fast(&mut slots[dst as usize], Zval::Long(size as i64));
                                ip += 1;
                                continue;
                            }
                            Opcode::SendVal | Opcode::SendVarEx
                                if op.op2.is_unused()
                                    && state.exception.is_none()
                                    && let Some(call) = frame.calls.last_mut()
                                    && call.try_send_positional(
                                        &mut state.slot_pool,
                                        slots,
                                        literals,
                                        op,
                                    ) =>
                            {
                                ip += 1;
                                continue;
                            }
                            Opcode::Recv | Opcode::RecvInit => {
                                // Consecutive receives only inspect their own
                                // parameter. Stop at the exact instruction that
                                // needs coercion, a diagnostic or a deferred default.
                                let mut recv = op;
                                loop {
                                    let Operand::Cv(param) = recv.result else {
                                        break 'pure;
                                    };
                                    let i = param as usize;
                                    let val = &slots[i];
                                    if i < frame.num_args as usize && !val.is_undef() {
                                        if let Some(ty) =
                                            frame.func.params.get(i).and_then(|p| p.ty.as_ref())
                                            && !super::calls::accepts_received_value(
                                                ty,
                                                val,
                                                oa.param_ce_cache.get(i),
                                            )
                                        {
                                            break 'pure;
                                        }
                                    } else if recv.code == Opcode::RecvInit && val.is_undef() {
                                        let default = if let Operand::Const(default) = recv.op2 {
                                            // Literal defaults were checked at compile time.
                                            literals[default as usize].clone()
                                        } else if recv.jmp != 0
                                            && let Some(value) = Self::cached_parameter_default(
                                                &oa,
                                                frame.scope.as_deref(),
                                                recv,
                                            )
                                            && frame.func.params[i].ty.as_ref().is_none_or(|ty| {
                                                super::calls::accepts_plain_value_cached(
                                                    ty, &value, None,
                                                )
                                            })
                                        {
                                            value
                                        } else {
                                            break 'pure;
                                        };
                                        write_slot_fast(&mut slots[i], default);
                                    } else {
                                        break 'pure;
                                    }
                                    ip += 1;
                                    recv = &ops[ip];
                                    if !matches!(recv.code, Opcode::Recv | Opcode::RecvInit) {
                                        continue 'pure;
                                    }
                                }
                            }
                            Opcode::AssignDim
                                if op.result.is_unused()
                                    && let Operand::Cv(target) = op.op1
                                    && overwrite_dimension(
                                        slots,
                                        literals,
                                        target,
                                        op.op2,
                                        ops[ip + 1].op1,
                                    ) =>
                            {
                                ip += 2;
                                continue;
                            }
                            Opcode::PreIncObj
                            | Opcode::PostIncObj
                            | Opcode::PreDecObj
                            | Opcode::PostDecObj
                            | Opcode::AssignObjOp
                                if op.jmp != 0
                                    && state.exception.is_none()
                                    && let Some(next) = try_integer_property_update(
                                        &oa,
                                        frame.scope.as_ref().map(|s| s.id),
                                        frame.this.as_ref(),
                                        slots,
                                        ip,
                                    ) =>
                            {
                                ip = next;
                                continue;
                            }
                            Opcode::AssignObj if op.jmp != 0 => {
                                let scope_id = frame.scope.as_ref().map(|s| s.id);
                                let this_ref = frame.this.as_ref();
                                // The receiver can only be $this or a local. Split
                                // off OP_DATA so a temporary can move after all
                                // checks pass, without touching it on a miss.
                                let data = ops[ip + 1].op1;
                                let split = match data {
                                    Operand::Tmp(i) => i as usize,
                                    _ => slots.len(),
                                };
                                let (locals, temps) = slots.split_at_mut(split);
                                let rhs = match data {
                                    Operand::Cv(i) => &locals[i as usize],
                                    Operand::Const(i) => &literals[i as usize],
                                    Operand::Tmp(_) => &temps[0],
                                    _ => break,
                                };
                                if !matches!(rhs, Zval::Undef | Zval::Ref(_) | Zval::Indirect(_))
                                    && let Some((object, slot, accepted)) =
                                        super::objects::cached_write_target(
                                            &oa, scope_id, this_ref, locals, op,
                                        )
                                    && accepted.accepts(rhs)
                                {
                                    let mut props = object.props.borrow_mut();
                                    if can_release_slot(&props[slot]) {
                                        let value = if matches!(data, Operand::Tmp(_)) {
                                            std::mem::take(&mut temps[0])
                                        } else {
                                            rhs.clone()
                                        };
                                        write_slot_fast(&mut props[slot], value);
                                        ip += 2;
                                        if ops[ip - 1].jmp != 0 {
                                            ip = write_adjacent_properties(
                                                &oa, scope_id, object, &mut props, locals, ip,
                                            );
                                        }
                                        continue;
                                    }
                                    if let Zval::Ref(r) = &props[slot]
                                        && overwrite_property_reference(
                                            r, data, locals, literals, temps,
                                        )
                                    {
                                        ip += 2;
                                        continue;
                                    }
                                } else if super::objects::overwrite_dynamic_property(
                                    this_ref, locals, op, literals, data, temps,
                                )
                                .is_some()
                                {
                                    ip += 2;
                                    continue;
                                }
                            }
                            Opcode::FetchObjR | Opcode::FetchObjIs if op.ext != 0 => {
                                let scope_id = frame.scope.as_ref().map(|s| s.id);
                                // Only $this and CV receivers have literal property sites.
                                if let Some(o) = super::objects::property_receiver(
                                    frame.this.as_ref(),
                                    slots,
                                    op.op1,
                                ) && o.flags() & super::objects::PROPERTY_CACHE_BLOCKED_FLAGS
                                    == 0
                                    && let Operand::Tmp(dst) = op.result
                                {
                                    let slot = oa.property_cache.get(op.ext, o.ce().id, scope_id);
                                    // A declared slot can feed the next instruction directly.
                                    if let Some(slot) = slot
                                        && let Some(next) = ops.get(ip + 1)
                                    {
                                        // Two adjacent cached property reads can feed one
                                        // integer comparison without materializing either
                                        // property value through the normal fetch path.
                                        if matches!(
                                            next.code,
                                            Opcode::FetchObjR | Opcode::FetchObjIs
                                        ) && next.ext != 0
                                            && let Operand::Tmp(dst2) = next.result
                                            && slot_is_safe_overwrite(&slots[dst as usize])
                                            && slot_is_safe_overwrite(&slots[dst2 as usize])
                                            && let Some(o2) = super::objects::property_receiver(
                                                frame.this.as_ref(),
                                                slots,
                                                next.op1,
                                            )
                                            && o2.flags()
                                                & super::objects::PROPERTY_CACHE_BLOCKED_FLAGS
                                                == 0
                                            && let Some(compare) = ops.get(ip + 2)
                                            && matches!(
                                                compare.code,
                                                Opcode::IsSmaller | Opcode::IsSmallerOrEqual
                                            )
                                            && let Operand::Tmp(result) = compare.result
                                            && result != dst
                                            && result != dst2
                                            && slot_is_safe_overwrite(&slots[result as usize])
                                            && let Some(slot2) = oa.property_cache.get(
                                                next.ext,
                                                o2.ce().id,
                                                scope_id,
                                            )
                                            && compare.ext == crate::opcode::FUSE_NEXT_BRANCH
                                            && let Operand::Tmp(first_tmp) = op.result
                                            && let Operand::Tmp(second_tmp) = next.result
                                            && let Some((x, y)) = {
                                                let first = {
                                                    let props = o.props.borrow();
                                                    match props.get(slot) {
                                                        Some(Zval::Long(value)) => Some(*value),
                                                        _ => None,
                                                    }
                                                };
                                                let second = {
                                                    let props = o2.props.borrow();
                                                    match props.get(slot2) {
                                                        Some(Zval::Long(value)) => Some(*value),
                                                        _ => None,
                                                    }
                                                };
                                                paired_property_integer_operands(
                                                    first,
                                                    second,
                                                    compare.op1,
                                                    compare.op2,
                                                    first_tmp,
                                                    second_tmp,
                                                )
                                            }
                                        {
                                            integer_branch!(ip + 2, compare.code, x, y);
                                            let (i, j) = (dst, dst2);
                                            write_slot_fast(&mut slots[i as usize], Zval::Undef);
                                            if i != j {
                                                write_slot_fast(
                                                    &mut slots[j as usize],
                                                    Zval::Undef,
                                                );
                                            }
                                            #[cfg(feature = "vm-profile")]
                                            crate::vm_profile::count(|c| &c.property_compare_hits);
                                            continue;
                                        }
                                        // 1) `$this->arr[$key]` / `isset($this->arr[$key])` (+ FUSE_NEXT_BRANCH!)
                                        if matches!(
                                            next.code,
                                            Opcode::FetchDimR
                                                | Opcode::FetchDimIs
                                                | Opcode::IssetIsEmptyDimObj
                                        ) && next.op1 == op.result
                                            && (next.ext == 0
                                                || next.ext == 1
                                                || (next.code == Opcode::IssetIsEmptyDimObj
                                                    && next.ext == crate::opcode::FUSE_NEXT_BRANCH))
                                            && let Operand::Tmp(dst2) = next.result
                                        {
                                            let fuse_br = next.code == Opcode::IssetIsEmptyDimObj
                                                && next.ext == crate::opcode::FUSE_NEXT_BRANCH;
                                            if fuse_br
                                                || slot_is_safe_overwrite(&slots[dst2 as usize])
                                            {
                                                let key = match next.op2 {
                                                    Operand::Const(ki) => {
                                                        Some(&literals[ki as usize])
                                                    }
                                                    Operand::Cv(ki) => Some(&slots[ki as usize]),
                                                    Operand::Tmp(ki) => match &slots[ki as usize] {
                                                        Zval::Str(_) | Zval::Long(_) => {
                                                            Some(&slots[ki as usize])
                                                        }
                                                        _ => None,
                                                    },
                                                    _ => None,
                                                };
                                                if let Some(key) = key {
                                                    let dim_out = DimensionRead::for_op(next)
                                                        .query(&o.props.borrow()[slot], key);
                                                    if let Some(val) = dim_out {
                                                        if fuse_br && let Zval::Bool(b) = val {
                                                            let branch = &ops[ip + 2];
                                                            let taken =
                                                                b == (branch.code == Opcode::JmpNz);
                                                            if !taken {
                                                                if let Operand::Tmp(ki) = next.op2 {
                                                                    write_slot_fast(
                                                                        &mut slots[ki as usize],
                                                                        Zval::Undef,
                                                                    );
                                                                }
                                                                ip += 3;
                                                                continue;
                                                            }
                                                            let target = branch.jmp as usize;
                                                            if target > ip + 2 {
                                                                if let Operand::Tmp(ki) = next.op2 {
                                                                    write_slot_fast(
                                                                        &mut slots[ki as usize],
                                                                        Zval::Undef,
                                                                    );
                                                                }
                                                                ip = target;
                                                                continue;
                                                            }
                                                        }
                                                        if slot_is_safe_overwrite(
                                                            &slots[dst2 as usize],
                                                        ) {
                                                            if let Operand::Tmp(ki) = next.op2
                                                                && ki != dst2
                                                            {
                                                                write_slot_fast(
                                                                    &mut slots[ki as usize],
                                                                    Zval::Undef,
                                                                );
                                                            }
                                                            ip = store_dimension(
                                                                slots,
                                                                ops,
                                                                ip + 1,
                                                                dst2,
                                                                val,
                                                            );
                                                            continue;
                                                        }
                                                    }
                                                }
                                            }
                                        } else if next.code == Opcode::ArrayKeyExists
                                            && next.op2 == op.result
                                            && slots[dst as usize].is_undef()
                                            && let Operand::Tmp(result) = next.result
                                            && slot_is_safe_overwrite(&slots[result as usize])
                                            && can_batch_event_check!()
                                            && let Some(key) = (match next.op1 {
                                                Operand::Const(i) => Some(&literals[i as usize]),
                                                Operand::Cv(i) => Some(&slots[i as usize]),
                                                _ => None,
                                            })
                                            && let Some(found) = {
                                                let props = o.props.borrow();
                                                match &props[slot] {
                                                    Zval::Arr(array) => key_in_array(array, key),
                                                    _ => None,
                                                }
                                            }
                                        {
                                            // The property retains the array. The temporary
                                            // would only acquire and release a second owner.
                                            timeout_countdown -= 1;
                                            ip = store_predicate(slots, ops, ip + 1, result, found);
                                            continue;
                                        } else if matches!(
                                            next.code,
                                            Opcode::Strlen | Opcode::Count
                                        ) && next.op1 == op.result
                                            && let Operand::Tmp(result) = next.result
                                            && matches!(
                                                slots[dst as usize],
                                                Zval::Undef | Zval::Long(_)
                                            )
                                            && slot_is_safe_overwrite(&slots[result as usize])
                                        {
                                            let size = match (next.code, &o.props.borrow()[slot]) {
                                                (Opcode::Strlen, Zval::Str(s)) => Some(s.len()),
                                                (Opcode::Count, Zval::Arr(a)) => Some(a.len()),
                                                _ => None,
                                            };
                                            if let Some(size) = size {
                                                ip = store_temporary(
                                                    slots,
                                                    ops,
                                                    ip + 1,
                                                    result,
                                                    Zval::Long(size as i64),
                                                );
                                                continue;
                                            }
                                        } else if matches!(next.code, Opcode::JmpZ | Opcode::JmpNz)
                                            && next.op1 == op.result
                                        {
                                            let nz = next.code == Opcode::JmpNz;
                                            let taken = {
                                                let props = o.props.borrow();
                                                match &props[slot] {
                                                    Zval::Null => Some(!nz),
                                                    Zval::Bool(b) => Some(*b == nz),
                                                    Zval::Long(l) => Some((*l != 0) == nz),
                                                    Zval::Str(s) => Some(
                                                        (!s.is_empty() && s.as_bytes() != b"0")
                                                            == nz,
                                                    ),
                                                    Zval::Arr(a) => Some((!a.is_empty()) == nz),
                                                    Zval::Obj(ob)
                                                        if !ob.ce().has_internal_handlers =>
                                                    {
                                                        Some(nz)
                                                    }
                                                    _ => None,
                                                }
                                            };
                                            if let Some(t) = taken {
                                                if !t {
                                                    ip += 2;
                                                    continue;
                                                }
                                                let target = next.jmp as usize;
                                                if target > ip + 1 {
                                                    ip = target;
                                                    continue;
                                                }
                                            }
                                        } else if matches!(
                                            next.code,
                                            Opcode::IsSmaller | Opcode::IsSmallerOrEqual
                                        ) && let Some((x, y, result, consumed)) = {
                                            let props = o.props.borrow();
                                            integer_property_operands(
                                                &props[slot],
                                                slots,
                                                literals,
                                                next,
                                                dst,
                                            )
                                        } {
                                            if next.ext == crate::opcode::FUSE_NEXT_BRANCH {
                                                integer_branch!(ip + 1, next.code, x, y);
                                            } else {
                                                let test = if next.code == Opcode::IsSmaller {
                                                    x < y
                                                } else {
                                                    x <= y
                                                };
                                                ip = store_temporary(
                                                    slots,
                                                    ops,
                                                    ip + 1,
                                                    result,
                                                    Zval::Bool(test),
                                                );
                                            }
                                            // A backedge may have left the comparison
                                            // pending. Retire the other input only on success.
                                            if let Some(i) = consumed {
                                                write_slot_fast(
                                                    &mut slots[i as usize],
                                                    Zval::Undef,
                                                );
                                            }
                                            continue;
                                        } else if matches!(
                                            next.code,
                                            Opcode::IsIdentical | Opcode::IsNotIdentical
                                        ) && next.ext == crate::opcode::FUSE_NEXT_BRANCH
                                            && ((next.op1 == op.result
                                                && matches!(
                                                    next.op2,
                                                    Operand::Const(_) | Operand::Cv(_)
                                                ))
                                                || (next.op2 == op.result
                                                    && matches!(
                                                        next.op1,
                                                        Operand::Const(_) | Operand::Cv(_)
                                                    )))
                                        {
                                            let other = if next.op1 == op.result {
                                                next.op2
                                            } else {
                                                next.op1
                                            };
                                            let other_ref = match other {
                                                Operand::Const(ci) => Some(&literals[ci as usize]),
                                                Operand::Cv(ci) => match &slots[ci as usize] {
                                                    Zval::Undef | Zval::Ref(_) => None,
                                                    v => Some(v),
                                                },
                                                _ => None,
                                            };
                                            if let Some(b) = other_ref
                                                && let Some(same) =
                                                    super::objects::strict_property_identity(
                                                        o, slot, b,
                                                    )
                                            {
                                                let res =
                                                    same == (next.code == Opcode::IsIdentical);
                                                let branch = &ops[ip + 2];
                                                let taken = res == (branch.code == Opcode::JmpNz);
                                                if !taken {
                                                    ip += 3;
                                                    continue;
                                                }
                                                let target = branch.jmp as usize;
                                                if target > ip + 2 {
                                                    ip = target;
                                                    continue;
                                                }
                                            }
                                        }
                                    }
                                    if slot_is_safe_overwrite(&slots[dst as usize]) {
                                        let value = match slot {
                                            Some(i) => super::objects::defined_property(o, i),
                                            None => super::objects::read_dynamic_property(
                                                o, op, literals,
                                            ),
                                        };
                                        if let Some(val) = value
                                            && !val.is_ref()
                                        {
                                            ip = store_temporary(slots, ops, ip, dst, val);
                                            continue;
                                        }
                                    }
                                }
                            }
                            Opcode::InitArray if op.op1.is_unused() => {
                                if let Operand::Tmp(dst) = op.result
                                    && slot_is_safe_overwrite(&slots[dst as usize])
                                {
                                    write_slot_fast(
                                        &mut slots[dst as usize],
                                        Zval::arr(crate::array::ZArray::new()),
                                    );
                                    ip += 1;
                                    continue;
                                }
                            }
                            Opcode::InitArray | Opcode::AddArrayElement
                                if op.ext & 1 == 0 && try_array_element(slots, literals, op) =>
                            {
                                if state.safepoint.get() != 0
                                    || crate::builtins::pcntl::interrupt_requested()
                                {
                                    frame.ip = ip as u32 + 1;
                                    self.service_opcode_events(depth, &oa, ip, &mut None);
                                    return;
                                }
                                ip += 1;
                                continue;
                            }
                            Opcode::FetchClassConstant if op.jmp != 0 => {
                                if let Operand::Tmp(dst) = op.result
                                    && slot_is_safe_overwrite(&slots[dst as usize])
                                    && let Some(value) = Self::cached_class_constant(
                                        &oa,
                                        frame.scope.as_deref(),
                                        frame.called_scope.as_deref(),
                                        op,
                                    )
                                {
                                    write_slot_fast(&mut slots[dst as usize], value);
                                    ip += 1;
                                    continue;
                                }
                            }
                            Opcode::FetchThis
                                if let Some(object) = frame.this.as_ref()
                                    && let Operand::Tmp(dst) = op.result
                                    && slot_is_safe_overwrite(&slots[dst as usize]) =>
                            {
                                write_slot_fast(
                                    &mut slots[dst as usize],
                                    Zval::Obj(object.clone()),
                                );
                                ip += 1;
                                continue;
                            }
                            // Keep resolved namespace queries inside the pure loop.
                            // A rejected guard leaves INIT, sends and the result
                            // untouched for the normal call path.
                            Opcode::InitNsFcallByName
                                if matches!(op.jmp, 2 | 3)
                                    && timeout_countdown > op.jmp
                                    && state.sandbox.is_none()
                                    && !state.exc_handler_call
                                    && !state.error_handler_call
                                    && depth < super::calls::MAX_FRAMES
                                    && can_batch_event_check!()
                                    && !crate::builtins::pcntl::interrupt_requested()
                                    && (!state.timer.armed() || !state.timer.expired())
                                    && (state.stack_limit == 0
                                        || super::stack_position() > state.stack_limit)
                                    && let Operand::Tmp(dst) = ops[ip + op.jmp as usize].result
                                    && ops[ip + op.jmp as usize].ext
                                        & crate::compile::stmt::RESULT_UNUSED
                                        == 0
                                    && slot_is_safe_overwrite(&slots[dst as usize])
                                    && let Some(func) = oa.cached_function(ip)
                                    && !state
                                        .extensions
                                        .is_custom_function(func.name.as_bytes())
                                    && let Some(value) = super::calls_fast::resolved_query(
                                        &func,
                                        &ops[ip + 1..ip + op.jmp as usize],
                                        slots,
                                        literals,
                                    ) =>
                            {
                                write_slot_fast(&mut slots[dst as usize], value);
                                timeout_countdown -= op.jmp;
                                ip += op.jmp as usize + 1;
                                continue;
                            }
                            Opcode::InitFcallByName
                            | Opcode::InitNsFcallByName
                            | Opcode::InitDynamicCall
                                if op.jmp == 0
                                    && state.exception.is_none()
                                    && state.safepoint.get() == 0
                                    && !crate::builtins::pcntl::interrupt_requested() =>
                            {
                                let dynamic = op.code == Opcode::InitDynamicCall;
                                let func = match (dynamic, op.op2) {
                                    (false, Operand::Const(_)) => oa.cached_function(ip),
                                    (true, Operand::Cv(i)) => match &slots[i as usize] {
                                        Zval::Str(name) => oa.cached_dynamic_function(ip, name),
                                        _ => None,
                                    },
                                    _ => None,
                                };
                                if let Some(func) = func {
                                    if !dynamic && op.ext != 0 && func.fast_builtin().is_some() {
                                        break;
                                    }
                                    let grow = frame.calls.len() == frame.calls.capacity();
                                    if grow {
                                        if timeout_countdown <= 1 || state.delayed_oom.is_some() {
                                            break;
                                        }
                                        frame.ip = ip as u32 + 1;
                                        timeout_countdown -= 1;
                                    }
                                    let mut call = super::Call::new(func);
                                    call.dynamic = dynamic;
                                    frame.calls.push(call);
                                    // The first pending call can allocate a buffer.
                                    // Resume after INIT even if an interrupt fired.
                                    if grow
                                        && (state.safepoint.get() != 0
                                            || crate::builtins::pcntl::interrupt_requested())
                                    {
                                        self.service_opcode_events(depth, &oa, ip, &mut None);
                                        return;
                                    }
                                    ip += 1;
                                    continue;
                                }
                            }
                            Opcode::UnsetCv
                                if frame.flags & fflags::SHARED_SYMBOLS == 0
                                    && let Operand::Cv(i) = op.op1
                                    && can_release_slot(&slots[i as usize])
                                    && can_batch_event_check!() =>
                            {
                                // A shared array or rooted object retains a live owner.
                                write_slot_fast(&mut slots[i as usize], Zval::Undef);
                                timeout_countdown -= 1;
                                ip += 1;
                                continue;
                            }
                            Opcode::UnsetCv
                                if frame.flags & fflags::SHARED_SYMBOLS == 0
                                    && let Operand::Cv(i) = op.op1
                                    && matches!(
                                        &slots[i as usize],
                                        Zval::Obj(o)
                                            if o.ce.magic.dtor.is_none()
                                                && o.flags() & crate::object::oflags::NATIVE_DTOR == 0
                                    )
                                    && can_batch_event_check!() =>
                            {
                                // Plain object unset (may register a GC possible root or free inline).
                                write_slot_fast(&mut slots[i as usize], Zval::Undef);
                                timeout_countdown -= 1;
                                ip += 1;
                                if state.safepoint.get() != 0 {
                                    frame.ip = ip as u32;
                                    self.service_opcode_events(depth, &oa, ip - 1, &mut None);
                                    return;
                                }
                                continue;
                            }
                            Opcode::New
                                if matches!(op.op1, Operand::Const(_))
                                    && let Operand::Tmp(dst) = op.result
                                    && slot_is_safe_overwrite(&slots[dst as usize])
                                    && let Some(ce) = oa.cached_class(ip)
                                    && ce.plain_instantiation
                                    && ce.defaults_ready.get()
                                    && ce.statics_ready.get()
                                    && ce.magic.ctor.is_none()
                                    && ops
                                        .get(ip + 1)
                                        .is_some_and(|n| n.code == Opcode::DoFcall)
                                    && can_batch_event_check!() =>
                            {
                                let _infallible = crate::mem::infallible();
                                let obj = crate::object::ZObj::from_defaults_owned(ce);
                                timeout_countdown -= 1;
                                if state.safepoint.get() & crate::safepoint::OVERFLOW != 0 {
                                    write_slot_fast(&mut slots[dst as usize], Zval::Obj(obj));
                                    frame.ip = op.jmp;
                                    self.service_opcode_events(depth, &oa, ip, &mut None);
                                    return;
                                }
                                let next_ip = op.jmp as usize;
                                // Fuse `New + DoFcall(skip) + Assign($cv = tmp)` directly into `$cv`!
                                if let Some(assign) = ops.get(next_ip)
                                    && assign.code == Opcode::Assign
                                    && assign.op2 == Operand::Tmp(dst)
                                    && assign.result.is_unused()
                                    && let Operand::Cv(cv) = assign.op1
                                    && matches!(
                                        &slots[cv as usize],
                                        Zval::Undef
                                            | Zval::Null
                                            | Zval::Bool(_)
                                            | Zval::Long(_)
                                            | Zval::Double(_)
                                    )
                                {
                                    write_slot_fast(&mut slots[cv as usize], Zval::Obj(obj));
                                    ip = next_ip + 1;
                                } else {
                                    write_slot_fast(&mut slots[dst as usize], Zval::Obj(obj));
                                    ip = next_ip;
                                }
                                continue;
                            }
                            Opcode::Free => {
                                if let Operand::Tmp(t) = op.op1
                                    && can_release_slot(&slots[t as usize])
                                {
                                    if !slot_is_safe_overwrite(&slots[t as usize]) {
                                        if !can_batch_event_check!() {
                                            break;
                                        }
                                        timeout_countdown -= 1;
                                    }
                                    write_slot_fast(&mut slots[t as usize], Zval::Undef);
                                    ip += 1;
                                    continue;
                                }
                            }
                            Opcode::QmAssign => {
                                if let Operand::Tmp(dst) = op.result
                                    && slot_is_safe_overwrite(&slots[dst as usize])
                                {
                                    let val = match op.op1 {
                                        Operand::Const(i) => Some(literals[i as usize].clone()),
                                        Operand::Cv(i) => match &slots[i as usize] {
                                            Zval::Undef | Zval::Ref(_) => None,
                                            v => Some(v.clone()),
                                        },
                                        Operand::Tmp(i) => match &slots[i as usize] {
                                            Zval::Undef | Zval::Ref(_) => None,
                                            _ => Some(std::mem::replace(
                                                &mut slots[i as usize],
                                                Zval::Undef,
                                            )),
                                        },
                                        _ => None,
                                    };
                                    if let Some(v) = val {
                                        write_slot_fast(&mut slots[dst as usize], v);
                                        ip += 1;
                                        continue;
                                    }
                                }
                            }
                            Opcode::Coalesce if op.jmp as usize > ip => {
                                if let Operand::Tmp(dst) = op.result
                                    && slot_is_safe_overwrite(&slots[dst as usize])
                                {
                                    let hit = match op.op1 {
                                        Operand::Cv(i) => match &slots[i as usize] {
                                            Zval::Undef | Zval::Null => Some(None),
                                            Zval::Ref(_) => None,
                                            v => Some(Some(v.clone())),
                                        },
                                        Operand::Tmp(i) => match &slots[i as usize] {
                                            Zval::Undef | Zval::Null => {
                                                write_slot_fast(
                                                    &mut slots[i as usize],
                                                    Zval::Undef,
                                                );
                                                Some(None)
                                            }
                                            Zval::Ref(_) => None,
                                            _ => Some(Some(std::mem::replace(
                                                &mut slots[i as usize],
                                                Zval::Undef,
                                            ))),
                                        },
                                        _ => None,
                                    };
                                    match hit {
                                        Some(Some(v)) => {
                                            write_slot_fast(&mut slots[dst as usize], v);
                                            ip = op.jmp as usize;
                                            continue;
                                        }
                                        Some(None) => {
                                            ip += 1;
                                            continue;
                                        }
                                        None => {}
                                    }
                                }
                            }
                            Opcode::IssetIsEmptyCv
                                if op.ext == 0
                                    || op.ext == 1
                                    || op.ext == crate::opcode::FUSE_NEXT_BRANCH =>
                            {
                                if let (Operand::Cv(src), Operand::Tmp(dst)) = (op.op1, op.result)
                                    && (op.ext == crate::opcode::FUSE_NEXT_BRANCH
                                        || slot_is_safe_overwrite(&slots[dst as usize]))
                                {
                                    let empty = op.ext == 1;
                                    let slot = &slots[src as usize];
                                    let res = if empty {
                                        super::ops::pure_truthy(slot).map(|b| !b)
                                    } else {
                                        match slot {
                                            Zval::Undef | Zval::Null => Some(false),
                                            Zval::Ref(_) => None,
                                            _ => Some(true),
                                        }
                                    };
                                    if let Some(b) = res {
                                        if op.ext == crate::opcode::FUSE_NEXT_BRANCH {
                                            let branch = &ops[ip + 1];
                                            let taken = b == (branch.code == Opcode::JmpNz);
                                            if !taken {
                                                ip += 2;
                                                continue;
                                            }
                                            let target = branch.jmp as usize;
                                            if target > ip + 1 {
                                                ip = target;
                                                continue;
                                            }
                                        } else {
                                            write_slot_fast(
                                                &mut slots[dst as usize],
                                                Zval::Bool(b),
                                            );
                                            ip += 1;
                                            continue;
                                        }
                                    }
                                }
                            }
                            Opcode::Assign => {
                                if let Operand::Cv(dst) = op.op1
                                    && can_release_slot(&slots[dst as usize])
                                {
                                    let res_safe = match op.result {
                                        Operand::Unused => true,
                                        Operand::Tmp(r) => {
                                            slot_is_safe_overwrite(&slots[r as usize])
                                        }
                                        _ => false,
                                    };
                                    if res_safe {
                                        let val = match op.op2 {
                                            Operand::Const(i) => Some(literals[i as usize].clone()),
                                            Operand::Cv(i) => match &slots[i as usize] {
                                                Zval::Undef | Zval::Ref(_) => None,
                                                v => Some(v.clone()),
                                            },
                                            Operand::Tmp(i) => match &slots[i as usize] {
                                                Zval::Undef | Zval::Ref(_) => None,
                                                _ => Some(std::mem::replace(
                                                    &mut slots[i as usize],
                                                    Zval::Undef,
                                                )),
                                            },
                                            _ => None,
                                        };
                                        if let Some(v) = val {
                                            if let Operand::Tmp(r) = op.result {
                                                write_slot_fast(&mut slots[r as usize], v.clone());
                                            }
                                            write_slot_fast(&mut slots[dst as usize], v);
                                            ip += 1;
                                            continue;
                                        }
                                    }
                                }
                            }
                            Opcode::Jmp => {
                                let target = op.jmp as usize;
                                if target <= ip {
                                    if !can_batch_event_check!() {
                                        break;
                                    }
                                    timeout_countdown -= 1;
                                    #[cfg(all(
                                        not(target_os = "wasi"),
                                        any(target_arch = "aarch64", target_arch = "x86_64")
                                    ))]
                                    if !PARKED
                                        && oa.jit().should_osr_at_backedge(target, allow_method_osr)
                                    {
                                        ip = target;
                                        osr_jump = true;
                                        break;
                                    }
                                }
                                ip = target;
                                continue;
                            }
                            Opcode::JmpZ | Opcode::JmpNz
                                if let Some(test) = plain_truth(slots, literals, op.op1) =>
                            {
                                let target = if test == (op.code == Opcode::JmpNz) {
                                    op.jmp as usize
                                } else {
                                    ip + 1
                                };
                                if target <= ip {
                                    if !can_batch_event_check!() {
                                        break;
                                    }
                                    timeout_countdown -= 1;
                                }
                                if let Operand::Tmp(i) = op.op1
                                    && matches!(slots[i as usize], Zval::Str(_))
                                {
                                    slots[i as usize] = Zval::Undef;
                                }
                                if target <= ip {
                                    #[cfg(all(
                                        not(target_os = "wasi"),
                                        any(target_arch = "aarch64", target_arch = "x86_64")
                                    ))]
                                    if !PARKED
                                        && oa.jit().should_osr_at_backedge(target, allow_method_osr)
                                    {
                                        ip = target;
                                        osr_jump = true;
                                        break;
                                    }
                                }
                                ip = target;
                                continue;
                            }
                            Opcode::IsIdentical | Opcode::IsNotIdentical => {
                                if let Operand::Tmp(dst) = op.result
                                    && (op.ext == crate::opcode::FUSE_NEXT_BRANCH
                                        || slot_is_safe_overwrite(&slots[dst as usize]))
                                    && let (Some(a), Some(b)) = (
                                        predicate_input(slots, literals, op.op1),
                                        predicate_input(slots, literals, op.op2),
                                    )
                                {
                                    let same = match (a, b) {
                                        (Zval::Null, Zval::Null) => Some(true),
                                        (Zval::Bool(x), Zval::Bool(y)) => Some(x == y),
                                        (Zval::Long(x), Zval::Long(y)) => Some(x == y),
                                        (Zval::Double(x), Zval::Double(y)) => Some(x == y),
                                        (Zval::Str(x), Zval::Str(y)) => Some(x == y),
                                        (Zval::Obj(x), Zval::Obj(y)) => {
                                            Some(crate::object::ZObj::ptr_eq(x, y))
                                        }
                                        (Zval::Resource(x), Zval::Resource(y)) => {
                                            Some(Rc::ptr_eq(x, y))
                                        }
                                        (Zval::Arr(x), Zval::Arr(y)) => {
                                            ArrayHandle::ptr_eq(x, y).then_some(true)
                                        }
                                        (Zval::Undef | Zval::Ref(_), _)
                                        | (_, Zval::Undef | Zval::Ref(_)) => None,
                                        _ => Some(false),
                                    };
                                    if let Some(same) = same {
                                        let res = same == (op.code == Opcode::IsIdentical);
                                        if let Operand::Tmp(i) = op.op1
                                            && i != dst
                                        {
                                            write_slot_fast(&mut slots[i as usize], Zval::Undef);
                                        }
                                        if let Operand::Tmp(i) = op.op2
                                            && i != dst
                                        {
                                            write_slot_fast(&mut slots[i as usize], Zval::Undef);
                                        }
                                        if op.ext == crate::opcode::FUSE_NEXT_BRANCH {
                                            let branch = &ops[ip + 1];
                                            let taken = res == (branch.code == Opcode::JmpNz);
                                            if !taken {
                                                ip += 2;
                                                continue;
                                            }
                                            let target = branch.jmp as usize;
                                            if target > ip + 1 {
                                                ip = target;
                                                continue;
                                            }
                                            write_slot_fast(
                                                &mut slots[dst as usize],
                                                Zval::Bool(res),
                                            );
                                            ip += 1;
                                            continue;
                                        }
                                        ip = store_predicate(slots, ops, ip, dst, res);
                                        continue;
                                    }
                                }
                            }
                            Opcode::BindStatic
                                if op.ext
                                    & (crate::compile::stmt::STATIC_INIT_OR_JMP
                                        | crate::compile::stmt::STATIC_ASSIGN_INIT
                                        | crate::compile::stmt::STATIC_BIND_REF)
                                    == 0
                                    && let Operand::Cv(cv) = op.op1
                                    && slot_is_safe_overwrite(&slots[cv as usize])
                                    && let Some(c) = frame.closure.as_ref()
                                    && let crate::object::Extra::Closure(d) =
                                        &*c.extra.borrow()
                                    && let Some(v) = d
                                        .statics
                                        .borrow()
                                        .get(
                                            (op.ext & crate::compile::stmt::STATIC_IDX_MASK)
                                                as usize,
                                        )
                                        .filter(|v| !v.is_undef())
                                        .cloned() =>
                            {
                                write_slot_fast(&mut slots[cv as usize], v);
                                ip += 1;
                                continue;
                            }
                            Opcode::ArrayKeyExists
                                if let Operand::Tmp(dst) = op.result
                                    && (slot_is_safe_overwrite(&slots[dst as usize])
                                        || op.op1 == op.result
                                        || op.op2 == op.result)
                                    && can_batch_event_check!()
                                    && !crate::builtins::pcntl::interrupt_requested()
                                    && let Some(found) = borrowed_key_test(slots, literals, op) =>
                            {
                                #[cfg(feature = "vm-profile")]
                                crate::vm_profile::count(|c| &c.borrowed_key_tests);
                                timeout_countdown -= 1;
                                // Free temporary operands in PHP order (op2 before op1).
                                if let Operand::Tmp(i) = op.op2
                                    && i != dst
                                {
                                    write_slot_fast(&mut slots[i as usize], Zval::Undef);
                                }
                                if let Operand::Tmp(i) = op.op1
                                    && i != dst
                                {
                                    write_slot_fast(&mut slots[i as usize], Zval::Undef);
                                }
                                ip = store_predicate(slots, ops, ip, dst, found);
                                continue;
                            }
                            Opcode::TypeCheck => {
                                if let Operand::Tmp(dst) = op.result {
                                    let fuse_branch = ops.get(ip + 1).is_some_and(|b| {
                                        matches!(b.code, Opcode::JmpZ | Opcode::JmpNz)
                                            && b.op1 == op.result
                                    });
                                    if (fuse_branch || slot_is_safe_overwrite(&slots[dst as usize]))
                                        && let Some(v) = predicate_input(slots, literals, op.op1)
                                    {
                                        let ok = type_check(v, op.ext);
                                        if let Operand::Tmp(i) = op.op1
                                            && i != dst
                                        {
                                            write_slot_fast(&mut slots[i as usize], Zval::Undef);
                                        }
                                        if fuse_branch {
                                            let branch = &ops[ip + 1];
                                            let taken = ok == (branch.code == Opcode::JmpNz);
                                            if !taken {
                                                ip += 2;
                                                continue;
                                            }
                                            let target = branch.jmp as usize;
                                            if target > ip + 1 {
                                                ip = target;
                                                continue;
                                            }
                                        }
                                        if slot_is_safe_overwrite(&slots[dst as usize]) {
                                            ip = store_predicate(slots, ops, ip, dst, ok);
                                            continue;
                                        }
                                    }
                                }
                            }
                            Opcode::Bool | Opcode::BoolNot | Opcode::JmpZEx | Opcode::JmpNzEx
                                if let Some(test) = plain_truth(slots, literals, op.op1)
                                    && let Some(next) = store_truth(slots, ops, ip, test) =>
                            {
                                ip = next;
                                continue;
                            }
                            Opcode::VerifyReturnType => {
                                if let Operand::Tmp(dst) = op.result
                                    && slot_is_safe_overwrite(&slots[dst as usize])
                                {
                                    let val_ref = match op.op1 {
                                        Operand::Cv(i) | Operand::Tmp(i) => {
                                            match &slots[i as usize] {
                                                Zval::Undef | Zval::Ref(_) => None,
                                                v => Some(v),
                                            }
                                        }
                                        Operand::Const(i) => Some(&literals[i as usize]),
                                        _ => None,
                                    };
                                    if let Some(vref) = val_ref {
                                        let ok = match frame.func.ret_type.as_ref() {
                                            None => true,
                                            Some(t) => super::calls::accepts_plain_value_cached(
                                                t,
                                                vref,
                                                Some(&oa.ret_ce_cache),
                                            ),
                                        };
                                        if ok {
                                            // A plain return can consume the checked
                                            // source itself. Keep the temporary when
                                            // cleanup or a finally block intervenes.
                                            if let Some(ret) = ops.get(ip + 1)
                                                && ret.code == Opcode::Return
                                                && ret.op1 == op.result
                                                && slots[dst as usize].is_undef()
                                                && can_return_inline(
                                                    fi,
                                                    base,
                                                    frame.flags,
                                                    state.safepoint.get(),
                                                )
                                            {
                                                verified_source = Some(op.op1);
                                                ip += 1;
                                                break 'pure;
                                            }
                                            let v = match op.op1 {
                                                Operand::Cv(i) => slots[i as usize].clone(),
                                                Operand::Tmp(i) => std::mem::replace(
                                                    &mut slots[i as usize],
                                                    Zval::Undef,
                                                ),
                                                Operand::Const(i) => literals[i as usize].clone(),
                                                _ => unreachable!(),
                                            };
                                            write_slot_fast(&mut slots[dst as usize], v);
                                            ip += 1;
                                            continue;
                                        }
                                    }
                                }
                            }
                            Opcode::FetchListR
                                if op.ext == 0
                                    && let Operand::Tmp(dst) = op.result
                                    && let Operand::Const(key) = op.op2
                                    && slot_is_safe_overwrite(&slots[dst as usize]) =>
                            {
                                // Each destructuring read retains the source for later keys.
                                let source = match op.op1 {
                                    Operand::Tmp(i) | Operand::Cv(i) => &slots[i as usize],
                                    Operand::Const(i) => &literals[i as usize],
                                    _ => break,
                                };
                                if let Zval::Arr(array) = source
                                    && let Some(Some(value)) =
                                        query_plain_dimension_get(array, &literals[key as usize])
                                {
                                    ip = store_temporary(slots, ops, ip, dst, value);
                                    continue;
                                }
                            }
                            Opcode::FetchDimIs
                                if op.ext == 0
                                    && let (
                                        Operand::Cv(arr_cv),
                                        Operand::Cv(key_cv),
                                        Operand::Tmp(t0),
                                    ) = (op.op1, op.op2, op.result)
                                    && arr_cv != key_cv
                                    && timeout_countdown > 5
                                    && ip + 5 < ops.len()
                                    && ops[ip + 1].code == Opcode::Coalesce
                                    && ops[ip + 1].op1 == Operand::Tmp(t0)
                                    && ops[ip + 1].jmp as usize == ip + 3
                                    && let Operand::Tmp(t1) = ops[ip + 1].result
                                    && ops[ip + 2].code == Opcode::QmAssign
                                    && ops[ip + 2].result == Operand::Tmp(t1)
                                    && let Operand::Const(def_ci) = ops[ip + 2].op1
                                    && let Zval::Long(default_val) = literals[def_ci as usize]
                                    && ops[ip + 3].code == Opcode::Add
                                    && let Operand::Tmp(t2) = ops[ip + 3].result
                                    && ops[ip + 4].code == Opcode::AssignDim
                                    && ops[ip + 4].op1 == Operand::Cv(arr_cv)
                                    && ops[ip + 4].op2 == Operand::Cv(key_cv)
                                    && ops[ip + 4].result.is_unused()
                                    && ops[ip + 5].code == Opcode::OpData
                                    && ops[ip + 5].op1 == Operand::Tmp(t2)
                                    && can_batch_event_check!()
                                    && let Some(delta_val) =
                                        match (ops[ip + 3].op1, ops[ip + 3].op2) {
                                            (Operand::Tmp(a), Operand::Const(ci)) if a == t1 => {
                                                match literals[ci as usize] {
                                                    Zval::Long(d) => Some(d),
                                                    _ => None,
                                                }
                                            }
                                            (Operand::Const(ci), Operand::Tmp(a)) if a == t1 => {
                                                match literals[ci as usize] {
                                                    Zval::Long(d) => Some(d),
                                                    _ => None,
                                                }
                                            }
                                            _ => None,
                                        }
                                    && matches!(
                                        &slots[key_cv as usize],
                                        Zval::Str(k)
                                            if crate::array::numeric_key(k.as_bytes()).is_none()
                                    )
                                    && matches!(&slots[arr_cv as usize], Zval::Arr(a) if ArrayHandle::strong_count(a) == 1) =>
                            {
                                let (arr_slot, key_slot) = if (arr_cv as usize) < (key_cv as usize)
                                {
                                    let (lo, hi) = slots.split_at_mut(key_cv as usize);
                                    (&mut lo[arr_cv as usize], &hi[0])
                                } else {
                                    let (lo, hi) = slots.split_at_mut(arr_cv as usize);
                                    (&mut hi[0], &lo[key_cv as usize])
                                };
                                let Zval::Str(key_str) = key_slot else {
                                    unreachable!()
                                };
                                let Zval::Arr(owner) = arr_slot else {
                                    unreachable!()
                                };
                                let updated = ArrayHandle::get_mut(owner).is_some_and(|arr| {
                                    arr.update_or_insert_str_int(key_str, default_val, delta_val)
                                });
                                if updated {
                                    timeout_countdown -= 5;
                                    if state.safepoint.get() & crate::safepoint::OVERFLOW != 0 {
                                        frame.ip = (ip + 6) as u32;
                                        self.service_opcode_events(depth, &oa, ip + 4, &mut None);
                                        return;
                                    }
                                    ip += 6;
                                    continue;
                                }
                            }
                            Opcode::FetchDimR | Opcode::FetchDimIs | Opcode::IssetIsEmptyDimObj
                                if op.ext == 0
                                    || op.ext == 1
                                    || (op.code == Opcode::IssetIsEmptyDimObj
                                        && op.ext == crate::opcode::FUSE_NEXT_BRANCH) =>
                            {
                                let fuse_branch = op.code == Opcode::IssetIsEmptyDimObj
                                    && op.ext == crate::opcode::FUSE_NEXT_BRANCH;
                                if let Operand::Tmp(dst) = op.result
                                    && (fuse_branch || slot_is_safe_overwrite(&slots[dst as usize]))
                                    && let Some(val) = read_dimension_slots(slots, literals, op)
                                {
                                    if fuse_branch && let Zval::Bool(b) = val {
                                        let branch = &ops[ip + 1];
                                        if b != (branch.code == Opcode::JmpNz) {
                                            ip += 2;
                                            continue;
                                        }
                                        let target = branch.jmp as usize;
                                        if target > ip + 1 {
                                            ip = target;
                                            continue;
                                        }
                                    }
                                    if !fuse_branch {
                                        ip = store_dimension(slots, ops, ip, dst, val);
                                    } else {
                                        write_slot_fast(&mut slots[dst as usize], val);
                                        ip += 1;
                                    }
                                    continue;
                                }
                            }
                            Opcode::Cast => {
                                use crate::compile::expr::{
                                    CAST_ARRAY, CAST_BOOL, CAST_LONG, CAST_STRING,
                                };
                                let src_plain = match op.op1 {
                                    Operand::Const(i) => Some(&literals[i as usize]),
                                    Operand::Cv(i) => match &slots[i as usize] {
                                        Zval::Undef | Zval::Ref(_) => None,
                                        v => Some(v),
                                    },
                                    Operand::Tmp(i) => match &slots[i as usize] {
                                        Zval::Undef | Zval::Ref(_) => None,
                                        v => Some(v),
                                    },
                                    _ => None,
                                };
                                if let Some(v) = src_plain
                                    // PHP 8.5 reports conversions of NAN, including casts to array.
                                    && !matches!(v, Zval::Double(d) if d.is_nan())
                                    && let Operand::Tmp(dst) | Operand::Cv(dst) = op.result
                                    && slot_is_safe_overwrite(&slots[dst as usize])
                                {
                                    let res = match op.ext {
                                        CAST_STRING => match v {
                                            Zval::Str(s) => Some(Zval::Str(s.clone())),
                                            Zval::Null => Some(Zval::Str(ZStr::empty())),
                                            Zval::Bool(true) => Some(Zval::Str(ZStr::from("1"))),
                                            Zval::Bool(false) => Some(Zval::Str(ZStr::empty())),
                                            Zval::Long(n) => {
                                                Some(Zval::Str(ZStr::from_integer(*n)))
                                            }
                                            _ => None,
                                        },
                                        CAST_LONG => match v {
                                            Zval::Long(n) => Some(Zval::Long(*n)),
                                            Zval::Bool(b) => Some(Zval::Long(*b as i64)),
                                            Zval::Null => Some(Zval::Long(0)),
                                            _ => None,
                                        },
                                        CAST_BOOL => match v {
                                            Zval::Bool(b) => Some(Zval::Bool(*b)),
                                            Zval::Null => Some(Zval::Bool(false)),
                                            Zval::Long(n) => Some(Zval::Bool(*n != 0)),
                                            Zval::Double(d) => Some(Zval::Bool(*d != 0.0)),
                                            Zval::Str(s) => {
                                                let b = s.as_bytes();
                                                Some(Zval::Bool(!b.is_empty() && b != b"0"))
                                            }
                                            Zval::Arr(a) => Some(Zval::Bool(!a.is_empty())),
                                            Zval::Obj(o) if !o.ce().has_internal_handlers => {
                                                Some(Zval::Bool(true))
                                            }
                                            _ => None,
                                        },
                                        CAST_ARRAY => match v {
                                            Zval::Arr(a) => Some(Zval::Arr(a.clone())),
                                            Zval::Null => Some(Zval::new_arr()),
                                            Zval::Bool(_)
                                            | Zval::Long(_)
                                            | Zval::Double(_)
                                            | Zval::Str(_) => {
                                                let mut a = crate::array::ZArray::new();
                                                a.push(v.clone());
                                                Some(Zval::arr(a))
                                            }
                                            _ => None,
                                        },
                                        _ => None,
                                    };
                                    if let Some(r) = res {
                                        if let Operand::Tmp(ti) = op.op1
                                            && slot_is_safe_overwrite(&slots[ti as usize])
                                        {
                                            write_slot_fast(&mut slots[ti as usize], Zval::Undef);
                                        } else if let Operand::Tmp(ti) = op.op1 {
                                            // Non-scalar temp: only consume if it cannot trigger dtors.
                                            if matches!(
                                                slots[ti as usize],
                                                Zval::Obj(_) | Zval::Arr(_)
                                            ) {
                                                break;
                                            }
                                            slots[ti as usize] = Zval::Undef;
                                        }
                                        write_slot_fast(&mut slots[dst as usize], r);
                                        ip += 1;
                                        continue;
                                    }
                                }
                            }
                            Opcode::RopeInit | Opcode::RopeAdd if try_rope(slots, literals, op) => {
                                if state.safepoint.get() & crate::safepoint::OVERFLOW != 0 {
                                    frame.ip = ip as u32 + 1;
                                    self.service_opcode_events(depth, &oa, ip, &mut None);
                                    return;
                                }
                                ip += 1;
                                continue;
                            }
                            Opcode::Concat => {
                                // Fast zero-allocation in-place overwrite when `Const(Str) . Long`
                                // immediately assigns into a uniquely owned `ZStr` local (e.g.
                                // `$s = "x" . $i` or `$k = "key_" . ($i & 4095)`).
                                if let (Operand::Const(ci), Operand::Tmp(tmp_dst)) =
                                    (op.op1, op.result)
                                    && let Zval::Str(prefix) = &literals[ci as usize]
                                    && let Some(next_op) = ops.get(ip + 1)
                                    && next_op.code == Opcode::Assign
                                    && next_op.op2 == Operand::Tmp(tmp_dst)
                                    && next_op.result.is_unused()
                                    && let Operand::Cv(dst_cv) = next_op.op1
                                    && op.op2 != Operand::Cv(dst_cv)
                                    && slot_is_safe_overwrite(&slots[tmp_dst as usize])
                                    && let Some(rhs_int) = match op.op2 {
                                        Operand::Cv(i) | Operand::Tmp(i) => {
                                            match slots[i as usize] {
                                                Zval::Long(n) => Some(n),
                                                _ => None,
                                            }
                                        }
                                        Operand::Const(i) => match literals[i as usize] {
                                            Zval::Long(n) => Some(n),
                                            _ => None,
                                        },
                                        _ => None,
                                    }
                                    && let Zval::Str(dst_str) = &mut slots[dst_cv as usize]
                                {
                                    let mut ibuf = itoa::Buffer::new();
                                    let digits = ibuf.format(rhs_int).as_bytes();
                                    if dst_str.try_overwrite_concat_bytes(
                                        prefix.as_bytes(),
                                        digits,
                                        prefix.is_valid_utf8(),
                                    ) {
                                        if let Operand::Tmp(i) = op.op2 {
                                            write_slot_fast(&mut slots[i as usize], Zval::Undef);
                                        }
                                        ip += 2;
                                        continue;
                                    }
                                }
                                if let Operand::Tmp(dst) = op.result
                                    && slot_is_safe_overwrite(&slots[dst as usize])
                                {
                                    let _infallible = crate::mem::infallible();
                                    if let Some(result) = concat_operands(slots, literals, op) {
                                        if let Operand::Tmp(i) = op.op2 {
                                            write_slot_fast(&mut slots[i as usize], Zval::Undef);
                                        }
                                        // Preserve the allocating opcode's location. The
                                        // ordinary loop reports the queued OOM at the next
                                        // call or taken jump, including forward jumps.
                                        if state.safepoint.get() & crate::safepoint::OVERFLOW != 0 {
                                            write_slot_fast(
                                                &mut slots[dst as usize],
                                                Zval::Str(result),
                                            );
                                            frame.ip = ip as u32 + 1;
                                            self.service_opcode_events(depth, &oa, ip, &mut None);
                                            return;
                                        }
                                        ip =
                                            store_temporary(slots, ops, ip, dst, Zval::Str(result));
                                        continue;
                                    }
                                }
                            }
                            Opcode::InstanceOf
                                if matches!(op.op2, Operand::Const(_))
                                    && let Operand::Tmp(dst) = op.result
                                    && slot_is_safe_overwrite(&slots[dst as usize]) =>
                            {
                                let obj_check: Option<Option<bool>> = match op.op1 {
                                    Operand::Cv(i) => match &slots[i as usize] {
                                        Zval::Undef | Zval::Ref(_) => None,
                                        Zval::Obj(o) => oa
                                            .cached_class(ip)
                                            .map(|ce| Some(o.ce().instance_of(&ce))),
                                        _ => Some(Some(false)),
                                    },
                                    Operand::Tmp(i) => match &slots[i as usize] {
                                        Zval::Undef | Zval::Ref(_) => None,
                                        Zval::Obj(o)
                                            if o.ce().magic.dtor.is_none()
                                                && o.flags()
                                                    & crate::object::oflags::NATIVE_DTOR
                                                    == 0 =>
                                        {
                                            oa.cached_class(ip)
                                                .map(|ce| Some(o.ce().instance_of(&ce)))
                                        }
                                        Zval::Null
                                        | Zval::Bool(_)
                                        | Zval::Long(_)
                                        | Zval::Double(_)
                                        | Zval::Str(_) => Some(Some(false)),
                                        _ => None,
                                    },
                                    _ => None,
                                };
                                if let Some(Some(b)) = obj_check {
                                    if let Operand::Tmp(ti) = op.op1 {
                                        slots[ti as usize] = Zval::Undef;
                                    }
                                    if op.ext & crate::opcode::FUSE_NEXT_BRANCH != 0
                                        && timeout_countdown > 1
                                    {
                                        let branch = &ops[ip + 1];
                                        timeout_countdown -= 1;
                                        let take = if branch.code == Opcode::JmpZ { !b } else { b };
                                        ip = if take { branch.jmp as usize } else { ip + 2 };
                                        continue;
                                    }
                                    write_slot_fast(&mut slots[dst as usize], Zval::Bool(b));
                                    ip += 1;
                                    continue;
                                }
                            }
                            _ => break,
                        }
                        break;
                    }
                }
                #[cfg(all(
                    not(target_os = "wasi"),
                    any(target_arch = "aarch64", target_arch = "x86_64")
                ))]
                if osr_jump {
                    continue;
                }
                if PARKED {
                    // The ordinary resume will lift the parents and continue
                    // here. Never replay a successful update on a guard miss.
                    self.frames[fi].ip = ip as u32;
                    return;
                }
                let op = &ops[ip];
                #[cfg(feature = "vm-profile")]
                dispatch(op.code, DispatchStage::Outer);
                let mut cursor = DispatchCursor {
                    ops,
                    op,
                    ip,
                    timeout_countdown,
                    can_fuse: true,
                    fast_pure: false,
                    direct_fuse_tried: true,
                };
                let mut direct_call = false;
                match op.code {
                    Opcode::InstanceOf
                        if let Operand::Const(ci) = op.op2
                            && let Operand::Tmp(dst) = op.result
                            && slot_is_safe_overwrite(&self.frames[fi].slots[dst as usize])
                            && let Operand::Cv(si) = op.op1
                            && let Zval::Obj(o) = &self.frames[fi].slots[si as usize] =>
                    {
                        let o_ce = o.ce().clone();
                        let ce = match oa.cached_class(ip) {
                            Some(c) => Some(c),
                            None => {
                                let found = match &literals[ci as usize] {
                                    Zval::Str(s) => self.find_class_noload(s),
                                    _ => None,
                                };
                                if let Some(ref c) = found {
                                    oa.set_cached_class(ip, c);
                                }
                                found
                            }
                        };
                        let b = ce.as_ref().is_some_and(|c| o_ce.instance_of(c));
                        if op.ext & crate::opcode::FUSE_NEXT_BRANCH != 0 && timeout_countdown > 1 {
                            let branch = &ops[ip + 1];
                            timeout_countdown -= 1;
                            let take = if branch.code == Opcode::JmpZ { !b } else { b };
                            ip = if take { branch.jmp as usize } else { ip + 2 };
                            continue;
                        }
                        write_slot_fast(&mut self.frames[fi].slots[dst as usize], Zval::Bool(b));
                        ip += 1;
                        continue;
                    }
                    Opcode::FetchStaticPropR | Opcode::FetchStaticPropIs
                        if op.jmp != 0
                            && let Operand::Tmp(dst) = op.result =>
                    {
                        let frame = &mut self.frames[fi];
                        if slot_is_safe_overwrite(&frame.slots[dst as usize])
                            && let Some((cell, _)) = cached_static_property(frame, op)
                        {
                            let value = cell.borrow().deref();
                            if !value.is_undef() {
                                write_slot_fast(&mut frame.slots[dst as usize], value);
                                ip += 1;
                                continue;
                            }
                        }
                    }
                    Opcode::AssignStaticProp if op.jmp != 0 => {
                        let frame = &self.frames[fi];
                        let rhs = match ops[ip + 1].op1 {
                            Operand::Cv(i) => Some(&frame.slots[i as usize]),
                            Operand::Const(i) => Some(&literals[i as usize]),
                            _ => None,
                        };
                        if let Some(value) = rhs
                            && !value.is_undef()
                            && slot_is_safe_overwrite(value)
                            && let Some((cell, accepted)) = cached_static_property(frame, op)
                            && super::objects::accepts_cached_write(accepted, value)
                        {
                            let mut slot = cell.borrow_mut();
                            if slot_is_safe_overwrite(&slot) {
                                write_slot_fast(&mut slot, value.clone());
                                ip += 2;
                                continue;
                            }
                        }
                    }
                    Opcode::AssignDim
                        if op.result.is_unused()
                            && let Operand::Cv(arr_slot) = op.op1
                            && matches!(self.frames[fi].slots[arr_slot as usize], Zval::Arr(_)) =>
                    {
                        let data_op = ops[ip + 1].op1;
                        let key_ok = match op.op2 {
                            Operand::Unused => Some(None),
                            Operand::Const(i) => match &literals[i as usize] {
                                Zval::Long(n) => Some(Some(crate::array::Key::Int(*n))),
                                Zval::Str(s) => Some(Some(crate::array::Key::from_zstr(s))),
                                _ => None,
                            },
                            Operand::Cv(i) => match &self.frames[fi].slots[i as usize] {
                                Zval::Long(n) => Some(Some(crate::array::Key::Int(*n))),
                                Zval::Str(s) => Some(Some(crate::array::Key::from_zstr(s))),
                                _ => None,
                            },
                            Operand::Tmp(i) => match &self.frames[fi].slots[i as usize] {
                                Zval::Long(n) => Some(Some(crate::array::Key::Int(*n))),
                                Zval::Str(s) => Some(Some(crate::array::Key::from_zstr(s))),
                                _ => None,
                            },
                            _ => None,
                        };
                        let has_ref_at_key =
                            match (&key_ok, &self.frames[fi].slots[arr_slot as usize]) {
                                (Some(Some(k)), Zval::Arr(a)) => {
                                    a.query(k, |v| matches!(v, Zval::Ref(_))) == Some(true)
                                }
                                _ => false,
                            };
                        let val_ok = if key_ok.is_some() && !has_ref_at_key {
                            match data_op {
                                Operand::Const(i) => Some(literals[i as usize].clone()),
                                Operand::Cv(i) => match &self.frames[fi].slots[i as usize] {
                                    Zval::Undef | Zval::Ref(_) => None,
                                    v => Some(v.clone()),
                                },
                                Operand::Tmp(i) => match &self.frames[fi].slots[i as usize] {
                                    Zval::Undef | Zval::Ref(_) => None,
                                    _ => Some(std::mem::replace(
                                        &mut self.frames[fi].slots[i as usize],
                                        Zval::Undef,
                                    )),
                                },
                                _ => None,
                            }
                        } else {
                            None
                        };
                        if let (Some(key_opt), Some(val)) = (key_ok, val_ok) {
                            if let Operand::Tmp(ti) = op.op2 {
                                self.frames[fi].slots[ti as usize] = Zval::Undef;
                            }
                            let mut overflow = false;
                            if let Zval::Arr(a) = &mut self.frames[fi].slots[arr_slot as usize] {
                                let arr = crate::array::ArrayHandle::make_mut(a);
                                match key_opt {
                                    None => {
                                        if arr.push(val).is_none() {
                                            overflow = true;
                                        }
                                    }
                                    Some(k) => {
                                        arr.set(k, val);
                                    }
                                }
                            }
                            if overflow {
                                self.frames[fi].ip = ip as u32 + 1;
                                self.plain_error(
                                    "Cannot add element to the array as the next element is already occupied",
                                );
                                return;
                            }
                            if self.safepoint.get() == 0 {
                                ip += 2;
                                continue;
                            }
                            self.frames[fi].ip = ip as u32 + 2;
                            if self.safepoint.get() & crate::safepoint::DTORS != 0 {
                                self.run_dtors_safe();
                            }
                            if self.exception.is_none()
                                && !self.exiting
                                && !self.bailout
                                && self.frames.len() == depth
                            {
                                ip += 2;
                                continue;
                            }
                            return;
                        }
                    }
                    Opcode::IncDecDim | Opcode::PathBegin
                        if timeout_countdown > 3
                            && self.exception.is_none()
                            && self.delayed_oom.is_none()
                            && self.safepoint.get() == 0
                            && !crate::builtins::pcntl::interrupt_requested()
                            && let Some(consumed) =
                                try_dimension_update(&mut self.frames[fi], literals, ops, ip) =>
                    {
                        timeout_countdown -= consumed - 1;
                        ip += consumed as usize;
                        continue;
                    }
                    Opcode::PathBegin if timeout_countdown > 2 => {
                        if timeout_countdown > 3
                            && ops.get(ip + 1).is_some_and(|op| op.code == Opcode::PathObj)
                            && let Some(consumed) = self.try_property_path(fi, ops, ip)
                        {
                            timeout_countdown -= consumed - 1;
                            ip += consumed as usize;
                            continue;
                        }
                        if let Some(end) = Self::dimension_send_end(ops, ip)
                            && timeout_countdown > (end - ip) as u32
                            && self.try_send_dimension(fi, ops, ip, end)
                        {
                            timeout_countdown -= (end - ip) as u32;
                            ip = end + 1;
                            continue;
                        }
                    }
                    Opcode::InitStaticMethodCall
                        if op.jmp != 0 && op.ext & crate::opcode::PARENT_HOOK == 0 =>
                    {
                        if let Some((ce, midx)) = self.frames[fi].cached_static_method(op)
                            && let Some((_, func)) = ce.methods.get_index(midx)
                        {
                            if func.is_static()
                                && matches!(func.body, crate::func::FuncBody::User(_))
                            {
                                self.frames[fi].ip = ip as u32 + 1;
                                direct_call = self.try_direct_fused_static_method_call(
                                    fi,
                                    &mut cursor,
                                    &ce,
                                    func,
                                );
                            }
                            if !direct_call {
                                let mut c = super::Call::new(func.clone());
                                c.called_scope = Some(ce);
                                self.frames[fi].calls.push(c);
                                ip += 1;
                                continue;
                            }
                        }
                    }
                    Opcode::InitMethodCall if op.ext != 0 && op.jmp == 0 => {
                        let frame = &mut self.frames[fi];
                        let recv = match op.op1 {
                            Operand::Unused => frame.this.as_ref(),
                            Operand::Cv(i) | Operand::Tmp(i) => match &frame.slots[i as usize] {
                                Zval::Obj(o) => Some(o),
                                _ => None,
                            },
                            _ => None,
                        };
                        if let Some(o) = recv {
                            let ce = o.ce();
                            let cache_slot = op.ext & !crate::opcode::METHOD_NAME_LOWERCASE;
                            let caller_scope = frame.scope.as_ref().map(|s| s.id);
                            if !ce.has_internal_handlers
                                && let Some(index) =
                                    oa.method_cache.get_scoped(cache_slot, ce.id, caller_scope)
                                && let Some((_, func)) = ce.methods.get_index(index)
                                && matches!(func.body, crate::func::FuncBody::User(_))
                                && !func.is_static()
                            {
                                let mut c = super::Call::new(func.clone());
                                c.called_scope = Some(ce.clone());
                                #[cfg(feature = "vm-profile")]
                                crate::vm_profile::count(|c| &c.method_pending);
                                c.implicit_this = op.op1.is_unused();
                                // Leave the receiver untouched until lookup succeeds.
                                c.this = Some(if let Operand::Tmp(i) = op.op1 {
                                    let slot = &mut frame.slots[i as usize];
                                    let Zval::Obj(object) = std::mem::take(slot) else {
                                        unreachable!()
                                    };
                                    object
                                } else {
                                    o.clone()
                                });
                                frame.calls.push(c);
                                ip += 1;
                                continue;
                            }
                        }
                    }
                    Opcode::InitMethodCall if op.jmp != 0 && op.ext != 0 => {
                        self.frames[fi].ip = ip as u32 + 1;
                        #[cfg(feature = "vm-profile")]
                        crate::vm_profile::count(|c| &c.method_adjacent);
                        direct_call = self.try_direct_fused_method_call(fi, &mut cursor);
                        #[cfg(feature = "vm-profile")]
                        if direct_call {
                            if let Some(callee) = self.frames.get(depth) {
                                crate::vm_profile::method_frame(op.op1, callee);
                            } else {
                                crate::vm_profile::count(|c| &c.method_frameless);
                            }
                        }
                    }
                    Opcode::InitDynamicCall if op.jmp != 0 || op.ext != 0 => {
                        self.frames[fi].ip = ip as u32 + 1;
                        direct_call = self.try_direct_fused_dynamic_call(fi, &mut cursor);
                    }
                    Opcode::InitFcallByName | Opcode::InitNsFcallByName if op.jmp != 0 => {
                        self.frames[fi].ip = ip as u32 + 1;
                        direct_call = self.try_direct_fused_fcall(fi, &mut cursor);
                    }
                    Opcode::InitFcallByName | Opcode::InitNsFcallByName
                        if op.ext == crate::opcode::FUSE_PURE_NUMERIC_CALL => {}
                    Opcode::InitFcallByName | Opcode::InitNsFcallByName
                        if op.ext != 0 && op.ext != crate::opcode::FUSE_PURE_NUMERIC_CALL =>
                    {
                        self.frames[fi].ip = ip as u32 + 1;
                        direct_call = self.try_path_builtin(fi, &mut cursor);
                    }
                    Opcode::DoFcall => {
                        self.frames[fi].ip = ip as u32 + 1;
                        let pure_numeric_leaf_call = ip >= 3
                            && ops[ip - 3].ext == crate::opcode::FUSE_PURE_NUMERIC_CALL
                            && self.frames[fi].calls.last().is_some_and(|call| {
                                matches!(
                                    &call.func.body,
                                    crate::func::FuncBody::User(callee)
                                        if matches!(
                                            callee.leaf_plan(),
                                            crate::opcode::LeafPlan::UnaryNumeric { .. }
                                                | crate::opcode::LeafPlan::ConditionalNumeric { .. }
                                                | crate::opcode::LeafPlan::ComposedUnaryNumeric { .. }
                                        )
                                )
                            });
                        direct_call = if pure_numeric_leaf_call {
                            self.try_pending_pure_numeric_leaf(fi, op)
                                || self.try_fast_do_fcall_user(fi, op)
                        } else {
                            self.try_fast_do_fcall_user(fi, op)
                        };
                    }
                    Opcode::Return
                        if fi == base
                            && self.frames[fi].flags & fflags::NESTED != 0
                            && self.safepoint.get() == 0 =>
                    {
                        // Return to the native caller at this execute boundary.
                        // op_return owns reference handling and destructor order.
                        self.frames[fi].ip = ip as u32 + 1;
                        self.op_return(fi, op);
                        return;
                    }
                    Opcode::Return
                        if verified_source.is_some()
                            || can_return_inline(
                                fi,
                                base,
                                self.frames[fi].flags,
                                self.safepoint.get(),
                            ) =>
                    {
                        let val = match verified_source.unwrap_or(op.op1) {
                            Operand::Unused => Some(Zval::Null),
                            Operand::Const(i) => Some(literals[i as usize].clone()),
                            Operand::Cv(i) => {
                                let frame = &mut self.frames[fi];
                                let slot = &mut frame.slots[i as usize];
                                match slot {
                                    Zval::Undef | Zval::Ref(_) => None,
                                    // A used result outlives frame retirement. An unused
                                    // result drops before the locals, so its source must
                                    // remain live until the ordinary cleanup reaches it.
                                    Zval::Arr(_) | Zval::Str(_)
                                        if !frame.ret_op.is_unused() && frame.cold.is_none() =>
                                    {
                                        #[cfg(feature = "vm-profile")]
                                        crate::vm_profile::count(|c| &c.local_return_moves);
                                        Some(std::mem::take(slot))
                                    }
                                    v => Some(v.clone()),
                                }
                            }
                            Operand::Tmp(i) => match &self.frames[fi].slots[i as usize] {
                                Zval::Undef | Zval::Ref(_) => None,
                                _ => Some(std::mem::replace(
                                    &mut self.frames[fi].slots[i as usize],
                                    Zval::Undef,
                                )),
                            },
                            _ => None,
                        };
                        if let Some(v) = val {
                            let untouched = op.jmp;
                            let Some((caller, code)) =
                                self.deliver_return(base, fi, oa, untouched, v)
                            else {
                                return;
                            };
                            fi = caller;
                            oa = code;
                            continue 'frame;
                        }
                    }
                    _ => {}
                }

                if direct_call {
                    timeout_countdown = cursor.timeout_countdown;
                    if self.frames.len() > depth {
                        let next_fi = self.frames.len() - 1;
                        if let Some(next_oa) = self.frames[next_fi].oa.clone() {
                            fi = next_fi;
                            oa = next_oa;
                            continue 'frame;
                        }
                        return;
                    }
                    // A materialized callee can unwind without setting a safepoint.
                    // Preserve the DO_FCALL location for the caller's catch block.
                    if self.safepoint.get() == 0
                        && self.exception.is_none()
                        && !self.exiting
                        && !self.bailout
                        && !self.abandoning
                        && self.delayed_oom.is_none()
                    {
                        ip = self.frames[fi].ip as usize;
                        continue;
                    }
                    // A frameless call may have queued a destructor while
                    // consuming its operands. Service it at the completed
                    // DO_FCALL, without replaying INIT or any of the sends.
                } else {
                    self.frames[fi].ip = ip as u32 + 1;
                    #[cfg(feature = "vm-profile")]
                    dispatch(op.code, DispatchStage::General);
                    if op.code == Opcode::DoFcall {
                        self.op_do_fcall(fi, op);
                    } else {
                        self.dispatch(fi, &mut cursor);
                    }
                    if cursor.fast_pure {
                        timeout_countdown = cursor.timeout_countdown;
                        ip = self.frames[fi].ip as usize;
                        continue;
                    }
                }
                timeout_countdown = cursor.timeout_countdown;
                if self.frames.len() != depth {
                    if self.exception.is_none()
                        && !self.exiting
                        && !self.bailout
                        && !self.abandoning
                        && self.frames.len() > base
                    {
                        let next_fi = self.frames.len() - 1;
                        if let Some(next_oa) = self.frames[next_fi].oa.clone() {
                            fi = next_fi;
                            oa = next_oa;
                            continue 'frame;
                        }
                    }
                    return;
                }
                // A top-level return leaves its frame installed for shutdown.
                if self.main_finished && self.frames[fi].flags & fflags::MAIN != 0 {
                    return;
                }
                let Some(next) =
                    self.finish_opcode(fi, &oa, &cursor, false, &mut timeout_countdown)
                else {
                    return;
                };
                ip = next;
            }
        }
    }

    #[cfg(all(
        not(target_os = "wasi"),
        any(target_arch = "aarch64", target_arch = "x86_64")
    ))]
    #[inline(always)]
    fn jit_fusion_enabled(&self, cursor: &DispatchCursor<'_>) -> bool {
        cursor.can_fuse
            && self.const_expr_loc.is_none()
            && !self.main_finished
            && !self.timer.armed()
            && !crate::builtins::pcntl::asynchronous_interrupts_enabled()
    }

    #[cfg(all(
        not(target_os = "wasi"),
        any(target_arch = "aarch64", target_arch = "x86_64")
    ))]
    #[inline]
    fn can_fuse_jit_next_op(&self, fi: usize, cursor: &DispatchCursor<'_>) -> bool {
        self.frames.len() == fi + 1
            && self.frames[fi].ip as usize == cursor.ip + 1
            && self.delayed_oom.is_none()
            && self.safepoint.get() == 0
            && self.exception.is_none()
            && !self.exiting
            && !self.bailout
            && self.jit_fusion_enabled(cursor)
    }

    #[cfg(all(
        not(target_os = "wasi"),
        any(target_arch = "aarch64", target_arch = "x86_64")
    ))]
    #[inline(always)]
    fn jit_has_local_events(&self) -> bool {
        // Test the local flags together. The caller selects the signal poll
        // for a single instruction or for a fused sequence.
        self.exception.is_some()
            | self.exiting
            | self.bailout
            | self.abandoning
            | self.delayed_oom.is_some()
            | (self.safepoint.get() != 0)
    }

    #[cfg(all(
        not(target_os = "wasi"),
        any(target_arch = "aarch64", target_arch = "x86_64")
    ))]
    #[inline]
    pub(crate) fn jit_has_pending_events(&self) -> bool {
        self.jit_has_local_events() || crate::builtins::pcntl::interrupt_requested()
    }

    /// An isolated positional SEND can fill an existing argument slot without
    /// allocating or entering PHP. A miss leaves the temporary and IP intact.
    #[cfg(all(
        not(target_os = "wasi"),
        any(target_arch = "aarch64", target_arch = "x86_64")
    ))]
    pub(crate) fn try_jit_reserved_send(&mut self, fi: usize, ip: usize) -> bool {
        if self.jit_has_local_events()
            || self.timer.armed()
            || crate::builtins::pcntl::asynchronous_interrupts_enabled()
        {
            return false;
        }
        let state = &mut **self;
        let frame = &mut state.frames[fi];
        let Some(call) = frame.calls.last_mut() else {
            return false;
        };
        let oa = frame.oa.as_ref().unwrap();
        let op = &oa.ops[ip];
        debug_assert!(op.code == Opcode::SendVal && op.op2.is_unused());
        if call.args.len() >= call.args.capacity()
            || !call.try_send_positional(&mut state.slot_pool, &mut frame.slots, &oa.literals, op)
        {
            return false;
        }
        frame.ip = ip as u32 + 1;
        true
    }

    /// Continue in the VM when the loop body consists of a single echo.
    /// Both operations can run PHP. Publish each site before entering it and
    /// return to finish_opcode at that site if it leaves any events pending.
    #[cfg(all(
        not(target_os = "wasi"),
        any(target_arch = "aarch64", target_arch = "x86_64")
    ))]
    fn jit_fetch_and_echo<'a>(&mut self, fi: usize, cursor: &mut DispatchCursor<'a>, echo: &'a Op) {
        let fetch = cursor.op;
        let ip = cursor.ip;
        let repeats = cursor
            .ops
            .get(ip + 2)
            .is_some_and(|jump| jump.code == Opcode::Jmp && jump.jmp as usize == ip);
        loop {
            self.op_fe_fetch(fi, fetch);
            if cursor.timeout_countdown <= 1
                || self.abandoning
                || !self.can_fuse_jit_next_op(fi, cursor)
            {
                return;
            }
            cursor.ip = ip + 1;
            cursor.op = echo;
            cursor.timeout_countdown -= 1;
            self.frames[fi].ip = ip as u32 + 2;
            self.op_echo(fi, echo);

            // Charge both ECHO and the backedge. Leave the jump to native
            // code when the budget is spent or a callback armed a timer.
            if !repeats
                || cursor.timeout_countdown <= 2
                || self.abandoning
                || !self.can_fuse_jit_next_op(fi, cursor)
            {
                return;
            }
            cursor.ip = ip;
            cursor.op = fetch;
            cursor.timeout_countdown -= 2;
            self.frames[fi].ip = ip as u32 + 1;
        }
    }

    /// Continue a pending call across consecutive value sends. The JIT can
    /// enter halfway through an argument list after evaluating a nested call.
    /// Only commit a path when the interpreter can read it without invoking PHP.
    #[cfg(all(
        not(target_os = "wasi"),
        any(target_arch = "aarch64", target_arch = "x86_64")
    ))]
    fn try_jit_call_tail<'a>(
        &mut self,
        fi: usize,
        cursor: &mut DispatchCursor<'a>,
        start: usize,
        mut op: &'a Op,
    ) -> bool {
        let ops = cursor.ops;
        // A fallthrough tail also consumes the preceding opcode's tick.
        // A miss must leave both the completed site and its budget intact.
        debug_assert!(start == cursor.ip || start == cursor.ip + 1);
        let mut countdown = cursor.timeout_countdown - (start - cursor.ip) as u32;
        let mut ip = start;
        loop {
            match op.code {
                Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx
                    if self.try_send_value(fi, op) => {}
                Opcode::PathBegin if countdown > 3 => {
                    let end = if ops
                        .get(ip + 2)
                        .is_some_and(|send| send.code == Opcode::SendVarEx)
                        && self.try_property_path(fi, ops, ip).is_some()
                    {
                        ip + 2
                    } else if let Some(end) = Self::dimension_send_end(ops, ip)
                        && self.try_send_dimension(fi, ops, ip, end)
                    {
                        end
                    } else {
                        break;
                    };
                    countdown -= (end - ip) as u32;
                    ip = end;
                }
                Opcode::DoFcall => {
                    cursor.timeout_countdown = countdown;
                    cursor.op = op;
                    cursor.ip = ip;
                    self.frames[fi].ip = ip as u32 + 1;
                    if !self.try_fast_do_fcall_user(fi, op) {
                        self.op_do_fcall(fi, op);
                    }
                    return true;
                }
                _ => break,
            }
            // A send cannot reenter PHP. Charge its tick only when we can
            // advance, otherwise finish_opcode must see the completed SEND.
            if (countdown == 1) | (self.safepoint.get() != 0) | self.delayed_oom.is_some()
                || crate::builtins::pcntl::interrupt_requested()
            {
                self.stop_jit_send(fi, cursor, ip, countdown);
                return true;
            }
            countdown -= 1;
            ip += 1;
            let Some(next) = ops.get(ip) else { break };
            op = next;
        }
        if ip == start {
            return false;
        }
        cursor.op = &ops[ip - 1];
        cursor.ip = ip - 1;
        cursor.timeout_countdown = countdown;
        cursor.fast_pure = true;
        self.frames[fi].ip = ip as u32;
        true
    }

    #[cfg(all(
        not(target_os = "wasi"),
        any(target_arch = "aarch64", target_arch = "x86_64")
    ))]
    #[cold]
    #[inline(never)]
    fn stop_jit_send(
        &mut self,
        fi: usize,
        cursor: &mut DispatchCursor<'_>,
        ip: usize,
        countdown: u32,
    ) {
        cursor.op = &cursor.ops[ip];
        cursor.ip = ip;
        cursor.timeout_countdown = countdown;
        cursor.fast_pure = false;
        self.frames[fi].ip = ip as u32 + 1;
    }

    /// Execute a single opcode (or fused call sequence) on behalf of the General
    /// Method JIT, running any pushed child PHP frame immediately when C-stack
    /// depth permits. Returns `(next_ip, status)` where `status` is:
    /// `0` = continue JIT at `next_ip`, `1` = exit JIT to interpreter at `next_ip`,
    /// `2` = frame returned/unwound or child left on stack for outer `execute()`.
    #[cfg(all(
        not(target_os = "wasi"),
        any(target_arch = "aarch64", target_arch = "x86_64")
    ))]
    #[inline]
    pub(crate) fn exec_single_op_for_jit(
        &mut self,
        fi: usize,
        ip: usize,
        handler: impl FnOnce(&mut Self, usize, &mut DispatchCursor<'_>) -> bool,
    ) -> (usize, usize) {
        let frame = &mut self.frames[fi];
        let Some(oa) = frame.oa.clone() else {
            return (0, 2);
        };
        let ops: &[Op] = &oa.ops;
        let op = &ops[ip];
        frame.ip = ip as u32 + 1;
        let mut cursor = DispatchCursor {
            ops,
            op,
            ip,
            timeout_countdown: crate::timer::POLL_INTERVAL,
            can_fuse: true,
            fast_pure: false,
            direct_fuse_tried: false,
        };
        if !handler(self, fi, &mut cursor) {
            self.dispatch(fi, &mut cursor);
        }
        if cursor.fast_pure {
            return (self.frames[fi].ip as usize, 0);
        }
        // YIELD can move the whole frame back to its generator. There
        // is no caller continuation or call tail at this depth anymore.
        if self.frames.len() <= fi {
            return (0, 2);
        }
        // A completed opcode with no child or pending call cannot fuse a
        // call tail. Use the published IP (including jumps and OP_DATA) and
        // leave all callbacks and timer polls to the shared exit path.
        if self.frames.len() == fi + 1 && self.frames[fi].calls.is_empty() {
            if cursor.timeout_countdown > 1 && !self.jit_has_pending_events() {
                return (self.frames[fi].ip as usize, 0);
            }
            return self.finish_jit_events(fi, &oa, &cursor);
        }
        self.finish_jit_dispatch(fi, &oa, &mut cursor)
    }

    #[cfg(all(
        not(target_os = "wasi"),
        any(target_arch = "aarch64", target_arch = "x86_64")
    ))]
    pub(crate) fn try_jit_dispatch(&mut self, fi: usize, cursor: &mut DispatchCursor<'_>) -> bool {
        let op = cursor.op;
        let ip = cursor.ip;
        let ops = cursor.ops;
        // The native single-op bridge bypasses the outer interpreter match.
        // Reuse the validated call spans here before creating a pending call.
        match op.code {
            Opcode::InitStaticMethodCall
                if op.jmp != 0
                    && op.class_call_span() != 0
                    && op.ext & crate::opcode::PARENT_HOOK == 0 =>
            {
                self.frames[fi]
                    .cached_static_method(op)
                    .is_some_and(|(ce, midx)| {
                        ce.methods.get_index(midx).is_some_and(|(_, func)| {
                            func.is_static()
                                && self.try_direct_fused_static_method_call(fi, cursor, &ce, func)
                        })
                    })
            }
            Opcode::InitFcallByName | Opcode::InitNsFcallByName
                if op.jmp == 0
                    && op.ext != 0
                    && op.ext != crate::opcode::FUSE_PURE_NUMERIC_CALL =>
            {
                self.try_path_builtin(fi, cursor)
            }
            Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx | Opcode::PathBegin
                if self.can_fuse_jit_next_op(fi, cursor) =>
            {
                self.try_jit_call_tail(fi, cursor, ip, op)
            }
            Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx => {
                if self.try_send_value(fi, op) {
                    cursor.fast_pure = true;
                    return true;
                }
                false
            }
            Opcode::FeFetchR
                if let Some(echo) = ops.get(ip + 1)
                    && echo.code == Opcode::Echo =>
            {
                self.jit_fetch_and_echo(fi, cursor, echo);
                true
            }
            Opcode::DoFcall => self.try_fast_do_fcall_user(fi, op),
            _ => false,
        }
    }

    /// Enter an already installed child without another interpreter dispatch.
    /// NESTED frames use nested_ret. Ordinary calls deliver to ret_op and
    /// leave the enclosing interpreter's result untouched.
    #[cfg(all(
        not(target_os = "wasi"),
        any(target_arch = "aarch64", target_arch = "x86_64")
    ))]
    #[inline]
    fn run_jit_child(&mut self, fi: usize) {
        use crate::jit::MethodRunOutcome;

        // Match the JIT's private MAX_MATERIALIZATION_DEPTH. The native
        // recursion limit in finish_jit_dispatch bounds a different stack.
        if self.frames.len() != fi + 1
            || self.jit_materialization_depth >= 12
            || !self.nested_ret.is_null()
            || self.const_expr_loc.is_some()
            || !self.can_omit_direct_call()
        {
            return;
        }
        #[cfg(any(feature = "ext-pcov", feature = "ext-xdebug"))]
        if !self.can_skip_dispatch_for_coverage() {
            return;
        }
        let frame = &self.frames[fi];
        let Some(oa) = &frame.oa else { return };
        if oa.is_generator
            || frame.func.returns_ref()
            || frame.flags
                & (fflags::NESTED
                    | fflags::SHARED_SYMBOLS
                    | fflags::ATTACHED
                    | fflags::MAIN
                    | fflags::EVAL
                    | fflags::INCLUDE)
                != 0
            || !frame.calls.is_empty()
        {
            return;
        }
        let Some(entry) = oa
            .jit()
            .fast_method_entry(frame.scope.as_ref().map(|ce| ce.id))
        else {
            return;
        };

        // Keep the code alive if a slow opcode pops the frame. Match execute's
        // depth through return cleanup, including reentrant destructors.
        let oa = oa.clone();
        let start = frame.ip as usize;
        let mut countdown = crate::timer::POLL_INTERVAL;
        self.depth += 1;
        match oa
            .jit()
            .run_compiled_method(self, fi, entry, start, &mut countdown)
        {
            Some(MethodRunOutcome::Returned(output)) => {
                let frame = &self.frames[fi];
                let used = (oa.num_slots - output.untouched) as usize;
                let ctor = frame.flags & fflags::CTOR != 0;
                if !ctor && frame.ret_op.is_unused() {
                    // Discarded results need the pre-pop destructor boundary.
                    self.deliver_return(fi, fi, oa, output.untouched, output.value);
                } else {
                    // The caller is still running native code. There is no
                    // interpreter continuation or return chain to resolve.
                    if ctor {
                        // NEW already published the object in the caller.
                        drop(output.value);
                        self.retire_compiled_frame(fi, used);
                    } else {
                        let ret = frame.ret_op;
                        self.retire_compiled_frame(fi, used);
                        if let Operand::Tmp(dst) | Operand::Cv(dst) = ret {
                            write_slot_fast(
                                &mut self.frames[fi - 1].slots[dst as usize],
                                output.value,
                            );
                        }
                    }
                    if self.safepoint.get() & crate::safepoint::DTORS != 0 {
                        self.run_dtors_safe();
                    }
                }
            }
            Some(MethodRunOutcome::ResumeAt(ip)) if self.frames.len() > fi => {
                self.frames[fi].ip = ip as u32;
                if countdown == 0 {
                    self.timer_tick_at(true);
                }
            }
            _ => {}
        }
        self.depth -= 1;
    }

    // All framed bridges share call-tail fusion, event handling and unwind.
    #[cfg(all(
        not(target_os = "wasi"),
        any(target_arch = "aarch64", target_arch = "x86_64")
    ))]
    #[inline(never)]
    fn finish_jit_dispatch(
        &mut self,
        fi: usize,
        oa: &OpArray,
        cursor: &mut DispatchCursor<'_>,
    ) -> (usize, usize) {
        let depth = fi + 1;
        loop {
            let child = self.frames.len() > depth;
            if child {
                // Avoid deep C-stack recursion through Vm::execute.
                if self.depth >= 24 {
                    return (0, 2);
                }
                self.run_jit_child(depth);
                // A side exit can leave the child or a deeper call live.
                // Resume only those frames, at their published IPs.
                if self.frames.len() > depth {
                    self.execute(depth);
                }
                if self.frames.len() == depth && self.safepoint.get() & crate::safepoint::DTORS != 0
                {
                    self.run_dtors_safe();
                }
            }
            if self.frames.len() != depth {
                return (0, 2);
            }

            // A slow argument expression or a nested call can finish just
            // before a SEND. Only look ahead for a pending call on fallthrough.
            let frame = &self.frames[fi];
            let next_ip = frame.ip as usize;
            let local_events = self.jit_has_local_events();
            if !local_events
                && !frame.calls.is_empty()
                && next_ip == cursor.ip + 1
                && cursor.timeout_countdown > 1
                && let Some(next) = cursor.ops.get(next_ip)
                && matches!(
                    next.code,
                    Opcode::SendVal
                        | Opcode::SendVar
                        | Opcode::SendVarEx
                        | Opcode::PathBegin
                        | Opcode::DoFcall
                )
                && self.jit_fusion_enabled(cursor)
                && self.try_jit_call_tail(fi, cursor, next_ip, next)
            {
                if cursor.fast_pure {
                    return (self.frames[fi].ip as usize, 0);
                }
                continue;
            }

            // A child has handled its own opcode boundary. Otherwise leave
            // pending events and timer polls to finish_opcode.
            // A missed tail has consumed nothing. Poll for signals after
            // the probe, reusing the local flags checked before it.
            let pending = local_events || crate::builtins::pcntl::interrupt_requested();
            if !child && (pending || cursor.timeout_countdown <= 1) {
                return self.finish_jit_events(fi, oa, cursor);
            }
            return (next_ip, usize::from(pending));
        }
    }

    // Keep callback, interrupt and timer handling out of the call-tail loop.
    #[cfg(all(
        not(target_os = "wasi"),
        any(target_arch = "aarch64", target_arch = "x86_64")
    ))]
    #[cold]
    #[inline(never)]
    fn finish_jit_events(
        &mut self,
        fi: usize,
        oa: &OpArray,
        cursor: &DispatchCursor<'_>,
    ) -> (usize, usize) {
        let depth = fi + 1;
        let mut timeout_countdown = cursor.timeout_countdown;
        let Some(next_ip) = self.finish_opcode(fi, oa, cursor, false, &mut timeout_countdown)
        else {
            if self.frames.len() != depth {
                return (0, 2);
            }
            return (self.frames[fi].ip as usize, 1);
        };
        if self.frames.len() != depth {
            return (0, 2);
        }
        (next_ip, usize::from(self.jit_has_pending_events()))
    }

    fn run_observed_ops(&mut self, fi: usize, oa: &OpArrayRef, can_optimize: bool) {
        let ops = &oa.ops;
        let depth = fi + 1;
        // These flags are set when this frame is installed. A stack change
        // exits this dispatch loop before continuing another frame.
        let is_main = self.frames[fi].flags & fflags::MAIN != 0;
        // `VM_LOOP_INTERRUPT_CHECK` for the execution timer: counting
        // down a local keeps the per-op cost to one predictable branch
        let mut timeout_countdown = crate::timer::POLL_INTERVAL;
        loop {
            let ip = self.frames[fi].ip as usize;
            let op = &ops[ip];
            #[cfg(any(feature = "ext-pcov", feature = "ext-xdebug"))]
            self.coverage_opcode(oa, op);
            let has_loc_override = self.const_expr_loc.is_some() || (is_main && self.main_finished);
            self.frames[fi].ip = ip as u32 + 1;
            // `VM_FCALL_INTERRUPT_CHECK` / `VM_ENTER_EX`: a PHP
            // call is the next safepoint for an OOM queued by an earlier op
            let mut cursor = DispatchCursor {
                ops,
                op,
                ip,
                timeout_countdown,
                can_fuse: can_optimize && !has_loc_override,
                fast_pure: false,
                direct_fuse_tried: false,
            };
            self.dispatch(fi, &mut cursor);
            if cursor.fast_pure {
                timeout_countdown = cursor.timeout_countdown;
                continue;
            }
            timeout_countdown = cursor.timeout_countdown;
            if self.frames.len() != depth || (is_main && self.main_finished) {
                return;
            }
            if self
                .finish_opcode(fi, oa, &cursor, has_loc_override, &mut timeout_countdown)
                .is_none()
            {
                return;
            }
        }
    }

    /// Complete an instruction in the current frame after dispatch, including
    /// any fused operands. Reentrant events can change the resume position.
    #[inline(always)]
    fn finish_opcode(
        &mut self,
        fi: usize,
        oa: &OpArray,
        cursor: &DispatchCursor<'_>,
        has_loc_override: bool,
        timeout_countdown: &mut u32,
    ) -> Option<usize> {
        if (self.safepoint.get() != 0) | self.exception.is_some() | self.exiting | self.bailout
            || crate::builtins::pcntl::interrupt_requested()
        {
            let mut location = has_loc_override.then(|| self.current_location());
            match self.service_opcode_events(fi + 1, oa, cursor.ip, &mut location) {
                OpcodeContinuation::RunTail => {}
                OpcodeContinuation::NextCatch => return Some(self.frames[fi].ip as usize),
                OpcodeContinuation::Leave => return None,
            }
        }
        let target = self.frames[fi].ip as usize;
        // A taken jump reports the target line, even for a JMP to the next
        // instruction. A sequential poll reports the completed instruction.
        let at_target =
            target != cursor.ip + 1 || matches!(cursor.op.code, Opcode::Jmp | Opcode::FastCall);
        if self.delayed_oom.is_some() && at_target {
            self.handle_delayed_oom();
            return None;
        }
        *timeout_countdown -= 1;
        if *timeout_countdown == 0 {
            *timeout_countdown = crate::timer::POLL_INTERVAL;
            if !self.timer_tick_at(at_target) {
                return None;
            }
        }
        Some(target)
    }

    /// Uncommon events can reenter the VM. Keep their ordering identical at
    /// every opcode edge, and reread the pending state after each callback.
    #[cold]
    fn service_opcode_events(
        &mut self,
        depth: usize,
        oa: &OpArray,
        ip: usize,
        location_override: &mut Option<(ZStr, u32)>,
    ) -> OpcodeContinuation {
        let op = &oa.ops[ip];
        // zval_ptr_dtor runs a destructor synchronously at the op that
        // frees the zval, even with an exception pending (it is chained);
        // ours is queued, so drain it before the pending check
        if self.safepoint.get() & crate::safepoint::DTORS != 0 {
            self.run_dtors();
            if self.exception.is_some()
                || self.exiting
                || self.bailout
                || self.frames.len() != depth
            {
                return OpcodeContinuation::Leave;
            }
        }
        if self.exception.is_some() {
            if op.code == Opcode::Catch && op.ext & 1 == 0 {
                return OpcodeContinuation::NextCatch;
            }
            return OpcodeContinuation::Leave;
        }
        if self.exiting || self.bailout {
            return OpcodeContinuation::Leave;
        }
        // `VM_ENTER_EX`: the interrupt check runs after every opcode
        // handler; pcntl's dispatcher delivers what its C handler queued
        // (only asynchronous handling sets EG(vm_interrupt))
        if crate::builtins::pcntl::interrupt_pending() {
            crate::builtins::pcntl::dispatch_interrupt(self);
            if self.exception.is_some()
                || self.exiting
                || self.bailout
                || self.frames.len() != depth
            {
                return OpcodeContinuation::Leave;
            }
        }
        if self.safepoint.get() & crate::safepoint::OVERFLOW != 0 {
            self.memory_overflow();
            // PHP's hybrid VM has no interrupt check between ordinary
            // opcodes: a VM allocation's OOM stays pending until a PHP
            // call, a taken jump or the end of the main script.
            // SAVE_OPLINE handlers report their own line. Ordinary ops
            // preserve the pre-dispatch EX(opline), including overrides.
            let before = if matches!(
                op.code,
                Opcode::AssignDim
                    | Opcode::AssignDimOp
                    | Opcode::Clone
                    | Opcode::DoFcall
                    | Opcode::New
                    | Opcode::AssignOp
            ) {
                (oa.filename.clone(), op.line)
            } else {
                location_override.take().unwrap_or_else(|| {
                    let line = oa
                        .ops
                        .get(ip.saturating_sub(1))
                        .map_or(oa.line_start, |previous| previous.line);
                    (oa.filename.clone(), line)
                })
            };
            self.queue_delayed_oom_at(before);
        }
        OpcodeContinuation::RunTail
    }

    /// Pop the top frame without running anything (exit/fatal unwinding).
    pub(crate) fn pop_frame_silent(&mut self) {
        if let Some(mut f) = self.frames.pop() {
            f.release_borrowed_this();
            if f.flags & fflags::GENERATOR != 0 {
                self.generator_frame_unwound(f);
            } else {
                drop(f);
            }
        }
    }

    /// HANDLE_EXCEPTION for the top frame and its callers down to
    /// `base`. Returns true if execution continues (caught), false if the
    /// exception propagates to native code.
    pub(crate) fn handle_exception(&mut self, base: usize) -> bool {
        loop {
            if self.frames.len() <= base {
                return false;
            }
            let fi = self.frames.len() - 1;
            if self.frames[fi].oa.is_none() {
                return false;
            }
            let mut throw_op = self.frames[fi].ip.saturating_sub(1);
            let oa = self.frames[fi].oa.clone().unwrap();
            // HANDLE_EXCEPTION: a loop var freed on return carries the
            // distance to the loop's own FE_FREE, because an exception from
            // destroying it is logically thrown at the end of the loop
            if let Some(op) = oa.ops.get(throw_op as usize)
                && (op.code == Opcode::Free || op.code == Opcode::FeFree)
                && op.ext & 1 != 0
            {
                throw_op += op.jmp;
            }
            let mut current: Option<usize> = None;
            for (i, tc) in oa.try_catch.iter().enumerate() {
                if tc.try_op > throw_op {
                    break;
                }
                if throw_op < tc.catch_op || throw_op < tc.finally_end {
                    current = Some(i);
                }
            }
            // abandon calls being set up in this frame
            // PHP follows EX(call)->prev_execute_data: release the innermost
            // unfinished call first, including its already evaluated args.
            while let Some(call) = self.frames[fi].calls.pop() {
                drop(call);
            }
            // A callee can throw while freeing its locals after RETURN
            // filled the caller's temporary. HANDLE_EXCEPTION releases the
            // interrupted call result before entering a handler or leaving
            // this frame. Suppress root marking only for the outer handle.
            if let Some(Op {
                code: Opcode::DoFcall,
                result: Operand::Tmp(slot),
                ..
            }) = oa.ops.get(throw_op as usize)
            {
                release_operand_nogc(std::mem::take(&mut self.frames[fi].slots[*slot as usize]));
                self.run_dtors_keep_exception();
            }
            self.free_live_new(fi, &oa, throw_op);
            self.free_partial_arrays(fi, &oa, throw_op);
            // `cleanup_live_vars` release of a NEW result whose TMPVAR
            // range still covers the throwing op (the object lives past its
            // DO_FCALL, as in `new A() + new B()`). Its `OBJ_RELEASE` runs the
            // destructor before the catch block (bug #29368).
            let to_catch = current.is_some_and(|i| throw_op < oa.try_catch[i].catch_op);
            if to_catch {
                self.free_new_tmpvars(fi, &oa, throw_op);
                self.run_dtors_keep_exception();
            }
            if self.dispatch_try_catch_finally(fi, &oa, current, throw_op) {
                return true;
            }
            // uncaught: `cleanup_live_vars(..., 0)` frees the loops still
            // running, so a generator's finally runs before the error is
            // reported (bug #69740)
            self.cleanup_uncaught_loops(fi, &oa, throw_op);
            if self.frames[fi].flags & fflags::MAIN != 0 {
                // the global scope survives until shutdown
                return false;
            }
            // uncaught in this frame: leave it
            self.unwind_silence(fi, 0);
            let mut f = self.frames.pop().unwrap();
            f.release_borrowed_this();
            let nested = f.flags & fflags::NESTED != 0;
            if let Some(o) = f.ctor_this() {
                // object_store_ctor_failed: skip the destructor
                // the NEW result temp is released with the unwound frame, so
                // the handle is free again (object store reuse order)
                // the NEW result temp lives in the ctor's caller frame
                self.release_failed_ctor(o, fi.saturating_sub(1));
            }
            if f.flags & fflags::GENERATOR != 0 {
                self.generator_frame_unwound(f);
                if crate::object::dtors_pending() && self.popped_direct_leaf() {
                    self.with_delegated_callers(Self::run_dtors_keep_exception);
                } else {
                    self.run_dtors_keep_exception();
                }
            } else {
                drop(f);
                self.run_dtors_keep_exception();
            }
            if nested {
                return false;
            }
        }
    }

    /// An exception during a literal abandons every enclosing builder.
    /// INIT_ARRAY order is outermost first, even when a nested expression
    /// has already consumed and reused other temporary slots.
    fn free_partial_arrays(&mut self, fi: usize, oa: &OpArray, throw_op: u32) {
        if !self.frames[fi]
            .slots
            .iter()
            .skip(oa.vars.len())
            .any(|v| matches!(v, Zval::Arr(_)))
        {
            return;
        }
        for op in oa.ops.iter().take(throw_op as usize + 1) {
            if op.code == Opcode::InitArray
                && throw_op < op.jmp
                && let Operand::Tmp(t) = op.result
                && let Some(slot @ Zval::Arr(_)) = self.frames[fi].slots.get_mut(t as usize)
            {
                drop(std::mem::take(slot));
                self.run_dtors_keep_exception();
            }
        }
    }

    /// `cleanup_live_vars` for the `LIVE_TMPVAR` ranges a `NEW`
    /// result also owns: PHP records a second range from the `DO_FCALL` to
    /// the temp's last read, so the constructed object is released when the
    /// throwing op sits inside it (only reached on the way to a catch block).
    fn free_new_tmpvars(&mut self, fi: usize, oa: &OpArray, op_num: u32) {
        let frame = &mut self.frames[fi];
        let mut dead: Vec<u32> = Vec::new();
        // the range runs from the DO_FCALL through the last read
        for r in &oa.new_live {
            if r.start > op_num {
                break;
            }
            if r.call > op_num || op_num >= r.end {
                continue;
            }
            dead.push(r.slot);
        }
        dead.sort_unstable();
        for t in dead {
            if let Some(slot) = frame.slots.get_mut(t as usize) {
                let v = std::mem::take(slot);
                drop(v);
            }
        }
    }

    /// `cleanup_live_vars` for the LIVE_NEW ranges that cover the
    /// throwing op: the object never finished construction, so its destructor
    /// is skipped but the handle is released right away.
    ///
    /// The ranges are static (`op_array.live_range` in PHP): a NEW op's
    /// range runs from the op after it through its DO_FCALL (`New.jmp`), so
    /// the list is read off the op array rather than recorded per execution.
    fn free_live_new(&mut self, fi: usize, oa: &OpArray, op_num: u32) {
        // `cleanup_live_vars` releases every live NEW object before the
        // handler runs, so a destructor the release queues must run *before*
        // the catch block: `Foo::__destruct` prints ahead of "Caught".
        let mut freed: Vec<crate::object::ZObj> = Vec::new();
        {
            let frame = &mut self.frames[fi];
            for r in &oa.new_live {
                if r.start > op_num {
                    // ranges start after their NEW op: later ones cannot cover it
                    break;
                }
                if op_num >= r.call {
                    continue;
                }
                if let Zval::Obj(o) = std::mem::take(&mut frame.slots[r.slot as usize]) {
                    o.set_flag(crate::object::oflags::DESTRUCTOR_CALLED);
                    // `OBJ_RELEASE`: the handle goes back to the store right
                    // away, so the address can be reused by a later NEW
                    freed.push(o);
                }
            }
        }
        drop(freed);
    }

    /// `dispatch_try_catch_finally_helper`. Returns true if control
    /// moved to a catch/finally block.
    pub(crate) fn dispatch_try_catch_finally(
        &mut self,
        fi: usize,
        oa: &OpArrayRef,
        mut cur: Option<usize>,
        op_num: u32,
    ) -> bool {
        while let Some(i) = cur {
            let tc = oa.try_catch[i];
            if op_num < tc.finally_end || op_num < tc.catch_op {
                self.unwind_silence(fi, tc.try_op);
            }
            if op_num < tc.catch_op && self.exception.is_some() {
                self.cleanup_live_loops(fi, oa, tc.try_op, op_num);
                // cleanup_live_vars frees the abandoned live vars before the
                // jump, so a destructor it triggers throws before CATCH
                self.run_dtors_keep_exception();
                self.frames[fi].ip = tc.catch_op;
                return true;
            } else if op_num < tc.finally_op {
                if self.is_exiting() {
                    cur = i.checked_sub(1);
                    continue;
                }
                // `cleanup_live_vars(op_num, finally_op)` before the jump: a
                // foreach started in the try is released (and its array
                // destroyed) before the finally body runs.
                self.cleanup_live_loops(fi, oa, tc.try_op, op_num);
                self.run_dtors_keep_exception();
                let fc = oa.ops[tc.finally_end as usize].op1;
                let ex = self.exception.take();
                let v = match ex {
                    Some(e) => Zval::Obj(e),
                    None => Zval::Undef,
                };
                self.set(fi, fc, v);
                self.frames[fi].ip = tc.finally_op;
                return true;
            } else if op_num < tc.finally_end {
                let fc = oa.ops[tc.finally_end as usize].op1;
                let pending = match fc {
                    Operand::Tmp(t) => std::mem::take(&mut self.frames[fi].slots[t as usize]),
                    _ => Zval::Undef,
                };
                if let Zval::Obj(prev) = pending {
                    match &self.exception {
                        // an unwinding graceful exit discards the pending exception
                        Some(ex) if ex.flags() & crate::object::oflags::EXIT_EXCEPTION != 0 => {}
                        Some(ex) => {
                            let ex = ex.clone();
                            super::errors::set_previous(&ex, &prev);
                        }
                        None => self.exception = Some(prev),
                    }
                }
            }
            cur = i.checked_sub(1);
        }
        false
    }

    /// `cleanup_live_vars(op_num, 0)`: an uncaught exception abandons every
    /// loop whose body contains the throwing op.
    fn cleanup_uncaught_loops(&mut self, fi: usize, oa: &OpArrayRef, throw_op: u32) {
        let live: Vec<u32> = self.frames[fi]
            .iters()
            .iter()
            .filter(|(t, _)| {
                let reset = oa.ops.iter().position(|op| {
                    matches!(op.result, Operand::Tmp(r) if r == *t)
                        && matches!(op.code, Opcode::FeResetR | Opcode::FeResetRw)
                });
                let end = oa.ops.iter().position(|op| {
                    op.code == Opcode::FeFree && matches!(op.op1, Operand::Tmp(r) if r == *t)
                });
                matches!(
                    (reset, end),
                    (Some(r), Some(e)) if (r as u32) <= throw_op && throw_op < e as u32
                )
            })
            .map(|(t, _)| *t)
            .collect();
        if live.is_empty() {
            return;
        }
        for t in live {
            if let Some(cold) = self.frames[fi].cold.as_deref_mut() {
                cold.remove_iter(t);
            }
            self.frames[fi].slots[t as usize] = Zval::Undef;
        }
        self.run_dtors_keep_exception();
    }

    /// `cleanup_live_vars(op_num, catch_op_num)` for LIVE_LOOP: jumping
    /// out of a try block abandons the loops started inside it, so their
    /// iterators are released (running destructors) before the catch body
    /// starts.
    fn cleanup_live_loops(&mut self, fi: usize, oa: &OpArrayRef, try_op: u32, throw_op: u32) {
        // a loop started inside the try whose FE_FREE lies past the throwing
        // op is the one being jumped out of
        let live: Vec<u32> = self.frames[fi]
            .iters()
            .iter()
            .filter(|(t, _)| {
                let reset = oa.ops.iter().position(|op| {
                    matches!(op.result, Operand::Tmp(r) if r == *t)
                        && matches!(op.code, Opcode::FeResetR | Opcode::FeResetRw)
                });
                let end = oa.ops.iter().position(|op| {
                    op.code == Opcode::FeFree && matches!(op.op1, Operand::Tmp(r) if r == *t)
                });
                matches!((reset, end), (Some(r), Some(e))
                    if r as u32 >= try_op && r as u32 <= throw_op && e as u32 > throw_op)
            })
            .map(|(t, _)| *t)
            .collect();
        if live.is_empty() {
            return;
        }
        for t in live {
            if let Some(cold) = self.frames[fi].cold.as_deref_mut() {
                cold.remove_iter(t);
            }
            self.frames[fi].slots[t as usize] = Zval::Undef;
        }
        self.run_dtors_keep_exception();
    }

    /// Restore error_reporting for `@` operators of frame `fi` that began
    /// at or after op `from` (live-range cleanup on exception).
    pub(crate) fn unwind_silence(&mut self, fi: usize, from: u32) {
        let fatal_only = E::ERROR
            | E::CORE_ERROR
            | E::COMPILE_ERROR
            | E::USER_ERROR
            | E::RECOVERABLE_ERROR
            | E::PARSE;
        while let Some(&(at, old)) = self.frames[fi]
            .cold
            .as_deref()
            .and_then(|c| c.silence.last())
        {
            if at < from {
                break;
            }
            if let Some(cold) = self.frames[fi].cold.as_deref_mut() {
                cold.silence.pop();
            }
            if self.error_reporting & !fatal_only == 0 && old & !fatal_only != 0 {
                self.error_reporting = old;
            }
        }
    }

    pub(crate) fn run_dtors_keep_exception(&mut self) {
        if crate::object::dtors_pending() {
            let saved = self.exception.take();
            self.run_dtors();
            if let Some(prev) = saved {
                match self.exception.clone() {
                    Some(cur) => super::errors::set_previous(&cur, &prev),
                    None => self.exception = Some(prev),
                }
            }
        }
    }

    // ---- dispatch ---------------------------------------------------------------------------------

    #[inline(always)]
    pub(super) fn can_fuse_next_op(&self, fi: usize, cursor: &DispatchCursor<'_>) -> bool {
        cursor.can_fuse
            && self.const_expr_loc.is_none()
            && !self.main_finished
            && self.frames.len() == fi + 1
            && self.safepoint.get() == 0
            && self.exception.is_none()
            && !self.exiting
            && !self.bailout
            && !crate::builtins::pcntl::interrupt_requested()
            && self.frames[fi].ip as usize == cursor.ip + 1
    }

    #[inline(never)]
    fn fuse_next_branch(&mut self, fi: usize, cursor: &mut DispatchCursor<'_>) {
        let op = cursor.op;
        if cursor.timeout_countdown <= 1 || !self.can_fuse_next_op(fi, cursor) {
            return;
        }
        let Some(branch) = cursor.ops.get(cursor.ip + 1) else {
            return;
        };
        if !matches!(branch.code, Opcode::JmpZ | Opcode::JmpNz) || branch.op1 != op.result {
            return;
        }
        let Operand::Tmp(slot) = branch.op1 else {
            return;
        };
        let Zval::Bool(value) = self.frames[fi].slots[slot as usize] else {
            return;
        };

        // Account for the predicate here. The ordinary tail still checks
        // events, jumps, and the timer at the branch's instruction position.
        cursor.ip += 1;
        cursor.op = branch;
        cursor.timeout_countdown -= 1;
        self.frames[fi].ip = if value == (branch.code == Opcode::JmpNz) {
            branch.jmp
        } else {
            cursor.ip as u32 + 1
        };
    }

    #[inline(never)]
    fn fuse_call_tail(&mut self, fi: usize, cursor: &mut DispatchCursor<'_>) {
        let len = if cursor.op.code == Opcode::InitDynamicCall && cursor.op.jmp == 0 {
            cursor.op.ext
        } else {
            cursor.op.jmp
        };
        if cursor.timeout_countdown <= len
            || self.delayed_oom.is_some()
            || !self.can_fuse_next_op(fi, cursor)
        {
            return;
        }
        let end = cursor.ip + len as usize;
        for ip in cursor.ip + 1..end {
            let send = &cursor.ops[ip];
            self.frames[fi].ip = ip as u32 + 1;
            if send.code == Opcode::FetchThis {
                // Leave missing receivers and any live temporary to dispatch.
                let frame = &mut self.frames[fi];
                if let Operand::Tmp(dst) = send.result
                    && let Some(this) = &frame.this
                    && frame.slots[dst as usize].is_undef()
                {
                    frame.slots[dst as usize] = Zval::Obj(this.clone());
                } else {
                    frame.ip = ip as u32;
                    return;
                }
            } else if !self.try_send_value(fi, send) {
                // The slow SEND can diagnose, reenter PHP, or create a
                // reference. Resume at it with the earlier sends committed.
                self.frames[fi].ip = ip as u32;
                return;
            }
            cursor.op = send;
            cursor.ip = ip;
            cursor.timeout_countdown -= 1;
            // A simple SEND cannot reenter, but growing its argument buffer
            // can raise OOM. Preserve the SEND's event boundary and location.
            if self.safepoint.get() != 0 || crate::builtins::pcntl::interrupt_requested() {
                return;
            }
        }
        let call = &cursor.ops[end];
        cursor.op = call;
        cursor.ip = end;
        cursor.timeout_countdown -= 1;
        self.frames[fi].ip = end as u32 + 1;
        if !self.try_fast_do_fcall_user(fi, call) {
            self.op_do_fcall(fi, call);
        }
    }

    #[inline(never)]
    fn fuse_property_consumer(&mut self, fi: usize, cursor: &mut DispatchCursor<'_>) -> bool {
        if cursor.timeout_countdown <= 1 || !self.can_fuse_next_op(fi, cursor) {
            return false;
        }
        let read = cursor.op;
        let Operand::Tmp(temp) = read.result else {
            return false;
        };
        // An overwritten temporary must not queue a destructor between the
        // two operations. No property value is materialized in this slot.
        if !matches!(
            self.slot(fi, read.result),
            Zval::Undef | Zval::Null | Zval::Bool(_) | Zval::Long(_) | Zval::Double(_)
        ) {
            return false;
        }
        let consumer = &cursor.ops[cursor.ip + 1];
        let operand = |operand| match operand {
            Operand::Const(i) => &self.frames[fi].oa.as_ref().unwrap().literals[i as usize],
            _ => self.slot(fi, operand),
        };
        let mut consumed = Operand::Unused;
        let result = match consumer.code {
            Opcode::Strlen => self.query_cached_property(fi, read, |value| match value {
                Zval::Str(string) => Some(Zval::Long(string.len() as i64)),
                _ => None,
            }),
            Opcode::Count => self.query_cached_property(fi, read, |value| match value {
                Zval::Arr(array) => Some(Zval::Long(array.len() as i64)),
                _ => None,
            }),
            Opcode::ArrayKeyExists => {
                let key = operand(consumer.op1);
                self.query_cached_property(fi, read, |value| match value {
                    Zval::Arr(array) => key_in_array(array, key).map(Zval::Bool),
                    _ => None,
                })
            }
            Opcode::IssetIsEmptyDimObj => {
                let key = operand(consumer.op2);
                let empty = consumer.ext & 1 != 0;
                self.query_cached_property(fi, read, |value| match value {
                    Zval::Arr(array) => {
                        query_plain_dimension_predicate(array, key, empty).map(Zval::Bool)
                    }
                    _ => None,
                })
            }
            Opcode::IsIdentical | Opcode::IsNotIdentical => {
                let other = if consumer.op1 == read.result {
                    consumer.op2
                } else {
                    consumer.op1
                };
                let Zval::Str(other_string) = operand(other) else {
                    return false;
                };
                consumed = other;
                self.query_cached_property(fi, read, |value| match value {
                    Zval::Str(string) => Some(Zval::Bool(
                        (string == other_string) == (consumer.code == Opcode::IsIdentical),
                    )),
                    _ => None,
                })
            }
            _ => return false,
        };
        let Some(result) = result else {
            return false;
        };
        self.frames[fi].slots[temp as usize] = Zval::Undef;
        let _other = matches!(consumed, Operand::Tmp(_)).then(|| self.rd_raw(fi, consumed));
        cursor.ip += 1;
        cursor.op = consumer;
        cursor.timeout_countdown -= 1;
        self.frames[fi].ip = cursor.ip as u32 + 1;
        self.set(fi, consumer.result, result);
        if consumer.ext == crate::opcode::FUSE_NEXT_BRANCH {
            self.fuse_next_branch(fi, cursor);
        }
        true
    }

    #[inline(never)]
    fn dispatch(&mut self, fi: usize, cursor: &mut DispatchCursor<'_>) {
        let op = cursor.op;
        let ip = cursor.ip;
        let mut fuse = |vm: &mut Self| {
            if op.ext == crate::opcode::FUSE_NEXT_BRANCH {
                vm.fuse_next_branch(fi, cursor);
            }
        };
        use Opcode::*;
        match op.code {
            Nop => {}
            Ticks => self.run_ticks(op.ext),
            FusedBitAndFetchDim => {
                let a = self.rd(fi, op.op1);
                let b = self.rd(fi, op.op2);
                let r = self.binary_op(BwAnd, &a, &b);
                if self.exception.is_none() {
                    self.set(fi, op.result, r);
                }
                drop(a);
                drop(b);
            }
            FusedBitAndFetchDimAdd => {
                let a = self.rd(fi, op.op1);
                let b = self.rd(fi, op.op2);
                let r = self.binary_op(BwAnd, &a, &b);
                if self.exception.is_none() {
                    self.set(fi, op.result, r);
                }
                drop(a);
                drop(b);
            }
            Add | Sub | Mul | Div | Mod | Sl | Sr | Concat | BwOr | BwAnd | BwXor | Pow
            | BoolXor | IsIdentical | IsNotIdentical | IsEqual | IsNotEqual | IsSmaller
            | IsSmallerOrEqual | Spaceship => {
                // PHP's integer-specialized handlers need no conversion or
                // refcount work, including when an operand is a literal.
                if let (Some(x), Some(y)) =
                    (self.int_operand(fi, op.op1), self.int_operand(fi, op.op2))
                {
                    let r = match op.code {
                        Add => x.checked_add(y).map(Zval::Long),
                        Sub => x.checked_sub(y).map(Zval::Long),
                        Mul => x.checked_mul(y).map(Zval::Long),
                        BwAnd => Some(Zval::Long(x & y)),
                        BwOr => Some(Zval::Long(x | y)),
                        BwXor => Some(Zval::Long(x ^ y)),
                        IsIdentical | IsEqual => Some(Zval::Bool(x == y)),
                        IsNotIdentical | IsNotEqual => Some(Zval::Bool(x != y)),
                        IsSmaller => Some(Zval::Bool(x < y)),
                        IsSmallerOrEqual => Some(Zval::Bool(x <= y)),
                        Spaceship => Some(Zval::Long(x.cmp(&y) as i64)),
                        _ => None,
                    };
                    if let Some(r) = r {
                        self.set(fi, op.result, r);
                        fuse(self);
                        return;
                    }
                }
                // Numeric float fast path (at least one operand is Double, other is Long or Double).
                if let (Some((x, xd)), Some((y, yd))) =
                    (self.num_operand(fi, op.op1), self.num_operand(fi, op.op2))
                    && (xd || yd)
                {
                    let r = match op.code {
                        Add => Some(Zval::Double(x + y)),
                        Sub => Some(Zval::Double(x - y)),
                        Mul => Some(Zval::Double(x * y)),
                        Div if y != 0.0 => Some(Zval::Double(x / y)),
                        IsEqual => Some(Zval::Bool(x == y)),
                        IsNotEqual => Some(Zval::Bool(x != y)),
                        IsIdentical if xd && yd => Some(Zval::Bool(x == y)),
                        IsNotIdentical if xd && yd => Some(Zval::Bool(x != y)),
                        IsSmaller => Some(Zval::Bool(x < y)),
                        IsSmallerOrEqual => Some(Zval::Bool(x <= y)),
                        Spaceship => Some(Zval::Long(if x == y {
                            0
                        } else if x < y {
                            -1
                        } else {
                            1
                        })),
                        _ => None,
                    };
                    if let Some(r) = r {
                        self.set(fi, op.result, r);
                        fuse(self);
                        return;
                    }
                }
                // A strict comparison needs only the bytes of plain CVs and
                // literals. Temporary operands still use rd() to consume them.
                if matches!(op.code, IsIdentical | IsNotIdentical) {
                    if let (Some(x), Some(y)) = (
                        self.borrowed_string(fi, op.op1),
                        self.borrowed_string(fi, op.op2),
                    ) {
                        let same = x == y;
                        self.set(fi, op.result, Zval::Bool(same == (op.code == IsIdentical)));
                        fuse(self);
                        return;
                    }
                    // Borrowed null/bool strict comparison on plain CVs & literals
                    // (avoids cloning/dropping ZObj/ZArray/ZStr for `$x === null`).
                    let borrow_plain = |operand: Operand| -> Option<&Zval> {
                        match operand {
                            Operand::Const(i) => {
                                Some(&self.frames[fi].oa.as_ref().unwrap().literals[i as usize])
                            }
                            Operand::Cv(i) => match &self.frames[fi].slots[i as usize] {
                                Zval::Undef | Zval::Ref(_) => None,
                                v => Some(v),
                            },
                            _ => None,
                        }
                    };
                    if let (Some(a), Some(b)) = (borrow_plain(op.op1), borrow_plain(op.op2)) {
                        let same = match (a, b) {
                            (Zval::Null, Zval::Null) => Some(true),
                            (Zval::Null, _) | (_, Zval::Null) => Some(false),
                            (Zval::Bool(x), Zval::Bool(y)) => Some(x == y),
                            (Zval::Bool(_), _) | (_, Zval::Bool(_)) => Some(false),
                            _ => None,
                        };
                        if let Some(same) = same {
                            self.set(fi, op.result, Zval::Bool(same == (op.code == IsIdentical)));
                            fuse(self);
                            cursor.fast_pure = self.delayed_oom.is_none()
                                && self.frames[fi].ip as usize > ip
                                && self.safepoint.get() == 0;
                            return;
                        }
                    }
                }
                let a = self.rd(fi, op.op1);
                let b = self.rd(fi, op.op2);
                // FAST_CONCAT transfers an exclusive temporary's buffer
                // into the result instead of keeping two full copies alive.
                if op.code == Concat
                    && matches!(op.op1, Operand::Tmp(_))
                    && let (Zval::Str(x), Zval::Str(y)) = (&a, &b)
                    && !x.is_interned()
                    && x.rc_count() == 1
                {
                    let valid = x.is_valid_utf8() && y.is_valid_utf8();
                    let Zval::Str(mut x) = a else { unreachable!() };
                    x.extend_exact(y.as_bytes());
                    let value = if valid {
                        ZStr::from_template(x.rc(), true, false)
                    } else {
                        x
                    };
                    self.set(fi, op.result, Zval::Str(value));
                    return;
                }
                let r = self.binary_op(op.code, &a, &b);
                if self.exception.is_none() {
                    self.set(fi, op.result, r);
                }
                // PHP releases operand one before operand two, even when
                // conversion threw. The destructor queue preserves this order.
                if matches!(op.code, IsIdentical | IsNotIdentical) {
                    // FREE_OP1 and FREE_OP2 do not mark the compared objects
                    // as roots. A CV read also only borrowed its operand.
                    release_operand_nogc(a);
                    release_operand_nogc(b);
                } else {
                    drop(a);
                    drop(b);
                }
            }
            BwNot => {
                let a = self.rd(fi, op.op1);
                let r = self.bw_not(&a);
                self.set(fi, op.result, r);
            }
            BoolNot => {
                let r = match op.op1 {
                    Operand::Cv(i) => match &self.frames[fi].slots[i as usize] {
                        Zval::Bool(b) => Some(!*b),
                        Zval::Null => Some(true),
                        Zval::Long(l) => Some(*l == 0),
                        Zval::Str(s) => Some(s.is_empty() || s.as_bytes() == b"0"),
                        Zval::Arr(a) => Some(a.is_empty()),
                        Zval::Obj(o) if !o.ce().has_internal_handlers => Some(false),
                        _ => None,
                    },
                    _ => None,
                };
                let r = match r {
                    Some(v) => v,
                    None => {
                        let a = self.rd(fi, op.op1);
                        !self.is_true(&a)
                    }
                };
                self.set(fi, op.result, Zval::Bool(r));
            }
            Bool => {
                let r = match op.op1 {
                    Operand::Cv(i) => match &self.frames[fi].slots[i as usize] {
                        Zval::Bool(b) => Some(*b),
                        Zval::Null => Some(false),
                        Zval::Long(l) => Some(*l != 0),
                        Zval::Str(s) => Some(!s.is_empty() && s.as_bytes() != b"0"),
                        Zval::Arr(a) => Some(!a.is_empty()),
                        Zval::Obj(o) if !o.ce().has_internal_handlers => Some(true),
                        _ => None,
                    },
                    _ => None,
                };
                let r = match r {
                    Some(v) => v,
                    None => {
                        let a = self.rd(fi, op.op1);
                        self.is_true(&a)
                    }
                };
                self.set(fi, op.result, Zval::Bool(r));
            }
            Cast => {
                let a = self.rd(fi, op.op1);
                let r = self.cast(op.ext, &a);
                if self.exception.is_none() {
                    self.set(fi, op.result, r);
                }
            }
            QmAssign => {
                let a = self.rd(fi, op.op1);
                self.set(fi, op.result, a);
            }
            CopyTmp => {
                // COPY_TMP is ZVAL_COPY: a reference stays a reference
                // so a later dim/prop write still goes through it
                let a = match op.op1 {
                    Operand::Const(i) => self.lit(fi, i),
                    Operand::Cv(i) | Operand::Tmp(i) => self.frames[fi].slots[i as usize].clone(),
                    _ => Zval::Null,
                };
                self.set(fi, op.result, a);
            }
            Free => {
                if let Operand::Tmp(t) = op.op1 {
                    let v = std::mem::take(&mut self.frames[fi].slots[t as usize]);
                    drop(v);
                }
            }
            Assign => {
                // `$cv = v` with the result unused is the hottest assignment
                // shape; `assign_to_slot` would clone `v` only to return it.
                if op.result.is_unused()
                    && op.op2 != Operand::Path
                    && let Operand::Cv(i) = op.op1
                {
                    let plain = !matches!(self.frames[fi].slots[i as usize], Zval::Ref(_));
                    if plain {
                        let v = self.rd(fi, op.op2);
                        if self.exception.is_some() {
                            return;
                        }
                        let slot = &mut self.frames[fi].slots[i as usize];
                        drop(std::mem::replace(slot, v));
                        return;
                    }
                }
                self.op_assign(fi, op)
            }
            AssignOp => {
                // Fast path for `$cv op= scalar` with unused result (the hottest loop accumulator).
                if op.result.is_unused()
                    && let Operand::Cv(i) = op.op1
                {
                    let code = op.ext;
                    if let Some(y) = self.int_operand(fi, op.op2)
                        && let Zval::Long(l) = &mut self.frames[fi].slots[i as usize]
                    {
                        let next = if code == Add as u32 {
                            l.checked_add(y)
                        } else if code == Sub as u32 {
                            l.checked_sub(y)
                        } else if code == Mul as u32 {
                            l.checked_mul(y)
                        } else if code == BwAnd as u32 {
                            Some(*l & y)
                        } else if code == BwOr as u32 {
                            Some(*l | y)
                        } else if code == BwXor as u32 {
                            Some(*l ^ y)
                        } else {
                            None
                        };
                        if let Some(n) = next {
                            *l = n;
                            return;
                        }
                    } else if let Some((y, _)) = self.num_operand(fi, op.op2)
                        && let Zval::Double(d) = &mut self.frames[fi].slots[i as usize]
                    {
                        let next = if code == Add as u32 {
                            Some(*d + y)
                        } else if code == Sub as u32 {
                            Some(*d - y)
                        } else if code == Mul as u32 {
                            Some(*d * y)
                        } else if code == Div as u32 && y != 0.0 {
                            Some(*d / y)
                        } else {
                            None
                        };
                        if let Some(n) = next {
                            *d = n;
                            return;
                        }
                    }
                }
                self.op_assign_op(fi, op)
            }
            AssignRef => self.op_assign_ref(fi, op),
            AssignDim | AssignDimOp => self.op_assign_dim(fi, op, ip),
            AssignObj | AssignObjOp => self.op_assign_obj(fi, op, ip),
            AssignStaticProp | AssignStaticPropOp => self.op_assign_static_prop(fi, op, ip),
            OpData => {}
            PreInc | PreDec | PostInc | PostDec => {
                // PHP's SPEC_CV in-place increment: a plain int CV needs no
                // reference following, warning, or overflow path.
                enum FastIncDec {
                    Long(i64, i64),
                    Double(f64, f64),
                }
                let fast = match op.op1 {
                    // a post-inc whose result *is* the CV would need the old
                    // value left in place; leave that to the generic path
                    Operand::Cv(i) if op.result != op.op1 => {
                        match &mut self.frames[fi].slots[i as usize] {
                            Zval::Long(l) => {
                                let inc = matches!(op.code, PreInc | PostInc);
                                let n = if inc {
                                    l.checked_add(1)
                                } else {
                                    l.checked_sub(1)
                                };
                                n.map(|n| FastIncDec::Long(*l, n))
                            }
                            Zval::Double(d) => {
                                let inc = matches!(op.code, PreInc | PostInc);
                                let n = if inc { *d + 1.0 } else { *d - 1.0 };
                                Some(FastIncDec::Double(*d, n))
                            }
                            _ => None,
                        }
                    }
                    _ => None,
                };
                match fast {
                    Some(FastIncDec::Long(old, new)) => {
                        let Operand::Cv(i) = op.op1 else {
                            unreachable!()
                        };
                        self.set(fi, Operand::Cv(i), Zval::Long(new));
                        self.set(
                            fi,
                            op.result,
                            Zval::Long(if matches!(op.code, PreInc | PreDec) {
                                new
                            } else {
                                old
                            }),
                        );
                    }
                    Some(FastIncDec::Double(old, new)) => {
                        let Operand::Cv(i) = op.op1 else {
                            unreachable!()
                        };
                        self.set(fi, Operand::Cv(i), Zval::Double(new));
                        self.set(
                            fi,
                            op.result,
                            Zval::Double(if matches!(op.code, PreInc | PreDec) {
                                new
                            } else {
                                old
                            }),
                        );
                    }
                    None => self.op_incdec_var(fi, op),
                }
            }
            PreIncObj | PreDecObj | PostIncObj | PostDecObj => self.op_incdec_obj(fi, op),
            PreIncStaticProp | PreDecStaticProp | PostIncStaticProp | PostDecStaticProp => {
                self.op_incdec_static_prop(fi, op)
            }
            IncDecDim => self.op_incdec_dim(fi, op),

            Jmp => self.frames[fi].ip = op.jmp,
            JmpZ | JmpNz => {
                let nz = op.code == JmpNz;
                // Borrowed truthiness fast path for TMP and CV slots (avoids
                // cloning/dropping ZStr/ZArray/ZObj just to test a branch).
                let taken = match op.op1 {
                    Operand::Tmp(i) => match &self.frames[fi].slots[i as usize] {
                        Zval::Bool(b) => Some(*b == nz),
                        Zval::Long(l) => Some((*l != 0) == nz),
                        Zval::Null => Some(!nz),
                        _ => None,
                    },
                    Operand::Cv(i) => match &self.frames[fi].slots[i as usize] {
                        Zval::Bool(b) => Some(*b == nz),
                        Zval::Null => Some(!nz),
                        Zval::Long(l) => Some((*l != 0) == nz),
                        Zval::Str(s) => Some((!s.is_empty() && s.as_bytes() != b"0") == nz),
                        Zval::Arr(a) => Some((!a.is_empty()) == nz),
                        Zval::Obj(o) if !o.ce().has_internal_handlers => Some(nz),
                        _ => None,
                    },
                    _ => None,
                };
                let fast_taken = taken.is_some();
                let taken = match taken {
                    Some(t) => t,
                    None => {
                        let a = self.rd(fi, op.op1);
                        self.is_true(&a) == nz
                    }
                };
                if taken {
                    self.frames[fi].ip = op.jmp;
                    if fast_taken
                        && op.jmp as usize > ip
                        && self.delayed_oom.is_none()
                        && self.safepoint.get() == 0
                    {
                        cursor.fast_pure = true;
                    }
                } else if fast_taken && self.delayed_oom.is_none() && self.safepoint.get() == 0 {
                    cursor.fast_pure = true;
                }
            }
            JmpZEx | JmpNzEx => {
                let a = self.rd(fi, op.op1);
                let t = self.is_true(&a);
                self.set(fi, op.result, Zval::Bool(t));
                if t == (op.code == JmpNzEx) {
                    self.frames[fi].ip = op.jmp;
                }
            }
            JmpSet => {
                let a = self.rd(fi, op.op1);
                if self.is_true(&a) {
                    self.set(fi, op.result, a);
                    self.frames[fi].ip = op.jmp;
                }
            }
            Coalesce => {
                let a = self.rd_is(fi, op.op1);
                if !a.is_null() {
                    self.set(fi, op.result, a);
                    self.frames[fi].ip = op.jmp;
                }
            }
            JmpNull => {
                let v = match op.op1 {
                    Operand::Cv(i) => {
                        let v = self.frames[fi].slots[i as usize].deref();
                        if v.is_undef() && op.ext == SC_EXPR {
                            self.undefined_cv(fi, i);
                        }
                        v
                    }
                    Operand::Unused => Zval::Bool(true),
                    o => self.peek(fi, o),
                };
                if v.is_null() {
                    if let Operand::Tmp(t) = op.op1 {
                        self.frames[fi].slots[t as usize] = Zval::Undef;
                    }
                    let r = match op.ext & 3 {
                        SC_ISSET => Zval::Bool(false),
                        SC_EMPTY => Zval::Bool(true),
                        _ => Zval::Null,
                    };
                    self.set(fi, op.result, r);
                    self.frames[fi].ip = op.jmp;
                }
            }
            Case => {
                let a = if matches!(op.op1, Operand::Cv(_)) {
                    self.rd(fi, op.op1)
                } else {
                    self.peek(fi, op.op1)
                };
                if self.exception.is_some() {
                    return;
                }
                let b = self.rd(fi, op.op2);
                if self.exception.is_some() {
                    return;
                }
                #[cfg(feature = "vm-profile")]
                crate::vm_profile::count(|c| &c.case_comparisons);
                let r = self.is_equal(&a, &b);
                if self.exception.is_none() {
                    self.set(fi, op.result, Zval::Bool(r));
                }
            }
            CaseStrict => {
                let a = if matches!(op.op1, Operand::Cv(_)) {
                    self.rd(fi, op.op1)
                } else {
                    self.peek(fi, op.op1)
                };
                if self.exception.is_some() {
                    return;
                }

                if op.jmp != 0 && !matches!(a, Zval::Long(_) | Zval::Str(_)) {
                    self.frames[fi].ip = op.jmp;
                    return;
                }
                let b = self.rd(fi, op.op2);
                if self.exception.is_some() {
                    return;
                }
                #[cfg(feature = "vm-profile")]
                crate::vm_profile::count(|c| &c.case_comparisons);
                let r = super::ops::is_identical(self, &a, &b);
                if self.exception.is_none() {
                    self.set(fi, op.result, Zval::Bool(r));
                }
            }
            MatchError => {
                // MATCH_ERROR formats a reference using its referent's type.
                let reference = self.match_subject_is_reference(fi, op.op1);
                let v = self.peek(fi, op.op1).deref();
                let max_len = self.exception_param_max_len;
                let ignore = self.ini_on(b"zend.exception_ignore_args");
                let mut msg = b"Unhandled match case ".to_vec();
                let typed = ignore
                    || reference
                    || (matches!(v, Zval::Str(_)) && max_len == 0)
                    || !match_value_text(self, &mut msg, &v, max_len.max(0) as usize);
                if typed {
                    msg.extend_from_slice(b"of type ");
                    match &v {
                        Zval::Obj(o) => msg.extend_from_slice(o.class_name().c_str().as_bytes()),
                        other => msg.extend_from_slice(other.type_name().as_bytes()),
                    }
                }
                self.throw_error_bytes("UnhandledMatchError", &msg);
            }

            InitArray | AddArrayElement => self.op_add_array_element(fi, op),
            AddArrayUnpack => self.op_add_array_unpack(fi, op),
            RopeInit => {
                let v = self.rd(fi, op.op1);
                if let Some(s) = self.to_zstr(&v) {
                    self.set(fi, op.result, Zval::Str(s));
                }
            }
            RopeAdd => {
                let acc = self.rd(fi, op.op1);
                let v = self.rd(fi, op.op2);
                let Some(s) = self.to_zstr(&v) else { return };
                let mut acc = match acc {
                    Zval::Str(a) => a,
                    _ => ZStr::empty(),
                };
                acc.extend_from_slice(&s);
                self.set(fi, op.result, Zval::Str(acc));
            }

            FetchR | FetchIs => {
                let n = self.rd(fi, op.op1);
                let Some(name) = self.to_zstr(&n) else { return };
                let target = if op.ext & 1 != 0 { 0 } else { fi };
                let v = self.fetch_var_by_name(target, &name, op.code == FetchIs, op.ext & 1 != 0);
                self.set(fi, op.result, v);
            }
            FetchDimR | FetchDimIs | FetchDimFuncArg => {
                if self.try_read_dimension(fi, op) {
                    return;
                }
                let silent = op.code == FetchDimIs;
                // In BP_VAR_IS, a CV container read has no side effects; PHP
                // borrows the CV slot across OP2 evaluation so an error handler
                // on an undefined OP2 that replaces the container takes effect.
                let (container, key) = if silent && matches!(op.op1, Operand::Cv(_)) {
                    let key = self.rd(fi, op.op2);
                    if self.exception.is_some() {
                        return;
                    }
                    let container = self.rd_is(fi, op.op1);
                    (container, key)
                } else {
                    let container = if silent {
                        self.rd_is(fi, op.op1)
                    } else {
                        self.rd(fi, op.op1)
                    };
                    let key = self.rd(fi, op.op2);
                    (container, key)
                };
                let result = self.fetch_dim_read(&container, &key, silent);
                if self.exception.is_none() {
                    self.set(fi, op.result, result);
                }
            }
            FetchObjR | FetchObjIs | FetchObjFuncArg => {
                if op.code != FetchObjFuncArg && op.ext != 0 {
                    if op.jmp != 0 && self.fuse_property_consumer(fi, cursor) {
                        return;
                    }
                    if self.op_literal_property_read(fi, op) {
                        return;
                    }
                }
                let is = op.code == FetchObjIs;
                // PHP's SPEC_CV/SPEC_CONST FETCH_OBJ_R borrows the receiver.
                // A Rust handle pins it across hooks that can replace the CV.
                if !is && let (Operand::Cv(i), Operand::Const(li)) = (op.op1, op.op2) {
                    let scope = self.frames[fi].scope.clone();
                    let obj = self.frames[fi].slots[i as usize].clone();
                    if let Zval::Obj(o) = obj {
                        let name = self.lit(fi, li);
                        if let Zval::Str(name) = name {
                            let r = self.read_property(&o, &name, scope.as_ref(), false);
                            if self.exception.is_none() {
                                self.set(fi, op.result, r);
                            }
                            o.drop_borrow();
                            return;
                        }
                    }
                }
                let obj = match op.op1 {
                    Operand::Unused => match self.this_or_error(fi) {
                        Some(t) => Zval::Obj(t),
                        None => return,
                    },
                    o => {
                        if is {
                            self.rd_is(fi, o)
                        } else {
                            self.rd(fi, o)
                        }
                    }
                };
                let n = self.rd(fi, op.op2);
                if let Some(name) = self.to_zstr(&n) {
                    let r = self.fetch_obj_read(fi, &obj, &name, is);
                    if self.exception.is_none() {
                        // FETCH_OBJ_R always dereferences its result: only
                        // the `MakeRef` path needs the `&get` reference itself
                        self.set(fi, op.result, r.unref());
                    }
                }
                if matches!(op.op1, Operand::Cv(_) | Operand::Unused)
                    && let Zval::Obj(o) = obj
                {
                    o.drop_borrow();
                }
            }
            FetchStaticPropR | FetchStaticPropIs | FetchStaticPropFuncArg => {
                let is = op.code == FetchStaticPropIs;
                if let Some((cell, info)) = self.static_prop_cell(fi, op, op.ext & 0xff, is) {
                    let v = cell.borrow().deref();
                    if v.is_undef() && !is && info.ty.is_some() {
                        // uninitialized typed static property
                        self.uninit_static_prop(&info);
                        return;
                    }
                    self.set(fi, op.result, v);
                } else if is && self.exception.is_none() {
                    self.set(fi, op.result, Zval::Null);
                }
            }
            FetchListR => self.op_fetch_list(fi, op),
            FetchConstant => self.op_fetch_constant(fi, op),
            FetchClassConstant => self.op_fetch_class_constant(fi, op),
            FetchClassName => self.op_fetch_class_name(fi, op),
            FetchThis => {
                if let Some(t) = self.this_or_error(fi) {
                    self.set(fi, op.result, Zval::Obj(t));
                }
            }
            FetchClass => {}

            PathBegin => self.op_path_begin(fi, op),
            PathDim => {
                // A CV offset is read when the path is resolved, after the
                // container value is known. Anything else has already run.
                match op.op2 {
                    Operand::Unused => self.frames[fi].cold_mut().path.segs.push(Seg::Dim(None)),
                    Operand::Cv(i) => self.frames[fi].cold_mut().path.segs.push(Seg::DimCv(i)),
                    o => {
                        let k = self.rd(fi, o);
                        self.frames[fi].cold_mut().path.segs.push(Seg::Dim(Some(k)));
                    }
                }
            }
            PathObj => {
                let n = self.rd(fi, op.op2);
                self.frames[fi].cold_mut().path.segs.push(Seg::Obj(n));
            }

            UnsetCv => {
                if let Operand::Cv(i) = op.op1 {
                    // an include's CVs are references into the caller's symbol
                    // table, so unsetting one unsets the caller's variable
                    // (detach_symbol_table)
                    let shared = self.frames[fi].flags & fflags::SHARED_SYMBOLS != 0 && fi > 0;
                    if shared {
                        let name = self.frames[fi]
                            .oa
                            .as_ref()
                            .and_then(|oa| oa.vars.get(i as usize))
                            .cloned();
                        if let Some(n) = name {
                            self.var_unset(fi - 1, n.as_bytes());
                            // the frame's own alias must go too, or a later
                            // read in the same include still sees the value
                            self.frames[fi].slots[i as usize] = Zval::Undef;
                        }
                    } else {
                        let old = std::mem::take(&mut self.frames[fi].slots[i as usize]);
                        drop(old);
                    }
                }
            }
            UnsetVar => {
                let n = self.rd(fi, op.op1);
                let Some(name) = self.to_zstr(&n) else { return };
                let target = if op.ext & 1 != 0 { 0 } else { fi };
                if name.as_bytes() == b"this" && target == fi {
                    self.plain_error("Cannot unset $this");
                    return;
                }
                self.var_unset(target, &name);
            }
            UnsetDim => self.op_unset_dim(fi, op),
            UnsetObj => self.op_unset_obj(fi, op),
            UnsetStaticProp => {
                // `std_unset_static_property` (object_handlers.c:2187)
                // never consults the property table: every static unset fails
                // with the same message, visibility and declaration included
                let Some(ce) = self.resolve_class_operand(fi, op.op1, op.ext & 0xff) else {
                    return;
                };
                let n = self.rd(fi, op.op2);
                let Some(name) = self.to_zstr(&n) else { return };
                self.plain_error(format!(
                    "Attempt to unset static property {}::${}",
                    ce.name.c_str(),
                    String::from_utf8_lossy(&name)
                ));
            }
            IssetIsEmptyCv => {
                let v = self.peek(fi, op.op1);
                let r = if op.ext & 1 != 0 {
                    !self.is_true(&v)
                } else {
                    !v.is_null()
                };
                if self.exception.is_none() {
                    self.set(fi, op.result, Zval::Bool(r));
                }
            }
            IssetIsEmptyVar => {
                let n = self.rd(fi, op.op1);
                let Some(name) = self.to_zstr(&n) else { return };
                let target = if op.ext & 2 != 0 { 0 } else { fi };
                let v = if name.as_bytes() == b"GLOBALS" && target == 0 && op.ext & 2 != 0 {
                    Zval::arr(self.frame_symbols(0))
                } else {
                    self.var_get(target, &name)
                        .map(|v| v.deref())
                        .unwrap_or(Zval::Null)
                };
                let r = if op.ext & 1 != 0 {
                    !self.is_true(&v)
                } else {
                    !v.is_null()
                };
                if self.exception.is_none() {
                    self.set(fi, op.result, Zval::Bool(r));
                }
            }
            IssetIsEmptyDimObj => {
                if self.try_read_dimension(fi, op) {
                    fuse(self);
                    return;
                }
                let container = self.rd_is(fi, op.op1);
                let key = self.rd(fi, op.op2);
                let found = self.isset_dim(&container, &key, op.ext & 1 != 0);
                if self.exception.is_none() {
                    self.set(fi, op.result, Zval::Bool(found));
                }
            }
            IssetIsEmptyPropObj => {
                let obj = match op.op1 {
                    Operand::Unused => match &self.frames[fi].this {
                        Some(t) => Zval::Obj(t.clone()),
                        None => {
                            self.plain_error("Using $this when not in object context");
                            return;
                        }
                    },
                    o => self.rd_is(fi, o),
                };
                // a non-object never looks at the name, so `$a-> $array`
                // does not warn about converting that array to a string
                let is_empty = op.ext & 1 != 0;
                let r = match &obj {
                    Zval::Obj(o) => {
                        let n = self.rd(fi, op.op2);
                        let Some(name) = self.to_zstr(&n) else { return };
                        self.isset_property(fi, o, &name, is_empty)
                    }
                    _ => {
                        let _ = self.rd(fi, op.op2);
                        is_empty
                    }
                };
                if self.exception.is_none() {
                    self.set(fi, op.result, Zval::Bool(r));
                }
            }
            IssetIsEmptyStaticProp => {
                let is_empty = op.ext & 1 != 0;
                let r = match self.static_prop_cell(fi, op, (op.ext >> 8) & 0xff, true) {
                    Some((cell, _)) => {
                        let v = cell.borrow().deref();
                        if is_empty {
                            !self.is_true(&v)
                        } else {
                            !v.is_null()
                        }
                    }
                    None => is_empty,
                };
                if self.exception.is_none() {
                    self.set(fi, op.result, Zval::Bool(r));
                }
            }
            IssetIsEmptyThis => {
                let has = self.frames[fi].this.is_some();
                self.set(
                    fi,
                    op.result,
                    Zval::Bool(if op.ext & 1 != 0 { !has } else { has }),
                );
            }

            InitFcallByName | InitNsFcallByName => {
                if !cursor.direct_fuse_tried
                    && op.jmp != 0
                    && self.try_direct_fused_fcall(fi, cursor)
                {
                    return;
                }
                self.op_init_fcall(fi, op);
                if op.jmp != 0 {
                    self.fuse_call_tail(fi, cursor);
                }
            }
            InitUserCall => self.op_init_user_call(fi, op),
            InitDynamicCall => {
                if (op.jmp != 0 || op.ext != 0)
                    && !cursor.direct_fuse_tried
                    && self.try_direct_fused_dynamic_call(fi, cursor)
                {
                    return;
                }
                self.op_init_dynamic_call(fi, op);
                if op.jmp != 0 || op.ext != 0 {
                    self.fuse_call_tail(fi, cursor);
                }
            }
            InitMethodCall => {
                if !cursor.direct_fuse_tried
                    && op.jmp != 0
                    && op.ext != 0
                    && self.try_direct_fused_method_call(fi, cursor)
                {
                    return;
                }
                self.op_init_method_call(fi, op);
                if op.jmp != 0 {
                    self.fuse_call_tail(fi, cursor);
                }
            }
            InitStaticMethodCall => self.op_init_static_method_call(fi, op),
            New => self.op_new(fi, cursor),
            SendVal | SendVarEx | SendVar | SendRef => self.op_send(fi, op),
            CheckFuncArg => {}
            SendUnpack => self.op_send_unpack(fi, op),
            SendArray => self.op_send_array(fi, op),
            CheckUndefArgs => {}
            DoFcall => self.op_do_fcall(fi, op),
            CallableConvert => self.op_callable_convert(fi, op),
            Recv | RecvInit | RecvVariadic => self.op_recv(fi, op),
            Return | ReturnByRef => self.op_return(fi, op),
            VerifyReturnType => self.op_verify_return_type(fi, op),
            GeneratorCreate => self.op_generator_create(fi),
            GeneratorReturn => self.op_generator_return(fi, op),
            Yield => self.op_yield(fi, op),
            YieldFrom => self.op_yield_from(fi, op),
            BindStatic => self.op_bind_static(fi, op),
            BindGlobal => self.op_bind_global(fi, op),
            BindLexical => self.op_bind_lexical(fi, op),

            Throw => {
                let v = self.rd(fi, op.op1);
                // THROW re-checks after the operand read (an undefined CV
                // whose error handler threw is reported instead)
                if self.exception.is_some() {
                    return;
                }
                match v {
                    Zval::Obj(o) if o.ce().is_subclass_of_name(b"throwable") => self.throw(o),
                    // `throw_exception_object` (exceptions.c:1029):
                    // an object that is not a Throwable gets its own message
                    Zval::Obj(_) => self.throw_error(
                        "Error",
                        "Cannot throw objects that do not implement Throwable",
                    ),
                    _ => self.plain_error("Can only throw objects"),
                }
            }
            Catch => self.op_catch(fi, op, ip),
            FastCall => {
                self.set(fi, op.result, Zval::Long(ip as i64));
                self.frames[fi].ip = op.jmp;
            }
            FastRet => {
                let fc = match op.op1 {
                    Operand::Tmp(t) => std::mem::take(&mut self.frames[fi].slots[t as usize]),
                    _ => Zval::Undef,
                };
                match fc {
                    Zval::Long(n) => self.frames[fi].ip = n as u32 + 1,
                    Zval::Obj(ex) => {
                        self.exception = Some(ex);
                        let oa = self.frames[fi].oa.clone().unwrap();
                        let outer = if op.ext == 0 {
                            None
                        } else {
                            Some(op.ext as usize - 1)
                        };
                        if !self.dispatch_try_catch_finally(fi, &oa, outer, ip as u32) {
                            // uncaught: leave the frame
                            self.unwind_current_frame(fi);
                        }
                    }
                    _ => {
                        if self.frames[fi].flags & fflags::GENERATOR != 0 {
                            self.finish_forced_finally(fi, op, ip as u32);
                        }
                    }
                }
            }
            DiscardException => {
                if let Operand::Tmp(t) = op.op1 {
                    self.frames[fi].slots[t as usize] = Zval::Undef;
                }
            }

            FeResetR | FeResetRw => self.op_fe_reset(fi, op),
            FusedFeFetchAdd => {
                let fetch = Op {
                    code: FeFetchR,
                    ..op.clone()
                };
                self.op_fe_fetch(fi, &fetch);
            }
            FeFetchR | FeFetchRw => self.op_fe_fetch(fi, op),
            FeFree => {
                if let Operand::Tmp(t) = op.op1 {
                    if let Some(cold) = self.frames[fi].cold.as_deref_mut() {
                        cold.remove_iter(t);
                    }
                    self.frames[fi].slots[t as usize] = Zval::Undef;
                }
            }

            InstanceOf => {
                let v = self.rd(fi, op.op1);
                if self.exception.is_some() {
                    return;
                }
                // fetch_class with a self/parent/static operand (or a
                // literal class name) is resolved even when the left side is
                // not an object; a dynamic class operand is only read for one
                let r = match &v {
                    Zval::Obj(o) => match self.instanceof_target(fi, op.op2, op.ext) {
                        Some(ce) => o.ce().instance_of(&ce),
                        None => false,
                    },
                    _ => {
                        if let Operand::Const(_) | Operand::Unused = op.op2 {
                            let _ = self.instanceof_target(fi, op.op2, op.ext);
                        }
                        false
                    }
                };
                if self.exception.is_none() {
                    self.set(fi, op.result, Zval::Bool(r));
                }
            }
            Clone => {
                let v = self.rd(fi, op.op1);
                // CLONE checks EG(exception) after reading OP1
                if self.exception.is_some() {
                    return;
                }
                // keep the operand zval alive during the clone: CLONE's
                // handler holds a zval reference, and a lazy object's
                // "released during initialization" check counts it
                match &v {
                    Zval::Obj(o) => {
                        // the operand zval is a real reference during the
                        // handler; `rd` moved a TMP out, so v *is* that one
                        // reference and the lazy release check needs one more
                        let _guard = o.clone();
                        if let Some(c) = self.clone_object(o) {
                            self.set(fi, op.result, Zval::Obj(c));
                        }
                    }
                    v => self.type_error(format!(
                        "clone(): Argument #1 ($object) must be of type object, {} given",
                        v.value_name()
                    )),
                }
            }
            DeclareClass => {
                let oa = self.frames[fi].oa.clone().unwrap();
                let decl = oa.classes[op.ext as usize].clone();
                self.declare_class_ref(&decl, false);
            }
            DeclareAnonClass => {
                let oa = self.frames[fi].oa.clone().unwrap();
                let decl = oa.classes[op.ext as usize].clone();
                let lc = decl.name.to_ascii_lowercase();
                let ce = match self.classes.get(&lc) {
                    Some(c) => Some(c.clone()),
                    None => self.declare_class(&decl, false),
                };
                if let Some(ce) = ce {
                    self.set(fi, op.result, Zval::Str(ce.name.clone()));
                }
            }
            DeclareFunction => {
                let oa = self.frames[fi].oa.clone().unwrap();
                let f = oa.funcs[op.ext as usize].clone();
                self.declare_function(f);
            }
            DeclareLambdaFunction => {
                let oa = self.frames[fi].oa.clone().unwrap();
                let f = oa.funcs[op.ext as usize].clone();
                let c = self.create_closure_from_decl(fi, f);
                self.set(fi, op.result, Zval::Obj(c));
            }
            DeclareConst => {
                let name = self.rd(fi, op.op1);
                let oa = self.frames[fi].oa.clone().unwrap();
                let e = oa.cexprs[op.ext as usize].clone();
                let scope = self.frames[fi].scope.clone();
                let Some(v) = self.eval_const_expr(&e, scope.as_ref(), None) else {
                    return;
                };
                let Zval::Str(name) = name else { return };
                let attrs = oa
                    .const_attrs
                    .get(op.jmp as usize)
                    .cloned()
                    .unwrap_or_default();
                if !self.define_constant_ex(name.clone(), v, false, attrs) {
                    self.warn(format!(
                        "Constant {} already defined, this will be an error in PHP 9",
                        name.to_string_lossy()
                    ));
                }
            }
            TypeCheck => {
                // Borrow a defined CV/literal: PHP does not incref/decref it
                // merely to inspect its tag (notably, do not add GC roots).
                let result = match op.op1 {
                    Operand::Cv(i)
                        if {
                            let frame = &self.frames[fi];
                            let value = &frame.slots[i as usize];
                            !value.is_undef()
                                && !(frame.flags & fflags::ATTACHED != 0
                                    && matches!(value, Zval::Ref(r) if r.borrow().is_undef()))
                        } =>
                    {
                        type_check(&self.frames[fi].slots[i as usize], op.ext)
                    }
                    Operand::Const(i) => type_check(
                        &self.frames[fi].oa.as_ref().unwrap().literals[i as usize],
                        op.ext,
                    ),
                    Operand::Tmp(_) => {
                        // FREE_OP1 releases the reference container, if any,
                        // rather than cloning and dropping its referenced value.
                        let value = self.rd_raw(fi, op.op1);
                        type_check(&value, op.ext)
                    }
                    _ => {
                        let value = self.rd(fi, op.op1);
                        type_check(&value, op.ext)
                    }
                };
                if self.exception.is_none() {
                    self.set(fi, op.result, Zval::Bool(result));
                }
            }
            Count => {
                // Arrays (including references to arrays) need no clone or call
                // frame. Object counting may reenter PHP, so transfer an owned
                // receiver handle while retaining TMP/VAR operands until FREE_OP1.
                let size = match op.op1 {
                    Operand::Cv(i) => array_count(&self.frames[fi].slots[i as usize]),
                    Operand::Const(i) => {
                        array_count(&self.frames[fi].oa.as_ref().unwrap().literals[i as usize])
                    }
                    _ => None,
                };
                if let Some(size) = size {
                    self.set(fi, op.result, Zval::Long(size));
                } else {
                    let temporary =
                        matches!(op.op1, Operand::Tmp(_)).then(|| self.rd_raw(fi, op.op1));
                    let value = match &temporary {
                        Some(v) => v.deref(),
                        None => self.rd(fi, op.op1),
                    };
                    let name = if op.ext == 0 { "count" } else { "sizeof" };
                    let size = count_value(self, value, name).unwrap_or(0);
                    self.set(fi, op.result, Zval::Long(size));
                    drop(temporary);
                }
            }
            Strlen => {
                let size = match op.op1 {
                    Operand::Cv(i) | Operand::Tmp(i) => {
                        string_length(&self.frames[fi].slots[i as usize])
                    }
                    Operand::Const(i) => {
                        string_length(&self.frames[fi].oa.as_ref().unwrap().literals[i as usize])
                    }
                    _ => None,
                };
                if let Some(size) = size {
                    self.set(fi, op.result, Zval::Long(size));
                    if matches!(op.op1, Operand::Tmp(_)) {
                        drop(self.rd_raw(fi, op.op1));
                    }
                } else {
                    self.strlen_slow(fi, op);
                }
            }
            ArrayKeyExists => {
                self.op_array_key_exists(fi, op);
                fuse(self);
            }
            GetClass | GetCalledClass | GetType | Defined => {}
            FuncNumArgs => {
                let n = self.frames[fi].num_args as i64;
                self.set(fi, op.result, Zval::Long(n));
            }
            FuncGetArgs => {
                let a = self.frame_args_positional(fi);
                self.set(fi, op.result, Zval::arr(a));
            }

            IncludeOrEval => self.op_include_or_eval(fi, op),
            Echo => self.op_echo(fi, op),
            Exit => {
                // Older bytecode has a dedicated Exit opcode.
                let args: Vec<Zval> = if op.op1.is_unused() {
                    Vec::new()
                } else {
                    vec![self.rd(fi, op.op1)]
                };
                self.call_value(&Zval::from("exit"), args);
            }
            BeginSilence => {
                let old = self.error_reporting;
                self.set(fi, op.result, Zval::Long(old));
                self.frames[fi].cold_mut().silence.push((ip as u32, old));
                self.error_reporting &= E::ERROR
                    | E::CORE_ERROR
                    | E::COMPILE_ERROR
                    | E::USER_ERROR
                    | E::RECOVERABLE_ERROR
                    | E::PARSE;
            }
            EndSilence => {
                let old = super::ops::to_long(&self.peek(fi, op.op1));
                if let Some(cold) = self.frames[fi].cold.as_deref_mut() {
                    cold.silence.pop();
                }
                let fatal_only = E::ERROR
                    | E::CORE_ERROR
                    | E::COMPILE_ERROR
                    | E::USER_ERROR
                    | E::RECOVERABLE_ERROR
                    | E::PARSE;
                if self.error_reporting & !fatal_only == 0 && old & !fatal_only != 0 {
                    self.error_reporting = old;
                }
            }
            MakeRef => self.op_make_ref(fi, op),
            AssertCheck => {
                if self.assertions != 1 {
                    self.frames[fi].ip = op.jmp;
                }
            }
        }
    }

    /// STRLEN performs weak conversion in the current frame. Preserve a
    /// temporary operand until conversion and its diagnostics have finished.
    #[cold]
    fn strlen_slow(&mut self, fi: usize, op: &Op) {
        let temporary = matches!(op.op1, Operand::Tmp(_)).then(|| self.rd_raw(fi, op.op1));
        let value = match &temporary {
            Some(value) => value.deref(),
            None => self.rd(fi, op.op1),
        };
        if self.exception.is_some() || self.bailout {
            return;
        }
        let strict = self.frames[fi].oa.as_ref().unwrap().strict_types;
        let length = if strict {
            None
        } else if matches!(value, Zval::Null) {
            self.deprecated(
                "strlen(): Passing null to parameter #1 ($string) of type string is deprecated",
            );
            Some(0)
        } else {
            self.coerce_string_weak(&value, false)
                .map(|string| string.len() as i64)
        };
        if self.exception.is_some() || self.bailout {
            return;
        }
        match length {
            Some(length) => self.set(fi, op.result, Zval::Long(length)),
            None => self.type_error(format!(
                "strlen(): Argument #1 ($string) must be of type string, {} given",
                value.value_name()
            )),
        }
    }

    #[inline(never)]
    fn try_read_dimension(&mut self, fi: usize, op: &Op) -> bool {
        let key = match op.op2 {
            Operand::Const(i) => &self.frames[fi].oa.as_ref().unwrap().literals[i as usize],
            _ => self.slot(fi, op.op2),
        };
        let Some(result) = DimensionRead::for_op(op).query(self.slot(fi, op.op1), key) else {
            return false;
        };
        // The query has finished. Move temporaries out before writing a
        // potentially overlapping result, keeping their original drop order.
        let _container = matches!(op.op1, Operand::Tmp(_)).then(|| self.rd_raw(fi, op.op1));
        let _key = matches!(op.op2, Operand::Tmp(_)).then(|| self.rd_raw(fi, op.op2));
        self.set(fi, op.result, result);
        true
    }

    // Keep the two-operand lookup out of the per-opcode dispatch loop.
    #[inline(never)]
    fn op_array_key_exists(&mut self, fi: usize, op: &Op) {
        #[cfg(feature = "vm-profile")]
        crate::vm_profile::count(|c| &c.general_key_tests);
        let operand = |operand| match operand {
            Operand::Const(i) => &self.frames[fi].oa.as_ref().unwrap().literals[i as usize],
            _ => self.slot(fi, operand),
        };
        let found = array_key_exists_fast(operand(op.op2), operand(op.op1))
            .unwrap_or_else(|| self.array_key_exists_slow(fi, op));
        // FREE_OP2 precedes FREE_OP1, including when conversion threw.
        if matches!(op.op2, Operand::Tmp(_)) {
            drop(self.rd_raw(fi, op.op2));
        }
        if matches!(op.op1, Operand::Tmp(_)) {
            drop(self.rd_raw(fi, op.op1));
        }
        if self.exception.is_none() && !self.bailout {
            self.set(fi, op.result, Zval::Bool(found));
        }
    }

    #[cold]
    fn array_key_exists_slow(&mut self, fi: usize, op: &Op) -> bool {
        let array = self.peek(fi, op.op2);
        let key = self.peek(fi, op.op1);
        let Zval::Arr(array) = array else {
            if key.is_undef()
                && let Operand::Cv(index) = op.op1
            {
                self.undefined_cv(fi, index);
            }
            if self.peek(fi, op.op2).is_undef()
                && let Operand::Cv(index) = op.op2
            {
                self.undefined_cv(fi, index);
            }
            if self.exception.is_none() {
                let array = self.peek(fi, op.op2);
                self.type_error(format!(
                    "array_key_exists(): Argument #2 ($array) must be of type array, {} given",
                    array.value_name()
                ));
            }
            return false;
        };
        match &key {
            Zval::Undef | Zval::Null | Zval::Resource(_) => {
                // PHP reads through the existing table across these
                // diagnostics. A lone owner can mutate it in place. Release
                // our read handle in that case so it does not force COW.
                let snapshot = (crate::vm::gc::is_immutable(&array)
                    || ArrayHandle::strong_count(&array) > 2)
                    .then_some(array);
                let key = match &key {
                    Zval::Undef => {
                        if let Operand::Cv(index) = op.op1 {
                            self.undefined_cv(fi, index);
                        }
                        crate::array::Key::Str(ZStr::empty())
                    }
                    Zval::Null => {
                        self.deprecated("Using null as the key parameter for array_key_exists() is deprecated, use an empty string instead");
                        crate::array::Key::Str(ZStr::empty())
                    }
                    value => match self.dim_to_key(value, DimCtx::Read) {
                        Some(key) => key,
                        None => return false,
                    },
                };
                let array = match snapshot {
                    Some(array) => array,
                    None => match self.peek(fi, op.op2) {
                        Zval::Arr(array) => array,
                        _ => return false,
                    },
                };
                array.contains_key(&key)
            }
            Zval::Double(number) => {
                let index = self.dval_to_lval_safe(*number);
                // The local handle is PHP's temporary pin. An error
                // handler can remove the original array while it is pinned.
                self.exception.is_none()
                    && (crate::vm::gc::is_immutable(&array)
                        || ArrayHandle::strong_count(&array) > 1)
                    && array.get_int(index).is_some()
            }
            value => self
                .dim_to_key(value, DimCtx::Read)
                .is_some_and(|key| array.contains_key(&key)),
        }
    }

    /// Leave the current frame with an exception (FAST_RET rethrow).
    fn unwind_current_frame(&mut self, _fi: usize) {
        // the main loop picks up the pending exception
    }

    fn op_catch(&mut self, fi: usize, op: &Op, ip: usize) {
        let Some(ex) = self.exception.clone() else {
            return;
        };
        let cname = self.lit(
            fi,
            match op.op1 {
                Operand::Const(i) => i,
                _ => return,
            },
        );
        let Zval::Str(cname) = cname else { return };
        let matches = ex.flags() & crate::object::oflags::EXIT_EXCEPTION == 0
            && match self.find_class_noload(&cname) {
                Some(ce) => ex.ce().instance_of(&ce),
                None => false,
            };
        if !matches {
            if op.ext & 1 == 0 {
                // try the next catch clause
                self.frames[fi].ip = op.jmp;
            }
            // last catch: the exception stays pending; HANDLE_EXCEPTION
            // continues from this op (catches of this try are skipped)
            let _ = ip;
            return;
        }
        self.exception = None;
        if let Operand::Cv(i) = op.result {
            let slot = super::location::Slot::frame(self, fi, i as usize);
            // CATCH assigns strictly: no coercion is allowed here
            let typed = {
                slot.read(self, |value| match value {
                    Zval::Ref(r) if r.has_sources() => Some(r.clone()),
                    _ => None,
                })
            };
            if let Some(r) = typed {
                self.assign_to_typed_ref_strict(&r, Zval::Obj(ex), true);
                return;
            }
            self.assign_to_slot(slot, Zval::Obj(ex));
        }
    }

    /// `get_attribute_object`'s dummy frame: a user frame that is not a
    /// function call, used only so traces report the attribute's file/line.
    /// The attribute-call frame also carries the attribute's strict_types flag.
    pub(crate) fn push_trampoline_frame_strict(
        &mut self,
        file: ZStr,
        line: u32,
        strict: bool,
    ) -> bool {
        let func = self.dummy_func();
        let mut oa = crate::opcode::OpArray {
            filename: file,
            strict_types: strict,
            ..Default::default()
        };
        oa.ops.push(crate::opcode::Op::new(
            crate::opcode::Opcode::Nop,
            crate::opcode::Operand::Unused,
            crate::opcode::Operand::Unused,
            crate::opcode::Operand::Unused,
            line,
        ));
        let mut f = crate::vm::Frame::new(func, Some(OpArrayRef::new(oa)));
        f.flags |= fflags::TRAMPOLINE;
        f.ip = 1;
        f.call_line = line;
        self.frames.push(f);
        true
    }

    pub(crate) fn dummy_func(&self) -> crate::func::FuncRef {
        crate::func::FuncRef::new(crate::func::Func {
            name: ZStr::empty(),
            scope: None,
            flags: 0,
            params: Vec::new(),
            required: 0,
            ret_type: None,
            body: crate::func::FuncBody::None,
            attrs: Vec::new(),
            doc: None,
            line_start: 0,
            line_end: 0,
            trait_scope: None,
            hook: None,
            statics: Default::default(),
        })
    }

    pub(crate) fn op_add_array_element(&mut self, fi: usize, op: &Op) {
        if op.code == Opcode::InitArray {
            self.set(
                fi,
                op.result,
                Zval::arr(crate::array::ZArray::for_literal((op.ext >> 1) as usize)),
            );
            if op.op1.is_unused() {
                return;
            }
        }
        let val = if op.ext & 1 != 0 {
            self.rd_raw(fi, op.op1)
        } else {
            self.rd(fi, op.op1)
        };
        let key = match op.op2 {
            Operand::Unused => None,
            o => Some(self.rd(fi, o)),
        };
        let key = match key {
            Some(k) => match self.dim_to_key(&k, DimCtx::ArrayLiteral) {
                Some(k) => Some(k),
                None => return,
            },
            None => None,
        };
        let Operand::Tmp(t) = op.result else { return };
        let mut arr = std::mem::take(&mut self.frames[fi].slots[t as usize]);
        if let Zval::Arr(a) = &mut arr {
            let a = ArrayHandle::make_mut(a);
            match key {
                Some(k) => {
                    a.set(k, val);
                }
                None => {
                    if a.push(val).is_none() {
                        self.plain_error("Cannot add element to the array as the next element is already occupied");
                    }
                }
            }
        }
        self.frames[fi].slots[t as usize] = arr;
    }

    fn op_add_array_unpack(&mut self, fi: usize, op: &Op) {
        let v = self.rd(fi, op.op1);
        let Operand::Tmp(t) = op.result else { return };
        let mut items: Vec<(Option<crate::array::Key>, Zval)> = Vec::new();
        match &v {
            Zval::Arr(a) => {
                if let Zval::Arr(dest) = &mut self.frames[fi].slots[t as usize]
                    && let Some(array) = ArrayHandle::get_mut(dest)
                    && array.unpack_packed(a)
                {
                    return;
                }
                // Snapshot before replacing string keys, which can release
                // objects. Array keys have already undergone normalization.
                items = a.map_entries(|key, value| {
                    let key = (!key.is_int()).then(|| key.clone());
                    (key, crate::array::unref_copy(value))
                });
            }
            Zval::Obj(o) if o.ce().is_subclass_of_name(b"traversable") => {
                let o = o.clone();
                let mut err = false;
                self.iterate_object(&o, &mut |vm, k, v| {
                    // Traversable yields are read by value before advancing
                    // the iterator, even when a generator yields references.
                    let v = v.unref();
                    match k {
                        Zval::Long(_) => items.push((None, v)),
                        Zval::Str(s) => match crate::array::Key::from_zstr(&s) {
                            crate::array::Key::Int(_) => items.push((None, v)),
                            other => items.push((Some(other), v)),
                        },
                        _ => {
                            vm.plain_error(
                                "Keys must be of type int|string during array unpacking",
                            );
                            err = true;
                            return false;
                        }
                    }
                    true
                });
                if err || self.exception.is_some() {
                    return;
                }
            }
            _ => {
                self.plain_error(format!(
                    "Only arrays and Traversables can be unpacked, {} given",
                    v.value_name()
                ));
                return;
            }
        }
        let mut arr = std::mem::take(&mut self.frames[fi].slots[t as usize]);
        if let Zval::Arr(a) = &mut arr {
            let a = ArrayHandle::make_mut(a);
            for (k, v) in items {
                match k {
                    Some(k) => {
                        a.set(k, v);
                    }
                    None => {
                        if a.push(v).is_none() {
                            self.plain_error("Cannot add element to the array as the next element is already occupied");
                            break;
                        }
                    }
                }
            }
        }
        self.frames[fi].slots[t as usize] = arr;
    }

    pub(crate) fn op_fetch_list(&mut self, fi: usize, op: &Op) {
        let by_ref = op.ext & 1 != 0;
        let key = self.rd(fi, op.op2);
        if by_ref {
            // `FETCH_LIST_W` / `FETCH_DIM_W` in list context: the
            // element slot becomes a reference inside the container; the
            // following MAKE_REF hands that reference on.
            let Some(k) = self.dim_to_key(&key, DimCtx::Write) else {
                return;
            };
            let container = match op.op1 {
                Operand::Tmp(i) | Operand::Cv(i) => self.frames[fi].slots[i as usize].clone(),
                o => self.peek(fi, o),
            };
            if let Zval::Obj(o) = container.deref() {
                // `fetch_dimension_address` object branch: read_dimension
                // in write mode; a non-reference result already carried the
                // indirect-modification notice
                let v = self.array_access_get_w(&o, Some(&key), super::paths::FetchMode::Ref);
                if self.exception.is_some() {
                    return;
                }
                let r = match v {
                    Zval::Ref(r) => Zval::Ref(r),
                    Zval::Undef => return,
                    v => Zval::Ref(crate::zval::ZRef::new(v)),
                };
                self.set(fi, op.result, r);
                return;
            }
            // `FETCH_LIST_W` on a VAR that is not a reference only warns, then
            // falls back to a plain by-value read (`vm_def.h:2452`)
            if let Zval::Ref(r) = &container {
                // `fetch_dimension_address`: a reference to null/false is
                // auto-vivified into an array; anything else errors
                let inner_kind = r.borrow().deref();
                let mut inner = r.borrow_mut();
                if matches!(inner_kind, Zval::Null | Zval::Bool(false) | Zval::Undef) {
                    *inner = Zval::new_arr();
                }
                if let Zval::Arr(a) = &mut *inner {
                    let a = ArrayHandle::make_mut(a);
                    let (p, _) = a.lookup_or_insert(k, Zval::Null);
                    let er = a.update_at(p, super::make_ref);
                    drop(inner);
                    self.set(fi, op.result, Zval::Ref(er));
                } else {
                    drop(inner);
                    // `wrong_string_offset_error` for FETCH_LIST_W; an
                    // object container reports the object error
                    if matches!(inner_kind, Zval::Str(_)) {
                        self.plain_error("Cannot create references to/from string offsets");
                    } else if let Zval::Obj(o) = &inner_kind {
                        self.plain_error(format!(
                            "Cannot use object of type {} as array",
                            o.class_name().c_str()
                        ));
                    } else {
                        self.plain_error("Cannot use a scalar value as an array");
                    }
                }
                return;
            }
            self.notice("Attempting to set reference to non referenceable value");
            if self.exception.is_some() {
                return;
            }
        }
        let container = self.peek(fi, op.op1);
        let v = match &container {
            Zval::Arr(_) => self.fetch_dim_read(&container, &key, false),
            Zval::Obj(_) => self.fetch_dim_read(&container, &key, false),
            v => {
                // a string container is not read either (`!is_list &&` guards
                // the string branch of fetch_dimension_address_read)
                // `is_list && Z_TYPE_P(container) > IS_NULL` warns per element
                let d = v.deref();
                if !matches!(d, Zval::Null | Zval::Undef) {
                    self.warn(format!("Cannot use {} as array", d.type_name()));
                }
                Zval::Null
            }
        };
        if self.exception.is_none() {
            self.set(fi, op.result, v);
        }
    }

    pub(crate) fn op_fetch_constant(&mut self, fi: usize, op: &Op) {
        let name = self.lit(
            fi,
            match op.op1 {
                Operand::Const(i) => i,
                _ => return,
            },
        );
        let Zval::Str(name) = name else { return };
        if let Some(v) = self.lookup_constant(&name, false) {
            self.set(fi, op.result, v);
            return;
        }
        if let Operand::Const(i) = op.op2
            && let Zval::Str(fb) = self.lit(fi, i)
            && let Some(v) = self.lookup_constant(&fb, false)
        {
            self.set(fi, op.result, v);
            return;
        }
        if self.exception.is_none() {
            self.plain_error(format!("Undefined constant \"{}\"", name.to_string_lossy()));
        }
    }

    fn op_fetch_class_constant(&mut self, fi: usize, op: &Op) {
        let frame = &self.frames[fi];
        if op.jmp != 0
            && let Some(oa) = frame.oa.as_ref()
            && let Some(value) = Self::cached_class_constant(
                oa,
                frame.scope.as_deref(),
                frame.called_scope.as_deref(),
                op,
            )
        {
            self.set(fi, op.result, value);
            return;
        }
        let Some(ce) = self.resolve_class_operand(fi, op.op1, op.ext & 0xff) else {
            return;
        };
        let n = self.rd(fi, op.op2);
        let Zval::Str(name) = n else {
            self.type_error(format!(
                "Cannot use value of type {} as class constant name",
                n.value_name()
            ));
            return;
        };
        // `Foo::{$name}` with "class" (any case) is the class name itself
        if name.as_bytes().eq_ignore_ascii_case(b"class") {
            self.set(fi, op.result, Zval::Str(ce.name.clone()));
            return;
        }
        if op.jmp != 0
            && matches!(op.op1, Operand::Const(_))
            && !self.unresolved_variance.contains(&ce.id)
            && let Some(oa) = self.frames[fi].oa.as_ref()
            && let Some(value) =
                Self::cache_class_constant(oa, self.frames[fi].scope.as_deref(), op.jmp, &ce, &name)
        {
            self.set(fi, op.result, value);
            return;
        }
        if let Some(v) = self.class_constant(fi, &ce, &name, false) {
            self.set(fi, op.result, v);
        }
    }

    /// Resolve the current scope independently of the mutable slot slice.
    /// A rebound closure or a late static call can change it between hits.
    pub(crate) fn cached_class_constant(
        oa: &OpArray,
        scope: Option<&crate::class::ClassEntry>,
        called_scope: Option<&crate::class::ClassEntry>,
        op: &Op,
    ) -> Option<Zval> {
        let cache = &oa.class_constant_cache;
        let scope_id = scope.map(|s| s.id);
        if !op.op1.is_unused() {
            if let Some(value) = cache.get_named_const_value(op.jmp, scope_id) {
                return Some(value);
            }
            let (id, index) = cache.get_named(op.jmp)?;
            return crate::class::query_class_by_id(id, |class| {
                Self::cached_class_constant_value(scope, class, index)
            })?;
        }
        let class = match op.ext & 0xff {
            fetch_class::SELF => scope?,
            fetch_class::PARENT => scope?.parent.as_deref()?,
            _ => called_scope?,
        };
        if let Some(value) = cache.get_const_value(op.jmp, class.id, scope_id) {
            return Some(value);
        }
        if let Some(index) = cache.get(op.jmp, class.id) {
            return Self::cached_class_constant_value(scope, class, index);
        }
        let Operand::Const(literal) = op.op2 else {
            return None;
        };
        let Zval::Str(name) = &oa.literals[literal as usize] else {
            return None;
        };
        Self::cache_class_constant(oa, scope, op.jmp, class, name)
    }

    #[inline]
    fn cached_class_constant_value(
        scope: Option<&crate::class::ClassEntry>,
        class: &crate::class::ClassEntry,
        index: usize,
    ) -> Option<Zval> {
        if index & ENUM_CASE_INDEX != 0 {
            let cases = class.enum_cases.borrow();
            return cases
                .get_index(index & !ENUM_CASE_INDEX)
                .map(|(_, value)| value.clone());
        }
        let (_, constant) = class.consts.get_index(index)?;
        Self::direct_constant_access(scope, constant).then(|| constant.value.borrow().clone())
    }

    #[inline]
    fn direct_constant_access(
        scope: Option<&crate::class::ClassEntry>,
        constant: &crate::class::ClassConst,
    ) -> bool {
        use crate::func::acc;
        if constant.flags & (acc::PRIVATE | acc::PROTECTED) == 0 {
            return true;
        }
        let Some(scope) = scope else {
            return false;
        };
        if scope.id == constant.ce {
            return true;
        }
        if constant.flags & acc::PROTECTED != 0 {
            if scope.instance_of_id(constant.ce) {
                return true;
            }
            return crate::class::query_class_by_id(constant.ce, |decl| {
                decl.instance_of_id(scope.id)
            })
            .unwrap_or(false);
        }
        false
    }

    fn cache_class_constant(
        oa: &OpArray,
        scope: Option<&crate::class::ClassEntry>,
        site: u32,
        class: &crate::class::ClassEntry,
        name: &[u8],
    ) -> Option<Zval> {
        // Late static calls can cycle through more classes than the site
        // holds. An inherited or overridden declaration often keeps its
        // ordinal. Treat it only as a hint in the new class, checking both
        // the key and the declaration before publishing a value.
        let hint = oa
            .class_constant_cache
            .get_named(site)
            .and_then(|(_, index)| {
                let (key, constant) = class.consts.get_index(index)?;
                (key.as_bytes() == name).then_some((index, key, constant))
            });
        let (index, _, constant) = hint.or_else(|| class.consts.get_full(name))?;
        if class.is_trait()
            || !constant.attrs.is_empty()
            || !Self::direct_constant_access(scope, constant)
        {
            return None;
        }
        let (index, value) = if constant.flags & crate::func::acc::CASE != 0 {
            if constant.ce != class.id || (class.enum_backing != 0 && !class.backed_ok.get()) {
                return None;
            }
            let cases = class.enum_cases.borrow();
            let (index, _, value) = cases.get_full(name)?;
            (index | ENUM_CASE_INDEX, value.clone())
        } else {
            let value = constant.value.borrow();
            if value.is_undef() {
                return None;
            }
            (index, value.clone())
        };
        let is_public =
            constant.flags & (crate::func::acc::PRIVATE | crate::func::acc::PROTECTED) == 0;
        let cached_scope = if is_public { None } else { scope.map(|s| s.id) };
        // A literal class name binds once after a successful linked lookup.
        // Preload clears this index and cached value before carrying bytecode
        // into another request.
        oa.class_constant_cache.insert(site, class.id, index);
        oa.class_constant_cache
            .insert_const_value(site, class.id, cached_scope, value.clone());
        Some(value)
    }

    fn op_fetch_class_name(&mut self, fi: usize, op: &Op) {
        match op.op1 {
            Operand::Unused => {
                let ce = match op.ext {
                    fetch_class::SELF => self.frames[fi].scope.clone(),
                    fetch_class::PARENT => {
                        match self.frames[fi].scope.clone() {
                            Some(s) => match s.parent.clone() {
                                Some(p) => Some(p),
                                None => {
                                    self.plain_error("Cannot use \"parent\" when current class scope has no parent");
                                    return;
                                }
                            },
                            None => None,
                        }
                    }
                    _ => self.frames[fi].called_scope.clone(),
                };
                match ce {
                    Some(c) => self.set(fi, op.result, Zval::Str(c.name.clone())),
                    None => {
                        let w = match op.ext {
                            fetch_class::SELF => "self",
                            fetch_class::PARENT => "parent",
                            _ => "static",
                        };
                        self.plain_error(format!("Cannot use \"{w}\" in the global scope"));
                    }
                }
            }
            o => {
                let v = self.rd(fi, o);
                match v {
                    Zval::Obj(ob) => self.set(fi, op.result, Zval::Str(ob.class_name().clone())),
                    other => {
                        self.type_error(format!("Cannot use \"::class\" on {}", other.value_name()))
                    }
                }
            }
        }
    }

    fn op_path_begin(&mut self, fi: usize, op: &Op) {
        let kind = op.ext & 0xff;
        let base = match kind {
            path_base::VAR => match op.op1 {
                Operand::Cv(i) => PathBase::Slot(i),
                Operand::Tmp(i) => {
                    let v = std::mem::take(&mut self.frames[fi].slots[i as usize]);
                    PathBase::Value(v)
                }
                o => PathBase::Value(self.rd(fi, o)),
            },
            path_base::THIS => PathBase::This,
            path_base::STATIC_PROP => {
                match self.static_prop_cell(fi, op, (op.ext >> 8) & 0xff, false) {
                    Some((cell, info)) => PathBase::Static(cell, info),
                    None => PathBase::None,
                }
            }
            path_base::VAR_VAR => {
                let n = self.rd(fi, op.op1);
                match self.to_zstr(&n) {
                    Some(s) => PathBase::VarVar(s),
                    None => PathBase::None,
                }
            }
            path_base::GLOBAL => {
                let n = self.rd(fi, op.op1);
                match self.to_zstr(&n) {
                    Some(s) => PathBase::Global(s),
                    None => PathBase::None,
                }
            }
            _ => PathBase::None,
        };
        let p = &mut self.frame_cold_mut(fi).path;
        p.base = base;
        p.segs.clear();
    }

    /// Variable-variable / $GLOBALS read by name. `global` marks a
    /// FETCH_GLOBAL read (the warning names the global variable).
    pub(crate) fn fetch_var_by_name(
        &mut self,
        target: usize,
        name: &[u8],
        is: bool,
        global: bool,
    ) -> Zval {
        if name == b"GLOBALS" && target == 0 {
            return Zval::arr(self.frame_symbols(0));
        }
        if name == b"this"
            && let Some(t) = &self.frames[target].this
        {
            return Zval::Obj(t.clone());
        }
        match self.var_read(target, name, Zval::deref) {
            Some(v) => v,
            None => {
                if !is {
                    self.warn(format!(
                        "Undefined {}variable ${}",
                        if global { "global " } else { "" },
                        String::from_utf8_lossy(name)
                    ));
                }
                Zval::Null
            }
        }
    }

    pub(crate) fn instanceof_target(
        &mut self,
        fi: usize,
        o: Operand,
        ext: u32,
    ) -> Option<Rc<crate::class::ClassEntry>> {
        match (o, ext) {
            (Operand::Unused, fetch_class::SELF) => match self.frames[fi].scope.clone() {
                Some(s) => Some(s),
                None => {
                    self.plain_error("Cannot access \"self\" when no class scope is active");
                    None
                }
            },
            (Operand::Unused, fetch_class::PARENT) => match self.frames[fi].scope.clone() {
                Some(s) => match s.parent.clone() {
                    Some(p) => Some(p),
                    None => {
                        self.plain_error(
                            "Cannot access \"parent\" when current class scope has no parent",
                        );
                        None
                    }
                },
                None => {
                    self.plain_error("Cannot access \"parent\" when no class scope is active");
                    None
                }
            },
            (Operand::Unused, _) => match self.frames[fi].called_scope.clone() {
                Some(s) => Some(s),
                None => {
                    self.plain_error("Cannot access \"static\" when no class scope is active");
                    None
                }
            },
            (Operand::Const(i), _) => {
                let n = self.lit(fi, i);
                match n {
                    Zval::Str(s) => self.find_class_noload(&s),
                    _ => None,
                }
            }
            (o, _) => {
                let v = self.rd(fi, o);
                // NEW / INIT_STATIC_METHOD_CALL / FETCH_CLASS
                // all re-check EG(exception) after reading the operand: an
                // undefined CV whose error handler threw wins over "Class name
                // must be a valid object or a string"
                if self.exception.is_some() {
                    return None;
                }
                match v {
                    Zval::Obj(ob) => Some(ob.ce().clone()),
                    Zval::Str(s) => self.find_class_noload(&s),
                    _ => {
                        self.plain_error("Class name must be a valid object or a string");
                        None
                    }
                }
            }
        }
    }

    fn op_make_ref(&mut self, fi: usize, op: &Op) {
        match op.op1 {
            Operand::Cv(i) => {
                let r = super::make_ref(&mut self.frames[fi].slots[i as usize]);
                self.set(fi, op.result, Zval::Ref(r));
            }
            Operand::Path => {
                if let Some(r) = self.path_make_ref(fi) {
                    self.set(fi, op.result, Zval::Ref(r));
                }
            }
            o => {
                // `MAKE_REF` on a VAR copies it as-is unless it is an
                // indirect (vm_def.h:9288); a by-ref list fetch already
                // left the element's reference in the slot
                let v = self.rd_raw(fi, o);
                self.set(fi, op.result, v);
            }
        }
    }

    fn op_echo(&mut self, fi: usize, op: &Op) {
        let v = self.rd(fi, op.op1);
        match &v {
            Zval::Str(s) => {
                let s = s.clone();
                self.echo_bytes(&s);
            }
            v => {
                if let Some(s) = self.to_zstr(v) {
                    self.echo_bytes(&s);
                }
            }
        }
    }

    /// Echo raw bytes to the output layer.
    pub fn echo_bytes(&mut self, b: &[u8]) {
        #[cfg(not(target_os = "wasi"))]
        if crate::builtins::ffi::write_through_hook(self, b) {
            return;
        }
        self.output_write(b);
    }
}

/// Context for dim key conversion diagnostics.
#[derive(Clone, Copy, PartialEq)]
pub enum DimCtx {
    Read,
    /// FETCH_DIM_IS (`$a[$k] ?? d`): `slow_index_convert` diagnostics, so an
    /// invalid type still reports the plain "on array" wording
    ReadIs,
    Write,
    ArrayLiteral,
    Isset,
    Unset,
    /// the offset UNSET_DIM deletes: null becomes "" without the warning
    UnsetFinal,
}

impl Vm<'_> {
    /// `find_array_dim_slow` / `slow_index_convert`'s refcount guard
    /// (execute.c:3243): converting these offset types raises a warning,
    /// and that warning's error handler can replace or unset the array.
    /// PHP takes an extra reference across the conversion and gives up when
    /// the container's own reference went away meanwhile. An immutable
    /// (literal) table cannot be freed, so there the lookup just proceeds and
    /// misses (`falsetoarray_003`).
    ///
    /// `None` means the container is gone; the caller reports the miss
    /// without consulting its now-stale snapshot.
    pub(crate) fn dim_key_guarded(
        &mut self,
        a: &ArrayHandle,
        d: &Zval,
        ctx: DimCtx,
    ) -> Option<crate::array::Key> {
        // Integer offsets cannot invoke a conversion diagnostic or destroy
        // the container through an error handler.
        if let Zval::Long(index) = d {
            return Some(crate::array::Key::Int(*index));
        }
        let guards = !crate::vm::gc::is_immutable(a)
            && matches!(
                d.deref(),
                Zval::Double(_) | Zval::Null | Zval::Undef | Zval::Resource(_)
            );
        let before = ArrayHandle::strong_count(a);
        let k = self.dim_to_key(d, ctx)?;
        if guards && ArrayHandle::strong_count(a) < before {
            return None;
        }
        Some(k)
    }

    /// Array offset → key, with PHP 8.5 diagnostics. None = exception thrown.
    pub(crate) fn dim_to_key(&mut self, d: &Zval, ctx: DimCtx) -> Option<crate::array::Key> {
        use crate::array::Key;
        Some(match d {
            Zval::Long(l) => Key::Int(*l),
            Zval::Str(s) => Key::from_zstr(s),
            Zval::Undef | Zval::Null => {
                // `slow_index_convert` warns for every type but BP_VAR_W/RW,
                // including BP_VAR_IS and the BP_VAR_UNSET fetches that build
                // an unset path; only UNSET_DIM's own offset skips it
                if ctx != DimCtx::UnsetFinal {
                    self.deprecated(
                        "Using null as an array offset is deprecated, use an empty string instead",
                    );
                }
                Key::Str(ZStr::empty())
            }
            Zval::Bool(b) => Key::Int(*b as i64),
            Zval::Double(f) => {
                // both slow_index_convert and slow_index_convert_w, and
                // UNSET_DIM, use dval_to_lval_safe
                Key::Int(self.dval_to_lval_safe(*f))
            }
            Zval::Ref(r) => {
                let v = r.get();
                return self.dim_to_key(&v, ctx);
            }
            Zval::Resource(r) => {
                // fetch_dimension_address_inner: a resource offset warns
                // and casts to its id instead of erroring.
                self.warn(format!(
                    "Resource ID#{} used as offset, casting to integer ({})",
                    r.id, r.id
                ));
                Key::Int(r.id)
            }
            other => {
                if ctx == DimCtx::Isset {
                    self.type_error(format!(
                        "Cannot access offset of type {} in isset or empty",
                        other.value_name()
                    ));
                } else if ctx == DimCtx::UnsetFinal {
                    // UNSET_DIM's own offset (`illegal_array_offset_unset`);
                    // an intermediate path segment goes through
                    // slow_index_convert and reports the access wording
                    self.type_error(format!(
                        "Cannot unset offset of type {} on array",
                        other.value_name()
                    ));
                } else {
                    self.type_error(format!(
                        "Cannot access offset of type {} on array",
                        other.value_name()
                    ));
                }
                return None;
            }
        })
    }

    /// FETCH_DIM_R / FETCH_DIM_IS on a value.
    pub fn fetch_dim_read(&mut self, c: &Zval, d: &Zval, is: bool) -> Zval {
        match c {
            Zval::Arr(a) => {
                // Plain string offsets cannot call an error handler during
                // key conversion. Borrow the string for the successful lookup.
                if let Zval::Str(name) = d {
                    let index = crate::array::numeric_key(name);
                    let hit = match index {
                        Some(index) => a.query_int(index, Zval::deref),
                        None => a.query_zstr(name, Zval::deref),
                    };
                    if let Some(value) = hit {
                        return value;
                    }
                    if !is {
                        let key = match index {
                            Some(index) => crate::array::Key::Int(index),
                            None => crate::array::Key::Str(name.clone()),
                        };
                        self.undefined_key(&key);
                    }
                    return Zval::Null;
                }
                let k = match self.dim_key_guarded(
                    a,
                    d,
                    if is { DimCtx::ReadIs } else { DimCtx::Read },
                ) {
                    Some(k) => Some(k),
                    // a thrown exception leaves the result unset
                    None if self.exception.is_some() => return Zval::Undef,
                    // the modifier destroyed the table: PHP's slow path
                    // returns the uninitialized slot, i.e. a silent miss
                    None => None,
                };
                let hit = k.as_ref().and_then(|k| a.query(k, Zval::deref));
                match hit {
                    Some(v) => v,
                    None => {
                        if !is && let Some(k) = &k {
                            self.undefined_key(k);
                        }
                        Zval::Null
                    }
                }
            }
            Zval::Str(s) => self.fetch_string_offset(s, d, is),
            Zval::Obj(o) => {
                let o = o.clone();
                self.array_access_get(&o, d, is)
            }
            Zval::Ref(r) => {
                let v = r.get();
                self.fetch_dim_read(&v, d, is)
            }
            other => {
                if !is {
                    let t = match other {
                        Zval::Undef | Zval::Null => "null".to_string(),
                        v => v.value_name(),
                    };
                    self.warn(format!("Trying to access array offset on {t}"));
                }
                Zval::Null
            }
        }
    }

    pub(crate) fn undefined_key(&mut self, k: &crate::array::Key) {
        match k {
            crate::array::Key::Int(i) => self.warn(format!("Undefined array key {i}")),
            crate::array::Key::Str(s) => {
                let mut m = b"Undefined array key \"".to_vec();
                m.extend_from_slice(crate::zval::prefix_nul(s));
                m.push(b'"');
                let (f, l) = self.current_location();
                self.error_at_bytes(E::WARNING, &m, f, l);
            }
        }
    }

    /// String offset read (`fetch_dimension_str`).
    fn fetch_string_offset(&mut self, s: &ZStr, d: &Zval, is: bool) -> Zval {
        let had_owner = s.rc_count() > 1;
        let off = match self.string_offset(d, is, false) {
            Some(o) => o,
            None => return if is { Zval::Null } else { Zval::Undef },
        };
        if self.exception.is_some() || (had_owner && s.rc_count() == 1) {
            return Zval::Null;
        }
        if let Some(byte) = string_byte(s, off) {
            Zval::Str(ZStr::one_byte(byte))
        } else if is {
            Zval::Null
        } else {
            self.warn(format!("Uninitialized string offset {off}"));
            Zval::empty_str()
        }
    }

    /// Convert a string offset (`check_dimension_interned/str offset`).
    /// None on error (exception thrown, or IS mode non-numeric).
    pub(crate) fn string_offset(&mut self, d: &Zval, is: bool, write: bool) -> Option<i64> {
        match d {
            Zval::Long(l) => Some(*l),
            Zval::Str(st) => {
                if let Some(info) = super::ops::is_numeric_str(st, true)
                    && let super::ops::Num::Long(l) = info.num
                {
                    // trailing data warns in every mode but BP_VAR_UNSET
                    if info.trailing {
                        let mut m = b"Illegal string offset \"".to_vec();
                        m.extend_from_slice(st);
                        m.push(b'"');
                        let (f, line) = self.current_location();
                        self.error_at_bytes(E::WARNING, &m, f, line);
                    }
                    return Some(l);
                }
                if is {
                    return None;
                }
                self.type_error(format!(
                    "Cannot access offset of type {} on string",
                    d.value_name()
                ));
                None
            }
            Zval::Undef | Zval::Null | Zval::Bool(_) | Zval::Double(_) => {
                if is {
                    return match d {
                        Zval::Double(f) => Some(*f as i64),
                        Zval::Bool(b) => Some(*b as i64),
                        _ => Some(0),
                    };
                }
                let _ = write;
                self.warn("String offset cast occurred");
                Some(match d {
                    Zval::Double(f) => super::ops::dval_to_lval_silent(*f),
                    Zval::Bool(b) => *b as i64,
                    _ => 0,
                })
            }
            Zval::Ref(r) => {
                let v = r.get();
                self.string_offset(&v, is, write)
            }
            other => {
                // `fetch_dimension_address_read` reports an illegal
                // offset type even in BP_VAR_IS (`??` and nested fetches)
                self.type_error(format!(
                    "Cannot access offset of type {} on string",
                    other.value_name()
                ));
                None
            }
        }
    }

    /// isset()/empty() on a dimension.
    pub fn isset_dim(&mut self, c: &Zval, d: &Zval, empty: bool) -> bool {
        match c {
            Zval::Arr(a) => {
                if let Zval::Str(name) = d {
                    let hit = a.query_string_offset(name, Zval::deref);
                    return match hit {
                        Some(v) => {
                            if empty {
                                !self.is_true(&v)
                            } else {
                                !v.is_null()
                            }
                        }
                        None => empty,
                    };
                }
                // `fetch_dimension_address_inner` under BP_VAR_IS still
                // runs `slow_index_convert`, so its diagnostics fire
                let k = match d {
                    Zval::Arr(_) | Zval::Obj(_) => {
                        self.type_error(format!(
                            "Cannot access offset of type {} in isset or empty",
                            d.value_name()
                        ));
                        return false;
                    }
                    _ => match self.dim_key_guarded(a, d, DimCtx::Isset) {
                        Some(k) => k,
                        // nothing can be there: `isset` is false, `empty` true
                        None => return empty,
                    },
                };
                match a.query(&k, Zval::deref) {
                    Some(v) => {
                        if empty {
                            !self.is_true(&v)
                        } else {
                            !v.is_null()
                        }
                    }
                    None => empty,
                }
            }
            Zval::Str(s) => {
                let off = match d {
                    Zval::Long(l) => Some(*l),
                    Zval::Str(st) => match super::ops::is_numeric_str(st, false) {
                        Some(super::ops::NumInfo {
                            num: super::ops::Num::Long(l),
                            ..
                        }) => Some(l),
                        _ => None,
                    },
                    // `zval_get_long_ex(..., is_strict: true)` deprecates a
                    // fractional float. `isset($str[-1.1])` still sees index -1
                    Zval::Double(f) => Some(self.dval_to_lval_safe(*f)),
                    Zval::Bool(b) => Some(*b as i64),
                    Zval::Null | Zval::Undef => Some(0),
                    _ => None,
                };
                let Some(off) = off else { return empty };
                string_byte(s, off).map_or(empty, |byte| !empty || byte == b'0')
            }
            Zval::Obj(o) => {
                let o = o.clone();
                // `std_has_dimension` errors for a non-ArrayAccess class
                // instead of treating the element as missing
                let r = self.array_access_isset(&o, d, empty);
                if self.exception.is_some() {
                    return false;
                }
                r
            }
            Zval::Ref(r) => {
                let v = r.get();
                self.isset_dim(&v, d, empty)
            }
            _ => empty,
        }
    }
}

/// `smart_str_append_zval` for a match subject. Returns false when the
/// value has no printed form (arrays, resources, non-enum objects).
fn match_value_text(vm: &Vm, s: &mut Vec<u8>, v: &Zval, max_len: usize) -> bool {
    match v {
        Zval::Undef
        | Zval::Null
        | Zval::Bool(_)
        | Zval::Long(_)
        | Zval::Double(_)
        | Zval::Str(_) => {
            super::errors::append_scalar(vm, s, v, max_len);
            true
        }
        Zval::Obj(o) if o.ce().is_enum() => {
            s.extend_from_slice(o.class_name().c_str().as_bytes());
            s.extend_from_slice(b"::");
            s.extend_from_slice(crate::builtins::enums::case_name(o).as_bytes());
            true
        }
        _ => false,
    }
}

impl super::ops::NumInfo {}

/// TYPE_CHECK rejects closed resources for the resource-only predicate.
/// Our Tmp represents both PHP TMP and VAR; reference-producing operations
/// (e.g. a by-reference return) retain their VAR semantics in that slot.
fn type_check(value: &Zval, mask: u32) -> bool {
    match value {
        Zval::Ref(r) => type_check(&r.borrow(), mask),
        Zval::Resource(r) => {
            mask & crate::types::mask::RESOURCE != 0
                && (mask != crate::types::mask::RESOURCE || !r.is_closed())
        }
        value => mask & (crate::types::mask::MIXED | super::typecheck::plain_type_mask(value)) != 0,
    }
}

#[inline]
fn array_count(value: &Zval) -> Option<i64> {
    match value {
        Zval::Arr(a) => Some(a.len() as i64),
        Zval::Ref(r) => array_count(&r.borrow()),
        _ => None,
    }
}

/// The outer option rejects keys that need the VM's conversion path.
#[inline]
pub(crate) fn query_plain_dimension<T>(
    array: &crate::array::ZArray,
    key: &Zval,
    query: impl FnOnce(&Zval) -> T,
) -> Option<Option<T>> {
    Some(match key {
        Zval::Long(index) => array.query_int(*index, query),
        Zval::Str(name) => array.query_string_offset(name, query),
        _ => return None,
    })
}

// Property readers already have an array handle. Keep the table probe
// shared across those sites and inline only the subject check elsewhere.
#[inline(always)]
pub(crate) fn array_key_exists_fast(subject: &Zval, key: &Zval) -> Option<bool> {
    match subject {
        Zval::Arr(array) => key_in_array(array, key),
        Zval::Ref(reference) => referenced_key_exists(reference, key),
        _ => None,
    }
}

#[inline(always)]
fn key_in_array(array: &ArrayHandle, key: &Zval) -> Option<bool> {
    if let Zval::Str(name) = key {
        return Some(array.contains_string_offset(name));
    }
    let index = match key {
        Zval::Long(index) => *index,
        Zval::Bool(value) => i64::from(*value),
        Zval::Ref(reference) => return referenced_key_in_array(array, reference),
        _ => return None,
    };
    Some(array.contains_int(index))
}

// Resolve the subject before borrowing a potentially aliased key.
#[cold]
#[inline(never)]
fn referenced_key_exists(subject: &crate::zval::ZRef, key: &Zval) -> Option<bool> {
    array_key_exists_fast(&subject.borrow(), key)
}

#[cold]
#[inline(never)]
fn referenced_key_in_array(array: &ArrayHandle, key: &crate::zval::ZRef) -> Option<bool> {
    key_in_array(array, &key.borrow())
}

#[inline]
fn string_length(value: &Zval) -> Option<i64> {
    match value {
        Zval::Str(string) => Some(string.len() as i64),
        Zval::Ref(reference) => string_length(&reference.borrow()),
        _ => None,
    }
}

/// COUNT has no internal-function argument frame. Transfer the receiver
/// handle to Countable::count(); the opcode retains any TMP/VAR separately.
/// The normal count() builtin keeps its own argument/frame lifetime policy.
fn count_value(vm: &mut Vm, value: Zval, name: &str) -> Option<i64> {
    #[cfg(not(target_os = "wasi"))]
    if let Zval::Obj(object) = &value
        && let Some(count) = crate::builtins::ffi::count(vm, object)
    {
        return count;
    }
    match value {
        Zval::Arr(a) => Some(a.len() as i64),
        Zval::Obj(o) if o.ce().is_subclass_of_name(b"countable") => {
            let method = o.ce().methods.get(b"count".as_slice()).cloned();
            let result = match method {
                Some(f) => vm.call_method_func(o, f, Vec::new()),
                None => vm.call_method_by_name(&Zval::Obj(o), b"count", Vec::new()),
            };
            result.map(|r| vm.to_long_cast(&r))
        }
        other => {
            vm.type_error(format!(
                "{name}(): Argument #1 ($value) must be of type Countable|array, {} given",
                other.value_name()
            ));
            None
        }
    }
}

#[cfg(test)]
mod key_exists_tests {
    use super::*;
    use crate::array::{Key, ZArray};
    use crate::zval::ZRef;

    #[test]
    fn direct_and_referenced_keys_preserve_decimal_offsets_and_nulls() {
        let _request = crate::RequestGuard::begin();
        let mut array = ZArray::new();
        for index in [0, -1, 12, i64::MIN, i64::MAX] {
            array.set(Key::Int(index), Zval::Null);
        }
        array.set(Key::from("01"), Zval::Bool(false));
        array.set(Key::from("name"), Zval::Null);
        let subject = Zval::arr(array);
        let indirect = Zval::Ref(ZRef::new(subject.clone()));
        for (key, expected) in [
            (Zval::Long(-1), true),
            (Zval::Bool(false), true),
            (Zval::Bool(true), false),
            (Zval::str("12"), true),
            (Zval::str("-1"), true),
            (Zval::str("01"), true),
            (Zval::str("012"), false),
            (Zval::str("+12"), false),
            (Zval::str("-0"), false),
            (Zval::str("9223372036854775807"), true),
            (Zval::str("-9223372036854775808"), true),
            (Zval::str("9223372036854775808"), false),
            (Zval::str("name"), true),
        ] {
            if let Zval::Str(s) = &key {
                let _ = s.array_hash();
            }
            assert_eq!(array_key_exists_fast(&subject, &key), Some(expected));
            let key = Zval::Ref(ZRef::new(key));
            assert_eq!(array_key_exists_fast(&indirect, &key), Some(expected));
        }
        assert_eq!(array_key_exists_fast(&subject, &Zval::Null), None);
        let key = ZRef::new(Zval::Long(0));
        let _guard = key.borrow_mut();
        assert_eq!(
            array_key_exists_fast(&Zval::Null, &Zval::Ref(key.clone())),
            None
        );
    }
}
