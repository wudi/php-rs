//! Numeric operations, scalar predicates, string construction and output.

use super::slot_is_safe_overwrite;
use super::slots::{store_temporary, write_slot_fast};
use crate::opcode::{Op, Opcode, Operand};
use crate::vm::{Vm, typecheck};
use crate::zval::{ZStr, Zval};

/// Only borrow inputs that do not have to be consumed by the comparison.
#[inline(always)]
pub(in crate::vm) fn local_or_literal_int(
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

/// The regular numeric handlers check operands, overflow and references.
/// Only the fused comparison may run here, never its general result store.
/// Disallow even shared containers on FREE and ASSIGN while parents are absent.
// Keep the opcode filter visible to run_ops::<true> so the compiler
// can eliminate unreachable handlers from that specialization.
#[inline(always)]
pub(in crate::vm) fn parked_scalar(op: &Op, slots: &[Zval], literals: &[Zval]) -> bool {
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
pub(super) fn checked_integer_result(code: Opcode, x: i64, y: i64) -> Option<i64> {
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
pub(super) fn try_numeric(
    slots: &mut [Zval],
    literals: &[Zval],
    ops: &[Op],
    ip: usize,
) -> Option<usize> {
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
        crate::vm::ops::plain_numeric_result(code, a, b)?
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
pub(super) fn fused_integer_loop(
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
pub(super) fn fused_integer_accum_loop(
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
                    && crate::vm::ops::smart_strcmp(x, y) == 0)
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

/// Boolean conversion that cannot warn or invoke PHP. Temporary containers
/// still need normal destruction and NAN must report its conversion warning.
#[inline(always)]
pub(super) fn plain_truth(slots: &[Zval], literals: &[Zval], operand: Operand) -> Option<bool> {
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
pub(super) fn predicate_input<'a>(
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
pub(super) fn store_predicate(
    slots: &mut [Zval],
    ops: &[Op],
    ip: usize,
    dst: u32,
    test: bool,
) -> usize {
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
pub(super) fn store_truth(slots: &mut [Zval], ops: &[Op], ip: usize, test: bool) -> Option<usize> {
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

/// TYPE_CHECK rejects closed resources for the resource-only predicate.
/// Our Tmp represents both PHP TMP and VAR; reference-producing operations
/// (e.g. a by-reference return) retain their VAR semantics in that slot.
pub(super) fn type_check(value: &Zval, mask: u32) -> bool {
    match value {
        Zval::Ref(r) => type_check(&r.borrow(), mask),
        Zval::Resource(r) => {
            mask & crate::types::mask::RESOURCE != 0
                && (mask != crate::types::mask::RESOURCE || !r.is_closed())
        }
        value => mask & (crate::types::mask::MIXED | typecheck::plain_type_mask(value)) != 0,
    }
}

/// Borrow a disjoint suffix while consuming a temporary prefix. If both
/// operands name the same slot, keep both reads live until concat finishes.
#[inline]
pub(super) fn concat_operands(slots: &mut [Zval], literals: &[Zval], op: &Op) -> Option<ZStr> {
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
    let result = crate::vm::ops::plain_concat(read(op.op1)?, read(op.op2)?)?;
    if let Operand::Tmp(i) = op.op1 {
        write_slot_fast(&mut slots[i as usize], Zval::Undef);
    }
    Some(result)
}

/// Interpolation evaluates each part in order. Extend the existing
/// accumulator only for parts that cannot issue conversion diagnostics.
pub(super) fn try_rope(slots: &mut [Zval], literals: &[Zval], op: &Op) -> bool {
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

#[inline]
pub(super) fn string_length(value: &Zval) -> Option<i64> {
    match value {
        Zval::Str(string) => Some(string.len() as i64),
        Zval::Ref(reference) => string_length(&reference.borrow()),
        _ => None,
    }
}

impl Vm<'_> {
    /// STRLEN performs weak conversion in the current frame. Preserve a
    /// temporary operand until conversion and its diagnostics have finished.
    #[cold]
    pub(super) fn strlen_slow(&mut self, fi: usize, op: &Op) {
        let temporary = matches!(op.op1, Operand::Tmp(_)).then(|| self.rd_raw(fi, op.op1));
        let value = match &temporary {
            Some(value) => value.deref(),
            None => self.rd(fi, op.op1),
        };
        if self.exception.is_some() || self.bailout {
            return;
        }
        let strict = self.frames[fi].oa().unwrap().strict_types;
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

    pub(super) fn op_echo(&mut self, fi: usize, op: &Op) {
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
