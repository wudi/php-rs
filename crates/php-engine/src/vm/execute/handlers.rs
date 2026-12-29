//! General opcode dispatch and fusion of adjacent instructions.

use super::arrays::{array_count, count_value};
use super::control::match_value_text;
use super::dim::key_in_array;
use super::scalar::{string_length, type_check};
use super::slots::release_operand_nogc;
use super::{DispatchCursor, query_plain_dimension_predicate};
use crate::compile::expr::{SC_EMPTY, SC_EXPR, SC_ISSET};
use crate::opcode::{Op, Opcode, Operand};
use crate::vm::{E, Seg, Vm, fflags};
use crate::zval::{ZStr, Zval};

impl Vm<'_> {
    #[inline(always)]
    pub(in crate::vm) fn can_fuse_next_op(&self, fi: usize, cursor: &DispatchCursor<'_>) -> bool {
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
            Operand::Const(i) => &self.frames[fi].oa().unwrap().literals[i as usize],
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
    pub(super) fn dispatch(&mut self, fi: usize, cursor: &mut DispatchCursor<'_>) {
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
                                Some(&self.frames[fi].oa().unwrap().literals[i as usize])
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
                let r = crate::vm::ops::is_identical(self, &a, &b);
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
                    let scope = self.frames[fi].scope_entry();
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
                            .oa()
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
                        let oa = self.frames[fi].oa().cloned().unwrap();
                        let outer = if op.ext == 0 {
                            None
                        } else {
                            Some(op.ext as usize - 1)
                        };
                        // The main loop picks up an uncaught exception.
                        self.dispatch_try_catch_finally(fi, &oa, outer, ip as u32);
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
                let oa = self.frames[fi].oa().cloned().unwrap();
                let decl = oa.classes[op.ext as usize].clone();
                self.declare_class_ref(&decl, false);
            }
            DeclareAnonClass => {
                let oa = self.frames[fi].oa().cloned().unwrap();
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
                let oa = self.frames[fi].oa().cloned().unwrap();
                let f = oa.funcs[op.ext as usize].clone();
                self.declare_function(f);
            }
            DeclareLambdaFunction => {
                let oa = self.frames[fi].oa().cloned().unwrap();
                let f = oa.funcs[op.ext as usize].clone();
                let c = self.create_closure_from_decl(fi, f);
                self.set(fi, op.result, Zval::Obj(c));
            }
            DeclareConst => {
                let name = self.rd(fi, op.op1);
                let oa = self.frames[fi].oa().cloned().unwrap();
                let e = oa.cexprs[op.ext as usize].clone();
                let scope = self.frames[fi].scope_entry();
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
                    Operand::Const(i) => {
                        type_check(&self.frames[fi].oa().unwrap().literals[i as usize], op.ext)
                    }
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
                        array_count(&self.frames[fi].oa().unwrap().literals[i as usize])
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
                        string_length(&self.frames[fi].oa().unwrap().literals[i as usize])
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
                let old = crate::vm::ops::to_long(&self.peek(fi, op.op1));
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
}
