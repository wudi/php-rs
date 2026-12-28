//! Select VM handlers and resume generated code at the first uncommitted opcode.

use super::{
    ARG0, ARG1, ARG2, Assembler, CALL_TMP, Cond, EmitMode, Label, METHOD_NAME_LOWERCASE, MJ_SCR3,
    MJ_VM, Op, Opcode, Operand, RET0, RET1, is_readable_op, jit_exec_op_slow, load_fi_or_depth,
    path_base,
};

fn pending_init(op: &Op) -> bool {
    match op.code {
        Opcode::InitMethodCall => op.jmp == 0 && op.ext & !METHOD_NAME_LOWERCASE != 0,
        Opcode::InitFcallByName | Opcode::InitNsFcallByName => op.jmp == 0 && op.ext == 0,
        Opcode::InitStaticMethodCall => {
            op.jmp != 0
                && matches!(op.op1, Operand::Const(_))
                && op.class_call_span() == 0
                && op.ext & crate::opcode::PARENT_HOOK == 0
        }
        _ => false,
    }
}

/// A call with an argument expression cannot be virtualized as a whole.
/// Keep its pending target in the VM, but lower each contiguous group
/// of positional sends as one operation with a single by-value guard.
pub(super) fn positional_run(ops: &[Op], ip: usize, targets: &[bool]) -> Option<(usize, usize)> {
    use crate::compile::expr::{SEND_ARGS, SEND_FROM_CALL, SEND_VAL_EX};
    let init = pending_init(&ops[ip]);
    if !init
        && !matches!(
            ops[ip].code,
            Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx
        )
    {
        return None;
    }
    let start = ip + usize::from(init);
    let first = ops.get(start)?.ext & SEND_ARGS;
    if first == 0 || (init && first != 1) {
        return None;
    }
    let mut end = start;
    while let Some(send) = ops.get(end)
        && end - start < crate::opcode::MAX_ADJACENT_ARGS as usize
        && (end == ip || !targets[end])
        && matches!(
            send.code,
            Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx
        )
        && send.op2.is_unused()
        && send.ext & !(SEND_ARGS | SEND_FROM_CALL | SEND_VAL_EX) == 0
        && send.ext & SEND_ARGS == first + (end - start) as u32
        && is_readable_op(send.op1)
    {
        end += 1;
    }
    if end - ip < 2 {
        return None;
    }
    let invoke = ops
        .get(end)
        .is_some_and(|op| op.code == Opcode::DoFcall && !targets[end]);
    Some((start, end + usize::from(invoke)))
}

pub(super) fn framed_handler(ops: &[Op], ip: usize) -> Option<(usize, usize)> {
    use crate::jit::abi;
    let op = ops.get(ip)?;
    // Preserve the VM's fused sends and adjacent call spans. A named
    // static cache entry needs no late-bound or lexical scope lookup.
    if pending_init(op)
        && ops.get(ip + 1).is_some_and(|next| {
            !matches!(
                next.code,
                Opcode::SendVal
                    | Opcode::SendVar
                    | Opcode::SendVarEx
                    | Opcode::PathBegin
                    | Opcode::DoFcall
            )
        })
    {
        return Some((abi::jit_begin_pending as *const () as usize, ip + 1));
    }
    let handler = match op.code {
        Opcode::PathBegin
            if matches!(
                (op.ext, op.op1),
                (path_base::THIS, Operand::Unused) | (path_base::VAR, Operand::Cv(_))
            ) && let Some(prop) = ops.get(ip + 1)
                && prop.code == Opcode::PathObj
                && matches!(prop.op2, Operand::Const(_))
                && let Some(dim) = ops.get(ip + 2)
                && dim.op1 == Operand::Path
                && matches!(
                    dim.code,
                    Opcode::AssignDim | Opcode::AssignDimOp | Opcode::UnsetDim
                ) =>
        {
            return Some((abi::jit_property_dimension as *const () as usize, ip + 3));
        }
        Opcode::FeResetR => {
            // A nonempty native cursor can commit its first fetch in the
            // reset bridge. Empty and callback-backed cursors return their
            // actual IP through the checked dispatch below.
            let first = ops.get(ip + 1).is_some_and(|fetch| {
                fetch.code == Opcode::FeFetchR
                    && fetch.op1 == op.result
                    && abi::FirstFetch::new(fetch).is_some()
            });
            return Some((
                abi::jit_reset_iterator as *const () as usize,
                ip + 1 + usize::from(first),
            ));
        }
        // Keep the VM's fused fetch/echo path when available.
        Opcode::FeFetchR
            if !ops
                .get(ip + 1)
                .is_some_and(|next| next.code == Opcode::Echo) =>
        {
            abi::jit_fetch_iterator as *const ()
        }
        Opcode::RecvInit | Opcode::RecvVariadic => abi::jit_receive as *const (),
        Opcode::SendUnpack => abi::jit_unpack as *const (),
        Opcode::AssignOp if op.ext == Opcode::Concat as u32 => abi::jit_concat_assign as *const (),
        Opcode::InitMethodCall if op.jmp == 0 => abi::jit_begin_method as *const (),
        Opcode::InitStaticMethodCall if op.class_call_span() == 0 => {
            abi::jit_begin_static as *const ()
        }
        Opcode::InitStaticMethodCall => {
            return Some((
                abi::jit_adjacent_static as *const () as usize,
                ip + op.class_call_span() as usize + 1,
            ));
        }
        Opcode::AssignObj | Opcode::AssignObjOp => abi::jit_assign_property as *const (),
        Opcode::New => {
            // A direct constructor consumes its SENDs and DO_FCALL.
            return Some((
                abi::jit_begin_new as *const () as usize,
                ip + op.class_call_span() as usize + 1,
            ));
        }
        Opcode::InitMethodCall if op.ext != 0 => {
            return Some((
                abi::jit_adjacent_call::<true> as *const () as usize,
                ip + op.jmp as usize + 1,
            ));
        }
        Opcode::InitFcallByName | Opcode::InitNsFcallByName if op.jmp != 0 => {
            return Some((
                abi::jit_adjacent_call::<false> as *const () as usize,
                ip + op.jmp as usize + 1,
            ));
        }
        // Other flags can select a fused path argument in try_jit_dispatch.
        Opcode::InitFcallByName | Opcode::InitNsFcallByName if op.ext == 0 => {
            abi::jit_begin_function as *const ()
        }
        _ => return None,
    };
    Some((handler as usize, ip + 1))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn emit_framed_handler(
    a: &mut Assembler,
    handler: usize,
    ip: usize,
    expected_next: usize,
    op_labels: &[Label],
    lbl_dispatch_ip: Label,
    lbl_exit_interp: Label,
    lbl_exit_frame_done: Label,
) {
    a.mov(ARG0, MJ_VM);
    load_fi_or_depth(a, ARG1);
    a.mov_imm64(ARG2, ip as u64);
    a.call_abs(CALL_TMP, handler);
    emit_framed_result(
        a,
        expected_next,
        op_labels,
        lbl_dispatch_ip,
        lbl_exit_interp,
        lbl_exit_frame_done,
    );
}

pub(super) fn emit_framed_result(
    a: &mut Assembler,
    expected_next: usize,
    op_labels: &[Label],
    lbl_dispatch_ip: Label,
    lbl_exit_interp: Label,
    lbl_exit_frame_done: Label,
) {
    let lbl_ok = a.label();
    a.cbz(RET1, lbl_ok);
    a.cmp_imm(RET1, 2);
    a.b_cond(Cond::Eq, lbl_exit_frame_done);
    a.b(lbl_exit_interp);
    a.bind(lbl_ok);
    if expected_next < op_labels.len() {
        if expected_next < 4096 {
            a.cmp_imm(RET0, expected_next as u16);
        } else {
            a.mov_imm64(MJ_SCR3, expected_next as u64);
            a.cmp(RET0, MJ_SCR3);
        }
        a.b_cond(Cond::Eq, op_labels[expected_next]);
    }
    a.b(lbl_dispatch_ip);
}

#[allow(clippy::too_many_arguments)]
pub(super) fn emit_op_slow(
    a: &mut Assembler,
    mode: EmitMode,
    ip: usize,
    expected_next: usize,
    op_labels: &[Label],
    lbl_dispatch_ip: Label,
    lbl_exit_interp: Label,
    lbl_exit_frame_done: Label,
) {
    #[cfg(feature = "jit-profile")]
    a.region("slow", Some(ip));
    match mode {
        EmitMode::Framed => emit_framed_handler(
            a,
            jit_exec_op_slow as *const () as usize,
            ip,
            expected_next,
            op_labels,
            lbl_dispatch_ip,
            lbl_exit_interp,
            lbl_exit_frame_done,
        ),
        EmitMode::Frameless { .. } => {
            a.mov_imm64(ARG2, ip as u64);
            a.b(lbl_dispatch_ip);
        }
    }
}
