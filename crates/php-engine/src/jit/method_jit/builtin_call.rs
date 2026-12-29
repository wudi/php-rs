//! Virtual builtin call spans. Guards precede any speculative writes, and a
//! committed child call must resume at its SEND if the outer probe misses.

use super::call_result::{Assignment, guard_output, publish_output};
use super::{
    ARG0, ARG1, ARG2, ARG3, ARG4, ARG5, Assembler, BLOCKED_OBJ_FLAGS, BuiltinDispatch, CALL_TMP,
    Cond, EmitMode, FastBuiltin, InMask, Label, MJ_SCR0, MJ_SCR1, MJ_SCR2, MJ_SCR3, MJ_SLOTS,
    MJ_THIS, MJ_THIS_PROPS, MJ_VM, OFF_ARGV, OFF_SCRATCH_ZVAL, Op, Operand, PinnedTables, RET0,
    RET1, Reg, SP, SlowSite, VirtualArg, VirtualBuiltinCall, Vm, Zval, ZvalAbi,
    builtins::literal_needle, emit_drop_slot_already_guarded, emit_fast_builtin,
    emit_final_arithmetic, emit_guard_safe_overwrite_or_str, emit_guard_scalar_slot,
    emit_operand_ptr, emit_overwrite_slot_and_drop, emit_store_undef, emit_varg_ptr,
    emit_virtual_inter_ops, emit_virtual_user_call, identity::emit_string_edge, make_dtor_exit,
    make_slow, mask, typecheck_fast_tag_mask,
};
use crate::jit::abi::{
    self, jit_call_builtin_direct, jit_eval_preg_match_matches, jit_str_starts_with,
    jit_strcspn_memchr, jit_strpos, jit_strspn_mask256, jit_strtolower, jit_strtr_3arg, jit_substr,
    jit_substr_compare,
};

#[allow(clippy::too_many_arguments)]
pub(super) fn emit_virtual_builtin_call(
    a: &mut Assembler,
    abi: &ZvalAbi,
    vm: &Vm<'_>,
    ops: &[Op],
    literals: &[Zval],
    vcall: &VirtualBuiltinCall,
    labels: &[Label],
    mode: EmitMode,
    slow_sites: &mut Vec<SlowSite>,
    pinned_consts: &mut Vec<Zval>,
    pinned_tables: &mut PinnedTables,
    lbl_stub_clone: Label,
    lbl_stub_drop: Label,
    lbl_exit_interp: Label,
    lbl_exit_frame_done: Label,
    lbl_resume_parent: Label,
) {
    let slow_init = make_slow(a, slow_sites, vcall.init_ip, vcall.do_ip + 1);
    let do_op = &ops[vcall.do_ip];
    let result_unused =
        do_op.result.is_unused() || do_op.ext & crate::compile::stmt::RESULT_UNUSED != 0;

    let lbl_abort = if vcall.produced_tmps.is_empty()
        || (mode.is_frameless() && vcall.nested_user_call.is_some())
    {
        slow_init
    } else {
        a.label()
    };

    let assign = Assignment::after(ops, literals, vcall.do_ip);
    if !result_unused
        && let Operand::Tmp(dst) = do_op.result
        && !vcall.args.contains(&VirtualArg::Op(do_op.result))
        && !vcall.produced_tmps.contains(&dst)
    {
        guard_output(a, abi, dst, assign, slow_init);
    }
    if vcall.byte_table.is_some() {
        // Constant sends can use separate slots, reuse the result, or
        // follow a consumed input in the same slot. The latter two already
        // have ownership guards. Never elide the release of a live owner.
        for op in &ops[vcall.init_ip + 1..vcall.do_ip] {
            if op.code == super::Opcode::FetchClassConstant
                && let Operand::Tmp(t) = op.result
                && op.result != do_op.result
                && !vcall.args.contains(&VirtualArg::Op(op.result))
            {
                a.ldrb_slot(MJ_SCR0, MJ_SLOTS, t, MJ_SCR3);
                a.cmp_w_imm(MJ_SCR0, abi.tag_undef.into());
                a.b_cond(Cond::Ne, slow_init);
            }
        }
    }
    for &arg in &vcall.args {
        if let VirtualArg::Defaulted { cv, tmp, .. } = arg {
            // Skipping a TMP write must not skip the release of a live owner.
            emit_guard_scalar_slot(a, abi, MJ_SLOTS, tmp, slow_init);
            a.ldrb_slot(MJ_SCR0, MJ_SLOTS, cv, MJ_SCR3);
            a.cmp_w_imm(MJ_SCR0, abi.tag_ref as u16);
            a.b_cond(Cond::Eq, slow_init);
        }
        if let VirtualArg::Op(Operand::Tmp(t)) = arg
            && !vcall.produced_tmps.contains(&t)
        {
            emit_guard_safe_overwrite_or_str(a, abi, MJ_SLOTS, t, slow_init);
        }
    }
    for &t in &vcall.produced_tmps {
        emit_guard_scalar_slot(a, abi, MJ_SLOTS, t, slow_init);
    }

    // If any argument borrows `$this->props[slot]` directly, guard `MJ_THIS_PROPS` + flags once!
    let uses_this_prop_arg = vcall.args.iter().any(|arg| arg.uses_this());
    if uses_this_prop_arg {
        a.cbz(MJ_THIS_PROPS, slow_init);
        a.ldr_w(MJ_SCR0, MJ_THIS, abi.zobj_flags_off);
        a.mov_imm64(MJ_SCR1, BLOCKED_OBJ_FLAGS as u64);
        a.tst_w(MJ_SCR0, MJ_SCR1);
        a.b_cond(Cond::Ne, slow_init);
    }

    emit_virtual_inter_ops(
        a,
        abi,
        vm,
        literals,
        &vcall.inter_ops,
        lbl_abort,
        pinned_consts,
        pinned_tables,
        lbl_stub_clone,
        lbl_stub_drop,
    );

    emit_final_arithmetic(a, abi, literals, &vcall.args, lbl_abort);

    if let Some(ref inner) = vcall.nested_user_call {
        emit_virtual_user_call(
            a,
            abi,
            vm,
            ops,
            literals,
            inner,
            labels,
            mode,
            slow_sites,
            pinned_consts,
            pinned_tables,
            lbl_stub_clone,
            lbl_stub_drop,
            lbl_exit_interp,
            lbl_exit_frame_done,
            lbl_resume_parent,
            Some(lbl_abort),
        );
    }

    if mode.is_frameless()
        && let Some(inner) = &vcall.nested_user_call
    {
        // The inner call has committed. A failed pure builtin probe leaves
        // its result intact for SEND, including object conversions in PHP.
        let BuiltinDispatch::Fast(builtin) = vcall.dispatch else {
            unreachable!()
        };
        let (Operand::Tmp(arg), Operand::Tmp(dst)) = (ops[inner.do_ip].result, do_op.result) else {
            unreachable!()
        };
        let resume = make_slow(a, slow_sites, inner.do_ip + 1, vcall.do_ip + 1);
        emit_fast_builtin(a, vm, literals, builtin, &vcall.args, resume);
        let exit = make_dtor_exit(a, slow_sites, vcall.do_ip + 1);
        a.load_scratch(RET0, RET1);
        if arg == dst {
            emit_overwrite_slot_and_drop(a, abi, MJ_SLOTS, dst, lbl_stub_drop, exit);
        } else {
            a.stp_slot(RET0, RET1, MJ_SLOTS, dst, MJ_SCR3);
            a.mov_imm64(RET0, abi.raw_undef[0]);
            a.mov_imm64(RET1, abi.raw_undef[1]);
            emit_overwrite_slot_and_drop(a, abi, MJ_SLOTS, arg, lbl_stub_drop, exit);
        }
        return;
    }

    let mut lbl_post_err: Option<Label> = None;
    match &vcall.dispatch {
        BuiltinDispatch::Dimension(FastBuiltin::Ord, Operand::Cv(src), key) => {
            super::request::emit_scalar_inputs(a, vm, &[], lbl_abort);
            super::array_dim::emit_ordinal(a, abi, literals, *src, *key, lbl_abort);
        }
        BuiltinDispatch::Dimension(builtin, container, key) => {
            a.mov(ARG0, MJ_VM);
            a.mov_imm64(ARG1, *builtin as u64);
            emit_operand_ptr(a, *container, ARG2);
            emit_operand_ptr(a, *key, ARG3);
            a.add_imm(ARG4, SP, OFF_SCRATCH_ZVAL as u16);
            a.call_abs(CALL_TMP, abi::jit_dimension_builtin as *const () as usize);
            a.cbz(RET0, lbl_abort);
        }
        BuiltinDispatch::Direct(func_ref) => {
            if func_ref.fast_builtin() == Some(FastBuiltin::MbCheckEncoding) {
                emit_varg_ptr(a, vcall.args[0], MJ_SCR1);
                a.ldrb(MJ_SCR0, MJ_SCR1, 0);
                a.cmp_w_imm(MJ_SCR0, abi.str_tag_limit as u16);
                a.b_cond(Cond::Hs, lbl_abort);
            }
            let func_ptr = pinned_tables.pin(func_ref.clone()) as usize;
            for (idx, &arg) in vcall.args.iter().enumerate() {
                emit_varg_ptr(a, arg, MJ_SCR0);
                a.str(MJ_SCR0, SP, OFF_ARGV + (idx as u32) * 8);
            }
            a.store_constant_pair(SP, OFF_SCRATCH_ZVAL, abi.raw_undef);
            a.mov(ARG0, MJ_VM);
            a.mov_imm64(ARG1, func_ptr as u64);
            let argc_bits = (vcall.args.len() as u64)
                | if vcall.nested_user_call.is_some() {
                    abi::BUILTIN_MUST_COMPLETE as u64
                } else {
                    0
                };
            a.add_imm(ARG3, SP, OFF_ARGV as u16);
            a.add_imm(ARG4, SP, OFF_SCRATCH_ZVAL as u16);
            if let Some((index, key)) = vcall
                .args
                .iter()
                .enumerate()
                .find_map(|(index, arg)| Some((index, arg.offset()?)))
            {
                debug_assert!(vcall.nested_user_call.is_none());
                a.mov_imm64(ARG2, argc_bits | ((index as u64) << 8));
                emit_operand_ptr(a, key, ARG5);
                a.call_abs(CALL_TMP, direct_with_offset as *const () as usize);
            } else {
                a.mov_imm64(ARG2, argc_bits);
                a.call_abs(CALL_TMP, jit_call_builtin_direct as *const () as usize);
            }
            if vcall.nested_user_call.is_none() {
                a.cbz(RET0, lbl_abort);
            }
            let lbl_err = a.label();
            a.cmp_imm(RET0, 2);
            a.b_cond(Cond::Eq, lbl_err);
            lbl_post_err = Some(lbl_err);
        }
        BuiltinDispatch::Fast(builtin) => {
            emit_specialized(a, vm, literals, *builtin, vcall, pinned_tables, lbl_abort);
        }
    }

    drop_inputs(a, abi, vcall, lbl_stub_drop);

    if result_unused {
        a.load_scratch(ARG0, ARG1);
        let lbl_done = a.label();
        a.uxtb(MJ_SCR0, ARG0);
        a.branch_tag(MJ_SCR0, abi.scalar_tag_mask, MJ_SCR1, InMask(lbl_done));
        a.bl(lbl_stub_drop);
        a.bind(lbl_done);
    } else if let Operand::Tmp(dst) = do_op.result
        && !(matches!(
            vcall.dispatch,
            BuiltinDispatch::Fast(FastBuiltin::ArrayKeyExists | FastBuiltin::KeyExists)
        ) && super::builtins::key_branch(a, abi, ops, vcall.do_ip, labels, false))
    {
        publish_output(a, abi, dst, assign, labels, slow_sites, lbl_stub_drop);
    }

    if !vcall.produced_tmps.is_empty() || lbl_post_err.is_some() {
        let lbl_after_abort = a.label();
        a.b(lbl_after_abort);
        if let Some(lbl_err) = lbl_post_err {
            a.bind(lbl_err);
            drop_inputs(a, abi, vcall, lbl_stub_drop);
            let exit = make_dtor_exit(a, slow_sites, vcall.do_ip + 1);
            a.b(exit);
        }
        if !vcall.produced_tmps.is_empty() {
            a.bind(lbl_abort);
            for &t in &vcall.produced_tmps {
                emit_drop_slot_already_guarded(a, abi, MJ_SLOTS, t, lbl_stub_drop);
                emit_store_undef(a, abi, MJ_SLOTS, t);
            }
            a.b(slow_init);
        }
        a.bind(lbl_after_abort);
    }
}

/// Resolve exactly one by-value offset without creating a writable path.
/// Release the array borrow before calling a handler. Scalar snapshots have
/// no destructor or GC effect on either a rejected or committed call.
///
/// # Safety
/// OFF_ARGV contains the indicated number of live input pointers. The
/// caller pins the resolved function and reserves a disjoint output slot.
unsafe extern "C" fn direct_with_offset(
    vm: &mut Vm<'_>,
    func: &super::FuncRef,
    layout: usize,
    inputs: *const &Zval,
    out: *mut Zval,
    key: &Zval,
) -> usize {
    let argc = layout & 0xff;
    let index = layout >> 8;
    debug_assert!(index < argc && argc <= 5);
    // SAFETY: the emitter writes one pointer per argument before dispatch.
    let inputs = unsafe { std::slice::from_raw_parts(inputs, argc) };
    let Zval::Arr(array) = inputs[index] else {
        return 0;
    };
    let Some(Some(Some(value))) = crate::vm::execute::query_plain_dimension(array, key, |v| {
        super::is_inline_literal_copyable(v).then(|| v.clone())
    }) else {
        return 0;
    };
    let mut args = [&value; 5];
    args[..argc].copy_from_slice(inputs);
    args[index] = &value;
    if !args[..argc]
        .iter()
        .all(|v| super::is_inline_literal_copyable(v))
    {
        return 0;
    }
    // SAFETY: the snapshot and remaining borrows outlive the synchronous
    // call. The ordinary bridge checks types and owns all committed errors.
    unsafe { jit_call_builtin_direct(vm, func, argc, args.as_ptr(), out) }
}

/// Success and a committed error retire exactly the same owned inputs.
/// A speculative abort instead retires only temporaries created in the span.
fn drop_inputs(a: &mut Assembler, abi: &ZvalAbi, vcall: &VirtualBuiltinCall, lbl_stub_drop: Label) {
    for &arg in &vcall.args {
        if let VirtualArg::Op(Operand::Tmp(t)) = arg {
            emit_drop_slot_already_guarded(a, abi, MJ_SLOTS, t, lbl_stub_drop);
            emit_store_undef(a, abi, MJ_SLOTS, t);
        }
    }
    for &t in &vcall.produced_tmps {
        if !vcall.args.contains(&VirtualArg::Op(Operand::Tmp(t))) {
            emit_drop_slot_already_guarded(a, abi, MJ_SLOTS, t, lbl_stub_drop);
            emit_store_undef(a, abi, MJ_SLOTS, t);
        }
    }
}

/// Every specialized arm produces a single owned scratch value, or leaves
/// its borrowed inputs untouched for normal argument processing.
fn emit_specialized(
    a: &mut Assembler,
    vm: &Vm<'_>,
    literals: &[Zval],
    builtin: FastBuiltin,
    vcall: &VirtualBuiltinCall,
    pinned_tables: &mut PinnedTables,
    miss: Label,
) {
    let abi = ZvalAbi::get();
    let args = &vcall.args;
    if args.iter().any(|arg| arg.offset().is_some()) {
        emit_fast_builtin(a, vm, literals, builtin, args, miss);
    } else if let Some(table) = vcall.byte_table {
        table.emit::<false>(a, args[0], miss);
    } else if let Some(matches_cv) = vcall.preg_matches_cv {
        // The third argument is a writable slot, passed separately.
        for (pos, index) in [0, 1, 3, 4].into_iter().enumerate() {
            emit_optional_input(a, args.get(index), MJ_SCR0);
            a.str(MJ_SCR0, SP, OFF_ARGV + pos as u32 * 8);
        }
        a.store_constant_pair(SP, OFF_SCRATCH_ZVAL, abi.raw_undef);
        a.mov(ARG0, MJ_VM);
        a.slot_addr(ARG1, MJ_SLOTS, matches_cv);
        a.add_imm(ARG2, SP, OFF_ARGV as u16);
        a.add_imm(ARG3, SP, OFF_SCRATCH_ZVAL as u16);
        a.call_abs(CALL_TMP, jit_eval_preg_match_matches as *const () as usize);
        a.cbz(RET0, miss);
    } else if args.len() == 1
        && builtin == FastBuiltin::Strlen
        && matches!(
            args[0],
            VirtualArg::Op(Operand::Cv(_) | Operand::Tmp(_)) | VirtualArg::ThisProp(_)
        )
    {
        emit_varg_ptr(a, args[0], MJ_SCR1);
        a.ldrb(MJ_SCR0, MJ_SCR1, 0);
        a.cmp_w_imm(MJ_SCR0, abi.str_tag_limit as u16);
        a.b_cond(Cond::Hs, miss);
        a.ldr(MJ_SCR1, MJ_SCR1, 8);
        a.ldr_w(MJ_SCR2, MJ_SCR1, 16);
        a.mov_imm64(MJ_SCR0, abi.raw_long_tag_word);
        a.stp(MJ_SCR0, MJ_SCR2, SP, OFF_SCRATCH_ZVAL as i32);
    } else if args.len() == 1
        && let Some(tc_mask) = builtin.typecheck_mask()
        && let Some(tag_mask) = typecheck_fast_tag_mask(abi, tc_mask)
        && tc_mask & mask::RESOURCE == 0
    {
        emit_varg_ptr(a, args[0], MJ_SCR1);
        a.ldrb(MJ_SCR0, MJ_SCR1, 0);
        a.cmp_w_imm(MJ_SCR0, abi.tag_undef as u16);
        a.b_cond(Cond::Eq, miss);
        a.cmp_w_imm(MJ_SCR0, abi.tag_ref as u16);
        a.b_cond(Cond::Eq, miss);
        let lbl_true = a.label();
        let lbl_done_tc = a.label();
        a.branch_tag(MJ_SCR0, tag_mask, MJ_SCR1, InMask(lbl_true));
        a.store_constant_pair(SP, OFF_SCRATCH_ZVAL, abi.raw_bool_false);
        a.b(lbl_done_tc);
        a.bind(lbl_true);
        a.store_constant_pair(SP, OFF_SCRATCH_ZVAL, abi.raw_bool_true);
        a.bind(lbl_done_tc);
    } else if matches!(builtin, FastBuiltin::Strspn | FastBuiltin::Strcspn)
        && (2..=4).contains(&args.len())
        && let VirtualArg::Op(Operand::Const(index)) = args[1]
        && let Some(Zval::Str(mask)) = literals.get(index as usize)
    {
        emit_span(a, builtin, args, mask.as_bytes(), pinned_tables, miss);
    } else if builtin == FastBuiltin::StrStartsWith && args.len() == 2 {
        emit_varg_ptr(a, args[0], ARG0);
        emit_varg_ptr(a, args[1], ARG1);
        let done = emit_string_edge(a, abi, false, literal_needle(args[1], literals), miss);
        a.add_imm(ARG2, SP, OFF_SCRATCH_ZVAL as u16);
        a.call_abs(CALL_TMP, jit_str_starts_with as *const () as usize);
        a.cbz(RET0, miss);
        a.bind(done);
    } else {
        // Each direct string helper takes a fixed sequence of borrowed
        // pointers, with nulls for omitted arguments, then its result slot.
        let (arity, helper) = match (builtin, args.len()) {
            (FastBuiltin::SubstrCompare, 3..=5) => (5, jit_substr_compare as *const ()),
            (FastBuiltin::Strpos, 2..=3) => (3, jit_strpos as *const ()),
            (FastBuiltin::Substr, 2..=3) => (3, jit_substr as *const ()),
            (FastBuiltin::Strtolower, 1) => (1, jit_strtolower as *const ()),
            (FastBuiltin::Strtr, 3) => (3, jit_strtr_3arg as *const ()),
            _ => return emit_fast_builtin(a, vm, literals, builtin, args, miss),
        };
        let regs = [ARG0, ARG1, ARG2, ARG3, ARG4, ARG5];
        for (i, &reg) in regs[..arity].iter().enumerate() {
            emit_optional_input(a, args.get(i), reg);
        }
        a.add_imm(regs[arity], SP, OFF_SCRATCH_ZVAL as u16);
        a.call_abs(CALL_TMP, helper as usize);
        a.cbz(RET0, miss);
    }
}

fn emit_optional_input(a: &mut Assembler, arg: Option<&VirtualArg>, reg: Reg) {
    if let Some(&arg) = arg {
        emit_varg_ptr(a, arg, reg);
    } else {
        a.mov_imm64(reg, 0);
    }
}

/// A short rejection set fits in the memchr helper's packed word. Other
/// constant masks use a 256-bit table owned by the compiled method.
fn emit_span(
    a: &mut Assembler,
    builtin: FastBuiltin,
    args: &[VirtualArg],
    mask: &[u8],
    tables: &mut PinnedTables,
    miss: Label,
) {
    let mut bits = [0u64; 4];
    let mut packed = 0u64;
    let mut count = 0;
    for &byte in mask {
        let word = &mut bits[usize::from(byte >> 6)];
        let bit = 1 << (byte & 63);
        if *word & bit == 0 {
            *word |= bit;
            if count < 3 {
                packed |= u64::from(byte) << (8 * count);
            }
            count += 1;
        }
    }
    emit_varg_ptr(a, args[0], ARG0);
    emit_optional_input(a, args.get(2), ARG2);
    emit_optional_input(a, args.get(3), ARG3);
    if builtin == FastBuiltin::Strcspn && (1..=3).contains(&count) {
        a.mov_imm64(ARG1, packed | (count << 24));
        a.add_imm(ARG4, SP, OFF_SCRATCH_ZVAL as u16);
        a.call_abs(CALL_TMP, jit_strcspn_memchr as *const () as usize);
    } else {
        a.mov_imm64(ARG1, tables.pin(bits) as u64);
        a.mov_imm64(ARG4, u64::from(builtin == FastBuiltin::Strspn));
        a.add_imm(ARG5, SP, OFF_SCRATCH_ZVAL as u16);
        a.call_abs(CALL_TMP, jit_strspn_mask256 as *const () as usize);
    }
    a.cbz(RET0, miss);
}
