//! Set up the native activation and select the initial bytecode entry.

use super::{
    ARG0, ARG1, ARG2, ARG3, ARG4, ARG5, Assembler, BLOCKED_OBJ_FLAGS, CALL_TMP, ClassId, Cond,
    EmitMode, FE_ITER_STRIDE, FRAME_RAW_END, FramedReturn, FuncRef, Label, MJ_FI, MJ_SAVED_SP,
    MJ_SCR0, MJ_SCR1, MJ_SCR2, MJ_SLOTS, MJ_THIS, MJ_THIS_PROPS, MJ_TIMEOUT, MJ_VM,
    OFF_CALLED_SCOPE, OFF_FE_ITERS, OFF_FI_OR_DEPTH, OFF_FL_LINK, OFF_PARENT_MAT_PKT, OFF_SAVED_SP,
    OpArray, Opcode, RET0, SP, VM_STACK_ACTIVE_CLOSURE_OFFSET, ZvalAbi, align_frame_size, cflags,
    emit_materialize_packet, fetch_class, load_fi_or_depth, store_fi_or_depth, store_lits,
    store_out_ret, store_stack_header,
};
use crate::jit::abi::jit_frame_info;

pub(super) struct Entry<'a> {
    pub(super) func: &'a FuncRef,
    pub(super) oa: &'a OpArray,
    pub(super) scope_id: Option<ClassId>,
    pub(super) expected_this_ce: Option<ClassId>,
    pub(super) mode: EmitMode,
    pub(super) has_native_calls: bool,
    pub(super) cache_cursor: bool,
    pub(super) has_ir_loops: bool,
    pub(super) needs_header: bool,
    pub(super) needs_called_scope: bool,
}

impl Entry<'_> {
    pub(super) fn emit(self, a: &mut Assembler, op_labels: &[Label], lbl_dispatch_ip: Label) {
        let Self {
            func,
            oa,
            scope_id,
            expected_this_ce,
            mode,
            has_native_calls,
            cache_cursor,
            has_ir_loops,
            needs_header,
            needs_called_scope,
        } = self;
        let abi = ZvalAbi::get();
        // The stack allocator aligns each segment to its 256 KiB size.
        const SEGMENT_MASK: u64 = !(256 * 1024 - 1);

        a.emit_func_prologue(align_frame_size(FRAME_RAW_END));
        match mode {
            EmitMode::Framed => {
                // (vm, fi_and_start_ip, slots, this_obj, timeout, out_ret)
                a.mov(MJ_VM, ARG0);
                // Capture arguments before decoding the packed index. On x86-64
                // the scratch registers used below alias the slots and receiver.
                a.mov(MJ_SLOTS, ARG2);
                a.mov(MJ_THIS, ARG3);
                a.mov(MJ_TIMEOUT, ARG4);
                store_out_ret(a, ARG5);
                // The saved stack position is dead until the first child call.
                // Keep the resume IP there across any prologue helpers.
                let fi = MJ_FI.unwrap_or(MJ_SCR1);
                a.and_mask(fi, ARG1, u32::MAX as u64, MJ_SCR0);
                if MJ_FI.is_none() {
                    a.str(fi, SP, OFF_FI_OR_DEPTH);
                }
                let start = MJ_SAVED_SP.unwrap_or(MJ_SCR2);
                a.lsr_imm(start, ARG1, 32);
                if MJ_SAVED_SP.is_none() {
                    a.str(start, SP, OFF_SAVED_SP);
                }
                store_lits(a, oa.literals.as_ptr() as u64);
                if needs_header {
                    let heap = a.label();
                    let ready = a.label();
                    a.ldrb(
                        MJ_SCR0,
                        ARG5,
                        std::mem::offset_of!(FramedReturn, stack_backed) as u32,
                    );
                    a.cbz_w(MJ_SCR0, heap);
                    a.and_mask(RET0, MJ_SLOTS, SEGMENT_MASK, RET0);
                    a.b(ready);
                    a.bind(heap);
                    if has_native_calls {
                        // Code and the active segment belong to the same request.
                        a.mov_imm64(RET0, crate::kernel::stack::ensure_vm_stack_hdr() as u64);
                    } else {
                        // Do not initialize a segment just for a speculative getter.
                        a.mov_imm64(RET0, 0);
                    }
                    a.bind(ready);
                    store_stack_header(a, RET0);
                }
                if needs_called_scope
                    || oa.ops.iter().any(|op| {
                        op.code == Opcode::InstanceOf
                            && op.op2.is_unused()
                            && (op.ext & 0xff) == fetch_class::STATIC
                    })
                {
                    // An instance entry already carries the live called class.
                    // Static entries still need the frame's forwarded scope.
                    let ready = a.label();
                    if !func.is_closure() {
                        let lookup = a.label();
                        a.cbz(MJ_THIS, lookup);
                        a.ldr(RET0, MJ_THIS, abi.zobj_ce_off);
                        a.ldr_w(RET0, RET0, abi.ce_rc_id_off);
                        a.add_imm(RET0, RET0, 1);
                        a.b(ready);
                        a.bind(lookup);
                    }
                    a.mov(ARG0, MJ_VM);
                    load_fi_or_depth(a, ARG1);
                    a.mov_imm64(ARG2, 0);
                    a.call_abs(
                        CALL_TMP,
                        jit_frame_info::<{ crate::jit::abi::CALLED_SCOPE }> as *const () as usize,
                    );
                    a.bind(ready);
                    a.str(RET0, SP, OFF_CALLED_SCOPE);
                }
            }
            EmitMode::Frameless {
                meta_ptr,
                num_fe_iters,
                ..
            } => {
                // (vm, slots, this_obj, timeout, call_info, out_ret)
                a.mov(MJ_VM, ARG0);
                a.mov(MJ_SLOTS, ARG1);
                a.mov(MJ_THIS, ARG2);
                a.mov(MJ_TIMEOUT, ARG3);
                store_fi_or_depth(a, ARG4);
                store_out_ret(a, ARG5);
                store_lits(a, oa.literals.as_ptr() as u64);
                if needs_header {
                    // A zero-slot child at capacity starts one past the segment.
                    // The preceding byte is always inside it, even at sp == 0.
                    let inside = if oa.num_slots == 0 {
                        a.sub_imm(MJ_SCR1, MJ_SLOTS, 1);
                        MJ_SCR1
                    } else {
                        MJ_SLOTS
                    };
                    a.and_mask(MJ_SCR0, inside, SEGMENT_MASK, MJ_SCR0);
                    store_stack_header(a, MJ_SCR0);
                }
                if has_native_calls {
                    // These fields describe this activation, including the closure
                    // that entered it. Only prev and call_ip vary between children.
                    let zero = a.store_operand(MJ_SCR2, 0);
                    let closure = if func.is_closure() {
                        a.ldr(MJ_SCR1, MJ_SCR0, VM_STACK_ACTIVE_CLOSURE_OFFSET);
                        MJ_SCR1
                    } else {
                        zero
                    };
                    // Materialization always exits through the no-cleanup epilogue.
                    a.stp(closure, zero, SP, (OFF_FL_LINK + 32) as i32);
                    a.mov_imm64(MJ_SCR1, meta_ptr as u64);
                    a.add_imm(MJ_SCR2, SP, OFF_PARENT_MAT_PKT as u16);
                    a.stp(MJ_SCR1, MJ_SCR2, SP, (OFF_FL_LINK + 8) as i32);
                    emit_materialize_packet(a, num_fe_iters);
                }
                // Zero active on-stack `JitFeIter` slots (`arr_ptr = 0, pos = 0, packed_ptr = 0, packed_len = 0`).
                if num_fe_iters > 0 {
                    let zero = a.store_operand(MJ_SCR0, 0);
                    for k in 0..num_fe_iters {
                        let off = (OFF_FE_ITERS + (k as u32) * FE_ITER_STRIDE) as i32;
                        a.stp(zero, zero, SP, off);
                        a.stp(zero, zero, SP, off + 16);
                    }
                }
            }
        }

        // Inlined getters guard and load their own receiver's storage. Only
        // direct property operations and paths need the caller's table.
        if (scope_id.is_some() || expected_this_ce.is_some())
            && oa.ops.iter().any(|op| {
                op.op1.is_unused()
                    && matches!(
                        op.code,
                        Opcode::FetchObjR
                            | Opcode::FetchObjIs
                            | Opcode::AssignObj
                            | Opcode::AssignObjOp
                            | Opcode::PreIncObj
                            | Opcode::PostIncObj
                            | Opcode::PreDecObj
                            | Opcode::PostDecObj
                            | Opcode::IssetIsEmptyPropObj
                            | Opcode::PathBegin
                    )
            })
        {
            let lbl_no_this_props = a.label();
            a.mov_imm64(MJ_THIS_PROPS, 0);
            a.cbz(MJ_THIS, lbl_no_this_props);
            a.ldr(MJ_SCR0, MJ_THIS, abi.zobj_ce_off);
            if let Some(sid) = scope_id {
                let scope_has_internal =
                    crate::class::query_class_by_id(sid, |ce| ce.has_internal_property_handlers)
                        .unwrap_or(true);
                if !scope_has_internal {
                    // A setter-only backing slot permits direct reads but not
                    // writes. An override that adds a getter invalidates those
                    // reads just as it would for a plain parent property.
                    let safe_subclass_ce = expected_this_ce.filter(|&eid| {
                        eid != sid
                            && crate::class::query_class_by_id(sid, |parent_ce| {
                                crate::class::query_class_by_id(eid, |child_ce| {
                                    !child_ce.has_internal_property_handlers
                                        && parent_ce.slots.iter().all(|p| {
                                            p.hooks[0].is_some()
                                                || p.is_virtual()
                                                || child_ce.slots.get(p.slot as usize).is_some_and(
                                                    |cp| {
                                                        cp.name == p.name
                                                            && cp.hooks[0].is_none()
                                                            && (p.hooks[1].is_some()
                                                                || cp.hooks[1].is_none())
                                                            && !cp.is_virtual()
                                                    },
                                                )
                                        })
                                })
                                .unwrap_or(false)
                            })
                            .unwrap_or(false)
                    });
                    let lbl_ce_ok = a.label();
                    a.ldr_w(MJ_SCR2, MJ_SCR0, abi.ce_rc_id_off);
                    a.cmp_u32(MJ_SCR2, sid, MJ_SCR1);
                    a.b_cond(Cond::Eq, lbl_ce_ok);
                    if let Some(sub_id) = safe_subclass_ce {
                        a.cmp_u32(MJ_SCR2, sub_id, MJ_SCR1);
                        a.b_cond(Cond::Eq, lbl_ce_ok);
                    }
                    a.ldr_w(MJ_SCR0, MJ_SCR0, abi.ce_rc_flags_off);
                    a.mov_imm64(MJ_SCR1, cflags::NONPLAIN_PROPS as u64);
                    a.tst_w(MJ_SCR0, MJ_SCR1);
                    a.b_cond(Cond::Ne, lbl_no_this_props);
                    a.bind(lbl_ce_ok);
                } else {
                    a.ldr_w(MJ_SCR0, MJ_SCR0, abi.ce_rc_flags_off);
                    a.mov_imm64(MJ_SCR1, cflags::NONPLAIN_PROPS as u64);
                    a.tst_w(MJ_SCR0, MJ_SCR1);
                    a.b_cond(Cond::Ne, lbl_no_this_props);
                }
            } else if let Some(ce_id) = expected_this_ce {
                a.ldr_w(MJ_SCR0, MJ_SCR0, abi.ce_rc_id_off);
                a.cmp_u32(MJ_SCR0, ce_id, MJ_SCR1);
                a.b_cond(Cond::Ne, lbl_no_this_props);
            }
            a.ldr_w(MJ_SCR0, MJ_THIS, abi.zobj_flags_off);
            a.mov_imm64(MJ_SCR1, BLOCKED_OBJ_FLAGS as u64);
            a.tst_w(MJ_SCR0, MJ_SCR1);
            a.b_cond(Cond::Ne, lbl_no_this_props);
            a.ldr_w(MJ_SCR0, MJ_THIS, abi.zobj_props_borrow_off);
            a.cbnz_w(MJ_SCR0, lbl_no_this_props);
            a.ldr_w(MJ_SCR0, MJ_THIS, abi.zobj_props_len_off);
            a.cbz_w(MJ_SCR0, lbl_no_this_props);
            a.add_imm(MJ_THIS_PROPS, MJ_THIS, abi.zobj_props_tail_off as u16);
            a.bind(lbl_no_this_props);
        } else {
            a.mov_imm64(MJ_THIS_PROPS, 0);
        }

        // A fully supplied positional prefix frequently resumes after RECV.
        // Match the actual IP before bypassing the indirect dispatch table.
        // Holes, missing defaults and other resume points keep their own IP.
        if !mode.is_frameless() {
            if has_ir_loops {
                let zero = a.store_operand(MJ_SCR0, 0);
                a.str(zero, SP, super::ir_loop::MISSED_HEADER);
            }
            if cache_cursor {
                super::foreach::invalidate_cursor(a);
            }
            if let Some(start) = MJ_SAVED_SP {
                a.mov(RET0, start);
            } else {
                a.ldr(RET0, SP, OFF_SAVED_SP);
            }
            let prepared = func.positional_entry(u32::MAX) as usize;
            if (1..4096).contains(&prepared) && prepared < op_labels.len() {
                a.cmp_imm(RET0, prepared as u16);
                a.b_cond(Cond::Eq, op_labels[prepared]);
            }
            a.cbnz(RET0, lbl_dispatch_ip);
        }
    }
}
