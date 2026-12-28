//! Property reads, existence checks and plain object clones.

use super::properties::{
    emit_cached_property_read, emit_property_comparison, resolve_static_prop_cell,
};
use super::property_dim::emit_property_offset;
use super::{
    ARG0, ARG1, ARG2, ARG3, ARG4, Assembler, BLOCKED_OBJ_FLAGS, CALL_TMP, Cond, EmitMode, MJ_SCR0,
    MJ_SCR1, MJ_SCR3, MJ_SCR5, MJ_SLOTS, MJ_THIS, MJ_THIS_PROPS, MJ_VM, OFF_CV_PROPS,
    OFF_SCRATCH_ZVAL, Opcode, Operand, PinnedTables, RET0, RET1, Reads, SP, SlowSite, Zval,
    ZvalAbi, bind_fused_interior, emit_clone_defined_prop_to_slot, emit_drop_slot_already_guarded,
    emit_guard_scalar_slot, emit_overwrite_slot_and_drop, emit_resolve_cv_obj_props,
    emit_store_bool_const, emit_store_undef, make_dtor_exit, make_slow, property_dim,
    resolve_this_prop_slot,
};
use crate::jit::abi::{
    jit_clone_plain_obj, jit_clone_this_obj, jit_fetch_obj_r_poly, jit_fetch_static_prop_r,
};

impl Reads<'_, '_> {
    pub(super) fn property(
        &self,
        a: &mut Assembler,
        ip: usize,
        slow_sites: &mut Vec<SlowSite>,
        pinned_tables: &mut PinnedTables,
        cold_sites: &mut Vec<u32>,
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
        let expected_this_ce = self.expected_this_ce;
        let lbl_stub_clone = self.control.clone_slot;
        match op.code {
            Opcode::FetchObjR | Opcode::FetchObjIs
                if op.ext != 0
                    || (op.code == Opcode::FetchObjR
                        && matches!(op.op1, Operand::Tmp(_))
                        && matches!(op.op2, Operand::Const(_))) =>
            {
                if op.code == Opcode::FetchObjR {
                    emit_property_comparison(a, abi, oa, scope_id, ip, op_labels);
                }
                if let Operand::Tmp(dst) = op.result
                    && op.op1.is_unused()
                    && let Some(prop_slot) = resolve_this_prop_slot(
                        oa,
                        scope_id,
                        expected_this_ce,
                        op.ext,
                        op.op2,
                        literals,
                    )
                {
                    let slow = make_slow(a, slow_sites, ip, ip + 1);
                    a.cbz(MJ_THIS_PROPS, slow);
                    emit_guard_scalar_slot(a, abi, MJ_SLOTS, dst, slow);
                    a.ldr_w(MJ_SCR0, MJ_THIS, abi.zobj_flags_off);
                    a.mov_imm64(MJ_SCR1, BLOCKED_OBJ_FLAGS as u64);
                    a.tst_w(MJ_SCR0, MJ_SCR1);
                    a.b_cond(Cond::Ne, slow);
                    emit_property_offset(
                        a,
                        abi,
                        oa,
                        ip,
                        (MJ_THIS_PROPS, prop_slot as u32),
                        scope_id,
                        op_labels,
                    );
                    property_dim::emit(a, abi, oa, scope_id, ip, prop_slot, op_labels);
                    a.ldp_slot(RET0, RET1, MJ_THIS_PROPS, prop_slot as u32, MJ_SCR3);
                    emit_clone_defined_prop_to_slot(
                        a,
                        abi,
                        dst,
                        slow,
                        lbl_stub_clone,
                        Some(prop_slot),
                    );
                } else if let Operand::Tmp(dst) = op.result
                    && let Operand::Cv(obj_idx) | Operand::Tmp(obj_idx) = op.op1
                    && let Operand::Const(ci) = op.op2
                    && let Some(Zval::Str(name)) = literals.get(ci as usize)
                    && (op.code == Opcode::FetchObjR
                        || oa
                            .property_cache
                            .recent_for_scope(op.ext, scope_id)
                            .is_some())
                {
                    let temporary = matches!(op.op1, Operand::Tmp(_));
                    let slow = make_slow(a, slow_sites, ip, ip + 1);
                    if !temporary || obj_idx != dst {
                        emit_guard_scalar_slot(a, abi, MJ_SLOTS, dst, slow);
                    }
                    let cached = oa.property_cache.recent_for_scope(op.ext, scope_id);
                    let poly = op.code == Opcode::FetchObjR;
                    let miss = if poly { a.label() } else { slow };
                    let done = a.label();
                    if let Some((cached_ce, prop_slot)) = cached {
                        // Only fixed receivers have a VM property cache site.
                        debug_assert!(!temporary);
                        emit_resolve_cv_obj_props(a, abi, obj_idx, cached_ce, miss);
                        a.ldr(MJ_SCR5, SP, OFF_CV_PROPS);
                        emit_property_offset(
                            a,
                            abi,
                            oa,
                            ip,
                            (MJ_SCR5, prop_slot as u32),
                            scope_id,
                            op_labels,
                        );
                        a.ldp_slot(RET0, RET1, MJ_SCR5, prop_slot as u32, MJ_SCR3);
                        emit_clone_defined_prop_to_slot(a, abi, dst, slow, lbl_stub_clone, None);
                        if poly {
                            a.b(done);
                        }
                    } else if !temporary {
                        cold_sites.push(ip as u32);
                    }
                    if poly {
                        a.bind(miss);
                        let site = pinned_tables.pin(crate::jit::abi::PropertyReadSite {
                            name: name.clone(),
                            scope: scope_id,
                            cache_site: op.ext,
                            entries: std::array::from_fn(|_| std::cell::Cell::new([usize::MAX, 0])),
                        });
                        let loaded = a.label();
                        // Cold frameless sites still sample reads to trigger
                        // recompilation with a fixed receiver guard.
                        if temporary || cached.is_some() || !mode.is_frameless() {
                            emit_cached_property_read(a, abi, obj_idx, temporary, site, loaded);
                        }
                        a.mov(ARG0, MJ_VM);
                        a.slot_addr(ARG1, MJ_SLOTS, obj_idx);
                        a.mov_imm64(ARG2, site as u64);
                        a.add_imm(ARG3, SP, OFF_SCRATCH_ZVAL as u16);
                        let helper = if let EmitMode::Frameless { meta_ptr, .. } = mode
                            && !temporary
                            && cached.is_none()
                        {
                            a.mov_imm64(ARG4, meta_ptr as u64);
                            crate::jit::abi::jit_fetch_obj_r_cold as *const ()
                        } else {
                            a.mov_imm64(ARG4, std::ptr::from_ref(&oa.property_cache) as u64);
                            jit_fetch_obj_r_poly as *const ()
                        };
                        a.call_abs(CALL_TMP, helper as usize);
                        a.cbz(RET0, slow);
                        a.bind(loaded);
                        if temporary {
                            emit_drop_slot_already_guarded(
                                a,
                                abi,
                                MJ_SLOTS,
                                obj_idx,
                                lbl_stub_drop,
                            );
                            if obj_idx != dst {
                                emit_store_undef(a, abi, MJ_SLOTS, obj_idx);
                            }
                        }
                        a.load_scratch(MJ_SCR0, MJ_SCR1);
                        a.stp_slot(MJ_SCR0, MJ_SCR1, MJ_SLOTS, dst, MJ_SCR3);
                    }
                    a.bind(done);
                } else {
                    if oa
                        .property_cache
                        .recent_for_scope(op.ext, scope_id)
                        .is_none()
                    {
                        cold_sites.push(ip as u32);
                    }
                    self.control.slow(a, ip);
                }
            }

            Opcode::FetchStaticPropR | Opcode::FetchStaticPropIs => {
                if let Operand::Tmp(dst) = op.result
                    && let Some(cell_ptr) = resolve_static_prop_cell(vm, scope_id, op, literals)
                {
                    let slow = make_slow(a, slow_sites, ip, ip + 1);
                    emit_guard_scalar_slot(a, abi, MJ_SLOTS, dst, slow);
                    a.store_constant_pair(SP, OFF_SCRATCH_ZVAL, abi.raw_undef);
                    a.mov_imm64(ARG0, cell_ptr as u64);
                    a.add_imm(ARG1, SP, OFF_SCRATCH_ZVAL as u16);
                    a.call_abs(CALL_TMP, jit_fetch_static_prop_r as *const () as usize);
                    a.cbz(RET0, slow);
                    a.load_scratch(MJ_SCR0, MJ_SCR1);
                    a.stp_slot(MJ_SCR0, MJ_SCR1, MJ_SLOTS, dst, MJ_SCR3);
                } else {
                    self.control.slow(a, ip);
                }
            }

            // Plain clones can consume a temporary receiver after the copy succeeds.
            Opcode::Clone
                if let Operand::Tmp(dst) = op.result
                    && (op.op1.is_unused()
                        || matches!(op.op1, Operand::Cv(_) | Operand::Tmp(_))) =>
            {
                let slow = make_slow(a, slow_sites, ip, ip + 1);
                if op.op1 != op.result {
                    emit_guard_scalar_slot(a, abi, MJ_SLOTS, dst, slow);
                }
                if op.op1.is_unused() {
                    a.cbz(MJ_THIS, slow);
                    a.mov(ARG0, MJ_THIS);
                    a.slot_addr(ARG1, MJ_SLOTS, dst);
                    a.call_abs(CALL_TMP, jit_clone_this_obj as *const () as usize);
                    a.cbz(RET0, slow);
                } else if let Operand::Cv(src) = op.op1 {
                    a.slot_addr(ARG0, MJ_SLOTS, src);
                    a.slot_addr(ARG1, MJ_SLOTS, dst);
                    a.call_abs(CALL_TMP, jit_clone_plain_obj as *const () as usize);
                    a.cbz(RET0, slow);
                } else if let Operand::Tmp(src) = op.op1 {
                    if src == dst {
                        a.slot_addr(ARG0, MJ_SLOTS, src);
                        a.add_imm(ARG1, SP, OFF_SCRATCH_ZVAL as u16);
                        a.call_abs(CALL_TMP, jit_clone_plain_obj as *const () as usize);
                        a.cbz(RET0, slow);
                        let dtor_exit = make_dtor_exit(a, slow_sites, ip + 1);
                        a.load_scratch(RET0, RET1);
                        emit_overwrite_slot_and_drop(
                            a,
                            abi,
                            MJ_SLOTS,
                            dst,
                            lbl_stub_drop,
                            dtor_exit,
                        );
                    } else {
                        a.slot_addr(ARG0, MJ_SLOTS, src);
                        a.slot_addr(ARG1, MJ_SLOTS, dst);
                        a.call_abs(CALL_TMP, jit_clone_plain_obj as *const () as usize);
                        a.cbz(RET0, slow);
                        let dtor_exit = make_dtor_exit(a, slow_sites, ip + 1);
                        a.ldp_slot(ARG0, ARG1, MJ_SLOTS, src, MJ_SCR3);
                        emit_store_undef(a, abi, MJ_SLOTS, src);
                        a.bl(lbl_stub_drop);
                        a.cbnz(RET0, dtor_exit);
                    }
                }
            }

            Opcode::IssetIsEmptyPropObj if op.op1.is_unused() => {
                if let Operand::Tmp(dst) = op.result
                    && let Some(prop_slot) = resolve_this_prop_slot(
                        oa,
                        scope_id,
                        expected_this_ce,
                        op.jmp,
                        op.op2,
                        literals,
                    )
                {
                    let is_empty = op.ext != 0;
                    let fuse_branch = ops.get(ip + 1).is_some_and(|b| {
                        matches!(b.code, Opcode::JmpZ | Opcode::JmpNz)
                            && b.op1 == op.result
                            && (b.jmp as usize) < ops.len()
                            && (b.jmp as usize) > ip + 1
                    });
                    let slow = make_slow(a, slow_sites, ip, ip + 1);
                    a.cbz(MJ_THIS_PROPS, slow);
                    if !fuse_branch {
                        emit_guard_scalar_slot(a, abi, MJ_SLOTS, dst, slow);
                    }
                    a.ldr_w(MJ_SCR0, MJ_THIS, abi.zobj_flags_off);
                    a.mov_imm64(MJ_SCR1, BLOCKED_OBJ_FLAGS as u64);
                    a.tst_w(MJ_SCR0, MJ_SCR1);
                    a.b_cond(Cond::Ne, slow);
                    a.ldrb_slot(MJ_SCR0, MJ_THIS_PROPS, prop_slot as u32, MJ_SCR3);
                    a.cmp_w_imm(MJ_SCR0, abi.tag_ref as u16);
                    a.b_cond(Cond::Eq, slow);
                    let lbl_res_true = a.label();
                    let lbl_res_false = a.label();
                    if !is_empty {
                        // `isset($this->prop)`: true iff `tag != Undef && tag != Null`.
                        a.cmp_w_imm(MJ_SCR0, abi.tag_undef as u16);
                        a.b_cond(Cond::Eq, lbl_res_false);
                        a.cmp_w_imm(MJ_SCR0, abi.tag_null as u16);
                        a.b_cond(Cond::Eq, lbl_res_false);
                        a.b(lbl_res_true);
                    } else {
                        // `empty($this->prop)`: true for Undef/Null, else slow for complex truthiness.
                        a.cmp_w_imm(MJ_SCR0, abi.tag_undef as u16);
                        a.b_cond(Cond::Eq, lbl_res_true);
                        a.cmp_w_imm(MJ_SCR0, abi.tag_null as u16);
                        a.b_cond(Cond::Eq, lbl_res_true);
                        a.b(slow);
                    }
                    if fuse_branch {
                        let branch = &ops[ip + 1];
                        let target = branch.jmp as usize;
                        let lbl_done = a.label();
                        a.bind(lbl_res_true);
                        if branch.code == Opcode::JmpNz {
                            a.b(op_labels[target]);
                        } else {
                            a.b(lbl_done);
                        }
                        a.bind(lbl_res_false);
                        if branch.code == Opcode::JmpZ {
                            a.b(op_labels[target]);
                        }
                        a.bind(lbl_done);
                        bind_fused_interior(a, mode, slow_sites, op_labels, ip + 1..ip + 2);
                        return Some(ip + 2);
                    } else {
                        let lbl_done = a.label();
                        a.bind(lbl_res_true);
                        emit_store_bool_const(a, abi, MJ_SLOTS, dst, true);
                        a.b(lbl_done);
                        a.bind(lbl_res_false);
                        emit_store_bool_const(a, abi, MJ_SLOTS, dst, false);
                        a.bind(lbl_done);
                    }
                } else {
                    self.control.slow(a, ip);
                }
            }

            _ => return None,
        }
        Some(ip + 1)
    }
}
