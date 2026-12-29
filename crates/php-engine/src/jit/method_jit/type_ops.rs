//! Type predicates, class tests and verified returns.

use super::{
    ARG0, ARG1, ARG2, Assembler, CALL_TMP, ClassId, Cond, FuncRef, InMask, Label, MJ_SCR0, MJ_SCR1,
    MJ_SCR2, MJ_SCR3, MJ_SCR4, MJ_SLOTS, MJ_THIS, MJ_VM, Opcode, Operand, OutsideMask,
    PinnedTables, RET0, RET1, ReturnOperand, ScalarOps, SlowSite, Vm, Zval, ZvalAbi,
    bind_fused_interior, emit_called_class, emit_drop_slot_already_guarded,
    emit_guard_safe_overwrite_or_str, emit_guard_scalar_slot, emit_guard_static_return,
    emit_guard_typed_operand, emit_inline_return_operand, emit_load_operand_tag, emit_operand_ptr,
    emit_read_owned_value, emit_store_bool_const, emit_store_undef, emit_subtype_check,
    fetch_class, is_readable_op, load_out_ret, make_slow, mask, plain_tag_mask,
    resolve_single_type_class_id, returns, typecheck_fast_tag_mask,
};
use crate::jit::abi;

impl ScalarOps<'_> {
    fn fuses_type_branch(&self, ip: usize) -> bool {
        let ops = &self.oa.ops;
        ops.get(ip + 1).is_some_and(|b| {
            matches!(b.code, Opcode::JmpZ | Opcode::JmpNz)
                && b.op1 == ops[ip].result
                && (b.jmp as usize) < ops.len()
                && (b.jmp as usize) > ip + 1
        })
    }

    /// The first edge may be fallthrough from the test. Both outcomes must
    /// consume a temporary exactly once, even when no boolean slot is needed.
    fn finish_type_test(
        &self,
        a: &mut Assembler,
        slow_sites: &mut Vec<SlowSite>,
        ip: usize,
        dst: u32,
        edges: [(Label, bool); 2],
        fused: bool,
    ) -> usize {
        let abi = ZvalAbi::get();
        let done = a.label();
        for (index, (label, value)) in edges.into_iter().enumerate() {
            a.bind(label);
            if let Operand::Tmp(src) = self.oa.ops[ip].op1 {
                emit_drop_slot_already_guarded(a, abi, MJ_SLOTS, src, self.drop_slot);
                emit_store_undef(a, abi, MJ_SLOTS, src);
            }
            if fused {
                let branch = &self.oa.ops[ip + 1];
                if value == (branch.code == Opcode::JmpNz) {
                    a.b(self.labels[branch.jmp as usize]);
                    continue;
                }
            } else {
                emit_store_bool_const(a, abi, MJ_SLOTS, dst, value);
            }
            if index == 0 {
                a.b(done);
            }
        }
        a.bind(done);
        if fused {
            bind_fused_interior(a, self.mode, slow_sites, self.labels, ip + 1..ip + 2);
        }
        ip + 1 + usize::from(fused)
    }

    /// Both predicates borrow their operand. An undefined local is silent
    /// here, while references still need the VM's dereferencing read.
    pub(super) fn isset(
        &self,
        a: &mut Assembler,
        slow_sites: &mut Vec<SlowSite>,
        ip: usize,
    ) -> usize {
        let abi = ZvalAbi::get();
        let op = &self.oa.ops[ip];
        let Operand::Tmp(dst) = op.result else {
            self.slow(a, ip);
            return ip + 1;
        };
        let slow = make_slow(a, slow_sites, ip, ip + 1);
        let fused = self.fuses_type_branch(ip) && !self.targets[ip + 1];
        if !fused {
            emit_guard_scalar_slot(a, abi, MJ_SLOTS, dst, slow);
        }
        let empty = op.ext & crate::compile::expr::ISEMPTY != 0;
        let present = a.label();
        let absent = a.label();
        if op.code == Opcode::IssetIsEmptyThis {
            a.cbz(MJ_THIS, absent);
        } else if let Operand::Cv(src) = op.op1 {
            a.ldrb_slot(MJ_SCR0, MJ_SLOTS, src, MJ_SCR3);
            if empty {
                a.cmp_w_imm(MJ_SCR0, abi.tag_undef.into());
                a.b_cond(Cond::Eq, absent);
                super::scalar::emit_loaded_truth_branch(a, abi, src, None, present, absent, slow);
            } else {
                a.cmp_w_imm(MJ_SCR0, abi.tag_ref.into());
                a.b_cond(Cond::Eq, slow);
                let missing = (1 << abi.tag_null) | (1 << abi.tag_undef);
                a.branch_tag(MJ_SCR0, missing, MJ_SCR1, InMask(absent));
            }
        } else {
            a.b(slow);
        }
        self.finish_type_test(
            a,
            slow_sites,
            ip,
            dst,
            [(present, !empty), (absent, empty)],
            fused,
        )
    }

    pub(super) fn type_check(
        &self,
        a: &mut Assembler,
        slow_sites: &mut Vec<SlowSite>,
        ip: usize,
    ) -> usize {
        let abi = ZvalAbi::get();
        let oa = self.oa;
        let ops = &oa.ops;
        let op = &ops[ip];
        let literals = &oa.literals;
        let op_labels = self.labels;
        if let Operand::Tmp(dst) = op.result
            && is_readable_op(op.op1)
            && let Some(tag_mask) = typecheck_fast_tag_mask(abi, op.ext)
        {
            let fuse_branch = self.fuses_type_branch(ip);
            let slow = make_slow(a, slow_sites, ip, ip + 1);
            if !fuse_branch && op.op1 != op.result {
                emit_guard_scalar_slot(a, abi, MJ_SLOTS, dst, slow);
            }
            emit_load_operand_tag(a, literals, op.op1, MJ_SCR0, MJ_SCR3);
            if matches!(op.op1, Operand::Tmp(_)) {
                // The same tag must be defined and safe to consume.
                a.branch_tag(MJ_SCR0, plain_tag_mask(abi), MJ_SCR1, OutsideMask(slow));
            } else {
                a.cmp_w_imm(MJ_SCR0, abi.tag_undef as u16);
                a.b_cond(Cond::Eq, slow);
                a.cmp_w_imm(MJ_SCR0, abi.tag_ref as u16);
                a.b_cond(Cond::Eq, slow);
            }

            // A borrowed type check has no owner to release on either
            // edge. Branch straight to the bytecode target.
            if fuse_branch && !matches!(op.op1, Operand::Tmp(_)) && op.ext & mask::RESOURCE == 0 {
                let branch = &ops[ip + 1];
                let target = op_labels[branch.jmp as usize];
                let edge = if branch.code == Opcode::JmpNz {
                    InMask(target)
                } else {
                    OutsideMask(target)
                };
                a.branch_tag(MJ_SCR0, tag_mask, MJ_SCR1, edge);
                slow_sites.push(SlowSite::resume(op_labels[ip + 1], ip + 1));
                return ip + 2;
            }

            let lbl_true = a.label();
            let lbl_false = a.label();

            if op.ext & mask::RESOURCE != 0 {
                let non_res_mask =
                    abi.scalar_tag_mask | 0xFFFFu32 | (1u32 << abi.tag_arr) | (1u32 << abi.tag_obj);
                let lbl_check_res = a.label();
                a.branch_tag(MJ_SCR0, non_res_mask, MJ_SCR1, OutsideMask(lbl_check_res));
                a.branch_tag(MJ_SCR0, tag_mask, MJ_SCR1, InMask(lbl_true));
                a.b(lbl_false);
                a.bind(lbl_check_res);
                emit_operand_ptr(a, op.op1, ARG0);
                a.mov_imm64(ARG1, op.ext as u64);
                a.mov_imm64(ARG2, 0);
                a.call_abs(CALL_TMP, abi::jit_check_slot::<false> as *const () as usize);
                a.cmp_imm(RET0, 1);
                a.b_cond(Cond::Eq, lbl_true);
                a.cbz(RET0, lbl_false);
                a.b(slow);
            } else {
                a.branch_tag(MJ_SCR0, tag_mask, MJ_SCR1, InMask(lbl_true));
                a.b(lbl_false);
            }

            return self.finish_type_test(
                a,
                slow_sites,
                ip,
                dst,
                [(lbl_true, true), (lbl_false, false)],
                fuse_branch,
            );
        }
        self.slow(a, ip);
        ip + 1
    }

    pub(super) fn instance_of(
        &self,
        a: &mut Assembler,
        slow_sites: &mut Vec<SlowSite>,
        ip: usize,
        vm: &Vm<'_>,
        scope_id: Option<ClassId>,
        pinned_tables: &mut PinnedTables,
    ) -> usize {
        let abi = ZvalAbi::get();
        let oa = self.oa;
        let ops = &oa.ops;
        let op = &ops[ip];
        let literals = &oa.literals;
        let mode = self.mode;
        let mut unresolved = None;
        let cached_ce_id = oa.cached_class(ip).map(|ce| ce.id).or_else(|| {
            if op.op2.is_unused() {
                // The compiled scope is guarded at entry. Late static
                // binding still depends on the actual called class.
                return match op.ext {
                    fetch_class::SELF => scope_id,
                    fetch_class::PARENT => crate::class::query_class_by_id(scope_id?, |ce| {
                        ce.parent.as_ref().map(|parent| parent.id)
                    })
                    .flatten(),
                    _ => None,
                };
            }
            if let Operand::Const(ci) = op.op2
                && let Some(Zval::Str(cname)) = literals.get(ci as usize)
            {
                let b = cname.as_bytes();
                let trimmed = b.strip_prefix(b"\\").unwrap_or(b);
                let key = trimmed.to_ascii_lowercase();
                if let Some(ce) = vm.classes.get(key.as_slice())
                    && !vm.linking.contains_key(key.as_slice())
                {
                    return Some(ce.id);
                }
                // Resolving a lazy internal definition can link its
                // dependencies. Leave that work to the VM.
                if !crate::builtins::classes::is_builtin_class(vm, &key) {
                    unresolved = Some(key);
                }
                None
            } else {
                None
            }
        });
        if let Operand::Tmp(dst) = op.result
            && matches!(op.op1, Operand::Cv(_) | Operand::Tmp(_))
        {
            let src = match op.op1 {
                Operand::Cv(i) | Operand::Tmp(i) => i,
                _ => unreachable!(),
            };
            let fuse_branch = self.fuses_type_branch(ip);
            let slow = make_slow(a, slow_sites, ip, ip + 1);
            if !fuse_branch && op.op1 != op.result {
                emit_guard_scalar_slot(a, abi, MJ_SLOTS, dst, slow);
            }
            if let Operand::Tmp(t) = op.op1 {
                emit_guard_safe_overwrite_or_str(a, abi, MJ_SLOTS, t, slow);
            }
            let lbl_true = a.label();
            let lbl_false = a.label();
            a.ldrb_slot(MJ_SCR0, MJ_SLOTS, src, MJ_SCR3);
            a.cmp_w_imm(MJ_SCR0, abi.tag_undef as u16);
            a.b_cond(Cond::Eq, slow);
            a.cmp_w_imm(MJ_SCR0, abi.tag_ref as u16);
            a.b_cond(Cond::Eq, slow);
            a.cmp_w_imm(MJ_SCR0, abi.tag_obj as u16);
            a.b_cond(Cond::Ne, lbl_false);
            if let Some(target_ce) = cached_ce_id {
                a.ldr_slot_payload(MJ_SCR1, MJ_SLOTS, src, MJ_SCR3);
                a.ldr(MJ_SCR2, MJ_SCR1, abi.zobj_rc_delta + abi.zobj_ce_off);
                a.ldr_w(MJ_SCR2, MJ_SCR2, abi.ce_rc_id_off);
                a.cmp_u32(MJ_SCR2, target_ce, MJ_SCR3);
                a.b_cond(Cond::Eq, lbl_true);
                emit_subtype_check(a, abi, MJ_SCR1, MJ_SCR2, target_ce, pinned_tables);
                a.cbnz(RET0, lbl_true);
            } else if let Some(key) = unresolved {
                let name = {
                    let _pause = crate::mem::pause();
                    pinned_tables.pin(crate::zval::ZStr::from_slice(&key))
                };
                let check = if matches!(op.op1, Operand::Tmp(_)) {
                    abi::jit_instanceof::<true, true> as *const ()
                } else {
                    abi::jit_instanceof::<true, false> as *const ()
                };
                a.mov(ARG0, MJ_VM);
                a.slot_addr(ARG1, MJ_SLOTS, src);
                a.mov_imm64(ARG2, name as u64);
                a.call_abs(CALL_TMP, check as usize);
                a.cmp_imm(RET0, 2);
                a.b_cond(Cond::Eq, slow);
                a.cbnz(RET0, lbl_true);
            } else if matches!(op.op2, Operand::Cv(_)) {
                a.slot_addr(ARG1, MJ_SLOTS, src);
                a.mov(ARG0, MJ_VM);
                emit_operand_ptr(a, op.op2, ARG2);
                a.call_abs(
                    CALL_TMP,
                    abi::jit_instanceof::<false, false> as *const () as usize,
                );
                a.cmp_imm(RET0, 2);
                a.b_cond(Cond::Eq, slow);
                a.cbnz(RET0, lbl_true);
            } else if op.op2.is_unused() && (op.ext & 0xff) == fetch_class::STATIC {
                emit_called_class(a, abi, mode, scope_id, slow);
                a.ldr_slot_payload(MJ_SCR1, MJ_SLOTS, src, MJ_SCR4);
                a.ldr(MJ_SCR2, MJ_SCR1, abi.zobj_rc_delta + abi.zobj_ce_off);
                a.ldr_w(MJ_SCR2, MJ_SCR2, abi.ce_rc_id_off);
                a.cmp_w(MJ_SCR2, MJ_SCR3);
                a.b_cond(Cond::Eq, lbl_true);
                a.add_imm(ARG0, MJ_SCR1, abi.zobj_rc_delta as u16);
                a.mov(ARG1, MJ_SCR3);
                a.mov_imm64(ARG2, 0);
                a.call_abs(
                    CALL_TMP,
                    crate::jit::abi::jit_subtype::<false> as *const () as usize,
                );
                a.cbnz(RET0, lbl_true);
            } else {
                a.b(slow);
            }
            return self.finish_type_test(
                a,
                slow_sites,
                ip,
                dst,
                [(lbl_false, false), (lbl_true, true)],
                fuse_branch,
            );
        }
        self.slow(a, ip);
        ip + 1
    }

    pub(super) fn verify_return(
        &self,
        a: &mut Assembler,
        slow_sites: &mut Vec<SlowSite>,
        ip: usize,
        context: &ReturnContext<'_, '_>,
        pinned_tables: &mut PinnedTables,
        returns: &mut returns::ReturnExits,
    ) -> usize {
        let abi = ZvalAbi::get();
        let oa = self.oa;
        let ops = &oa.ops;
        let op = &ops[ip];
        let literals = &oa.literals;
        let mode = self.mode;
        let ReturnContext {
            vm,
            func,
            scope_id,
            can_inline_return,
        } = *context;
        let lbl_stub_clone = self.clone_slot;
        let fuse_ret = can_inline_return && returns::fused_verify(ops, ip);
        if let Operand::Tmp(dst) = op.result
            && is_readable_op(op.op1)
            && let Some(ret_ty) = func.ret_type.as_ref()
        {
            let slow = make_slow(a, slow_sites, ip, ip + 1);
            if !fuse_ret && op.op1 != op.result {
                emit_guard_scalar_slot(a, abi, MJ_SLOTS, dst, slow);
            }
            // Check a referenced CV only on a failed native type
            // guard. A successful copy leaves the alias in the frame.
            let ref_return = (fuse_ret
                && matches!(op.op1, Operand::Cv(_))
                && ret_ty.mask & mask::ANY != 0
                && !ret_ty.has_classes())
            .then(|| a.label());
            let type_miss = ref_return.unwrap_or(slow);
            if ret_ty.mask & mask::STATIC != 0
                && ret_ty.mask & mask::CALLABLE == 0
                && ret_ty.classes.is_empty()
                && (!mode.is_frameless() || (!func.is_static() && !func.is_closure()))
                && let Operand::Tmp(slot) | Operand::Cv(slot) = op.op1
            {
                emit_guard_static_return(a, abi, mode, slot, ret_ty, slow);
            } else {
                emit_guard_typed_operand(
                    a,
                    abi,
                    literals,
                    op.op1,
                    ret_ty,
                    (
                        oa.ret_ce_cache.get(),
                        resolve_single_type_class_id(vm, scope_id, ret_ty),
                    ),
                    type_miss,
                    pinned_tables,
                );
            }
            if fuse_ret {
                let (lbl_exit_return, tail) = returns.target(a, op.op1, ops, ip + 1);
                emit_inline_return_operand(
                    a,
                    abi,
                    literals,
                    ReturnOperand::Verified(op.op1, tail),
                    slow,
                    lbl_stub_clone,
                    lbl_exit_return,
                );
                if let Some(miss) = ref_return {
                    a.bind(miss);
                    emit_operand_ptr(a, op.op1, ARG0);
                    a.mov_imm64(ARG1, ret_ty.mask as u64);
                    load_out_ret(a, ARG2);
                    a.call_abs(CALL_TMP, abi::jit_check_slot::<true> as *const () as usize);
                    a.cbz(RET0, slow);
                    a.b(lbl_exit_return);
                }
                a.bind(self.labels[ip + 1]);
                self.slow(a, ip + 1);
                return ip + 2;
            } else if op.op1 != op.result {
                emit_read_owned_value(a, abi, literals, op.op1, RET0, RET1, lbl_stub_clone);
                a.stp_slot(RET0, RET1, MJ_SLOTS, dst, MJ_SCR3);
            }
        } else {
            self.slow(a, ip);
        }
        ip + 1
    }
}

pub(super) struct ReturnContext<'a, 'vm> {
    pub(super) vm: &'a Vm<'vm>,
    pub(super) func: &'a FuncRef,
    pub(super) scope_id: Option<ClassId>,
    pub(super) can_inline_return: bool,
}
