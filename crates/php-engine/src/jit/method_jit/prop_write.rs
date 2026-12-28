//! Property writes, including compound updates and nested property receivers.

use super::{
    ARG0, ARG1, ARG2, ARG3, ARG4, ARG5, Assembler, CALL_TMP, ClassId, Cond, FuncRef,
    INTEGER_PROPERTY_UPDATE, InMask, MJ_SCR0, MJ_SCR1, MJ_SCR2, MJ_SCR3, MJ_SCR4, MJ_SCR5,
    MJ_SLOTS, MJ_THIS, MJ_THIS_PROPS, MJ_VM, OFF_CV_OBJ, OFF_CV_PROPS, OFF_SCRATCH_ZVAL, Opcode,
    Operand, PinnedTables, RET0, RET1, SP, ScalarOps, SlowSite, Vm, Zval, ZvalAbi,
    bind_fused_interior, concat_property_slot, declared_write, emit_drop_slot_already_guarded,
    emit_guard_obj_slot_writable, emit_guard_prop_write_type, emit_guard_scalar_slot,
    emit_load_long_or_slow, emit_op_slow, emit_operand_ptr, emit_overwrite_slot_and_drop,
    emit_quiet_release, emit_read_owned_value, emit_resolve_cv_obj_props, emit_store_undef,
    is_readable_op, jit_assign_obj_poly, jit_assign_static_prop, make_dtor_exit, make_slow, mask,
    path_base, properties, property_write_type_guard, resolve_static_prop_write,
    resolve_this_prop_write,
};

pub(super) struct Writes<'a, 'vm> {
    pub(super) control: &'a ScalarOps<'a>,
    pub(super) vm: &'a Vm<'vm>,
    pub(super) func: &'a FuncRef,
    pub(super) scope_id: Option<ClassId>,
    pub(super) expected_this_ce: Option<ClassId>,
}

impl Writes<'_, '_> {
    /// Return the first unconsumed instruction. An unrecognized shape emits
    /// nothing so the caller can still choose a framed handler.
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
        let func = self.func;
        let scope_id = self.scope_id;
        let expected_this_ce = self.expected_this_ce;
        let op_labels = self.control.labels;
        let jump_targets = self.control.targets;
        let mode = self.control.mode;
        match op.code {
            Opcode::AssignStaticProp
                if op.result.is_unused()
                    && ip + 1 < ops.len()
                    && ops[ip + 1].code == Opcode::OpData
                    && !jump_targets[ip + 1]
                    && is_readable_op(ops[ip + 1].op1) =>
            {
                if let Some((cell_ptr, rhs_tag_mask, target_ce)) =
                    resolve_static_prop_write(vm, scope_id, abi, op, literals)
                {
                    let rhs_op = ops[ip + 1].op1;
                    let slow = make_slow(a, slow_sites, ip, ip + 2);
                    emit_guard_prop_write_type(
                        a,
                        abi,
                        literals,
                        rhs_op,
                        (rhs_tag_mask, target_ce),
                        slow,
                        pinned_tables,
                    );
                    a.mov_imm64(ARG0, cell_ptr as u64);
                    emit_operand_ptr(a, rhs_op, ARG1);
                    a.mov_imm64(ARG2, u64::from(matches!(rhs_op, Operand::Tmp(_))));
                    a.call_abs(CALL_TMP, jit_assign_static_prop as *const () as usize);
                    a.cbz(RET0, slow);
                    let next_ip = ip + 2;
                    if next_ip < ops.len() {
                        a.b(op_labels[next_ip]);
                    }
                    a.bind(op_labels[ip + 1]);
                    if !mode.is_frameless() {
                        emit_op_slow(
                            a,
                            mode,
                            ip + 1,
                            next_ip,
                            op_labels,
                            self.control.dispatch,
                            self.control.exit_interp,
                            self.control.exit_frame_done,
                        );
                    }
                    Some(next_ip)
                } else {
                    self.control.slow(a, ip);
                    Some(ip + 1)
                }
            }

            // A nested write can start at either a local or the method receiver.
            Opcode::PathBegin
                if matches!(
                    (op.ext, op.op1),
                    (path_base::VAR, Operand::Cv(_)) | (path_base::THIS, Operand::Unused)
                ) && ip + 3 < ops.len()
                    && !jump_targets[ip + 1]
                    && !jump_targets[ip + 2]
                    && !jump_targets[ip + 3]
                    && ops[ip + 1].code == Opcode::PathObj
                    && matches!(ops[ip + 1].op2, Operand::Const(_))
                    && ops[ip + 2].code == Opcode::AssignObj
                    && ops[ip + 2].ext == 0
                    && ops[ip + 2].op1 == Operand::Path
                    && matches!(ops[ip + 2].op2, Operand::Const(_))
                    && ops[ip + 2].result.is_unused()
                    && ops[ip + 3].code == Opcode::OpData
                    && is_readable_op(ops[ip + 3].op1) =>
            {
                let slow = make_slow(a, slow_sites, ip, ip + 4);
                let val_op = ops[ip + 3].op1;
                if let Operand::Cv(obj_cv) = op.op1 {
                    a.ldrb_slot(MJ_SCR0, MJ_SLOTS, obj_cv, MJ_SCR3);
                    a.cmp_w_imm(MJ_SCR0, abi.tag_obj as u16);
                    a.b_cond(Cond::Ne, slow);
                    a.ldr_slot_payload(ARG1, MJ_SLOTS, obj_cv, MJ_SCR3);
                    a.add_imm(ARG1, ARG1, abi.zobj_rc_delta as u16);
                } else {
                    a.cbz(MJ_THIS, slow);
                    a.mov(ARG1, MJ_THIS);
                }
                declared_write::emit_nested(
                    a,
                    pinned_tables,
                    scope_id,
                    literals,
                    [ops[ip + 1].op2, ops[ip + 2].op2, val_op],
                );
                a.cbz(RET0, slow);
                if let Operand::Tmp(t) = val_op {
                    emit_drop_slot_already_guarded(a, abi, MJ_SLOTS, t, self.control.drop_slot);
                    emit_store_undef(a, abi, MJ_SLOTS, t);
                }
                bind_fused_interior(a, mode, slow_sites, op_labels, ip + 1..ip + 4);
                Some(ip + 4)
            }

            Opcode::AssignObj
                if ip + 1 < ops.len()
                    && op.ext == 0
                    && (op.jmp != 0
                        || (op.op1.is_unused() && matches!(op.result, Operand::Tmp(_)))) =>
            {
                let site = op.jmp & !INTEGER_PROPERTY_UPDATE;
                let rhs_op = ops[ip + 1].op1;
                // A set hook's write to its own backed property bypasses the
                // hook. A subclass must inherit the same property metadata.
                let backing_write = matches!((&func.hook, op.op2),
                    (Some((name, true)), Operand::Const(ci))
                        if matches!(literals.get(ci as usize), Some(Zval::Str(prop)) if name == prop)
                            && scope_id.is_some() && scope_id == func.scope);
                if op.op1.is_unused()
                    && is_readable_op(rhs_op)
                    && let Some((prop_slot, rhs_tag_mask, target_class)) = resolve_this_prop_write(
                        vm,
                        oa,
                        abi,
                        scope_id,
                        expected_this_ce,
                        site,
                        op.op2,
                        literals,
                        backing_write,
                    )
                {
                    let slow = make_slow(a, slow_sites, ip, ip + 2);
                    let dtor_exit = make_dtor_exit(a, slow_sites, ip + 2);
                    a.cbz(MJ_THIS_PROPS, slow);
                    if backing_write {
                        properties::guard_backing_write(
                            a,
                            abi,
                            scope_id.unwrap(),
                            expected_this_ce,
                            prop_slot,
                            slow,
                        );
                    }
                    if let Operand::Tmp(dst) = op.result {
                        // Reading a TMP transfers its owner and clears the slot.
                        // A reused result therefore has no other owner to retire.
                        if op.result != rhs_op {
                            emit_guard_scalar_slot(a, abi, MJ_SLOTS, dst, slow);
                        }
                        emit_quiet_release::<false>(a, abi, MJ_THIS_PROPS, prop_slot as u32, slow);
                    }
                    emit_guard_obj_slot_writable(a, abi, MJ_THIS, prop_slot, slow);
                    emit_guard_prop_write_type(
                        a,
                        abi,
                        literals,
                        rhs_op,
                        (rhs_tag_mask, target_class),
                        slow,
                        pinned_tables,
                    );
                    a.ldrb_slot(MJ_SCR0, MJ_THIS_PROPS, prop_slot as u32, MJ_SCR3);
                    a.cmp_w_imm(MJ_SCR0, abi.tag_ref as u16);
                    a.b_cond(Cond::Eq, slow);
                    emit_read_owned_value(
                        a,
                        abi,
                        literals,
                        rhs_op,
                        RET0,
                        RET1,
                        self.control.clone_slot,
                    );
                    if let Operand::Tmp(dst) = op.result {
                        a.stp_slot(RET0, RET1, MJ_SLOTS, dst, MJ_SCR3);
                        // The result and the property each own one copy.
                        let ready = a.label();
                        a.uxtb(MJ_SCR3, RET0);
                        a.branch_tag(MJ_SCR3, abi.scalar_tag_mask, MJ_SCR4, InMask(ready));
                        a.bl(self.control.clone_slot);
                        a.bind(ready);
                    }
                    emit_overwrite_slot_and_drop(
                        a,
                        abi,
                        MJ_THIS_PROPS,
                        prop_slot as u32,
                        self.control.drop_slot,
                        dtor_exit,
                    );
                    a.bind(op_labels[ip + 1]);
                    Some(ip + 2)
                } else if let Operand::Cv(obj_cv) = op.op1
                    && op.result.is_unused()
                    && let Some((cached_ce, prop_slot, accepted)) =
                        oa.property_cache.recent_write_for_scope(site, scope_id)
                    && is_readable_op(rhs_op)
                    && let Some((rhs_tag_mask, target_class)) =
                        property_write_type_guard(abi, accepted, None)
                {
                    let slow = make_slow(a, slow_sites, ip, ip + 2);
                    let dtor_exit = make_dtor_exit(a, slow_sites, ip + 2);
                    let poly_fallback = if op.result.is_unused()
                        && let Operand::Const(name_ci) = op.op2
                        && let Some(Zval::Str(_)) = literals.get(name_ci as usize)
                    {
                        Some(a.label())
                    } else {
                        None
                    };
                    let lbl_miss = poly_fallback.unwrap_or(slow);
                    emit_resolve_cv_obj_props(a, abi, obj_cv, cached_ce, lbl_miss);
                    a.ldr(MJ_SCR5, SP, OFF_CV_OBJ);
                    emit_guard_obj_slot_writable(a, abi, MJ_SCR5, prop_slot, slow);
                    emit_guard_prop_write_type(
                        a,
                        abi,
                        literals,
                        rhs_op,
                        (rhs_tag_mask, target_class),
                        slow,
                        pinned_tables,
                    );
                    a.ldr(MJ_SCR5, SP, OFF_CV_PROPS);
                    a.ldrb_slot(MJ_SCR0, MJ_SCR5, prop_slot as u32, MJ_SCR3);
                    a.cmp_w_imm(MJ_SCR0, abi.tag_ref as u16);
                    a.b_cond(Cond::Eq, slow);
                    emit_read_owned_value(
                        a,
                        abi,
                        literals,
                        rhs_op,
                        RET0,
                        RET1,
                        self.control.clone_slot,
                    );
                    a.ldr(MJ_SCR5, SP, OFF_CV_PROPS);
                    emit_overwrite_slot_and_drop(
                        a,
                        abi,
                        MJ_SCR5,
                        prop_slot as u32,
                        self.control.drop_slot,
                        dtor_exit,
                    );
                    if let Some(lbl_poly) = poly_fallback {
                        let lbl_done = a.label();
                        a.b(lbl_done);
                        a.bind(lbl_poly);
                        declared_write::emit_inherited(
                            a,
                            pinned_tables,
                            scope_id,
                            literals,
                            op,
                            rhs_op,
                            lbl_done,
                        );
                        let Operand::Const(name_ci) = op.op2 else {
                            unreachable!()
                        };
                        let Zval::Str(prop_name) = &literals[name_ci as usize] else {
                            unreachable!()
                        };
                        let name_ptr = prop_name as *const crate::zval::ZStr as usize;
                        let flags = u64::from(matches!(rhs_op, Operand::Tmp(_)))
                            | (u64::from(mode.is_frameless()) << 1);
                        let scope_plus_1 = scope_id.map_or(0u64, |id| id as u64 + 1);
                        a.mov(ARG0, MJ_VM);
                        emit_operand_ptr(a, op.op1, ARG1);
                        a.mov_imm64(ARG2, name_ptr as u64);
                        a.mov_imm64(ARG3, scope_plus_1);
                        emit_operand_ptr(a, rhs_op, ARG4);
                        a.mov_imm64(ARG5, flags);
                        a.call_abs(CALL_TMP, jit_assign_obj_poly as *const () as usize);
                        a.cbz(RET0, slow);
                        a.cmp_imm(RET0, 2);
                        a.b_cond(Cond::Eq, dtor_exit);
                        a.bind(lbl_done);
                    }
                    a.bind(op_labels[ip + 1]);
                    Some(ip + 2)
                } else if matches!(op.op1, Operand::Cv(_) | Operand::Tmp(_))
                    && op.result.is_unused()
                    && is_readable_op(rhs_op)
                    && let Operand::Const(name_ci) = op.op2
                    && let Some(Zval::Str(prop_name)) = literals.get(name_ci as usize)
                {
                    // A temporary receiver can come from a chained write.
                    let slow = make_slow(a, slow_sites, ip, ip + 2);
                    let dtor_exit = make_dtor_exit(a, slow_sites, ip + 2);
                    // The immutable literal pool outlives the generated code.
                    let name_ptr = prop_name as *const crate::zval::ZStr as usize;
                    let flags = u64::from(matches!(rhs_op, Operand::Tmp(_)))
                        | (u64::from(mode.is_frameless()) << 1);
                    let scope_plus_1 = scope_id.map_or(0u64, |id| id as u64 + 1);
                    a.mov(ARG0, MJ_VM);
                    emit_operand_ptr(a, op.op1, ARG1);
                    a.mov_imm64(ARG2, name_ptr as u64);
                    a.mov_imm64(ARG3, scope_plus_1);
                    emit_operand_ptr(a, rhs_op, ARG4);
                    a.mov_imm64(ARG5, flags);
                    a.call_abs(CALL_TMP, jit_assign_obj_poly as *const () as usize);
                    a.cbz(RET0, slow);
                    if let Operand::Tmp(obj_t) = op.op1 {
                        a.str(RET0, SP, OFF_SCRATCH_ZVAL);
                        emit_drop_slot_already_guarded(
                            a,
                            abi,
                            MJ_SLOTS,
                            obj_t,
                            self.control.drop_slot,
                        );
                        emit_store_undef(a, abi, MJ_SLOTS, obj_t);
                        a.ldr(RET0, SP, OFF_SCRATCH_ZVAL);
                    }
                    a.cmp_imm(RET0, 2);
                    a.b_cond(Cond::Eq, dtor_exit);
                    a.bind(op_labels[ip + 1]);
                    Some(ip + 2)
                } else {
                    if oa
                        .property_cache
                        .recent_write_for_scope(site, scope_id)
                        .is_none()
                    {
                        cold_sites.push(ip as u32);
                    }
                    let slow = make_slow(a, slow_sites, ip, ip + 2);
                    a.b(slow);
                    a.bind(op_labels[ip + 1]);
                    Some(ip + 2)
                }
            }

            Opcode::AssignObjOp
                if op.ext == Opcode::Concat as u32
                    && op.op1.is_unused()
                    && op.result.is_unused()
                    && let Some(data) = ops.get(ip + 1)
                    && data.code == Opcode::OpData
                    && matches!(data.op1, Operand::Const(_) | Operand::Cv(_))
                    && let Some(scope) = scope_id
                    && let Some(slot) = concat_property_slot(scope, op.op2, literals) =>
            {
                let slow = make_slow(a, slow_sites, ip, ip + 2);
                a.cbz(MJ_THIS_PROPS, slow);
                // A subclass can redeclare a property with hooks or
                // different asymmetric visibility.
                a.ldr(MJ_SCR0, MJ_THIS, abi.zobj_ce_off);
                a.ldr_w(MJ_SCR0, MJ_SCR0, abi.ce_rc_id_off);
                a.cmp_u32(MJ_SCR0, scope, MJ_SCR1);
                a.b_cond(Cond::Ne, slow);
                emit_guard_obj_slot_writable(a, abi, MJ_THIS, slot, slow);
                a.slot_addr(ARG0, MJ_THIS_PROPS, slot as u32);
                emit_operand_ptr(a, data.op1, ARG1);
                a.call_abs(
                    CALL_TMP,
                    crate::jit::abi::jit_concat_property as *const () as usize,
                );
                a.cbz(RET0, slow);
                a.bind(op_labels[ip + 1]);
                Some(ip + 2)
            }

            Opcode::AssignObjOp
            | Opcode::PreIncObj
            | Opcode::PostIncObj
            | Opcode::PreDecObj
            | Opcode::PostDecObj
                if op.jmp != 0 && (op.code != Opcode::AssignObjOp || ip + 1 < ops.len()) =>
            {
                // Compound assignments consume OP_DATA. Increment and decrement
                // use the same write cache and guards but have no RHS slot.
                let site = op.jmp & !INTEGER_PROPERTY_UPDATE;
                let rhs = (op.code == Opcode::AssignObjOp).then(|| ops[ip + 1].op1);
                let next = ip + 1 + usize::from(rhs.is_some());
                let supported = rhs.is_none_or(|operand| {
                    is_readable_op(operand)
                        && [
                            Opcode::Add,
                            Opcode::Sub,
                            Opcode::Mul,
                            Opcode::BwAnd,
                            Opcode::BwOr,
                            Opcode::BwXor,
                        ]
                        .iter()
                        .any(|code| *code as u32 == op.ext)
                });
                let target = match op.op1 {
                    _ if !supported => None,
                    Operand::Unused => resolve_this_prop_write(
                        vm,
                        oa,
                        abi,
                        scope_id,
                        expected_this_ce,
                        site,
                        op.op2,
                        literals,
                        false,
                    )
                    .filter(|(_, tags, _)| tags & (1 << abi.tag_long) != 0)
                    .map(|(slot, _, _)| (slot, None)),
                    Operand::Cv(cv) => {
                        let cached = oa.property_cache.recent_write_for_scope(site, scope_id);
                        if cached.is_none() {
                            cold_sites.push(ip as u32);
                        }
                        cached
                            .filter(|(_, _, accepted)| accepted.mask & mask::LONG != 0)
                            .map(|(ce, slot, _)| (slot, Some((cv, ce))))
                    }
                    _ => None,
                };
                if let Some((prop_slot, receiver)) = target {
                    let slow = make_slow(a, slow_sites, ip, next);
                    if let Operand::Tmp(dst) = op.result {
                        emit_guard_scalar_slot(a, abi, MJ_SLOTS, dst, slow);
                    }
                    let props = if let Some((cv, ce)) = receiver {
                        emit_resolve_cv_obj_props(a, abi, cv, ce, slow);
                        a.ldr(MJ_SCR5, SP, OFF_CV_OBJ);
                        emit_guard_obj_slot_writable(a, abi, MJ_SCR5, prop_slot, slow);
                        a.ldr(MJ_SCR5, SP, OFF_CV_PROPS);
                        MJ_SCR5
                    } else {
                        a.cbz(MJ_THIS_PROPS, slow);
                        emit_guard_obj_slot_writable(a, abi, MJ_THIS, prop_slot, slow);
                        MJ_THIS_PROPS
                    };
                    a.ldrb_slot(MJ_SCR0, props, prop_slot as u32, MJ_SCR3);
                    a.cmp_w_imm(MJ_SCR0, abi.tag_long as u16);
                    a.b_cond(Cond::Ne, slow);
                    a.ldr_slot_payload(MJ_SCR0, props, prop_slot as u32, MJ_SCR3);
                    if let Some(rhs_op) = rhs {
                        emit_load_long_or_slow(a, abi, literals, rhs_op, MJ_SCR1, MJ_SCR3, slow);
                        if op.ext == Opcode::Add as u32 {
                            a.adds(MJ_SCR2, MJ_SCR0, MJ_SCR1);
                            a.b_cond(Cond::Vs, slow);
                        } else if op.ext == Opcode::Sub as u32 {
                            a.subs(MJ_SCR2, MJ_SCR0, MJ_SCR1);
                            a.b_cond(Cond::Vs, slow);
                        } else if op.ext == Opcode::Mul as u32 {
                            a.mul_checked(
                                MJ_SCR2, MJ_SCR0, MJ_SCR1, MJ_SCR3, MJ_SCR4, MJ_SCR5, slow,
                            );
                        } else if op.ext == Opcode::BwAnd as u32 {
                            a.and(MJ_SCR2, MJ_SCR0, MJ_SCR1);
                        } else if op.ext == Opcode::BwOr as u32 {
                            a.orr(MJ_SCR2, MJ_SCR0, MJ_SCR1);
                        } else {
                            a.eor(MJ_SCR2, MJ_SCR0, MJ_SCR1);
                        }
                        if let Operand::Tmp(t) = rhs_op {
                            emit_store_undef(a, abi, MJ_SLOTS, t);
                        }
                        // Multiplication and clearing a TMP may use the receiver scratch register.
                        if receiver.is_some() {
                            a.ldr(MJ_SCR5, SP, OFF_CV_PROPS);
                        }
                    } else {
                        if matches!(op.code, Opcode::PreIncObj | Opcode::PostIncObj) {
                            a.adds_imm(MJ_SCR2, MJ_SCR0, 1);
                        } else {
                            a.subs_imm(MJ_SCR2, MJ_SCR0, 1);
                        }
                        a.b_cond(Cond::Vs, slow);
                    }
                    // Keep the old payload in SCR0 for post-increment/decrement.
                    a.mov_imm64(MJ_SCR1, abi.raw_long_tag_word);
                    a.stp_slot(MJ_SCR1, MJ_SCR2, props, prop_slot as u32, MJ_SCR3);
                    if let Operand::Tmp(dst) = op.result {
                        let value = if matches!(op.code, Opcode::PostIncObj | Opcode::PostDecObj) {
                            MJ_SCR0
                        } else {
                            MJ_SCR2
                        };
                        a.stp_slot(MJ_SCR1, value, MJ_SLOTS, dst, MJ_SCR3);
                    }
                } else {
                    emit_op_slow(
                        a,
                        mode,
                        ip,
                        next,
                        op_labels,
                        self.control.dispatch,
                        self.control.exit_interp,
                        self.control.exit_frame_done,
                    );
                }
                if rhs.is_some() {
                    a.bind(op_labels[ip + 1]);
                }
                Some(next)
            }

            _ => None,
        }
    }
}
