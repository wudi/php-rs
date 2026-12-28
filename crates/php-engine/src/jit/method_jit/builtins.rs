//! Borrowed builtin arguments and scalar fast paths shared by both method tiers.

use super::{
    ARG0, ARG1, ARG2, ARG3, ARG4, ARG5, Assembler, CALL_TMP, Cond, FastBuiltin, Label, MJ_SCR0,
    MJ_SCR2, MJ_SCR3, MJ_SLOTS, MJ_VM, OFF_ARG_PTRS, OFF_INT_ARG, OFF_SCRATCH_ZVAL, Op, Opcode,
    Operand, RET0, RET1, SP, VirtualArg, Vm, Zval, ZvalAbi, emit_guard_scalar_slot,
    emit_integer_argument, emit_operand_ptr, emit_retain_plain, emit_varg_ptr,
    request::emit_scalar_inputs,
};
use crate::jit::abi;

pub(super) fn emit_builtin_inputs(a: &mut Assembler, args: &[VirtualArg]) {
    for (&arg, reg) in args.iter().zip([ARG3, ARG4, ARG5]) {
        emit_varg_ptr(a, arg, reg);
    }
}

/// Keep a getter or another previously sent temporary live through the
/// builtin. A final integer expression uses scratch in either slot layout,
/// so a getter can still be promoted into the enclosing user call.
pub(super) fn final_arithmetic(
    ops: &[Op],
    ip: usize,
    end: usize,
    targets: &[bool],
    sends: &[(Opcode, VirtualArg)],
    produced: &[u32],
) -> Option<VirtualArg> {
    let [op, send, call, ..] = &ops[ip..end] else {
        return None;
    };
    let Operand::Tmp(dst) = op.result else {
        return None;
    };
    if !matches!(op.op1, Operand::Cv(_) | Operand::Const(_))
        || !matches!(op.op2, Operand::Cv(_) | Operand::Const(_))
        || targets[ip + 1]
        || send.code != Opcode::SendVal
        || send.op1 != op.result
        || !send.op2.is_unused()
        || call.code != Opcode::DoFcall
    {
        return None;
    }
    let shared = produced.contains(&dst);
    if !sends.iter().any(|(_, arg)| {
        matches!(arg, VirtualArg::Op(Operand::Tmp(t)) if produced.contains(t) && (!shared || *t == dst))
    }) {
        return None;
    }
    Some(VirtualArg::Arithmetic {
        elided: (!shared).then_some(dst),
        code: op.code,
        lhs: op.op1,
        rhs: op.op2,
    })
}

pub(super) fn emit_final_arithmetic(
    a: &mut Assembler,
    abi: &ZvalAbi,
    literals: &[Zval],
    args: &[VirtualArg],
    lbl_abort: Label,
) {
    if let Some(&VirtualArg::Arithmetic {
        elided,
        code,
        lhs,
        rhs,
    }) = args.last()
    {
        if let Some(slot) = elided {
            emit_guard_scalar_slot(a, abi, MJ_SLOTS, slot, lbl_abort);
        }
        emit_integer_argument(a, abi, literals, code, lhs, rhs, lbl_abort);
        a.mov_imm64(MJ_SCR0, abi.raw_long_tag_word);
        a.stp(MJ_SCR0, MJ_SCR2, SP, OFF_INT_ARG as i32);
    }
}

enum TrimMask<'a> {
    Default,
    Literal(&'a [u8]),
}

impl TrimMask<'_> {
    /// Only prove that the edge cannot change. Delegate control bytes to
    /// the default implementation, including the ones outside its mask.
    fn guard_edge(&self, a: &mut Assembler, fallback: Label) {
        match self {
            Self::Default => {
                a.cmp_w_imm(MJ_SCR0, b' '.into());
                a.b_cond(Cond::Ls, fallback);
            }
            Self::Literal(bytes) => {
                for &byte in *bytes {
                    a.cmp_w_imm(MJ_SCR0, byte.into());
                    a.b_cond(Cond::Eq, fallback);
                }
            }
        }
    }
}

/// Integer division, single-byte ordinals and unchanged trims need no
/// allocation or conversion. Keep the argument registers intact until
/// every guard succeeds so the borrowed builtin can handle other inputs.
fn emit_scalar_builtin(
    a: &mut Assembler,
    vm: &Vm<'_>,
    builtin: FastBuiltin,
    args: &[VirtualArg],
    literals: &[Zval],
) -> Option<Label> {
    use crate::kernel::string::{BUFFER_BIN, HEADER_SIZE, PhpStringHeader};
    let trim = match (builtin, args) {
        (FastBuiltin::Ord, [_]) | (FastBuiltin::Intdiv, [_, _]) => None,
        (FastBuiltin::Trim | FastBuiltin::Ltrim | FastBuiltin::Rtrim, [_]) => {
            Some(TrimMask::Default)
        }
        (
            FastBuiltin::Trim | FastBuiltin::Ltrim | FastBuiltin::Rtrim,
            [_, VirtualArg::Op(Operand::Const(i))],
        ) => {
            let Zval::Str(chars) = literals.get(*i as usize)? else {
                return None;
            };
            let bytes = chars.as_bytes();
            // Keep the instruction count bounded and leave range parsing
            // and diagnostics to the builtin.
            if bytes.len() > 4 || bytes.contains(&b'.') {
                return None;
            }
            Some(TrimMask::Literal(bytes))
        }
        _ => return None,
    };
    let abi = ZvalAbi::get();
    let fallback = a.label();
    let done = a.label();
    emit_scalar_inputs(a, vm, args, fallback);
    if builtin != FastBuiltin::Intdiv {
        a.ldrb(MJ_SCR0, ARG3, 0);
        a.cmp_w_imm(MJ_SCR0, abi.str_tag_limit.into());
        a.b_cond(Cond::Hs, fallback);
        a.ldr(MJ_SCR3, ARG3, 8);
        a.ldr_w(
            MJ_SCR2,
            MJ_SCR3,
            std::mem::offset_of!(PhpStringHeader, len) as u32,
        );
        a.ldrb(
            MJ_SCR0,
            MJ_SCR3,
            std::mem::offset_of!(PhpStringHeader, bin) as u32,
        );
        a.cmp_w_imm(MJ_SCR0, BUFFER_BIN.into());
        a.b_cond(Cond::Eq, fallback);
        if let Some(mask) = trim {
            // A nonempty string with neither requested edge matching
            // retains its original allocation. Clone after the last guard.
            a.cbz_w(MJ_SCR2, fallback);
            if builtin != FastBuiltin::Rtrim {
                a.ldrb(MJ_SCR0, MJ_SCR3, HEADER_SIZE as u32);
                mask.guard_edge(a, fallback);
            }
            if builtin != FastBuiltin::Ltrim {
                a.add(MJ_SCR3, MJ_SCR3, MJ_SCR2);
                a.ldrb(MJ_SCR0, MJ_SCR3, HEADER_SIZE as u32 - 1);
                mask.guard_edge(a, fallback);
            }
            a.mov_imm64(MJ_SCR0, vm.safepoint.as_ptr() as u64);
            a.ldrb(MJ_SCR0, MJ_SCR0, 0);
            a.cbnz_w(MJ_SCR0, fallback);
            a.ldp(RET0, RET1, ARG3, 0);
            emit_retain_plain(a, abi, 0xffff);
            a.stp(RET0, RET1, SP, OFF_SCRATCH_ZVAL as i32);
            a.b(done);
            a.bind(fallback);
            return Some(done);
        }
        a.cmp_w_imm(MJ_SCR2, 1);
        a.b_cond(Cond::Ne, fallback);
        a.ldrb(MJ_SCR2, MJ_SCR3, HEADER_SIZE as u32);
    } else {
        for arg in [ARG3, ARG4] {
            a.ldrb(MJ_SCR0, arg, 0);
            a.cmp_w_imm(MJ_SCR0, abi.tag_long.into());
            a.b_cond(Cond::Ne, fallback);
        }
        a.ldr(MJ_SCR0, ARG3, 8);
        a.ldr(MJ_SCR3, ARG4, 8);
        a.cbz(MJ_SCR3, fallback);
        // Delegate -1 as well, since MIN / -1 raises ArithmeticError.
        a.add_imm(MJ_SCR2, MJ_SCR3, 1);
        a.cbz(MJ_SCR2, fallback);
        a.sdiv(MJ_SCR2, MJ_SCR0, MJ_SCR3);
    }
    a.mov_imm64(MJ_SCR0, abi.raw_long_tag_word);
    a.stp(MJ_SCR0, MJ_SCR2, SP, OFF_SCRATCH_ZVAL as i32);
    a.b(done);
    a.bind(fallback);
    Some(done)
}

/// Top-level and nested calls share the same borrowed argument layout.
/// Callers guard property access and keep all inputs live through the call.
pub(super) fn emit_fast_builtin(
    a: &mut Assembler,
    vm: &Vm<'_>,
    literals: &[Zval],
    builtin: FastBuiltin,
    args: &[VirtualArg],
    abort: Label,
) {
    debug_assert!((1..=5).contains(&args.len()));
    let projected = args.iter().enumerate().find_map(|(index, arg)| match arg {
        VirtualArg::ThisDim { key, .. } => Some((index, *key)),
        _ => None,
    });
    if projected.is_none() && args.len() <= 3 {
        let helper = match args.len() {
            1 => abi::jit_builtin_one as *const (),
            2 => abi::jit_builtin_two as *const (),
            3 => abi::jit_builtin_three as *const (),
            _ => unreachable!(),
        };
        let done = emit_scalar_builtin(a, vm, builtin, args, literals);
        if done.is_none() {
            emit_builtin_inputs(a, args);
        }
        a.mov(ARG0, MJ_VM);
        a.mov_imm64(ARG1, (builtin as u8) as u64);
        a.add_imm(ARG2, SP, OFF_SCRATCH_ZVAL as u16);
        a.call_abs(CALL_TMP, helper as usize);
        a.cbz(RET0, abort);
        if let Some(done) = done {
            a.bind(done);
        }
        return;
    }
    for (idx, &arg) in args.iter().enumerate() {
        emit_varg_ptr(a, arg, MJ_SCR0);
        a.str(MJ_SCR0, SP, OFF_ARG_PTRS + (idx as u32) * 8);
    }
    let (helper, layout) = if let Some((index, key)) = projected {
        emit_operand_ptr(a, key, ARG5);
        (
            abi::jit_builtin_with_offset as *const (),
            args.len() | (index << 8),
        )
    } else {
        (abi::jit_eval_fast_builtin as *const (), args.len())
    };
    a.mov(ARG0, MJ_VM);
    a.mov_imm64(ARG1, (builtin as u8) as u64);
    a.mov_imm64(ARG2, layout as u64);
    a.add_imm(ARG3, SP, OFF_ARG_PTRS as u16);
    // The helper writes the result only on success. Abort never reads it.
    a.add_imm(ARG4, SP, OFF_SCRATCH_ZVAL as u16);
    a.call_abs(CALL_TMP, helper as usize);
    a.cbz(RET0, abort);
}

pub(super) fn emit_split_first(
    a: &mut Assembler,
    plan: &crate::vm::calls_fast::split::SplitFirst,
    miss: Label,
) {
    a.mov(ARG0, MJ_VM);
    a.mov_imm64(ARG1, u64::from(plan.delimiter));
    a.slot_addr(ARG2, MJ_SLOTS, plan.input);
    a.mov_imm64(ARG3, plan.consumer as u64);
    a.slot_addr(ARG4, MJ_SLOTS, plan.result);
    a.call_abs(CALL_TMP, abi::jit_split_first as *const () as usize);
    a.cbz(RET0, miss);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jit::memory::emit_code;
    use crate::jit::method_jit::{
        EmitMode, PinnedTables, VirtualInterOp, analyze_inlined_leaf_calls,
        analyze_virtual_builtin_calls, analyze_virtual_user_calls, collect_jump_targets,
    };

    #[test]
    fn trim_guards_cover_all_bytes_on_the_native_backend() {
        let _request = crate::RequestGuard::begin();
        let _vm = Vm::new();
        for bytes in [None, Some(&b" \t"[..]), Some(&b"\0\x7f\x80\xff"[..])] {
            let mut a = Assembler::new();
            let fallback = a.label();
            a.mov(MJ_SCR0, ARG0);
            bytes
                .map_or(TrimMask::Default, TrimMask::Literal)
                .guard_edge(&mut a, fallback);
            a.mov_imm64(RET0, 1);
            a.ret();
            a.bind(fallback);
            a.mov_imm64(RET0, 0);
            a.ret();
            let (entry, _) = emit_code(a.finish().unwrap()).unwrap();
            // SAFETY: This leaf takes one zero-extended byte and returns a word.
            let unchanged: extern "C" fn(usize) -> usize = unsafe { std::mem::transmute(entry) };
            for byte in 0..=255u8 {
                let hit = bytes.map_or(byte > b' ', |mask| !mask.contains(&byte));
                assert_eq!(unchanged(byte.into()), usize::from(hit), "{byte}");
            }
        }
    }

    #[test]
    fn getter_and_arithmetic_feed_one_native_user_call() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        vm.capture_output();
        assert_eq!(
            vm.run_direct(
                r#"
            class Buffer {
                public string $text = 'sample';
                function read(): string { return $this->text; }
                function wrap(string $s): string { return '[' . $s . ']'; }
            }
            function cut($b, $n) { return $b->wrap(substr($b->read(), 0, -$n)); }
            $b = new Buffer;
            for ($i = 0; $i < 180; ++$i) $v = cut($b, 2);
            echo $v;
        "#
            ),
            0
        );
        assert_eq!(vm.take_output(), b"[samp]");
        let oa = vm.functions[b"cut".as_slice()].op_array().unwrap();
        let targets = collect_jump_targets(oa);
        let mut tables = PinnedTables::default();
        let mut cold = Vec::new();
        let leaves = analyze_inlined_leaf_calls(&vm, oa, &targets, &mut cold);
        let builtins = analyze_virtual_builtin_calls(
            &vm,
            oa,
            None,
            None,
            &leaves,
            &targets,
            &mut tables,
            &mut cold,
        );
        let calls = analyze_virtual_user_calls(
            &vm,
            oa,
            None,
            None,
            EmitMode::Framed,
            &builtins,
            &leaves,
            &targets,
            &mut tables,
            &mut cold,
        );
        assert!(calls.values().any(|call| {
            matches!(&call.inter_ops[..],
                [VirtualInterOp::Leaf(_, slot), VirtualInterOp::NestedBuiltin { args, dst_tmp, .. }]
                if slot == dst_tmp && matches!(args.last(), Some(VirtualArg::Arithmetic { elided: Some(t), .. }) if t != slot))
        }));
    }
}
