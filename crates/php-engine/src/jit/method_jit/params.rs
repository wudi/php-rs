//! Parameter checks, local lifetime and closure bindings.

use super::{
    ARG0, ARG1, ARG2, ARG3, ARG4, ARG5, Assembler, CALL_TMP, ClassId, Cond, FuncRef, InMask,
    MJ_SCR0, MJ_SCR1, MJ_SCR3, MJ_SCR4, MJ_SLOTS, MJ_VM, Opcode, Operand, OutsideMask, RET0, RET1,
    SlowSite, Vm, Zval, ZvalAbi, bind_fused_interior, cached_lexical_default, capture_run,
    emit_check_and_drop_slot_safe, emit_guard_loaded_type, emit_guard_scalar_slot,
    emit_load_const_cloned, emit_store_undef, is_inline_literal_copyable, jit_bind_lexical,
    jit_bind_static_closure, jit_bind_static_frameless, jit_declare_lambda_framed,
    jit_func_num_args, jit_reference_matches, make_dtor_exit, make_slow, plain_tag_mask,
    resolve_single_type_class_id,
};
use super::{EmitMode, PinnedTables, ScalarOps, load_fi_or_depth, load_lits};

/// Reuse an existing binding without creating a symbol or changing an
/// undefined global. Frameless activations have no frame for op_bind_global.
extern "C" fn bind_global(vm: &Vm<'_>, name: &crate::zval::ZStr, dst: &mut Zval) -> usize {
    let Some(main) = vm.frames.first() else {
        return 0;
    };
    if !dst.is_undef() {
        return 0;
    }
    let mut bind = |slot: &Zval| {
        let Zval::Ref(r) = slot else { return 0 };
        if !r.0.val.try_borrow().is_ok_and(|value| !value.is_undef()) {
            return 0;
        }
        *dst = Zval::Ref(r.clone());
        1
    };
    if let Some(i) = main.oa.as_ref().and_then(|oa| oa.var_index(name)) {
        bind(&main.slots[i as usize])
    } else {
        main.sym()
            .and_then(|sym| sym.query_zstr(name, bind))
            .unwrap_or(0)
    }
}

pub(super) struct Bindings<'a, 'vm> {
    pub(super) control: &'a ScalarOps<'a>,
    pub(super) vm: &'a Vm<'vm>,
    pub(super) func: &'a FuncRef,
    pub(super) scope_id: Option<ClassId>,
}

impl Bindings<'_, '_> {
    pub(super) fn binding(
        &self,
        a: &mut Assembler,
        slow_sites: &mut Vec<SlowSite>,
        ip: usize,
        pinned_tables: &mut PinnedTables,
        pinned_consts: &mut Vec<Zval>,
        cold_sites: &mut Vec<u32>,
    ) -> Option<usize> {
        let Bindings {
            control,
            vm,
            func,
            scope_id,
        } = *self;
        let abi = ZvalAbi::get();
        let oa = control.oa;
        let op = &oa.ops[ip];
        let literals = &oa.literals;
        let mode = control.mode;
        let lbl_stub_clone = control.clone_slot;
        let lbl_stub_drop = control.drop_slot;
        match op.code {
            Opcode::Free => {
                if let Operand::Tmp(t) = op.op1 {
                    let slow = make_slow(a, slow_sites, ip, ip + 1);
                    emit_check_and_drop_slot_safe(a, abi, MJ_SLOTS, t, slow, lbl_stub_drop);
                    emit_store_undef(a, abi, MJ_SLOTS, t);
                } else {
                    control.slow(a, ip);
                }
            }

            Opcode::UnsetCv => {
                if let Operand::Cv(cv) = op.op1 {
                    let slow = make_slow(a, slow_sites, ip, ip + 1);
                    let dtor_exit = make_dtor_exit(a, slow_sites, ip + 1);
                    let lbl_done = a.label();
                    a.ldrb_slot(MJ_SCR0, MJ_SLOTS, cv, MJ_SCR3);
                    a.cmp_w_imm(MJ_SCR0, abi.tag_undef as u16);
                    a.b_cond(Cond::Eq, lbl_done);
                    a.branch_tag(MJ_SCR0, plain_tag_mask(abi), MJ_SCR1, OutsideMask(slow));
                    a.ldp_slot(ARG0, ARG1, MJ_SLOTS, cv, MJ_SCR3);
                    emit_store_undef(a, abi, MJ_SLOTS, cv);
                    a.branch_tag(MJ_SCR0, abi.scalar_tag_mask, MJ_SCR1, InMask(lbl_done));
                    a.bl(lbl_stub_drop);
                    a.cbnz(RET0, dtor_exit);
                    a.bind(lbl_done);
                } else {
                    control.slow(a, ip);
                }
            }

            Opcode::DeclareLambdaFunction => {
                if !mode.is_frameless()
                    && let Operand::Tmp(dst) = op.result
                {
                    let slow = make_slow(a, slow_sites, ip, ip + 1);
                    emit_guard_scalar_slot(a, abi, MJ_SLOTS, dst, slow);
                    a.mov(ARG0, MJ_VM);
                    load_fi_or_depth(a, ARG1);
                    a.mov_imm64(ARG2, op.ext as u64);
                    a.slot_addr(ARG3, MJ_SLOTS, dst);
                    a.call_abs(CALL_TMP, jit_declare_lambda_framed as *const () as usize);
                    a.cbz(RET0, slow);
                } else {
                    control.slow(a, ip);
                }
            }

            Opcode::BindGlobal
                if mode.is_frameless()
                    && op.ext == 0
                    && let (Operand::Cv(cv), Operand::Const(i)) = (op.op1, op.op2)
                    && let Zval::Str(name) = literals.get(i as usize)? =>
            {
                let slow = make_slow(a, slow_sites, ip, ip + 1);
                a.mov(ARG0, MJ_VM);
                a.mov_imm64(ARG1, std::ptr::from_ref(name) as u64);
                a.slot_addr(ARG2, MJ_SLOTS, cv);
                a.call_abs(CALL_TMP, bind_global as *const () as usize);
                a.cbz(RET0, slow);
            }

            Opcode::BindLexical => {
                if let (Operand::Tmp(cl_tmp), Operand::Cv(cv)) = (op.op1, op.op2) {
                    let slow = make_slow(a, slow_sites, ip, ip + 1);
                    a.slot_addr(ARG0, MJ_SLOTS, cl_tmp);
                    a.slot_addr(ARG1, MJ_SLOTS, cv);
                    a.mov_imm64(ARG2, op.ext as u64);
                    a.call_abs(CALL_TMP, jit_bind_lexical as *const () as usize);
                    a.cbz(RET0, slow);
                } else {
                    control.slow(a, ip);
                }
            }

            Opcode::RecvVariadic
                if let EmitMode::Frameless { meta_ptr, .. } = mode
                    && op.result == Operand::Cv(func.num_params() as u32) =>
            {
                let slow = make_slow(a, slow_sites, ip, ip + 1);
                a.mov_imm64(ARG0, meta_ptr as u64);
                a.mov(ARG1, MJ_SLOTS);
                load_fi_or_depth(a, ARG2);
                a.call_abs(
                    CALL_TMP,
                    crate::jit::abi::jit_receive_variadic as *const () as usize,
                );
                a.cbz(RET0, slow);
                let exit = make_dtor_exit(a, slow_sites, ip + 1);
                a.cmp_imm(RET0, 2);
                a.b_cond(Cond::Eq, exit);
            }

            Opcode::Recv | Opcode::RecvInit => {
                if let Operand::Cv(cv) = op.result
                    && let Some(param) = func.params.get(cv as usize)
                {
                    let slow = make_slow(a, slow_sites, ip, ip + 1);
                    let done = a.label();
                    if op.code == Opcode::RecvInit
                        && op.jmp != 0
                        && scope_id
                            .is_some_and(|id| oa.class_constant_cache.get(op.jmp, id).is_none())
                    {
                        cold_sites.push(ip as u32);
                    }
                    a.ldrb_slot(MJ_SCR0, MJ_SLOTS, cv, MJ_SCR3);
                    // Only a missing argument needs its default. A supplied
                    // argument can skip even a deferred default expression.
                    if op.code == Opcode::RecvInit
                        && let Operand::Const(ci) = op.op2
                        && let Some(lit) = literals.get(ci as usize)
                        && (is_inline_literal_copyable(lit) || matches!(lit, Zval::Arr(_)))
                    {
                        let present = a.label();
                        a.cmp_w_imm(MJ_SCR0, abi.tag_undef as u16);
                        a.b_cond(Cond::Ne, present);
                        if is_inline_literal_copyable(lit) {
                            emit_load_const_cloned(a, abi, lit, RET0, RET1, lbl_stub_clone);
                        } else {
                            load_lits(a, MJ_SCR3);
                            a.ldp_slot(RET0, RET1, MJ_SCR3, ci, MJ_SCR4);
                            a.bl(lbl_stub_clone);
                        }
                        a.stp_slot(RET0, RET1, MJ_SLOTS, cv, MJ_SCR3);
                        a.b(done);
                        a.bind(present);
                    } else if op.code == Opcode::RecvInit
                        && op.jmp != 0
                        && let Some(value) =
                            cached_lexical_default(oa, scope_id, op, param.ty.as_ref())
                    {
                        let present = a.label();
                        a.cmp_w_imm(MJ_SCR0, abi.tag_undef as u16);
                        a.b_cond(Cond::Ne, present);
                        emit_load_const_cloned(a, abi, &value, RET0, RET1, lbl_stub_clone);
                        a.stp_slot(RET0, RET1, MJ_SLOTS, cv, MJ_SCR3);
                        if matches!(value, Zval::Str(_)) {
                            pinned_consts.push(value);
                        }
                        a.b(done);
                        a.bind(present);
                    } else if param.ty.is_none() {
                        a.cmp_w_imm(MJ_SCR0, abi.tag_undef as u16);
                        a.b_cond(Cond::Eq, slow);
                    }
                    if let Some(ty) = param.ty.as_ref() {
                        // Both typed guards reject Undef, so a missing required
                        // argument or deferred default resumes at this receive.
                        if param.by_ref {
                            a.slot_addr(ARG0, MJ_SLOTS, cv);
                            a.mov_imm64(ARG1, ty.mask as u64);
                            a.call_abs(CALL_TMP, jit_reference_matches as *const () as usize);
                            a.cbz(RET0, slow);
                        } else {
                            let cached_ce = oa
                                .param_ce_cache
                                .get(cv as usize)
                                .map_or(0, std::cell::Cell::get);
                            let decl_ce = resolve_single_type_class_id(vm, scope_id, ty);
                            emit_guard_loaded_type(
                                a,
                                abi,
                                cv,
                                ty,
                                (cached_ce, decl_ce),
                                slow,
                                pinned_tables,
                            );
                        }
                    }
                    a.bind(done);
                } else {
                    control.slow(a, ip);
                }
            }

            Opcode::FuncNumArgs if let Operand::Tmp(dst) = op.result => {
                let slow = make_slow(a, slow_sites, ip, ip + 1);
                emit_guard_scalar_slot(a, abi, MJ_SLOTS, dst, slow);
                if mode.is_frameless() {
                    // pack_frameless_call stores the supplied count in bits 32..48,
                    // including an extra argument but excluding default values.
                    load_fi_or_depth(a, RET0);
                    a.lsr_imm(RET0, RET0, 32);
                    a.and_mask(RET0, RET0, u16::MAX as u64, MJ_SCR1);
                } else {
                    a.mov(ARG0, MJ_VM);
                    load_fi_or_depth(a, ARG1);
                    a.call_abs(CALL_TMP, jit_func_num_args as *const () as usize);
                }
                a.mov_imm64(RET1, abi.raw_long_tag_word);
                a.stp_slot(RET1, RET0, MJ_SLOTS, dst, MJ_SCR3);
            }

            // Ordinary static locals belong to the actual function. An
            // enclosing native closure may still be active on this thread.
            Opcode::BindStatic if mode.is_frameless() && !func.is_closure() => {
                control.slow(a, ip);
            }
            Opcode::BindStatic
                if op.ext
                    & (crate::compile::stmt::STATIC_INIT_OR_JMP
                        | crate::compile::stmt::STATIC_ASSIGN_INIT)
                    == 0
                    && let Operand::Cv(cv) = op.op1 =>
            {
                let slow = make_slow(a, slow_sites, ip, ip + 1);
                emit_guard_scalar_slot(a, abi, MJ_SLOTS, cv, slow);
                let idx = (op.ext & crate::compile::stmt::STATIC_IDX_MASK) as u64;
                let bind_ref = u64::from(op.ext & crate::compile::stmt::STATIC_BIND_REF != 0);
                if let Some((count, references)) =
                    capture_run(oa, ip, cv, idx as usize, control.targets)
                {
                    for offset in 1..count {
                        emit_guard_scalar_slot(a, abi, MJ_SLOTS, cv + offset as u32, slow);
                    }
                    a.mov(ARG0, MJ_VM);
                    load_fi_or_depth(a, ARG1);
                    a.slot_addr(ARG2, MJ_SLOTS, cv);
                    a.mov_imm64(ARG3, idx);
                    a.mov_imm64(ARG4, count as u64);
                    a.mov_imm64(ARG5, references);
                    let helper = if mode.is_frameless() {
                        crate::jit::abi::jit_bind_captures::<true> as *const ()
                    } else {
                        crate::jit::abi::jit_bind_captures::<false> as *const ()
                    };
                    a.call_abs(CALL_TMP, helper as usize);
                    a.cbz(RET0, slow);
                    bind_fused_interior(a, mode, slow_sites, control.labels, ip + 1..ip + count);
                    return Some(ip + count);
                }
                if mode.is_frameless() {
                    a.mov(ARG0, MJ_VM);
                    a.mov_imm64(ARG1, idx);
                    a.slot_addr(ARG2, MJ_SLOTS, cv);
                    a.mov_imm64(ARG3, bind_ref);
                    a.call_abs(CALL_TMP, jit_bind_static_frameless as *const () as usize);
                } else {
                    a.mov(ARG0, MJ_VM);
                    load_fi_or_depth(a, ARG1);
                    a.mov_imm64(ARG2, idx);
                    a.slot_addr(ARG3, MJ_SLOTS, cv);
                    a.mov_imm64(ARG4, bind_ref);
                    a.call_abs(CALL_TMP, jit_bind_static_closure as *const () as usize);
                }
                a.cbz(RET0, slow);
            }

            _ => return None,
        }
        Some(ip + 1)
    }
}
