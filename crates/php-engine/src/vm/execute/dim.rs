//! Dimension reads, key conversion, array predicates and in-place updates.

use super::scalar::checked_integer_result;
use super::slots::{store_temporary, write_slot_fast};
use super::{can_release_slot, local_or_literal_int, slot_is_safe_overwrite};
use crate::array::ArrayHandle;
use crate::opcode::{Op, Opcode, Operand, path_base};
use crate::vm::{E, PathBase, Vm};
use crate::zval::{ZStr, Zval};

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
                Zval::Ref(reference) => crate::vm::ops::pure_truthy(&reference.borrow()),
                value => crate::vm::ops::pure_truthy(value),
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
pub(super) fn fused_bitand_dimension(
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
pub(super) fn fused_bitand_dimension_add(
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

/// The lookup has already consumed its operands. Leave an empty temporary
/// untouched when the next opcode can use the value directly. Otherwise
/// materialize it and resume at the consumer, never repeat the lookup.
#[inline(always)]
pub(super) fn store_dimension(
    slots: &mut [Zval],
    ops: &[Op],
    ip: usize,
    tmp: u32,
    value: Zval,
) -> usize {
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
pub(super) fn key_in_array(array: &ArrayHandle, key: &Zval) -> Option<bool> {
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

/// The compiler has already verified the internal target. Borrow only
/// stable inputs here. Temporaries need FREE_OP2 before FREE_OP1 and a
/// diagnostic may change either operand before the handler resumes.
#[inline]
pub(super) fn borrowed_key_test(slots: &[Zval], literals: &[Zval], op: &Op) -> Option<bool> {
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

impl Vm<'_> {
    #[inline(never)]
    pub(super) fn try_read_dimension(&mut self, fi: usize, op: &Op) -> bool {
        let key = match op.op2 {
            Operand::Const(i) => &self.frames[fi].oa().unwrap().literals[i as usize],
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
    pub(super) fn op_array_key_exists(&mut self, fi: usize, op: &Op) {
        #[cfg(feature = "vm-profile")]
        crate::vm_profile::count(|c| &c.general_key_tests);
        let operand = |operand| match operand {
            Operand::Const(i) => &self.frames[fi].oa().unwrap().literals[i as usize],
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
}

#[inline(always)]
pub(super) fn fused_plain_array_scalar_write(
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
    array.overwrite_packed_long(0, value)
}

#[inline(always)]
pub(super) fn fused_plain_array_append_scalar_write(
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
pub(super) fn fused_reference_array_scalar_write(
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
    let Some(array) = ArrayHandle::get_mut(&mut *owner) else {
        return false;
    };
    array.overwrite_packed_scalar(0, Zval::Long(value))
}

#[inline(always)]
pub(super) fn fused_reference_array_append_scalar_write(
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
pub(super) fn overwrite_dimension(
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
pub(super) fn try_dimension_update(
    frame: &mut crate::vm::Frame,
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
                if let Some(info) = crate::vm::ops::is_numeric_str(st, true)
                    && let crate::vm::ops::Num::Long(l) = info.num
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
                    Zval::Double(f) => crate::vm::ops::dval_to_lval_silent(*f),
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
                    Zval::Str(st) => match crate::vm::ops::is_numeric_str(st, false) {
                        Some(crate::vm::ops::NumInfo {
                            num: crate::vm::ops::Num::Long(l),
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
