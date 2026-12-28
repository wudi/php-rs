//! Array assignments and removals. Guard the entire path before consuming
//! any temporary, and resume after OP_DATA once a write has committed.

use super::{
    ARG0, ARG1, ARG2, ARG3, ARG4, ARG5, Assembler, CALL_TMP, Cond, MJ_SCR3, MJ_SLOTS, MJ_THIS,
    MJ_THIS_PROPS, MJ_VM, OFF_SCRATCH_ZVAL, ObjDimPic, Opcode, Operand, PinnedTables, RET0, RET1,
    SP, SlowSite, Zval, ZvalAbi, bind_fused_interior, emit_drop_slot_already_guarded,
    emit_guard_obj_slot_writable, emit_guard_safe_overwrite_or_str, emit_guard_scalar_slot,
    emit_load_long_or_slow, emit_operand_ptr, emit_read_owned_value, emit_store_undef,
    is_readable_op, jit_assign_dim, jit_assign_obj_dim_pic, jit_note_overflow_at, jit_unset_dim,
    jit_unset_obj_dim_pic, load_fi_or_depth, make_slow, path_base, prop_write::Writes,
    resolve_this_prop_write,
};
use crate::array::{ArrayHandle, Key};

enum Container {
    Local(u32),
    This(usize),
    Property(u32, *const crate::zval::ZStr),
}

#[cfg(test)]
thread_local! {
    static UPDATES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// A missing offset, reference or coercion can invoke PHP. Verify both
/// integer operands before separating a shared array, even for an idempotent
/// update. The caller keeps every operand live until a nonzero return.
extern "C" fn bitwise<const OP: u32>(container: &mut Zval, key: &Key, rhs: i64) -> usize {
    let Zval::Arr(owner) = container else {
        return 0;
    };
    let apply = |old: i64| {
        if OP == Opcode::BwOr as u32 {
            old | rhs
        } else if OP == Opcode::BwAnd as u32 {
            old & rhs
        } else {
            old ^ rhs
        }
    };
    if let Some(array) = ArrayHandle::get_mut(owner) {
        if array
            .try_update_unshared(key, |slot| {
                let Zval::Long(value) = slot else { return None };
                *value = apply(*value);
                Some(())
            })
            .is_none()
        {
            return 0;
        }
    } else {
        let Some(Some(value)) = owner.query(key, |slot| match slot {
            Zval::Long(old) => Some(apply(*old)),
            _ => None,
        }) else {
            return 0;
        };
        if !owner.try_set_shared_releasable(
            key.clone(),
            || Zval::Long(value),
            |old| matches!(old, Zval::Long(_)),
        ) {
            return 0;
        }
    }
    #[cfg(test)]
    UPDATES.set(UPDATES.get() + 1);
    1 + usize::from(crate::safepoint::test(crate::safepoint::OVERFLOW))
}

/// An existing global can live in a main-frame CV or in the symbol table.
/// Borrow only a unique array and insert a new string key. Do not create a
/// symbol, promote a value or displace an owner on a rejected path.
extern "C" fn insert_global(
    vm: &mut super::Vm<'_>,
    fi: usize,
    name: &Key,
    index: u32,
    value: &Zval,
) -> usize {
    let Key::Str(name_str) = name else { return 0 };
    let Some((main, callers)) = vm.frames.split_first_mut() else {
        return 0;
    };
    let Some(frame) = fi.checked_sub(1).and_then(|i| callers.get(i)) else {
        return 0;
    };
    if frame.cold.as_ref().is_some_and(|cold| {
        !matches!(cold.path.base, crate::vm::PathBase::None) || !cold.path.segs.is_empty()
    }) {
        return 0;
    }
    let Zval::Str(key) = &frame.slots[index as usize] else {
        return 0;
    };
    if crate::array::numeric_key(key).is_some() {
        return 0;
    }
    let insert = |slot: &mut Zval| {
        let Zval::Arr(owner) = slot else { return None };
        let array = ArrayHandle::get_mut(owner)?;
        array
            .try_set_zstr_releasable(key, || value.clone(), |_| false)
            .then_some(())
    };
    let written = if let Some(i) = main.oa.as_ref().and_then(|oa| oa.var_index(name_str)) {
        insert(&mut main.slots[i as usize])
    } else {
        main.cold
            .as_deref_mut()
            .and_then(|c| c.sym.as_mut())
            .and_then(|symbols| symbols.try_update_unshared(name, insert))
    };
    if written.is_none() {
        return 0;
    }
    1 + usize::from(crate::safepoint::test(crate::safepoint::OVERFLOW))
}

impl Writes<'_, '_> {
    fn container(&self, ip: usize) -> Option<(Container, usize)> {
        let oa = self.control.oa;
        let start = &oa.ops[ip];
        if start.code != Opcode::PathBegin {
            let Operand::Cv(slot) = start.op1 else {
                return None;
            };
            return Some((Container::Local(slot), ip));
        }
        let prop = oa.ops.get(ip + 1)?;
        let dim = oa.ops.get(ip + 2)?;
        if prop.code != Opcode::PathObj
            || dim.op1 != Operand::Path
            || !matches!(dim.code, Opcode::AssignDim | Opcode::UnsetDim)
            || self.control.targets[ip + 1]
            || self.control.targets[ip + 2]
        {
            return None;
        }
        let container = match (start.ext, start.op1) {
            (path_base::VAR, Operand::Cv(cv)) => {
                let Operand::Const(i) = prop.op2 else {
                    return None;
                };
                let Zval::Str(name) = oa.literals.get(i as usize)? else {
                    return None;
                };
                // The caller's immutable literal pool outlives the emitted code.
                Container::Property(cv, name)
            }
            (path_base::THIS, Operand::Unused) => {
                let abi = ZvalAbi::get();
                let (slot, tags, _) = resolve_this_prop_write(
                    self.vm,
                    oa,
                    abi,
                    self.scope_id,
                    self.expected_this_ce,
                    prop.jmp,
                    prop.op2,
                    &oa.literals,
                    false,
                )?;
                if tags & (1 << abi.tag_arr) == 0 {
                    return None;
                }
                Container::This(slot)
            }
            _ => return None,
        };
        Some((container, ip + 2))
    }

    pub(super) fn dimension(
        &self,
        a: &mut Assembler,
        ip: usize,
        slow_sites: &mut Vec<SlowSite>,
        tables: &mut PinnedTables,
    ) -> Option<usize> {
        let abi = ZvalAbi::get();
        let oa = self.control.oa;
        let start = &oa.ops[ip];
        if start.code == Opcode::PathBegin
            && start.ext == path_base::GLOBAL
            && !self.control.mode.is_frameless()
        {
            let [dim, data, ..] = oa.ops.get(ip + 1..)? else {
                return None;
            };
            let (Operand::Const(n), Operand::Cv(key), Operand::Const(v)) =
                (start.op1, dim.op2, data.op1)
            else {
                return None;
            };
            let Zval::Str(name) = oa.literals.get(n as usize)? else {
                return None;
            };
            if dim.code != Opcode::AssignDim
                || dim.ext != 0
                || dim.op1 != Operand::Path
                || !dim.result.is_unused()
                || data.code != Opcode::OpData
                || self.control.targets[ip + 1]
                || self.control.targets[ip + 2]
                || !super::is_inline_literal_copyable(oa.literals.get(v as usize)?)
            {
                return None;
            }
            let slow = make_slow(a, slow_sites, ip, ip + 3);
            a.mov(ARG0, MJ_VM);
            load_fi_or_depth(a, ARG1);
            a.mov_imm64(ARG2, tables.pin(Key::Str(name.clone())) as u64);
            a.mov_imm64(ARG3, key as u64);
            emit_operand_ptr(a, data.op1, ARG4);
            a.call_abs(CALL_TMP, insert_global as *const () as usize);
            a.cbz(RET0, slow);
            self.finish_dimension(a, slow_sites, ip, ip + 1, ip + 3);
            return Some(ip + 3);
        }
        let (container, at) = self.container(ip)?;
        let dim = &oa.ops[at];
        let key = dim.op2;
        let rhs = if dim.code == Opcode::UnsetDim {
            if !is_readable_op(key) || !dim.result.is_unused() {
                return None;
            }
            None
        } else {
            let data = oa.ops.get(at + 1)?;
            if data.code != Opcode::OpData
                || self.control.targets[at + 1]
                || !is_readable_op(data.op1)
                || (!key.is_unused() && !is_readable_op(key))
                || (matches!(key, Operand::Tmp(_)) && key == data.op1)
            {
                return None;
            }
            Some(data.op1)
        };
        let next = at + 1 + usize::from(rhs.is_some());
        if dim.code == Opcode::AssignDimOp {
            let (Container::Local(cv), Operand::Const(index), Operand::Unused) =
                (container, key, dim.result)
            else {
                return None;
            };
            let helper = match dim.ext {
                x if x == Opcode::BwOr as u32 => bitwise::<{ Opcode::BwOr as u32 }> as *const (),
                x if x == Opcode::BwAnd as u32 => bitwise::<{ Opcode::BwAnd as u32 }> as *const (),
                x if x == Opcode::BwXor as u32 => bitwise::<{ Opcode::BwXor as u32 }> as *const (),
                _ => return None,
            };
            let offset = match oa.literals.get(index as usize)? {
                Zval::Long(i) => Key::Int(*i),
                Zval::Str(s) => Key::from_zstr(s),
                _ => return None,
            };
            let rhs = rhs?;
            let slow = make_slow(a, slow_sites, ip, next);
            emit_load_long_or_slow(a, abi, &oa.literals, rhs, ARG2, MJ_SCR3, slow);
            a.slot_addr(ARG0, MJ_SLOTS, cv);
            a.mov_imm64(ARG1, tables.pin(offset) as u64);
            a.call_abs(CALL_TMP, helper as usize);
            a.cbz(RET0, slow);
            if let Operand::Tmp(slot) = rhs {
                emit_store_undef(a, abi, MJ_SLOTS, slot);
            }
        } else {
            if dim.ext != 0 || !matches!(dim.result, Operand::Unused | Operand::Tmp(_)) {
                return None;
            }
            let slow = make_slow(a, slow_sites, ip, next);
            if let Operand::Tmp(t) = key {
                emit_guard_safe_overwrite_or_str(a, abi, MJ_SLOTS, t, slow);
            }
            if let Operand::Tmp(dst) = dim.result
                && Some(dim.result) != rhs
                && dim.result != key
            {
                emit_guard_scalar_slot(a, abi, MJ_SLOTS, dst, slow);
            }
            let move_rhs = dim.result.is_unused() && matches!(rhs, Some(Operand::Tmp(_)));
            let key_ptr = |a: &mut Assembler, reg| {
                if key.is_unused() {
                    a.mov_imm64(reg, 0);
                } else {
                    emit_operand_ptr(a, key, reg);
                }
            };
            let helper = match container {
                Container::Property(cv, name) => {
                    let pic = tables.pin(ObjDimPic::default()) as u64;
                    a.slot_addr(ARG0, MJ_SLOTS, cv);
                    a.mov_imm64(ARG1, name as u64);
                    a.mov_imm64(ARG2, self.scope_id.map_or(0, |id| u64::from(id) + 1));
                    key_ptr(a, ARG3);
                    if let Some(value) = rhs {
                        emit_operand_ptr(a, value, ARG4);
                        a.mov_imm64(ARG5, pic | (u64::from(move_rhs) << 63));
                        jit_assign_obj_dim_pic as *const ()
                    } else {
                        a.mov_imm64(ARG4, pic);
                        jit_unset_obj_dim_pic as *const ()
                    }
                }
                Container::This(_) | Container::Local(_) => {
                    match container {
                        Container::This(slot) => {
                            a.cbz(MJ_THIS_PROPS, slow);
                            emit_guard_obj_slot_writable(a, abi, MJ_THIS, slot, slow);
                            a.slot_addr(ARG0, MJ_THIS_PROPS, slot as u32);
                        }
                        Container::Local(slot) => a.slot_addr(ARG0, MJ_SLOTS, slot),
                        Container::Property(..) => unreachable!(),
                    }
                    key_ptr(a, ARG1);
                    if let Some(value) = rhs {
                        emit_operand_ptr(a, value, ARG2);
                        a.mov_imm64(ARG3, u64::from(move_rhs));
                        jit_assign_dim as *const ()
                    } else {
                        jit_unset_dim as *const ()
                    }
                }
            };
            a.call_abs(CALL_TMP, helper as usize);
            a.cbz(RET0, slow);
            if let Operand::Tmp(t) = key {
                a.str(RET0, SP, OFF_SCRATCH_ZVAL);
                emit_drop_slot_already_guarded(a, abi, MJ_SLOTS, t, self.control.drop_slot);
                emit_store_undef(a, abi, MJ_SLOTS, t);
                a.ldr(RET0, SP, OFF_SCRATCH_ZVAL);
            }
            // The assignment helper rejected undefined and referenced RHS
            // values. For a used result it copied the RHS into the bucket.
            // Transfer a TMP to the result, or leave an aliased TMP in place.
            if let (Operand::Tmp(dst), Some(value)) = (dim.result, rhs)
                && dim.result != value
            {
                a.str(RET0, SP, OFF_SCRATCH_ZVAL);
                emit_read_owned_value(
                    a,
                    abi,
                    &oa.literals,
                    value,
                    RET0,
                    RET1,
                    self.control.clone_slot,
                );
                a.stp_slot(RET0, RET1, MJ_SLOTS, dst, MJ_SCR3);
                a.ldr(RET0, SP, OFF_SCRATCH_ZVAL);
            }
        }
        self.finish_dimension(a, slow_sites, ip, at, next);
        Some(next)
    }

    fn finish_dimension(
        &self,
        a: &mut Assembler,
        slow_sites: &mut Vec<SlowSite>,
        ip: usize,
        at: usize,
        next: usize,
    ) {
        let ok = a.label();
        a.cmp_imm(RET0, 1);
        a.b_cond(Cond::Eq, ok);
        if self.control.mode.is_frameless() {
            let resume = make_slow(a, slow_sites, next, next + 1);
            a.b(resume);
        } else {
            a.mov(ARG0, MJ_VM);
            load_fi_or_depth(a, ARG1);
            a.mov_imm64(ARG2, at as u64);
            a.call_abs(CALL_TMP, jit_note_overflow_at as *const () as usize);
            a.mov_imm64(RET0, next as u64);
            a.b(self.control.exit_interp);
        }
        a.bind(ok);
        if ip != at {
            bind_fused_interior(
                a,
                self.control.mode,
                slow_sites,
                self.control.labels,
                ip + 1..next,
            );
        } else if next == ip + 2 {
            a.bind(self.control.labels[ip + 1]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compiled_bitwise_updates_separate_and_preserve_references() {
        let _request = crate::RequestGuard::begin();
        let mut vm = super::super::Vm::new();
        vm.capture_output();
        let before = UPDATES.get();
        assert_eq!(
            vm.run_direct(
                r#"
            function updateBits($a, $n) {
                $a['mask'] |= 8;
                $a['mask'] &= $n;
                $a['1'] ^= $n + 1;
                return $a;
            }
            $orig = ['mask' => 3, 1 => 2];
            for ($i = 0; $i < 160; ++$i) $new = updateBits($orig, 10);
            echo $orig['mask'], $orig[1], ':', $new['mask'], $new[1], ':';
            $orig['mask'] =& $ref;
            $ref = 1;
            updateBits($orig, 10);
            echo $ref;
        "#
            ),
            0
        );
        assert_eq!(vm.take_output(), b"32:109:8");
        assert!(UPDATES.get() - before > 300);
    }
}
