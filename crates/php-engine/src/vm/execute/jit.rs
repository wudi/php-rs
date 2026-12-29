//! Interpreter dispatch for native JIT calls, child frames and side exits.

use super::DispatchCursor;
use super::slots::write_slot_fast;
use crate::opcode::{Op, OpArray, OpArrayRef, Opcode, Operand};
use crate::vm::{FrameFunc, Vm, fflags};

impl Vm<'_> {
    /// A borrowed declaration is pinned by the request or the synchronous
    /// native caller. A closure may instead be anchored by this frame alone.
    /// Scope the uncounted handle to this entry, including any side exit.
    #[inline(always)]
    pub(crate) fn with_jit_body<R>(
        &mut self,
        fi: usize,
        run: impl FnOnce(&mut Self, &OpArrayRef) -> R,
    ) -> Option<R> {
        let frame = &self.frames[fi];
        let declaration;
        let owned;
        let body = if frame.jit_borrows_declaration() {
            declaration = FrameFunc::borrowed(frame.func.as_func_ref());
            declaration.op_array()?
        } else {
            owned = frame.oa()?.clone();
            &owned
        };
        Some(run(self, body))
    }

    #[inline(always)]
    fn jit_fusion_enabled(&self, cursor: &DispatchCursor<'_>) -> bool {
        cursor.can_fuse
            && self.const_expr_loc.is_none()
            && !self.main_finished
            && !self.timer.armed()
            && !crate::builtins::pcntl::asynchronous_interrupts_enabled()
    }

    #[inline]
    fn can_fuse_jit_next_op(&self, fi: usize, cursor: &DispatchCursor<'_>) -> bool {
        self.frames.len() == fi + 1
            && self.frames[fi].ip as usize == cursor.ip + 1
            && self.delayed_oom.is_none()
            && self.safepoint.get() == 0
            && self.exception.is_none()
            && !self.exiting
            && !self.bailout
            && self.jit_fusion_enabled(cursor)
    }

    #[inline(always)]
    pub(super) fn jit_has_local_events(&self) -> bool {
        // Test the local flags together. The caller selects the signal poll
        // for a single instruction or for a fused sequence.
        self.exception.is_some()
            | self.exiting
            | self.bailout
            | self.abandoning
            | self.delayed_oom.is_some()
            | (self.safepoint.get() != 0)
    }

    #[inline]
    pub(crate) fn jit_has_pending_events(&self) -> bool {
        self.jit_has_local_events() || crate::builtins::pcntl::interrupt_requested()
    }

    /// An isolated positional SEND can fill an existing argument slot without
    /// allocating or entering PHP. A miss leaves the temporary and IP intact.
    pub(crate) fn try_jit_reserved_send(&mut self, fi: usize, ip: usize) -> bool {
        if self.jit_has_local_events()
            || self.timer.armed()
            || crate::builtins::pcntl::asynchronous_interrupts_enabled()
        {
            return false;
        }
        let state = &mut **self;
        let frame = &mut state.frames[fi];
        let Some(call) = frame.calls.last_mut() else {
            return false;
        };
        let oa = frame.func.op_array().unwrap();
        let op = &oa.ops[ip];
        debug_assert!(op.code == Opcode::SendVal && op.op2.is_unused());
        if call.args.len() >= call.args.capacity()
            || !call.try_send_positional(&mut state.slot_pool, &mut frame.slots, &oa.literals, op)
        {
            return false;
        }
        frame.ip = ip as u32 + 1;
        true
    }

    /// Continue in the VM when the loop body consists of a single echo.
    /// Both operations can run PHP. Publish each site before entering it and
    /// return to finish_opcode at that site if it leaves any events pending.
    fn jit_fetch_and_echo<'a>(&mut self, fi: usize, cursor: &mut DispatchCursor<'a>, echo: &'a Op) {
        let fetch = cursor.op;
        let ip = cursor.ip;
        let repeats = cursor
            .ops
            .get(ip + 2)
            .is_some_and(|jump| jump.code == Opcode::Jmp && jump.jmp as usize == ip);
        loop {
            self.op_fe_fetch(fi, fetch);
            if cursor.timeout_countdown <= 1
                || self.abandoning
                || !self.can_fuse_jit_next_op(fi, cursor)
            {
                return;
            }
            cursor.ip = ip + 1;
            cursor.op = echo;
            cursor.timeout_countdown -= 1;
            self.frames[fi].ip = ip as u32 + 2;
            self.op_echo(fi, echo);

            // Charge both ECHO and the backedge. Leave the jump to native
            // code when the budget is spent or a callback armed a timer.
            if !repeats
                || cursor.timeout_countdown <= 2
                || self.abandoning
                || !self.can_fuse_jit_next_op(fi, cursor)
            {
                return;
            }
            cursor.ip = ip;
            cursor.op = fetch;
            cursor.timeout_countdown -= 2;
            self.frames[fi].ip = ip as u32 + 1;
        }
    }

    /// Continue a pending call across consecutive value sends. The JIT can
    /// enter halfway through an argument list after evaluating a nested call.
    /// Only commit a path when the interpreter can read it without invoking PHP.
    fn try_jit_call_tail<'a>(
        &mut self,
        fi: usize,
        cursor: &mut DispatchCursor<'a>,
        start: usize,
        mut op: &'a Op,
    ) -> bool {
        let ops = cursor.ops;
        // A fallthrough tail also consumes the preceding opcode's tick.
        // A miss must leave both the completed site and its budget intact.
        debug_assert!(start == cursor.ip || start == cursor.ip + 1);
        let mut countdown = cursor.timeout_countdown - (start - cursor.ip) as u32;
        let mut ip = start;
        loop {
            match op.code {
                Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx
                    if self.try_send_value(fi, op) => {}
                Opcode::PathBegin if countdown > 3 => {
                    let end = if ops
                        .get(ip + 2)
                        .is_some_and(|send| send.code == Opcode::SendVarEx)
                        && self.try_property_path(fi, ops, ip).is_some()
                    {
                        ip + 2
                    } else if let Some(end) = Self::dimension_send_end(ops, ip)
                        && self.try_send_dimension(fi, ops, ip, end)
                    {
                        end
                    } else {
                        break;
                    };
                    countdown -= (end - ip) as u32;
                    ip = end;
                }
                Opcode::DoFcall => {
                    cursor.timeout_countdown = countdown;
                    cursor.op = op;
                    cursor.ip = ip;
                    self.frames[fi].ip = ip as u32 + 1;
                    self.dispatch_jit_call(fi, op, false);
                    return true;
                }
                _ => break,
            }
            // A send cannot reenter PHP. Charge its tick only when we can
            // advance, otherwise finish_opcode must see the completed SEND.
            if (countdown == 1) | (self.safepoint.get() != 0) | self.delayed_oom.is_some()
                || crate::builtins::pcntl::interrupt_requested()
            {
                self.stop_jit_send(fi, cursor, ip, countdown);
                return true;
            }
            countdown -= 1;
            ip += 1;
            let Some(next) = ops.get(ip) else { break };
            op = next;
        }
        if ip == start {
            return false;
        }
        cursor.op = &ops[ip - 1];
        cursor.ip = ip - 1;
        cursor.timeout_countdown = countdown;
        cursor.fast_pure = true;
        self.frames[fi].ip = ip as u32;
        true
    }

    #[cold]
    #[inline(never)]
    fn stop_jit_send(
        &mut self,
        fi: usize,
        cursor: &mut DispatchCursor<'_>,
        ip: usize,
        countdown: u32,
    ) {
        cursor.op = &cursor.ops[ip];
        cursor.ip = ip;
        cursor.timeout_countdown = countdown;
        cursor.fast_pure = false;
        self.frames[fi].ip = ip as u32 + 1;
    }

    /// Execute a single opcode (or fused call sequence) on behalf of the General
    /// Method JIT, running any pushed child PHP frame immediately when C-stack
    /// depth permits. Returns `(next_ip, status)` where `status` is:
    /// `0` = continue JIT at `next_ip`, `1` = exit JIT to interpreter at `next_ip`,
    /// `2` = frame returned/unwound or child left on stack for outer `execute()`.
    #[inline]
    pub(crate) fn exec_single_op_for_jit(
        &mut self,
        fi: usize,
        ip: usize,
        handler: impl FnOnce(&mut Self, usize, &mut DispatchCursor<'_>) -> bool,
    ) -> (usize, usize) {
        self.with_jit_body(fi, |vm, oa| vm.exec_jit_op(fi, ip, oa, handler))
            .unwrap_or((0, 2))
    }

    #[inline(always)]
    fn exec_jit_op(
        &mut self,
        fi: usize,
        ip: usize,
        oa: &OpArray,
        handler: impl FnOnce(&mut Self, usize, &mut DispatchCursor<'_>) -> bool,
    ) -> (usize, usize) {
        let ops: &[Op] = &oa.ops;
        let op = &ops[ip];
        self.frames[fi].ip = ip as u32 + 1;
        let mut cursor = DispatchCursor {
            ops,
            op,
            ip,
            timeout_countdown: crate::timer::POLL_INTERVAL,
            can_fuse: true,
            fast_pure: false,
            direct_fuse_tried: false,
        };
        if !handler(self, fi, &mut cursor) {
            self.dispatch(fi, &mut cursor);
        }
        if cursor.fast_pure {
            return (self.frames[fi].ip as usize, 0);
        }
        // YIELD can move the whole frame back to its generator. There
        // is no caller continuation or call tail at this depth anymore.
        if self.frames.len() <= fi {
            return (0, 2);
        }
        // A completed opcode with no child or pending call cannot fuse a
        // call tail. Use the published IP (including jumps and OP_DATA) and
        // leave all callbacks and timer polls to the shared exit path.
        if self.frames.len() == fi + 1 && self.frames[fi].calls.is_empty() {
            if cursor.timeout_countdown > 1 && !self.jit_has_pending_events() {
                return (self.frames[fi].ip as usize, 0);
            }
            return self.finish_jit_events(fi, oa, &cursor);
        }
        self.finish_jit_dispatch(fi, oa, &mut cursor)
    }

    pub(crate) fn try_jit_dispatch(&mut self, fi: usize, cursor: &mut DispatchCursor<'_>) -> bool {
        let op = cursor.op;
        let ip = cursor.ip;
        let ops = cursor.ops;
        // The native single-op bridge bypasses the outer interpreter match.
        // Reuse the validated call spans here before creating a pending call.
        match op.code {
            Opcode::InitStaticMethodCall
                if op.jmp != 0
                    && op.class_call_span() != 0
                    && op.ext & crate::opcode::PARENT_HOOK == 0 =>
            {
                self.frames[fi]
                    .cached_static_method(op)
                    .is_some_and(|(id, flags, func)| {
                        func.is_static()
                            && self.try_direct_fused_static_method_call(
                                fi,
                                cursor,
                                id,
                                flags,
                                func.as_func_ref(),
                            )
                    })
            }
            Opcode::InitFcallByName | Opcode::InitNsFcallByName
                if op.jmp == 0
                    && op.ext != 0
                    && op.ext != crate::opcode::FUSE_PURE_NUMERIC_CALL =>
            {
                self.try_path_builtin(fi, cursor)
            }
            Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx | Opcode::PathBegin
                if self.can_fuse_jit_next_op(fi, cursor) =>
            {
                self.try_jit_call_tail(fi, cursor, ip, op)
            }
            Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx => {
                if self.try_send_value(fi, op) {
                    cursor.fast_pure = true;
                    return true;
                }
                false
            }
            Opcode::FeFetchR
                if let Some(echo) = ops.get(ip + 1)
                    && echo.code == Opcode::Echo =>
            {
                self.jit_fetch_and_echo(fi, cursor, echo);
                true
            }
            Opcode::DoFcall => {
                self.dispatch_jit_call(fi, op, false);
                true
            }
            _ => false,
        }
    }

    /// Enter an already installed child without another interpreter dispatch.
    /// NESTED frames use nested_ret. Ordinary calls deliver to ret_op and
    /// leave the enclosing interpreter's result untouched.
    #[inline]
    fn run_jit_child(&mut self, fi: usize) {
        use crate::jit::MethodRunOutcome;

        // Match the JIT's private MAX_MATERIALIZATION_DEPTH. The native
        // recursion limit in finish_jit_dispatch bounds a different stack.
        if self.frames.len() != fi + 1
            || self.jit_materialization_depth >= 12
            || !self.nested_ret.is_null()
            || self.const_expr_loc.is_some()
            || !self.can_omit_direct_call()
        {
            return;
        }
        #[cfg(any(feature = "ext-pcov", feature = "ext-xdebug"))]
        if !self.can_skip_dispatch_for_coverage() {
            return;
        }
        let frame = &self.frames[fi];
        let Some(oa) = frame.oa() else { return };
        if oa.is_generator
            || frame.func.returns_ref()
            || frame.flags
                & (fflags::NESTED
                    | fflags::SHARED_SYMBOLS
                    | fflags::ATTACHED
                    | fflags::MAIN
                    | fflags::EVAL
                    | fflags::INCLUDE)
                != 0
            || !frame.calls.is_empty()
        {
            return;
        }
        let Some(entry) = oa.jit().fast_method_entry(frame.scope()) else {
            return;
        };

        // Keep the code alive if a slow opcode pops the frame. Match execute's
        // depth through return cleanup, including reentrant destructors.
        let start = frame.ip as usize;
        let num_slots = oa.num_slots;
        let mut countdown = crate::timer::POLL_INTERVAL;
        self.depth += 1;
        let outcome = self.with_jit_body(fi, |vm, body| {
            body.jit()
                .run_compiled_method(vm, fi, entry, start, &mut countdown)
        });
        match outcome.flatten() {
            Some(MethodRunOutcome::Returned(output)) => {
                let frame = &self.frames[fi];
                let used = (num_slots - output.untouched) as usize;
                let ctor = frame.flags & fflags::CTOR != 0;
                let ret = frame.ret_op;
                if ctor || ret.is_unused() {
                    // NEW already published the receiver. Other discarded
                    // results can run a destructor with the callee visible.
                    drop(output.value);
                    if !ctor && self.safepoint.get() & crate::safepoint::DTORS != 0 {
                        self.run_dtors_safe();
                    }
                    self.retire_compiled_frame(fi, used);
                } else {
                    self.retire_compiled_frame(fi, used);
                    if let Operand::Tmp(dst) | Operand::Cv(dst) = ret {
                        write_slot_fast(&mut self.frames[fi - 1].slots[dst as usize], output.value);
                    }
                }
                if self.safepoint.get() & crate::safepoint::DTORS != 0 {
                    self.run_dtors_safe();
                }
            }
            Some(MethodRunOutcome::ResumeAt(ip)) if self.frames.len() > fi => {
                self.frames[fi].ip = ip as u32;
                if countdown == 0 {
                    self.timer_tick_at(true);
                }
            }
            _ => {}
        }
        self.depth -= 1;
    }

    // All framed bridges share call-tail fusion, event handling and unwind.
    #[inline(never)]
    fn finish_jit_dispatch(
        &mut self,
        fi: usize,
        oa: &OpArray,
        cursor: &mut DispatchCursor<'_>,
    ) -> (usize, usize) {
        let depth = fi + 1;
        loop {
            let child = self.frames.len() > depth;
            if child {
                // Avoid deep C-stack recursion through Vm::execute.
                if self.depth >= 24 {
                    return (0, 2);
                }
                self.run_jit_child(depth);
                // A side exit can leave the child or a deeper call live.
                // Resume only those frames, at their published IPs.
                if self.frames.len() > depth {
                    self.execute(depth);
                }
                if self.frames.len() == depth && self.safepoint.get() & crate::safepoint::DTORS != 0
                {
                    self.run_dtors_safe();
                }
            }
            if self.frames.len() != depth {
                return (0, 2);
            }

            // A slow argument expression or a nested call can finish just
            // before a SEND. Only look ahead for a pending call on fallthrough.
            let frame = &self.frames[fi];
            let next_ip = frame.ip as usize;
            let local_events = self.jit_has_local_events();
            if !local_events
                && !frame.calls.is_empty()
                && next_ip == cursor.ip + 1
                && cursor.timeout_countdown > 1
                && let Some(next) = cursor.ops.get(next_ip)
                && matches!(
                    next.code,
                    Opcode::SendVal
                        | Opcode::SendVar
                        | Opcode::SendVarEx
                        | Opcode::PathBegin
                        | Opcode::DoFcall
                )
                && self.jit_fusion_enabled(cursor)
                && self.try_jit_call_tail(fi, cursor, next_ip, next)
            {
                if cursor.fast_pure {
                    return (self.frames[fi].ip as usize, 0);
                }
                continue;
            }

            // A child has handled its own opcode boundary. Otherwise leave
            // pending events and timer polls to finish_opcode.
            // A missed tail has consumed nothing. Poll for signals after
            // the probe, reusing the local flags checked before it.
            let pending = local_events || crate::builtins::pcntl::interrupt_requested();
            if !child && (pending || cursor.timeout_countdown <= 1) {
                return self.finish_jit_events(fi, oa, cursor);
            }
            return (next_ip, usize::from(pending));
        }
    }

    // Keep callback, interrupt and timer handling out of the call-tail loop.
    #[cold]
    #[inline(never)]
    fn finish_jit_events(
        &mut self,
        fi: usize,
        oa: &OpArray,
        cursor: &DispatchCursor<'_>,
    ) -> (usize, usize) {
        let depth = fi + 1;
        let mut timeout_countdown = cursor.timeout_countdown;
        let Some(next_ip) = self.finish_opcode(fi, oa, cursor, false, &mut timeout_countdown)
        else {
            if self.frames.len() != depth {
                return (0, 2);
            }
            return (self.frames[fi].ip as usize, 1);
        };
        if self.frames.len() != depth {
            return (0, 2);
        }
        (next_ip, usize::from(self.jit_has_pending_events()))
    }
}
