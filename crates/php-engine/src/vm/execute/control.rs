//! Frame entry and return, opcode events, case branches and exception unwinding.

use super::slots::{immediate_assignment, release_operand_nogc, write_slot_fast};
use super::{DispatchCursor, scalar_case_matches, slot_is_safe_overwrite};
use crate::opcode::{Op, OpArray, OpArrayRef, Opcode, Operand};
use crate::vm::{E, Vm, fflags};
use crate::zval::{ZStr, Zval};

pub(super) enum OpcodeContinuation {
    RunTail,
    NextCatch,
    Leave,
}

#[inline(always)]
pub(super) fn can_return_inline(fi: usize, base: usize, flags: u32, safepoint: u8) -> bool {
    fi > base
        && flags & (fflags::MAIN | fflags::GENERATOR | fflags::NESTED | fflags::CTOR) == 0
        && safepoint == 0
}

/// The result slot is empty. Only forward through an immediate by-value
/// return, optionally preceded by a type check requiring no conversion.
/// Any intervening cleanup or handler resumes ordinary execution.
#[inline]
fn forwards_return(frame: &crate::vm::Frame, code: &OpArray, next: &Op, value: &Zval) -> bool {
    if next.code == Opcode::Return {
        return true;
    }
    if next.code == Opcode::VerifyReturnType
        && let Operand::Tmp(dst) = next.result
        && frame.slots[dst as usize].is_undef()
        && let Some(ret) = code.ops.get(frame.ip as usize + 1)
        && ret.code == Opcode::Return
        && ret.op1 == next.result
    {
        return frame.func.ret_type.as_ref().is_none_or(|ty| {
            crate::vm::calls::accepts_plain_value_cached(ty, value, Some(&code.ret_ce_cache))
        });
    }
    false
}

/// A case compares against a retained subject. Only the condition and the
/// branch's temporary are consumed. Keep the original two instructions
/// available for warnings, references and user-defined comparisons.
#[inline]
pub(crate) fn case_target(ops: &[Op], ip: usize) -> Option<usize> {
    let op = &ops[ip];
    let branch = ops.get(ip + 1)?;
    (matches!(op.result, Operand::Tmp(_))
        && branch.code == Opcode::JmpNz
        && branch.op1 == op.result
        && branch.jmp as usize > ip + 1)
        .then_some(branch.jmp as usize)
}

#[inline]
pub(crate) fn scalar_case(slots: &mut [Zval], literals: &[Zval], op: &Op) -> Option<bool> {
    let Operand::Tmp(dst) = op.result else {
        return None;
    };
    if !slot_is_safe_overwrite(&slots[dst as usize]) {
        return None;
    }
    let read = |operand| match operand {
        Operand::Const(i) => Some(&literals[i as usize]),
        Operand::Cv(i) | Operand::Tmp(i) => Some(&slots[i as usize]),
        _ => None,
    };
    let a = read(op.op1)?;
    let b = read(op.op2)?;
    let matched = scalar_case_matches(a, b, op.code == Opcode::CaseStrict)?;
    #[cfg(feature = "vm-profile")]
    crate::vm_profile::count(|c| &c.case_comparisons);
    if let Operand::Tmp(i) = op.op2 {
        slots[i as usize] = Zval::Undef;
    }
    slots[dst as usize] = Zval::Undef;
    Some(matched)
}

/// `smart_str_append_zval` for a match subject. Returns false when the
/// value has no printed form (arrays, resources, non-enum objects).
pub(super) fn match_value_text(vm: &Vm, s: &mut Vec<u8>, v: &Zval, max_len: usize) -> bool {
    match v {
        Zval::Undef
        | Zval::Null
        | Zval::Bool(_)
        | Zval::Long(_)
        | Zval::Double(_)
        | Zval::Str(_) => {
            crate::vm::errors::append_scalar(vm, s, v, max_len);
            true
        }
        Zval::Obj(o) if o.ce().is_enum() => {
            s.extend_from_slice(o.class_name().c_str().as_bytes());
            s.extend_from_slice(b"::");
            s.extend_from_slice(crate::builtins::enums::case_name(o).as_bytes());
            true
        }
        _ => false,
    }
}

impl Vm<'_> {
    /// Run until the frame stack shrinks to `base` frames.
    pub fn execute(&mut self, base: usize) {
        self.depth += 1;
        while self.frames.len() > base {
            if self.abandoning {
                self.bailout = true;
                self.exiting = true;
            }
            if self.main_finished
                && self
                    .frames
                    .last()
                    .is_some_and(|f| f.flags & fflags::MAIN != 0)
            {
                break;
            }
            if self.exiting || self.bailout {
                while self.frames.len() > base
                    && !self
                        .frames
                        .last()
                        .is_some_and(|f| f.flags & fflags::MAIN != 0)
                {
                    self.pop_frame_silent();
                }
                break;
            }
            if self.exception.is_some() {
                // control moved to a catch/finally op, which runs with the
                // exception still pending (like HANDLE_EXCEPTION)
                if !self.handle_exception(base) {
                    break;
                }
            }
            let fi = self.frames.len() - 1;
            let oa = match self.frames[fi].oa() {
                Some(o) => o.clone(),
                None => break,
            };
            // Coverage and diagnostic overrides require individual opcode boundaries.
            #[cfg(any(feature = "ext-pcov", feature = "ext-xdebug"))]
            let observe = !self.can_skip_dispatch_for_coverage();
            #[cfg(not(any(feature = "ext-pcov", feature = "ext-xdebug")))]
            let observe = false;
            if observe || self.const_expr_loc.is_some() || self.delayed_oom.is_some() {
                self.run_observed_ops(fi, &oa, !observe);
            } else {
                self.run_ops::<false>(base, fi, oa);
            }
        }
        self.depth -= 1;
    }

    /// Deliver a plain by-value return. Keep real frames until their own
    /// RETURN, including the point where an unused result must be dropped.
    #[inline(always)]
    pub(super) fn deliver_return(
        &mut self,
        base: usize,
        mut fi: usize,
        mut oa: OpArrayRef,
        mut untouched: u32,
        value: Zval,
    ) -> Option<(usize, OpArrayRef)> {
        loop {
            let ret = self.frames[fi].ret_op;
            let used = (oa.num_slots - untouched) as usize;
            if ret.is_unused() {
                drop(value);
                if self.safepoint.get() & crate::safepoint::DTORS != 0 {
                    self.run_dtors_safe();
                }
                self.pop_or_recycle_frame_used(fi, used);
                break;
            }

            self.pop_or_recycle_frame_used(fi, used);
            let state = &mut **self;
            let expected_depth = state.frames.len() == fi;
            let caller = &mut state.frames[fi - 1];
            // An empty temporary can stay empty if the next instruction
            // consumes this value without callbacks.
            if fi > base
                && let Operand::Tmp(i) = ret
                && state.safepoint.get() == 0
                && !matches!(value, Zval::Undef | Zval::Ref(_))
                && let Some(code) = caller.func.op_array()
                && let Some(next) = code.ops.get(caller.ip as usize)
                && caller.slots[i as usize].is_undef()
            {
                if let Some(dst) = immediate_assignment(&caller.slots, next, i) {
                    write_slot_fast(&mut caller.slots[dst as usize], value);
                    caller.ip += 1;
                    break;
                }
                if next.op1 == ret
                    && state.exception.is_none()
                    && !state.exiting
                    && !state.bailout
                    && !state.abandoning
                    && state.delayed_oom.is_none()
                    && !crate::builtins::pcntl::interrupt_requested()
                {
                    if next.code == Opcode::SendVarEx
                        && let Some(call) = caller.calls.last_mut()
                        && call.accepts_return_value(next)
                    {
                        call.push_positional(&mut state.slot_pool, value);
                        caller.ip += 1;
                        break;
                    }
                    if expected_depth
                        && can_return_inline(fi - 1, base, caller.flags, state.safepoint.get())
                        && forwards_return(caller, code, next, &value)
                    {
                        fi -= 1;
                        oa = code.clone();
                        // The bound belongs only to the returning callee.
                        untouched = 0;
                        // Releasing the previous code can queue a destructor.
                        // Resume the caller with the value in its original slot.
                        if state.safepoint.get() != 0 {
                            write_slot_fast(&mut caller.slots[i as usize], value);
                            return Some((fi, oa));
                        }
                        continue;
                    }
                }
            }
            if let Operand::Tmp(i) | Operand::Cv(i) = ret {
                write_slot_fast(&mut caller.slots[i as usize], value);
            }
            break;
        }
        if self.safepoint.get() & crate::safepoint::DTORS != 0 {
            self.run_dtors_safe();
        }
        if fi > base
            && self.exception.is_none()
            && !self.exiting
            && !self.bailout
            && !self.abandoning
            && self.frames.len() == fi
        {
            return Some((fi - 1, self.frames[fi - 1].oa().cloned()?));
        }
        None
    }

    fn run_observed_ops(&mut self, fi: usize, oa: &OpArrayRef, can_optimize: bool) {
        let ops = &oa.ops;
        let depth = fi + 1;
        // These flags are set when this frame is installed. A stack change
        // exits this dispatch loop before continuing another frame.
        let is_main = self.frames[fi].flags & fflags::MAIN != 0;
        // `VM_LOOP_INTERRUPT_CHECK` for the execution timer: counting
        // down a local keeps the per-op cost to one predictable branch
        let mut timeout_countdown = crate::timer::POLL_INTERVAL;
        loop {
            let ip = self.frames[fi].ip as usize;
            let op = &ops[ip];
            #[cfg(any(feature = "ext-pcov", feature = "ext-xdebug"))]
            self.coverage_opcode(oa, op);
            let has_loc_override = self.const_expr_loc.is_some() || (is_main && self.main_finished);
            self.frames[fi].ip = ip as u32 + 1;
            // `VM_FCALL_INTERRUPT_CHECK` / `VM_ENTER_EX`: a PHP
            // call is the next safepoint for an OOM queued by an earlier op
            let mut cursor = DispatchCursor {
                ops,
                op,
                ip,
                timeout_countdown,
                can_fuse: can_optimize && !has_loc_override,
                fast_pure: false,
                direct_fuse_tried: false,
            };
            self.dispatch(fi, &mut cursor);
            if cursor.fast_pure {
                timeout_countdown = cursor.timeout_countdown;
                continue;
            }
            timeout_countdown = cursor.timeout_countdown;
            if self.frames.len() != depth || (is_main && self.main_finished) {
                return;
            }
            if self
                .finish_opcode(fi, oa, &cursor, has_loc_override, &mut timeout_countdown)
                .is_none()
            {
                return;
            }
        }
    }

    /// Complete an instruction in the current frame after dispatch, including
    /// any fused operands. Reentrant events can change the resume position.
    #[inline(always)]
    pub(super) fn finish_opcode(
        &mut self,
        fi: usize,
        oa: &OpArray,
        cursor: &DispatchCursor<'_>,
        has_loc_override: bool,
        timeout_countdown: &mut u32,
    ) -> Option<usize> {
        if (self.safepoint.get() != 0) | self.exception.is_some() | self.exiting | self.bailout
            || crate::builtins::pcntl::interrupt_requested()
        {
            let mut location = has_loc_override.then(|| self.current_location());
            match self.service_opcode_events(fi + 1, oa, cursor.ip, &mut location) {
                OpcodeContinuation::RunTail => {}
                OpcodeContinuation::NextCatch => return Some(self.frames[fi].ip as usize),
                OpcodeContinuation::Leave => return None,
            }
        }
        let target = self.frames[fi].ip as usize;
        // A taken jump reports the target line, even for a JMP to the next
        // instruction. A sequential poll reports the completed instruction.
        let at_target =
            target != cursor.ip + 1 || matches!(cursor.op.code, Opcode::Jmp | Opcode::FastCall);
        if self.delayed_oom.is_some() && at_target {
            self.handle_delayed_oom();
            return None;
        }
        *timeout_countdown -= 1;
        if *timeout_countdown == 0 {
            *timeout_countdown = crate::timer::POLL_INTERVAL;
            if !self.timer_tick_at(at_target) {
                return None;
            }
        }
        Some(target)
    }

    /// Uncommon events can reenter the VM. Keep their ordering identical at
    /// every opcode edge, and reread the pending state after each callback.
    #[cold]
    pub(super) fn service_opcode_events(
        &mut self,
        depth: usize,
        oa: &OpArray,
        ip: usize,
        location_override: &mut Option<(ZStr, u32)>,
    ) -> OpcodeContinuation {
        let op = &oa.ops[ip];
        // zval_ptr_dtor runs a destructor synchronously at the op that
        // frees the zval, even with an exception pending (it is chained);
        // ours is queued, so drain it before the pending check
        if self.safepoint.get() & crate::safepoint::DTORS != 0 {
            self.run_dtors();
            if self.exception.is_some()
                || self.exiting
                || self.bailout
                || self.frames.len() != depth
            {
                return OpcodeContinuation::Leave;
            }
        }
        if self.exception.is_some() {
            if op.code == Opcode::Catch && op.ext & 1 == 0 {
                return OpcodeContinuation::NextCatch;
            }
            return OpcodeContinuation::Leave;
        }
        if self.exiting || self.bailout {
            return OpcodeContinuation::Leave;
        }
        // `VM_ENTER_EX`: the interrupt check runs after every opcode
        // handler; pcntl's dispatcher delivers what its C handler queued
        // (only asynchronous handling sets EG(vm_interrupt))
        if crate::builtins::pcntl::interrupt_pending() {
            crate::builtins::pcntl::dispatch_interrupt(self);
            if self.exception.is_some()
                || self.exiting
                || self.bailout
                || self.frames.len() != depth
            {
                return OpcodeContinuation::Leave;
            }
        }
        if self.safepoint.get() & crate::safepoint::OVERFLOW != 0 {
            self.memory_overflow();
            // PHP's hybrid VM has no interrupt check between ordinary
            // opcodes: a VM allocation's OOM stays pending until a PHP
            // call, a taken jump or the end of the main script.
            // SAVE_OPLINE handlers report their own line. Ordinary ops
            // preserve the pre-dispatch EX(opline), including overrides.
            let before = if matches!(
                op.code,
                Opcode::AssignDim
                    | Opcode::AssignDimOp
                    | Opcode::Clone
                    | Opcode::DoFcall
                    | Opcode::New
                    | Opcode::AssignOp
            ) {
                (oa.filename.clone(), op.line)
            } else {
                location_override.take().unwrap_or_else(|| {
                    let line = oa
                        .ops
                        .get(ip.saturating_sub(1))
                        .map_or(oa.line_start, |previous| previous.line);
                    (oa.filename.clone(), line)
                })
            };
            self.queue_delayed_oom_at(before);
        }
        OpcodeContinuation::RunTail
    }

    /// Pop the top frame without running anything (exit/fatal unwinding).
    pub(crate) fn pop_frame_silent(&mut self) {
        if let Some(mut f) = self.frames.pop() {
            f.release_borrowed_this();
            if f.flags & fflags::GENERATOR != 0 {
                self.generator_frame_unwound(f);
            } else {
                drop(f);
            }
        }
    }

    /// HANDLE_EXCEPTION for the top frame and its callers down to
    /// `base`. Returns true if execution continues (caught), false if the
    /// exception propagates to native code.
    pub(crate) fn handle_exception(&mut self, base: usize) -> bool {
        loop {
            if self.frames.len() <= base {
                return false;
            }
            let fi = self.frames.len() - 1;
            if self.frames[fi].oa().is_none() {
                return false;
            }
            let mut throw_op = self.frames[fi].ip.saturating_sub(1);
            let oa = self.frames[fi].oa().cloned().unwrap();
            // HANDLE_EXCEPTION: a loop var freed on return carries the
            // distance to the loop's own FE_FREE, because an exception from
            // destroying it is logically thrown at the end of the loop
            if let Some(op) = oa.ops.get(throw_op as usize)
                && (op.code == Opcode::Free || op.code == Opcode::FeFree)
                && op.ext & 1 != 0
            {
                throw_op += op.jmp;
            }
            let mut current: Option<usize> = None;
            for (i, tc) in oa.try_catch.iter().enumerate() {
                if tc.try_op > throw_op {
                    break;
                }
                if throw_op < tc.catch_op || throw_op < tc.finally_end {
                    current = Some(i);
                }
            }
            // abandon calls being set up in this frame
            // PHP follows EX(call)->prev_execute_data: release the innermost
            // unfinished call first, including its already evaluated args.
            while let Some(call) = self.frames[fi].calls.pop() {
                drop(call);
            }
            // A callee can throw while freeing its locals after RETURN
            // filled the caller's temporary. HANDLE_EXCEPTION releases the
            // interrupted call result before entering a handler or leaving
            // this frame. Suppress root marking only for the outer handle.
            if let Some(Op {
                code: Opcode::DoFcall,
                result: Operand::Tmp(slot),
                ..
            }) = oa.ops.get(throw_op as usize)
            {
                release_operand_nogc(std::mem::take(&mut self.frames[fi].slots[*slot as usize]));
                self.run_dtors_keep_exception();
            }
            self.free_live_new(fi, &oa, throw_op);
            self.free_partial_arrays(fi, &oa, throw_op);
            // `cleanup_live_vars` release of a NEW result whose TMPVAR
            // range still covers the throwing op (the object lives past its
            // DO_FCALL, as in `new A() + new B()`). Its `OBJ_RELEASE` runs the
            // destructor before the catch block (bug #29368).
            let to_catch = current.is_some_and(|i| throw_op < oa.try_catch[i].catch_op);
            if to_catch {
                self.free_new_tmpvars(fi, &oa, throw_op);
                self.run_dtors_keep_exception();
            }
            if self.dispatch_try_catch_finally(fi, &oa, current, throw_op) {
                return true;
            }
            // uncaught: `cleanup_live_vars(..., 0)` frees the loops still
            // running, so a generator's finally runs before the error is
            // reported (bug #69740)
            self.cleanup_uncaught_loops(fi, &oa, throw_op);
            if self.frames[fi].flags & fflags::MAIN != 0 {
                // the global scope survives until shutdown
                return false;
            }
            // uncaught in this frame: leave it
            self.unwind_silence(fi, 0);
            let mut f = self.frames.pop().unwrap();
            f.release_borrowed_this();
            let nested = f.flags & fflags::NESTED != 0;
            if let Some(o) = f.ctor_this() {
                // object_store_ctor_failed: skip the destructor
                // the NEW result temp is released with the unwound frame, so
                // the handle is free again (object store reuse order)
                // the NEW result temp lives in the ctor's caller frame
                self.release_failed_ctor(o, fi.saturating_sub(1));
            }
            if f.flags & fflags::GENERATOR != 0 {
                self.generator_frame_unwound(f);
                if crate::object::dtors_pending() && self.popped_direct_leaf() {
                    self.with_delegated_callers(Self::run_dtors_keep_exception);
                } else {
                    self.run_dtors_keep_exception();
                }
            } else {
                drop(f);
                self.run_dtors_keep_exception();
            }
            if nested {
                return false;
            }
        }
    }

    /// An exception during a literal abandons every enclosing builder.
    /// INIT_ARRAY order is outermost first, even when a nested expression
    /// has already consumed and reused other temporary slots.
    fn free_partial_arrays(&mut self, fi: usize, oa: &OpArray, throw_op: u32) {
        if !self.frames[fi]
            .slots
            .iter()
            .skip(oa.vars.len())
            .any(|v| matches!(v, Zval::Arr(_)))
        {
            return;
        }
        for op in oa.ops.iter().take(throw_op as usize + 1) {
            if op.code == Opcode::InitArray
                && throw_op < op.jmp
                && let Operand::Tmp(t) = op.result
                && let Some(slot @ Zval::Arr(_)) = self.frames[fi].slots.get_mut(t as usize)
            {
                drop(std::mem::take(slot));
                self.run_dtors_keep_exception();
            }
        }
    }

    /// `cleanup_live_vars` for the `LIVE_TMPVAR` ranges a `NEW`
    /// result also owns: PHP records a second range from the `DO_FCALL` to
    /// the temp's last read, so the constructed object is released when the
    /// throwing op sits inside it (only reached on the way to a catch block).
    fn free_new_tmpvars(&mut self, fi: usize, oa: &OpArray, op_num: u32) {
        let frame = &mut self.frames[fi];
        let mut dead: Vec<u32> = Vec::new();
        // the range runs from the DO_FCALL through the last read
        for r in &oa.new_live {
            if r.start > op_num {
                break;
            }
            if r.call > op_num || op_num >= r.end {
                continue;
            }
            dead.push(r.slot);
        }
        dead.sort_unstable();
        for t in dead {
            if let Some(slot) = frame.slots.get_mut(t as usize) {
                let v = std::mem::take(slot);
                drop(v);
            }
        }
    }

    /// `cleanup_live_vars` for the LIVE_NEW ranges that cover the
    /// throwing op: the object never finished construction, so its destructor
    /// is skipped but the handle is released right away.
    ///
    /// The ranges are static (`op_array.live_range` in PHP): a NEW op's
    /// range runs from the op after it through its DO_FCALL (`New.jmp`), so
    /// the list is read off the op array rather than recorded per execution.
    fn free_live_new(&mut self, fi: usize, oa: &OpArray, op_num: u32) {
        // `cleanup_live_vars` releases every live NEW object before the
        // handler runs, so a destructor the release queues must run *before*
        // the catch block: `Foo::__destruct` prints ahead of "Caught".
        let mut freed: Vec<crate::object::ZObj> = Vec::new();
        {
            let frame = &mut self.frames[fi];
            for r in &oa.new_live {
                if r.start > op_num {
                    // ranges start after their NEW op: later ones cannot cover it
                    break;
                }
                if op_num >= r.call {
                    continue;
                }
                if let Zval::Obj(o) = std::mem::take(&mut frame.slots[r.slot as usize]) {
                    o.set_flag(crate::object::oflags::DESTRUCTOR_CALLED);
                    // `OBJ_RELEASE`: the handle goes back to the store right
                    // away, so the address can be reused by a later NEW
                    freed.push(o);
                }
            }
        }
        drop(freed);
    }

    /// `dispatch_try_catch_finally_helper`. Returns true if control
    /// moved to a catch/finally block.
    pub(crate) fn dispatch_try_catch_finally(
        &mut self,
        fi: usize,
        oa: &OpArrayRef,
        mut cur: Option<usize>,
        op_num: u32,
    ) -> bool {
        while let Some(i) = cur {
            let tc = oa.try_catch[i];
            if op_num < tc.finally_end || op_num < tc.catch_op {
                self.unwind_silence(fi, tc.try_op);
            }
            if op_num < tc.catch_op && self.exception.is_some() {
                self.cleanup_live_loops(fi, oa, tc.try_op, op_num);
                // cleanup_live_vars frees the abandoned live vars before the
                // jump, so a destructor it triggers throws before CATCH
                self.run_dtors_keep_exception();
                self.frames[fi].ip = tc.catch_op;
                return true;
            } else if op_num < tc.finally_op {
                if self.is_exiting() {
                    cur = i.checked_sub(1);
                    continue;
                }
                // `cleanup_live_vars(op_num, finally_op)` before the jump: a
                // foreach started in the try is released (and its array
                // destroyed) before the finally body runs.
                self.cleanup_live_loops(fi, oa, tc.try_op, op_num);
                self.run_dtors_keep_exception();
                let fc = oa.ops[tc.finally_end as usize].op1;
                let ex = self.exception.take();
                let v = match ex {
                    Some(e) => Zval::Obj(e),
                    None => Zval::Undef,
                };
                self.set(fi, fc, v);
                self.frames[fi].ip = tc.finally_op;
                return true;
            } else if op_num < tc.finally_end {
                let fc = oa.ops[tc.finally_end as usize].op1;
                let pending = match fc {
                    Operand::Tmp(t) => std::mem::take(&mut self.frames[fi].slots[t as usize]),
                    _ => Zval::Undef,
                };
                if let Zval::Obj(prev) = pending {
                    match &self.exception {
                        // an unwinding graceful exit discards the pending exception
                        Some(ex) if ex.flags() & crate::object::oflags::EXIT_EXCEPTION != 0 => {}
                        Some(ex) => {
                            let ex = ex.clone();
                            crate::vm::errors::set_previous(&ex, &prev);
                        }
                        None => self.exception = Some(prev),
                    }
                }
            }
            cur = i.checked_sub(1);
        }
        false
    }

    /// `cleanup_live_vars(op_num, 0)`: an uncaught exception abandons every
    /// loop whose body contains the throwing op.
    fn cleanup_uncaught_loops(&mut self, fi: usize, oa: &OpArrayRef, throw_op: u32) {
        let live: Vec<u32> = self.frames[fi]
            .iters()
            .iter()
            .filter(|(t, _)| {
                let reset = oa.ops.iter().position(|op| {
                    matches!(op.result, Operand::Tmp(r) if r == *t)
                        && matches!(op.code, Opcode::FeResetR | Opcode::FeResetRw)
                });
                let end = oa.ops.iter().position(|op| {
                    op.code == Opcode::FeFree && matches!(op.op1, Operand::Tmp(r) if r == *t)
                });
                matches!(
                    (reset, end),
                    (Some(r), Some(e)) if (r as u32) <= throw_op && throw_op < e as u32
                )
            })
            .map(|(t, _)| *t)
            .collect();
        if live.is_empty() {
            return;
        }
        for t in live {
            if let Some(cold) = self.frames[fi].cold.as_deref_mut() {
                cold.remove_iter(t);
            }
            self.frames[fi].slots[t as usize] = Zval::Undef;
        }
        self.run_dtors_keep_exception();
    }

    /// `cleanup_live_vars(op_num, catch_op_num)` for LIVE_LOOP: jumping
    /// out of a try block abandons the loops started inside it, so their
    /// iterators are released (running destructors) before the catch body
    /// starts.
    fn cleanup_live_loops(&mut self, fi: usize, oa: &OpArrayRef, try_op: u32, throw_op: u32) {
        // a loop started inside the try whose FE_FREE lies past the throwing
        // op is the one being jumped out of
        let live: Vec<u32> = self.frames[fi]
            .iters()
            .iter()
            .filter(|(t, _)| {
                let reset = oa.ops.iter().position(|op| {
                    matches!(op.result, Operand::Tmp(r) if r == *t)
                        && matches!(op.code, Opcode::FeResetR | Opcode::FeResetRw)
                });
                let end = oa.ops.iter().position(|op| {
                    op.code == Opcode::FeFree && matches!(op.op1, Operand::Tmp(r) if r == *t)
                });
                matches!((reset, end), (Some(r), Some(e))
                    if r as u32 >= try_op && r as u32 <= throw_op && e as u32 > throw_op)
            })
            .map(|(t, _)| *t)
            .collect();
        if live.is_empty() {
            return;
        }
        for t in live {
            if let Some(cold) = self.frames[fi].cold.as_deref_mut() {
                cold.remove_iter(t);
            }
            self.frames[fi].slots[t as usize] = Zval::Undef;
        }
        self.run_dtors_keep_exception();
    }

    /// Restore error_reporting for `@` operators of frame `fi` that began
    /// at or after op `from` (live-range cleanup on exception).
    pub(crate) fn unwind_silence(&mut self, fi: usize, from: u32) {
        let fatal_only = E::ERROR
            | E::CORE_ERROR
            | E::COMPILE_ERROR
            | E::USER_ERROR
            | E::RECOVERABLE_ERROR
            | E::PARSE;
        while let Some(&(at, old)) = self.frames[fi]
            .cold
            .as_deref()
            .and_then(|c| c.silence.last())
        {
            if at < from {
                break;
            }
            if let Some(cold) = self.frames[fi].cold.as_deref_mut() {
                cold.silence.pop();
            }
            if self.error_reporting & !fatal_only == 0 && old & !fatal_only != 0 {
                self.error_reporting = old;
            }
        }
    }

    pub(crate) fn run_dtors_keep_exception(&mut self) {
        if crate::object::dtors_pending() {
            let saved = self.exception.take();
            self.run_dtors();
            if let Some(prev) = saved {
                match self.exception.clone() {
                    Some(cur) => crate::vm::errors::set_previous(&cur, &prev),
                    None => self.exception = Some(prev),
                }
            }
        }
    }

    pub(super) fn op_catch(&mut self, fi: usize, op: &Op, ip: usize) {
        let Some(ex) = self.exception.clone() else {
            return;
        };
        let cname = self.lit(
            fi,
            match op.op1 {
                Operand::Const(i) => i,
                _ => return,
            },
        );
        let Zval::Str(cname) = cname else { return };
        let matches = ex.flags() & crate::object::oflags::EXIT_EXCEPTION == 0
            && match self.find_class_noload(&cname) {
                Some(ce) => ex.ce().instance_of(&ce),
                None => false,
            };
        if !matches {
            if op.ext & 1 == 0 {
                // try the next catch clause
                self.frames[fi].ip = op.jmp;
            }
            // last catch: the exception stays pending; HANDLE_EXCEPTION
            // continues from this op (catches of this try are skipped)
            let _ = ip;
            return;
        }
        self.exception = None;
        if let Operand::Cv(i) = op.result {
            let slot = crate::vm::location::Slot::frame(self, fi, i as usize);
            // CATCH assigns strictly: no coercion is allowed here
            let typed = {
                slot.read(self, |value| match value {
                    Zval::Ref(r) if r.has_sources() => Some(r.clone()),
                    _ => None,
                })
            };
            if let Some(r) = typed {
                self.assign_to_typed_ref_strict(&r, Zval::Obj(ex), true);
                return;
            }
            self.assign_to_slot(slot, Zval::Obj(ex));
        }
    }

    /// `get_attribute_object`'s dummy frame: a user frame that is not a
    /// function call, used only so traces report the attribute's file/line.
    /// The attribute-call frame also carries the attribute's strict_types flag.
    pub(crate) fn push_trampoline_frame_strict(
        &mut self,
        file: ZStr,
        line: u32,
        strict: bool,
    ) -> bool {
        let mut oa = crate::opcode::OpArray {
            filename: file,
            strict_types: strict,
            ..Default::default()
        };
        oa.ops.push(crate::opcode::Op::new(
            crate::opcode::Opcode::Nop,
            crate::opcode::Operand::Unused,
            crate::opcode::Operand::Unused,
            crate::opcode::Operand::Unused,
            line,
        ));
        let mut f = crate::vm::Frame::script(OpArrayRef::new(oa), None);
        f.flags = fflags::TRAMPOLINE;
        f.ip = 1;
        f.call_line = line;
        self.frames.push(f);
        true
    }

    pub(crate) fn dummy_func(&self) -> crate::func::FuncRef {
        crate::func::FuncRef::new(crate::func::Func {
            name: ZStr::empty(),
            scope: None,
            flags: 0,
            params: Vec::new(),
            required: 0,
            ret_type: None,
            body: crate::func::FuncBody::None,
            attrs: Vec::new(),
            doc: None,
            line_start: 0,
            line_end: 0,
            trait_scope: None,
            hook: None,
            statics: Default::default(),
        })
    }
}
