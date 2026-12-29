//! Select VM handlers and resume generated code at the first uncommitted opcode.

use super::{
    ARG0, ARG1, ARG2, ARG3, ARG4, ARG5, Assembler, CALL_TMP, Cond, EmitMode, Label,
    METHOD_NAME_LOWERCASE, MJ_SCR3, MJ_VM, Op, Opcode, Operand, RET0, RET1, ScalarOps, SlowSite,
    bind_fused_interior, emit_operand_ptr, is_readable_op, jit_do_fcall_framed, jit_exec_op_slow,
    jit_send_positional_framed, load_fi_or_depth, make_slow, path_base,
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

/// A final by-value offset argument can finish a pending call without
/// dispatching PATH_BEGIN. A failed probe keeps the path and key intact.
extern "C" fn send_offset<const SPAN: usize>(
    vm: &mut super::Vm<'_>,
    fi: usize,
    ip: usize,
) -> crate::jit::abi::SlowOpResult {
    use crate::jit::abi::SlowOpResult;
    let send = ip + SPAN;
    if !vm.timer.armed()
        && !vm.main_finished
        && vm.const_expr_loc.is_none()
        && vm.frames.len() == fi + 1
        && !vm.jit_has_pending_events()
        && !crate::builtins::pcntl::asynchronous_interrupts_enabled()
        && let Some(oa) = vm.frames[fi].oa().cloned()
        && vm.try_send_dimension(fi, &oa.ops, ip, send)
    {
        #[cfg(test)]
        OFFSET_SENDS.set(OFFSET_SENDS.get() + 1);
        // Growing the argument buffer can request an event at SEND.
        if vm.jit_has_pending_events() {
            let (next_ip, status) = vm.exec_single_op_for_jit(fi, send, |_, _, _| true);
            return SlowOpResult { next_ip, status };
        }
        return SlowOpResult {
            next_ip: send + 2,
            status: jit_do_fcall_framed(vm, fi, send + 1, &oa.ops[send + 1]),
        };
    }
    // SAFETY: the original path is still at its first opcode.
    unsafe { jit_exec_op_slow(vm, fi, ip) }
}

#[cfg(test)]
thread_local! {
    static OFFSET_SENDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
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
            if let Some(send) = super::Vm::dimension_send_end(ops, ip)
                && ops
                    .get(send + 1)
                    .is_some_and(|op| op.code == Opcode::DoFcall) =>
        {
            let helper = if send == ip + 2 {
                send_offset::<2> as *const ()
            } else {
                send_offset::<3> as *const ()
            };
            return Some((helper as usize, send + 2));
        }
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
            let helper = if dim.code != Opcode::AssignDimOp
                && matches!(dim.op2, Operand::Cv(_) | Operand::Tmp(_))
            {
                super::dim_write::property_dimension as *const ()
            } else {
                abi::jit_property_dimension as *const ()
            };
            return Some((helper as usize, ip + 3));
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

impl ScalarOps<'_> {
    pub(super) fn send_or_call(
        &self,
        a: &mut Assembler,
        slow_sites: &mut Vec<SlowSite>,
        ip: usize,
    ) -> Option<usize> {
        let ops = &self.oa.ops;
        let op = &ops[ip];
        let mode = self.mode;
        let lbl_dispatch_ip = self.dispatch;
        let lbl_exit_interp = self.exit_interp;
        let lbl_exit_frame_done = self.exit_frame_done;
        match op.code {
            // Keep consecutive sends and DO_FCALL together in the call-tail
            // bridge. The first send still needs to reserve argument storage.
            Opcode::SendVal
                if !mode.is_frameless()
                    && op.op2.is_unused()
                    && op.ext & crate::compile::expr::SEND_ARGS > 1
                    && matches!(op.op1, Operand::Tmp(_))
                    && ops.get(ip + 1).is_some_and(|next| {
                        !matches!(
                            next.code,
                            Opcode::SendVal
                                | Opcode::SendVar
                                | Opcode::SendVarEx
                                | Opcode::PathBegin
                                | Opcode::DoFcall
                        )
                    }) =>
            {
                let slow = make_slow(a, slow_sites, ip, ip + 1);
                a.mov(ARG0, MJ_VM);
                load_fi_or_depth(a, ARG1);
                a.mov_imm64(ARG2, ip as u64);
                a.call_abs(
                    CALL_TMP,
                    crate::jit::abi::jit_reserved_send as *const () as usize,
                );
                a.cbz(RET0, slow);
            }

            Opcode::DoFcall if !mode.is_frameless() => {
                // The method's immutable op array outlives its generated code.
                a.mov(ARG0, MJ_VM);
                load_fi_or_depth(a, ARG1);
                a.mov_imm64(ARG2, ip as u64);
                a.mov_imm64(ARG3, std::ptr::from_ref(op) as u64);
                a.call_abs(CALL_TMP, jit_do_fcall_framed as *const () as usize);
                let lbl_cont = a.label();
                a.cbz(RET0, lbl_cont);
                a.cmp_imm(RET0, 2);
                a.b_cond(Cond::Eq, lbl_exit_frame_done);
                a.mov_imm64(RET0, (ip + 1) as u64);
                a.b(lbl_exit_interp);
                a.bind(lbl_cont);
            }

            Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx
                if !mode.is_frameless()
                    && op.op2.is_unused()
                    && is_readable_op(op.op1)
                    && (op.ext & crate::compile::expr::SEND_ARGS) != 0 =>
            {
                let argno = (op.ext & crate::compile::expr::SEND_ARGS) as usize;
                let is_tmp = matches!(op.op1, Operand::Tmp(_));
                let is_send_var_ex_cv = op.code == Opcode::SendVarEx
                    && op.ext == argno as u32
                    && matches!(op.op1, Operand::Cv(_));
                let packed =
                    argno | (usize::from(is_tmp) << 24) | (usize::from(is_send_var_ex_cv) << 25);
                a.mov(ARG0, MJ_VM);
                load_fi_or_depth(a, ARG1);
                emit_operand_ptr(a, op.op1, ARG2);
                a.mov_imm64(ARG3, packed as u64);
                if let Some(call) = ops.get(ip + 1)
                    && call.code == Opcode::DoFcall
                    && !self.targets[ip + 1]
                {
                    a.mov_imm64(ARG4, ip as u64);
                    a.mov_imm64(ARG5, std::ptr::from_ref(call) as u64);
                    a.call_abs(
                        CALL_TMP,
                        crate::jit::abi::jit_send_and_call_framed as *const () as usize,
                    );
                    emit_framed_result(
                        a,
                        ip + 2,
                        self.labels,
                        lbl_dispatch_ip,
                        lbl_exit_interp,
                        lbl_exit_frame_done,
                    );
                    bind_fused_interior(a, mode, slow_sites, self.labels, ip + 1..ip + 2);
                    return Some(ip + 2);
                } else {
                    let slow = make_slow(a, slow_sites, ip, ip + 1);
                    a.call_abs(CALL_TMP, jit_send_positional_framed as *const () as usize);
                    a.cbz(RET0, slow);
                }
            }

            _ => return None,
        }
        Some(ip + 1)
    }
}

#[test]
fn pending_offset_sends_preserve_temporary_keys_and_reference_arguments() {
    let _request = crate::RequestGuard::begin();
    let mut vm = crate::Vm::new();
    vm.capture_output();
    let before = OFFSET_SENDS.get();
    assert_eq!(
        vm.run_direct(
            r#"
        class Packet {
            public $values = [4, 5];
            function run($fn, $i) {
                static $calls = 0; ++$calls;
                $a = [1, 2];
                return $fn($a[$i + 1]) . $fn($this->values[$i + 0]);
            }
        }
        function byValue($a) { return $a; }
        function byRef(&$a) { return ++$a; }
        $p = new Packet;
        for ($i=0; $i<160; ++$i) $v = $p->run('byValue', 0);
        echo $v, $p->run('byRef', 0), $p->values[0];
        set_error_handler(function () { echo 'missing'; });
        echo $p->run('byValue', 1);
    "#
        ),
        0
    );
    assert_eq!(vm.take_output(), b"24355missing5");
    assert!(
        OFFSET_SENDS.get() - before > 160,
        "{}",
        OFFSET_SENDS.get() - before
    );
}
