//! Select VM handlers and resume generated code at the first uncommitted opcode.

use super::{
    ARG0, ARG1, ARG2, ARG3, ARG4, ARG5, Assembler, CALL_TMP, Cond, EmitMode, Label,
    METHOD_NAME_LOWERCASE, MJ_SCR3, MJ_VM, Op, Opcode, Operand, RET0, RET1, ScalarOps, SlowSite,
    bind_fused_interior, emit_operand_ptr, is_readable_op, jit_do_fcall_framed, load_fi_or_depth,
    path_base,
};

/// The stub borrows the outgoing argument area and saves its own return
/// address. Both backends align the stack and reserve 32 bytes on entry.
/// No Rust activation spans the indirect branch to the child.
pub(super) fn emit_native_stub(a: &mut Assembler, frameless: bool) {
    use super::{MJ_SLOTS, MJ_TIMEOUT, OFF_ARGV, OFF_FE_ITERS, OFF_FI_OR_DEPTH, OFF_FL_LINK, SP};
    use crate::jit::abi::{NativeFrame, jit_enter_frame, jit_leave_frame};
    use std::mem::offset_of;
    const BASE: u32 = 32;
    const FRAME: u32 = BASE + OFF_ARGV;
    const TARGET: u32 = BASE + OFF_FE_ITERS;
    const {
        assert!(OFF_ARGV + size_of::<NativeFrame>() as u32 <= super::OFF_CV_OBJ);
    }
    let packet = |a: &mut Assembler| {
        a.add_imm(ARG2, SP, TARGET as u16);
        a.add_imm(ARG3, SP, FRAME as u16);
        if frameless {
            a.add_imm(ARG4, SP, (BASE + OFF_FL_LINK) as u16);
        } else {
            a.mov_imm64(ARG4, 0);
        }
    };
    a.enter_stub(MJ_SLOTS);
    a.mov(ARG0, MJ_VM);
    if frameless {
        a.mov_imm64(ARG1, 0);
    } else if let Some(fi) = super::MJ_FI {
        a.mov(ARG1, fi);
    } else {
        a.ldr(ARG1, SP, BASE + OFF_FI_OR_DEPTH);
    }
    packet(a);
    let enter = if frameless {
        jit_enter_frame::<true> as *const () as usize
    } else {
        jit_enter_frame::<false> as *const () as usize
    };
    a.call_abs(CALL_TMP, enter);
    // Zero and the two negative exit sentinels are already complete.
    let done = a.label();
    a.add_imm(MJ_SCR3, RET0, 2);
    a.cmp_imm(MJ_SCR3, 2);
    a.b_cond(Cond::Ls, done);
    a.mov(CALL_TMP, RET0);
    a.mov(ARG0, MJ_VM);
    a.ldr(ARG1, SP, FRAME + offset_of!(NativeFrame, index_ip) as u32);
    a.ldr(ARG2, SP, FRAME + offset_of!(NativeFrame, slots) as u32);
    a.ldr(ARG3, SP, FRAME + offset_of!(NativeFrame, receiver) as u32);
    a.mov(ARG4, MJ_TIMEOUT);
    a.add_imm(
        ARG5,
        SP,
        (FRAME + offset_of!(NativeFrame, result) as u32) as u16,
    );
    a.blr(CALL_TMP);
    a.mov(MJ_TIMEOUT, RET1);
    a.mov(ARG1, RET0);
    a.mov(ARG0, MJ_VM);
    packet(a);
    let leave = if frameless {
        jit_leave_frame::<true> as *const () as usize
    } else {
        jit_leave_frame::<false> as *const () as usize
    };
    a.call_abs(CALL_TMP, leave);
    a.bind(done);
    a.leave_stub(MJ_SLOTS);
}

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
    crate::jit::abi::jit_frame_op::<{ crate::jit::abi::SLOW_OP }>(vm, fi, ip)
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
        return Some((
            abi::jit_frame_op::<{ abi::PENDING_INIT }> as *const () as usize,
            ip + 1,
        ));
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
                abi::jit_frame_op::<{ Opcode::PathBegin as u16 }> as *const ()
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
                abi::jit_frame_op::<{ Opcode::FeResetR as u16 }> as *const () as usize,
                ip + 1 + usize::from(first),
            ));
        }
        // Keep the VM's fused fetch/echo path when available.
        Opcode::FeFetchR
            if !ops
                .get(ip + 1)
                .is_some_and(|next| next.code == Opcode::Echo) =>
        {
            abi::jit_frame_op::<{ Opcode::FeFetchR as u16 }> as *const ()
        }
        Opcode::RecvInit | Opcode::RecvVariadic => {
            abi::jit_frame_op::<{ Opcode::RecvInit as u16 }> as *const ()
        }
        Opcode::SendUnpack => abi::jit_frame_op::<{ Opcode::SendUnpack as u16 }> as *const (),
        Opcode::AssignOp if op.ext == Opcode::Concat as u32 => {
            abi::jit_frame_op::<{ Opcode::AssignOp as u16 }> as *const ()
        }
        Opcode::InitMethodCall if op.jmp == 0 => {
            abi::jit_frame_op::<{ Opcode::InitMethodCall as u16 }> as *const ()
        }
        Opcode::InitStaticMethodCall if op.class_call_span() == 0 => {
            abi::jit_frame_op::<{ Opcode::InitStaticMethodCall as u16 }> as *const ()
        }
        Opcode::InitStaticMethodCall => {
            return Some((
                abi::jit_frame_op::<{ Opcode::InitStaticMethodCall as u16 }> as *const () as usize,
                ip + op.class_call_span() as usize + 1,
            ));
        }
        Opcode::AssignObj | Opcode::AssignObjOp => {
            abi::jit_frame_op::<{ Opcode::AssignObj as u16 }> as *const ()
        }
        Opcode::New => {
            // A direct constructor consumes its SENDs and DO_FCALL.
            return Some((
                abi::jit_frame_op::<{ Opcode::New as u16 }> as *const () as usize,
                ip + op.class_call_span() as usize + 1,
            ));
        }
        Opcode::InitMethodCall if op.ext != 0 => {
            return Some((
                abi::jit_frame_op::<{ Opcode::InitMethodCall as u16 }> as *const () as usize,
                ip + op.jmp as usize + 1,
            ));
        }
        Opcode::InitFcallByName | Opcode::InitNsFcallByName if op.jmp != 0 => {
            return Some((
                abi::jit_frame_op::<{ Opcode::InitFcallByName as u16 }> as *const () as usize,
                ip + op.jmp as usize + 1,
            ));
        }
        // Other flags can select a fused path argument in try_jit_dispatch.
        Opcode::InitFcallByName | Opcode::InitNsFcallByName if op.ext == 0 => {
            abi::jit_frame_op::<{ Opcode::InitFcallByName as u16 }> as *const ()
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
            crate::jit::abi::jit_frame_op::<{ crate::jit::abi::SLOW_OP }> as *const () as usize,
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
                emit_framed_handler(
                    a,
                    crate::jit::abi::jit_frame_op::<{ Opcode::SendVal as u16 }> as *const ()
                        as usize,
                    ip,
                    ip + 1,
                    self.labels,
                    lbl_dispatch_ip,
                    lbl_exit_interp,
                    lbl_exit_frame_done,
                );
            }

            Opcode::DoFcall if !mode.is_frameless() => {
                a.mov(ARG0, MJ_VM);
                load_fi_or_depth(a, ARG1);
                a.mov_imm64(ARG2, 0);
                a.mov_imm64(ARG3, 0);
                a.mov_imm64(ARG4, ip as u64);
                a.mov_imm64(ARG5, std::ptr::from_ref(op) as u64);
                a.call_abs(
                    CALL_TMP,
                    crate::jit::abi::jit_send_or_call::<false, true> as *const () as usize,
                );
                emit_framed_result(
                    a,
                    ip + 1,
                    self.labels,
                    lbl_dispatch_ip,
                    lbl_exit_interp,
                    lbl_exit_frame_done,
                );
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
                        crate::jit::abi::jit_send_or_call::<true, true> as *const () as usize,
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
                    a.mov_imm64(ARG4, ip as u64);
                    a.mov_imm64(ARG5, 0);
                    a.call_abs(
                        CALL_TMP,
                        crate::jit::abi::jit_send_or_call::<true, false> as *const () as usize,
                    );
                    emit_framed_result(
                        a,
                        ip + 1,
                        self.labels,
                        lbl_dispatch_ip,
                        lbl_exit_interp,
                        lbl_exit_frame_done,
                    );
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

#[cfg(test)]
mod native_tests {
    use crate::{jit::abi::NATIVE_FRAMES, vm::Vm};

    #[test]
    fn inherited_scope_trace_and_throwing_child_keep_parent_locals() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        vm.capture_output();
        NATIVE_FRAMES.set([0; 2]);
        let status = vm.run_direct(
            r#"
            class Token { function __destruct() { echo "drop:"; } }
            class Base {
                function inspect($n) {
                    static $v = 9;
                    if ($n > 0) return $v;
                    $local = new Token;
                    $trace = debug_backtrace();
                    echo static::class, ":", $trace[1]["function"], ":", $trace[1]["args"][1], ":";
                    throw new Exception("caught");
                }
            }
            class Derived extends Base {}
            function viaFast($o, $n) {
                try { return $o->inspect($n); }
                catch (Exception $e) { return $e->getMessage(); }
            }
            function viaFrame($o, $n, &$calls) {
                ++$calls;
                try { return $o->inspect($n); }
                catch (Exception $e) { return $e->getMessage(); }
            }
            $o = new Derived;
            $calls = 0;
            for ($i=0; $i<120; ++$i) $o->inspect(1);
            for ($i=0; $i<180; ++$i) {
                viaFast($o, 1);
                viaFrame($o, 1, $calls);
            }
            echo viaFast($o, -2), ":", viaFrame($o, -3, $calls), ":", $calls;
        "#,
        );
        assert_eq!(
            String::from_utf8_lossy(&vm.take_output()),
            "Derived:viaFast:-2:drop:caught:Derived:viaFrame:-3:drop:caught:181"
        );
        assert_eq!(status, 0);
        let counts = NATIVE_FRAMES.get();
        assert!(counts.iter().all(|&n| n > 100), "{counts:?}");
    }

    #[test]
    fn recursive_direct_function_keeps_depth_across_vm_reentry() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        vm.capture_output();
        NATIVE_FRAMES.set([0; 2]);
        let status = vm.run_direct(
            r#"
            function descend($n) {
                static $v = 0;
                if ($n == 0) return count(debug_backtrace(DEBUG_BACKTRACE_IGNORE_ARGS));
                return descend($n - 1);
            }
            for ($i=0; $i<120; ++$i) descend(1);
            echo descend(70), ":", descend(3);
        "#,
        );
        assert_eq!(status, 0);
        assert_eq!(vm.take_output(), b"71:4");
        assert!(NATIVE_FRAMES.get()[0] > 50);
    }

    #[test]
    fn expired_timer_replays_before_moving_a_temporary() {
        use crate::jit::abi::{FramedCallTarget, jit_enter_frame};
        use crate::zval::Zval;
        use std::mem::MaybeUninit;
        use std::time::{Duration, Instant};

        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        assert_eq!(
            vm.run_direct(
                "function target($v) { static $n = 0; return $v; }
            for ($i=0; $i<120; ++$i) target($i);"
            ),
            0
        );
        let func = vm.find_function(b"target").unwrap();
        let oa = func.op_array().unwrap();
        assert_ne!(oa.jit().method_entry.get(), 0);
        let fi = vm.frames.len();
        vm.frames
            .push(crate::vm::Frame::new(func.clone(), Some(oa.clone())));
        let mut tmp = Zval::str("still live");
        let mut out = Zval::Long(-1);
        let mut packet = FramedCallTarget {
            func: &func,
            oa,
            this_obj: std::ptr::null(),
            call_line: 1,
            out_ret: &mut out,
            argc_and_resume: (1 << 40) | (1 << 32) | 5,
            argv: [MaybeUninit::uninit(); 8],
        };
        packet.argv[0].write(&raw mut tmp);
        let mut scratch = MaybeUninit::uninit();
        vm.timer.set_hard(0);
        vm.timer.set_timeout(1);
        let deadline = Instant::now() + Duration::from_secs(5);
        while !vm.timer.expired() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(vm.timer.expired());
        let status =
            unsafe { jit_enter_frame::<false>(&mut vm, fi, &packet, scratch.as_mut_ptr(), None) };
        vm.timer.set_timeout(0);
        assert_eq!(status, 0);
        assert_eq!(vm.frames.len(), fi + 1);
        assert_eq!(vm.frames[fi].ip, 0);
        assert!(matches!(tmp, Zval::Str(s) if s.as_bytes() == b"still live"));
        assert!(matches!(out, Zval::Long(-1)));
    }

    #[test]
    fn timer_armed_by_child_resumes_once_and_preserves_result() {
        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        vm.capture_output();
        NATIVE_FRAMES.set([0; 2]);
        let status = vm.run_direct(
            r#"
            function arm($enable) {
                static $seq = 0;
                if ($enable) set_time_limit(60);
                return ++$seq;
            }
            function outer($enable) { return arm($enable) + 1; }
            for ($i=0; $i<120; ++$i) arm(false);
            for ($i=0; $i<180; ++$i) outer(false);
            echo outer(true), ":", outer(false), ":";
            set_time_limit(0);
            echo outer(false);
        "#,
        );
        assert_eq!(status, 0);
        assert_eq!(vm.take_output(), b"302:303:304");
        assert!(NATIVE_FRAMES.get()[1] > 100, "{:?}", NATIVE_FRAMES.get());
    }
}
