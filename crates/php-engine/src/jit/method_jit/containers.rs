//! Array construction, dimension reads and string operations.
//! Fused spans bind their interior labels for framed reentry.

use super::array_literal::array_prefix;
use super::property_dim::emit_coalesced_offset;
use super::{
    ARG0, ARG1, ARG2, ARG3, ARG4, ARG5, Assembler, CALL_TMP, Cond, MJ_SCR0, MJ_SCR1, MJ_SCR2,
    MJ_SCR3, MJ_SLOTS, MJ_VM, OFF_SCRATCH_ZVAL, Opcode, Operand, PackedList, RET0, Reads, SP,
    SlowSite, ZvalAbi, array_dim, array_literal, bind_fused_interior, emit_consume_two_tmps,
    emit_drop_slot_already_guarded, emit_framed_result, emit_guard_safe_overwrite_or_str,
    emit_guard_scalar_slot, emit_operand_ptr, emit_store_undef, guarded_read, is_readable_op,
    load_fi_or_depth, make_dtor_exit, make_slow, positional_run,
};
use crate::jit::abi::query;
use crate::jit::abi::{jit_array_count, jit_assign_dim, jit_concat_zvals};

impl Reads<'_, '_> {
    pub(super) fn container(
        &mut self,
        a: &mut Assembler,
        ip: usize,
        slow_sites: &mut Vec<SlowSite>,
    ) -> Option<usize> {
        let abi = ZvalAbi::get();
        let oa = self.control.oa;
        let ops = &oa.ops;
        let op = &ops[ip];
        let literals = &oa.literals;
        let vm = self.vm;
        let scope_id = self.scope_id;
        let op_labels = self.control.labels;
        let mode = self.control.mode;
        let lbl_stub_drop = self.control.drop_slot;
        let jump_targets = self.control.targets;
        let lbl_dispatch_ip = self.control.dispatch;
        let lbl_exit_interp = self.control.exit_interp;
        let lbl_exit_frame_done = self.control.exit_frame_done;
        match op.code {
            Opcode::Count => {
                if let Operand::Tmp(dst) = op.result
                    && matches!(op.op1, Operand::Cv(_) | Operand::Tmp(_))
                {
                    let slow = make_slow(a, slow_sites, ip, ip + 1);
                    if op.op1 != op.result {
                        emit_guard_scalar_slot(a, abi, MJ_SLOTS, dst, slow);
                    }
                    if let Operand::Tmp(t) = op.op1 {
                        emit_guard_safe_overwrite_or_str(a, abi, MJ_SLOTS, t, slow);
                    }
                    let src_idx = match op.op1 {
                        Operand::Cv(i) | Operand::Tmp(i) => i,
                        _ => unreachable!(),
                    };
                    a.ldrb_slot(MJ_SCR0, MJ_SLOTS, src_idx, MJ_SCR3);
                    a.cmp_w_imm(MJ_SCR0, abi.tag_arr as u16);
                    a.b_cond(Cond::Ne, slow);
                    a.slot_addr(ARG0, MJ_SLOTS, src_idx);
                    a.call_abs(CALL_TMP, jit_array_count as *const () as usize);
                    a.str(RET0, SP, OFF_SCRATCH_ZVAL);
                    if let Operand::Tmp(t) = op.op1 {
                        emit_drop_slot_already_guarded(a, abi, MJ_SLOTS, t, lbl_stub_drop);
                        emit_store_undef(a, abi, MJ_SLOTS, t);
                    }
                    a.ldr(MJ_SCR1, SP, OFF_SCRATCH_ZVAL);
                    a.mov_imm64(MJ_SCR0, abi.raw_long_tag_word);
                    a.stp_slot(MJ_SCR0, MJ_SCR1, MJ_SLOTS, dst, MJ_SCR3);
                } else {
                    self.control.slow(a, ip);
                }
            }

            Opcode::InitArray
                if let Some((dst, end, keyed)) = array_prefix(oa, ip, jump_targets) =>
            {
                let slow = make_slow(a, slow_sites, ip, ip + 1);
                emit_guard_scalar_slot(a, abi, MJ_SLOTS, dst, slow);
                if !mode.is_frameless()
                    && let Some(send) = ops.get(end)
                    && send.code == Opcode::SendVal
                    && send.op1 == op.result
                    && !jump_targets[end]
                    && let Some((_, next)) = positional_run(ops, end, jump_targets)
                    && ops[next - 1].code == Opcode::DoFcall
                {
                    a.mov(ARG0, MJ_VM);
                    load_fi_or_depth(a, ARG1);
                    a.mov_imm64(ARG2, end as u64);
                    a.mov_imm64(ARG3, next as u64);
                    a.mov_imm64(ARG4, std::ptr::from_ref(&ops[next - 1]) as u64);
                    a.mov_imm64(ARG5, ip as u64);
                    let helper = if keyed {
                        crate::jit::abi::jit_positional_run::<false, true, true> as *const ()
                    } else {
                        crate::jit::abi::jit_positional_run::<false, true, false> as *const ()
                    };
                    a.call_abs(CALL_TMP, helper as usize);
                    emit_framed_result(
                        a,
                        next,
                        op_labels,
                        lbl_dispatch_ip,
                        lbl_exit_interp,
                        lbl_exit_frame_done,
                    );
                    bind_fused_interior(a, mode, slow_sites, op_labels, ip + 1..next);
                    return Some(next);
                }
                a.mov(ARG0, MJ_SLOTS);
                a.mov_imm64(ARG1, std::ptr::from_ref(oa) as u64);
                a.mov_imm64(ARG2, ip as u64);
                a.mov_imm64(ARG3, end as u64);
                let build = if keyed {
                    crate::jit::abi::jit_array_prefix::<true> as *const ()
                } else {
                    crate::jit::abi::jit_array_prefix::<false> as *const ()
                };
                a.call_abs(CALL_TMP, build as usize);
                a.cbz(RET0, slow);
                let exit = make_dtor_exit(a, slow_sites, end);
                a.cmp_imm(RET0, 2);
                a.b_cond(Cond::Eq, exit);
                bind_fused_interior(a, mode, slow_sites, op_labels, ip + 1..end);
                return Some(end);
            }

            Opcode::InitArray if op.ext == 0 => {
                if let Operand::Tmp(dst) = op.result
                    && (op.op1.is_unused() || is_readable_op(op.op1))
                    && (op.op2.is_unused() || is_readable_op(op.op2))
                {
                    let slow = make_slow(a, slow_sites, ip, ip + 1);
                    let overflow = make_dtor_exit(a, slow_sites, ip + 1);
                    array_literal::emit_init(a, abi, op, dst, slow, overflow, lbl_stub_drop);
                } else {
                    self.control.slow(a, ip);
                }
            }

            Opcode::AddArrayElement if op.ext == 0 => {
                if let Operand::Tmp(dst) = op.result
                    && is_readable_op(op.op1)
                    && (op.op2.is_unused() || is_readable_op(op.op2))
                    && op.op1 != op.result
                    && op.op2 != op.result
                {
                    let slow = make_slow(a, slow_sites, ip, ip + 1);
                    if let Operand::Tmp(t) = op.op2 {
                        emit_guard_safe_overwrite_or_str(a, abi, MJ_SLOTS, t, slow);
                    }
                    a.slot_addr(ARG0, MJ_SLOTS, dst);
                    if op.op2.is_unused() {
                        a.mov_imm64(ARG1, 0);
                    } else {
                        emit_operand_ptr(a, op.op2, ARG1);
                    }
                    emit_operand_ptr(a, op.op1, ARG2);
                    a.mov_imm64(ARG3, u64::from(matches!(op.op1, Operand::Tmp(_))));
                    a.call_abs(CALL_TMP, jit_assign_dim::<false> as *const () as usize);
                    a.cbz(RET0, slow);
                    if let Operand::Tmp(t) = op.op2 {
                        a.str(RET0, SP, OFF_SCRATCH_ZVAL);
                        emit_drop_slot_already_guarded(a, abi, MJ_SLOTS, t, lbl_stub_drop);
                        emit_store_undef(a, abi, MJ_SLOTS, t);
                        a.ldr(RET0, SP, OFF_SCRATCH_ZVAL);
                    }
                    let lbl_ok = a.label();
                    a.cmp_imm(RET0, 1);
                    a.b_cond(Cond::Eq, lbl_ok);
                    if mode.is_frameless() {
                        let slow_next = make_slow(a, slow_sites, ip + 1, ip + 2);
                        a.b(slow_next);
                    } else {
                        a.mov_imm64(RET0, (ip + 1) as u64);
                        a.b(lbl_exit_interp);
                    }
                    a.bind(lbl_ok);
                } else {
                    self.control.slow(a, ip);
                }
            }

            Opcode::RopeInit | Opcode::RopeAdd => {
                let is_init = op.code == Opcode::RopeInit;
                let part = if is_init { op.op1 } else { op.op2 };
                if let Operand::Tmp(dst) = op.result
                    && is_readable_op(part)
                    && (is_init || op.op1 == op.result)
                    && part != op.result
                {
                    let slow = make_slow(a, slow_sites, ip, ip + 1);
                    if let Operand::Tmp(t) = part {
                        emit_guard_safe_overwrite_or_str(a, abi, MJ_SLOTS, t, slow);
                    }
                    a.slot_addr(ARG0, MJ_SLOTS, dst);
                    emit_operand_ptr(a, part, ARG1);
                    a.mov_imm64(ARG2, 0);
                    let rope = if is_init {
                        jit_concat_zvals::<false, false, true> as *const ()
                    } else {
                        jit_concat_zvals::<true, false, true> as *const ()
                    };
                    a.call_abs(CALL_TMP, rope as usize);
                    a.cbz(RET0, slow);
                    if let Operand::Tmp(t) = part {
                        a.str(RET0, SP, OFF_SCRATCH_ZVAL);
                        emit_drop_slot_already_guarded(a, abi, MJ_SLOTS, t, lbl_stub_drop);
                        emit_store_undef(a, abi, MJ_SLOTS, t);
                        a.ldr(RET0, SP, OFF_SCRATCH_ZVAL);
                    }
                    let lbl_ok = a.label();
                    a.cmp_imm(RET0, 1);
                    a.b_cond(Cond::Eq, lbl_ok);
                    if mode.is_frameless() {
                        let slow_next = make_slow(a, slow_sites, ip + 1, ip + 2);
                        a.b(slow_next);
                    } else {
                        a.mov_imm64(RET0, (ip + 1) as u64);
                        a.b(lbl_exit_interp);
                    }
                    a.bind(lbl_ok);
                } else {
                    self.control.slow(a, ip);
                }
            }

            Opcode::FetchDimR
            | Opcode::FetchDimIs
            | Opcode::FetchListR
            | Opcode::IssetIsEmptyDimObj
            | Opcode::ArrayKeyExists => {
                // All dimension helpers take the container first and write only
                // on success. Preserve that order when consuming temporaries.
                let (container, key) = if op.code == Opcode::ArrayKeyExists {
                    (op.op2, op.op1)
                } else {
                    (op.op1, op.op2)
                };
                let is_list = op.code == Opcode::FetchListR;
                if is_list
                    && ip >= self.list_end
                    && abi.slot_inline_matches_zval
                    && let Some(plan) = PackedList::analyze(vm, oa, scope_id, abi, ip)
                {
                    self.list_end = plan.end;
                    plan.emit(a, abi, op_labels[self.list_end]);
                }
                if let Operand::Tmp(dst) = op.result
                    && is_readable_op(container)
                    && is_readable_op(key)
                    && (!is_list || (op.ext & 1 == 0 && container != op.result))
                {
                    let slow = make_slow(a, slow_sites, ip, ip + 1);
                    if let Operand::Cv(src) = container {
                        emit_coalesced_offset(a, abi, ops, ip, op_labels, MJ_SLOTS, src);
                    }
                    if container != op.result && key != op.result {
                        emit_guard_scalar_slot(a, abi, MJ_SLOTS, dst, slow);
                    }
                    if !is_list && let Operand::Tmp(t) = container {
                        emit_guard_safe_overwrite_or_str(a, abi, MJ_SLOTS, t, slow);
                    }
                    if let Operand::Tmp(t) = key {
                        emit_guard_safe_overwrite_or_str(a, abi, MJ_SLOTS, t, slow);
                    }
                    if (op.code == Opcode::ArrayKeyExists
                        || (op.code == Opcode::IssetIsEmptyDimObj && op.ext & 1 == 0))
                        && let Some(read) = guarded_read::GuardedRead::analyze(
                            ops, literals, op_labels, ip, container, key,
                        )
                    {
                        let fallback = a.label();
                        read.emit(a, abi, fallback);
                        a.bind(fallback);
                    }
                    if let Some(&done) = op_labels.get(ip + 1)
                        && let Some(read) = array_dim::IntegerOffset::analyze(op, literals)
                    {
                        let repeat = array_dim::RepeatRead::analyze(ops, literals, ip, op_labels);
                        read.emit(a, abi, literals, done, repeat);
                    }
                    // Temporary inputs may alias the result or need cleanup
                    // before publishing it. CVs and literals are disjoint.
                    let direct =
                        !matches!(container, Operand::Tmp(_)) && !matches!(key, Operand::Tmp(_));
                    emit_operand_ptr(a, container, ARG0);
                    emit_operand_ptr(a, key, ARG1);
                    if direct {
                        a.slot_addr(ARG2, MJ_SLOTS, dst);
                    } else {
                        a.add_imm(ARG2, SP, OFF_SCRATCH_ZVAL as u16);
                    }
                    let helper = match op.code {
                        Opcode::ArrayKeyExists => {
                            query::dimension::<{ query::EXISTS }> as *const ()
                        }
                        Opcode::IssetIsEmptyDimObj if op.ext & 1 != 0 => {
                            query::dimension::<{ query::EMPTY }> as *const ()
                        }
                        Opcode::IssetIsEmptyDimObj => {
                            query::dimension::<{ query::ISSET }> as *const ()
                        }
                        _ => query::read(op.code == Opcode::FetchDimIs, is_list),
                    };
                    a.call_abs(CALL_TMP, helper as usize);
                    a.cbz(RET0, slow);
                    if is_list {
                        if let Operand::Tmp(t) = key {
                            emit_drop_slot_already_guarded(a, abi, MJ_SLOTS, t, lbl_stub_drop);
                            emit_store_undef(a, abi, MJ_SLOTS, t);
                        }
                    } else {
                        emit_consume_two_tmps(a, abi, container, key, lbl_stub_drop);
                    }
                    if op.code == Opcode::ArrayKeyExists
                        && super::builtins::key_branch(a, abi, ops, ip, op_labels, direct)
                    {
                        return Some(ip + 1);
                    }
                    if !direct {
                        a.load_scratch(MJ_SCR0, MJ_SCR1);
                        a.stp_slot(MJ_SCR0, MJ_SCR1, MJ_SLOTS, dst, MJ_SCR3);
                    }
                } else {
                    self.control.slow(a, ip);
                }
            }

            Opcode::Strlen => {
                if let Operand::Tmp(dst) = op.result
                    && let Operand::Cv(src) | Operand::Tmp(src) = op.op1
                {
                    let slow = make_slow(a, slow_sites, ip, ip + 1);
                    if src != dst {
                        emit_guard_scalar_slot(a, abi, MJ_SLOTS, dst, slow);
                    }
                    a.ldrb_slot(MJ_SCR0, MJ_SLOTS, src, MJ_SCR3);
                    a.cmp_w_imm(MJ_SCR0, abi.str_tag_limit as u16);
                    a.b_cond(Cond::Hs, slow);
                    a.ldr_slot_payload(MJ_SCR1, MJ_SLOTS, src, MJ_SCR3);
                    a.ldr_w(MJ_SCR2, MJ_SCR1, 16);
                    if let Operand::Tmp(t) = op.op1 {
                        a.str(MJ_SCR2, SP, OFF_SCRATCH_ZVAL);
                        emit_drop_slot_already_guarded(a, abi, MJ_SLOTS, t, lbl_stub_drop);
                        if t != dst {
                            emit_store_undef(a, abi, MJ_SLOTS, t);
                        }
                        a.ldr(MJ_SCR2, SP, OFF_SCRATCH_ZVAL);
                    }
                    a.mov_imm64(MJ_SCR0, abi.raw_long_tag_word);
                    a.stp_slot(MJ_SCR0, MJ_SCR2, MJ_SLOTS, dst, MJ_SCR3);
                } else {
                    self.control.slow(a, ip);
                }
            }

            Opcode::Concat => {
                if let Operand::Tmp(dst) = op.result
                    && is_readable_op(op.op1)
                    && is_readable_op(op.op2)
                {
                    let slow = make_slow(a, slow_sites, ip, ip + 1);
                    if op.op1 != op.result && op.op2 != op.result {
                        emit_guard_scalar_slot(a, abi, MJ_SLOTS, dst, slow);
                    }
                    if let Operand::Tmp(t) = op.op1 {
                        emit_guard_safe_overwrite_or_str(a, abi, MJ_SLOTS, t, slow);
                    }
                    if let Operand::Tmp(t) = op.op2 {
                        emit_guard_safe_overwrite_or_str(a, abi, MJ_SLOTS, t, slow);
                    }
                    a.store_constant_pair(SP, OFF_SCRATCH_ZVAL, abi.raw_undef);
                    emit_operand_ptr(a, op.op1, ARG0);
                    emit_operand_ptr(a, op.op2, ARG1);
                    a.add_imm(ARG2, SP, OFF_SCRATCH_ZVAL as u16);
                    a.call_abs(
                        CALL_TMP,
                        jit_concat_zvals::<false, false, false> as *const () as usize,
                    );
                    a.cbz(RET0, slow);
                    emit_consume_two_tmps(a, abi, op.op1, op.op2, lbl_stub_drop);
                    a.load_scratch(MJ_SCR0, MJ_SCR1);
                    a.stp_slot(MJ_SCR0, MJ_SCR1, MJ_SLOTS, dst, MJ_SCR3);
                } else {
                    self.control.slow(a, ip);
                }
            }

            _ => return None,
        }
        Some(ip + 1)
    }
}
