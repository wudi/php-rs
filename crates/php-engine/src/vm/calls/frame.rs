//! Enter pending user calls, deliver return values and recycle frame storage.

use crate::args::Arguments;
use crate::func::{FuncBody, acc};
use crate::opcode::{Op, Opcode, Operand};
use crate::vm::calls_fast::ConstructorArgs;
use crate::vm::{self, Call, Frame, Vm, fflags};
use crate::zval::{ZRef, Zval};

impl Call {
    /// Both prepared JIT entry and ordinary positional dispatch require
    /// the same user body and argument shape.
    #[inline(always)]
    pub(crate) fn positional_user_body(&self) -> Option<&crate::opcode::OpArrayRef> {
        let oa = self.func.op_array()?;
        if self.has_named
            || self.named.is_some()
            || self.magic_name.is_some()
            || self.func.flags & (acc::ABSTRACT | acc::DEPRECATED | acc::NODISCARD) != 0
            || !oa.auto_globals.is_empty()
        {
            return None;
        }
        Some(oa)
    }

    /// A surplus scalar has no destructor or reference identity. Keep it
    /// after the opcode slots for func_get_args and backtraces. Values
    /// with ownership stay in Arguments to preserve frame destruction order.
    #[inline]
    pub(super) fn has_extra_scalar(&self, nparams: usize) -> bool {
        !self.func.is_variadic() && Self::extra_scalar(&self.args, nparams)
    }

    #[inline]
    pub(crate) fn extra_scalar(args: &[Zval], nparams: usize) -> bool {
        args.len() == nparams + 1
            && matches!(
                args[nparams],
                Zval::Null | Zval::Bool(_) | Zval::Long(_) | Zval::Double(_)
            )
    }

    #[inline]
    pub(super) fn take_slots_with_extra(
        args: &mut crate::value_buffer::ValueBuffer,
        num_slots: usize,
    ) -> crate::value_buffer::ValueBuffer {
        let extra = args.len() - 1;
        let mut slots = args.take_frame_slots(num_slots + 1);
        slots.swap(extra, num_slots);
        slots
    }
}

impl vm::FramePool {
    /// Borrow just the cold field so an iterator can update slots while
    /// installing its cursor, even when the buffer needs to grow first.
    #[inline]
    pub(crate) fn cold_mut<'a>(
        &mut self,
        cold: &'a mut Option<Box<vm::FrameCold>>,
    ) -> &'a mut vm::FrameCold {
        cold.get_or_insert_with(|| self.cold.pop().unwrap_or_default())
    }

    /// The handler's argument store has already been detached. Most internal
    /// calls can return the box unchanged and take the plain frame exit.
    #[inline]
    pub(super) fn recycle_builtin_storage(&mut self, frame: &mut Frame) {
        if self.cold.len() < 32
            && let Some(cold) = frame.cold.take_if(|c| {
                matches!(c.path.base, vm::PathBase::None)
                    && c.path.segs.is_empty()
                    && c.sym.is_none()
                    && c.sym_before_cvs == 0
                    && c.generator.is_none()
                    && c.iters.is_empty()
                    && c.named_extra.is_none()
                    && c.prev.is_none()
                    && c.silence.is_empty()
            })
        {
            debug_assert!(!cold.args.has_storage());
            self.cold.push(cold);
        }
    }

    #[inline(never)]
    fn recycle_cold_frame(&mut self, mut cold: Box<vm::FrameCold>) {
        debug_assert!(!cold.args.has_storage());
        if self.cold.len() < 32 && cold.prev.is_none() {
            cold.path = Default::default();
            cold.sym = None;
            cold.sym_before_cvs = 0;
            cold.generator = None;
            cold.iters.clear();
            cold.named_extra = None;
            cold.silence.clear();
            self.cold.push(cold);
        }
    }
}

impl Vm<'_> {
    #[inline(always)]
    pub(crate) fn try_fast_do_fcall_user(&mut self, fi: usize, op: &Op) -> bool {
        let Some(call) = self.frames.get(fi).and_then(|frame| frame.calls.last()) else {
            return false;
        };
        // Builtins perform their own interrupt checks in op_do_fcall.
        let Some(oa) = call.positional_user_body() else {
            return false;
        };
        if !self.can_enter_pending_user(fi, op, call, oa) {
            return false;
        }
        self.enter_pending_user(fi, op);
        true
    }

    /// Check the live VM state after classifying the pending user call.
    #[inline(always)]
    pub(crate) fn can_enter_pending_user(
        &self,
        fi: usize,
        op: &Op,
        call: &Call,
        oa: &crate::opcode::OpArrayRef,
    ) -> bool {
        self.can_enter_direct_call()
            // Leave an eligible omission to the normal return shortcut.
            && !(oa.constant_return().is_some() && self.can_return_constant(fi, op.result, call))
            && (self.stack_limit == 0 || crate::vm::stack_position() > self.stack_limit)
    }

    // Builtins also probe the user path. Only reserve space for a Call
    // and its possible frame after all dispatch guards have succeeded.
    #[inline(never)]
    pub(crate) fn enter_pending_user(&mut self, fi: usize, op: &Op) {
        let mut call = self.frames[fi].calls.pop().unwrap();
        let FuncBody::User(oa) = &call.func.body else {
            unreachable!()
        };
        if call.is_ctor
            && call.closure.is_none()
            && let Some(receiver) = &call.this
            && self
                .init_constructor_properties(
                    fi,
                    &call.func,
                    oa,
                    receiver,
                    ConstructorArgs::Prepared(&call.args),
                )
                .is_some()
        {
            // As on RETURN, retire argument CVs before the receiver.
            drop(call.args);
            drop(call.this.take());
            if !op.result.is_unused() {
                self.set(fi, op.result, Zval::Null);
            }
            return;
        }
        #[cfg(all(
            not(target_os = "wasi"),
            any(target_arch = "aarch64", target_arch = "x86_64")
        ))]
        if !call.is_ctor
            && call.closure.is_none()
            && let Some(ret) =
                oa.jit()
                    .try_call_func(self, &call.func, oa, call.this.as_ref(), &mut call.args)
        {
            if call.implicit_this
                && let Some(receiver) = call.this.take()
            {
                receiver.drop_borrow();
            }
            if !op.result.is_unused() {
                self.set(fi, op.result, ret);
            }
            return;
        }
        #[cfg(all(
            not(target_os = "wasi"),
            any(target_arch = "aarch64", target_arch = "x86_64")
        ))]
        let can_frameless_pending =
            if op.result.is_unused() || op.ext & crate::compile::stmt::RESULT_UNUSED != 0 {
                true
            } else if let Operand::Tmp(dst) = op.result {
                self.frames[fi].slots[dst as usize].is_undef()
            } else {
                false
            };
        #[cfg(all(
            not(target_os = "wasi"),
            any(target_arch = "aarch64", target_arch = "x86_64")
        ))]
        if can_frameless_pending && !call.is_ctor && !call.dynamic && call.closure.is_none() {
            use crate::args::ArgumentValues;

            // A call with no SEND has no reservation yet. Keep the logical
            // argument count at zero until either entry takes the locals.
            if call.args.is_empty()
                && call.args.capacity() == 0
                && !oa.is_generator
                && let Some(values) = ArgumentValues::try_stack_capacity(oa.num_slots as usize)
            {
                call.args = crate::value_buffer::ValueBuffer::from_values(values);
            }
            match crate::jit::OpArrayJit::try_call_pending(self, &mut call) {
                crate::jit::FramelessCallOutcome::Returned(value) => {
                    drop(call);
                    if op.result.is_unused() || op.ext & crate::compile::stmt::RESULT_UNUSED != 0 {
                        drop(value);
                        if self.safepoint.get() & crate::safepoint::DTORS != 0 {
                            self.run_dtors_safe();
                        }
                    } else {
                        self.set(fi, op.result, value);
                    }
                    return;
                }
                crate::jit::FramelessCallOutcome::Unwound => return,
                crate::jit::FramelessCallOutcome::Skipped(()) => {}
            }
        }
        self.install_pending_frame(call, op);
    }

    // Keep frame assembly, extra argument storage and closure setup off the
    // native stack while a compiled pending call runs or materializes.
    #[inline(never)]
    fn install_pending_frame(&mut self, mut call: Call, op: &Op) {
        let anchored = self.anchors_call(&call);
        let scope = call.func.scope;
        let oa = call.func.op_array().unwrap();
        let is_generator = oa.is_generator;
        let num_slots = oa.num_slots as usize;
        let nparams = call.func.num_params();
        let n = call.args.len();
        let called_scope = call.called_scope;
        let mut extra_args = None;
        let mut extra_scalar = false;
        let slots = if n == 0 && call.args.is_on_stack() && call.args.capacity() == num_slots {
            // take_frame_slots normally allocates fresh storage for an
            // empty prefix. Reuse the reservation on a compiled entry miss.
            call.args.resize_undef(num_slots);
            call.args
        } else if n <= nparams {
            call.args.take_frame_slots(num_slots)
        } else if !is_generator && call.has_extra_scalar(nparams) {
            extra_scalar = true;
            Call::take_slots_with_extra(&mut call.args, num_slots)
        } else {
            let mut slots = crate::value_buffer::ValueBuffer::undef(num_slots);
            extra_args = Some(Arguments::take_extras(call.args, &mut slots[..nparams]));
            slots
        };
        let implicit_this = call.implicit_this && !is_generator;
        let entry = if n == 0 {
            0
        } else {
            call.func.prepared_entry(n as u32, &slots)
        };
        let state: &mut vm::VmState = self;
        let configure = |f: &mut Frame| {
            f.ip = entry;
            if extra_scalar {
                f.flags |= fflags::EXTRA_SCALAR;
            } else if let Some(extra) = extra_args {
                state.frame_pool.cold_mut(&mut f.cold).args = extra;
            }
            f.num_args = n as u32;
            f.this = call.this;
            if implicit_this {
                f.flags |= fflags::BORROWED_THIS;
            }
            f.set_called_scope(called_scope.or(f.scope()));
            f.ret_op = op.result;
            f.call_line = op.line;
            if op.ext & crate::compile::stmt::RESULT_UNUSED != 0 {
                f.flags |= fflags::RESULT_UNUSED;
            }
            if call.dynamic {
                f.flags |= fflags::DYNAMIC;
            }
            if call.is_ctor {
                f.flags |= fflags::CTOR;
            }
        };
        let Some(closure) = call.closure else {
            state.frames.push_with(|| {
                let mut f = Frame::for_call(call.func, slots, scope, anchored);
                configure(&mut f);
                f
            });
            return;
        };
        let mut f = Frame::for_call(call.func, slots, scope, anchored);
        configure(&mut f);
        self.setup_closure_frame(&mut f, closure);
        self.frames.push(f);
    }

    #[inline]
    pub(crate) fn frame_cold_mut(&mut self, fi: usize) -> &mut vm::FrameCold {
        let state: &mut vm::VmState = self;
        state.frame_pool.cold_mut(&mut state.frames[fi].cold)
    }

    #[inline]
    pub(crate) fn pop_or_recycle_frame(&mut self) {
        let fi = self.frames.len() - 1;
        self.pop_or_recycle_frame_used(fi, self.frames[fi].slots.len());
    }

    #[inline(never)]
    pub(crate) fn pop_or_recycle_frame_used(&mut self, fi: usize, used: usize) {
        let state: &mut vm::VmState = self;
        let top = state.frames.len() == fi + 1;
        let frame = &mut state.frames[fi];
        // Read both retirement flags before releasing the receiver. The
        // stack allocator must erase an extra scalar on reuse too.
        let used = if frame.flags & fflags::EXTRA_SCALAR != 0 {
            frame.slots.len()
        } else {
            used
        };
        frame.release_borrowed_this();
        #[cfg(feature = "vm-profile")]
        crate::vm_profile::retire(frame, used);
        // A leaf has no payload. Only an allocated buffer needs a second
        // capacity check after recycling, since the pool can be full.
        let retained_calls = if frame.calls.capacity() != 0 {
            frame.calls.recycle_into(&mut state.frame_pool.calls);
            frame.calls.capacity() != 0
        } else {
            false
        };
        if top && frame.cold.is_none() && (frame.slots.is_on_stack() || frame.slots.capacity() == 0)
        {
            if retained_calls | frame.closure.is_some() {
                // Keep the full drop glue in place for frames with payloads.
                // truncate detaches the frame before releasing its owners.
                frame.slots.clamp_frame_len(used);
                state.frames.truncate(fi);
            } else {
                state.frames.pop().unwrap().retire_plain(used);
            }
            return;
        }
        self.recycle_frame_storage(fi, used);
    }

    #[inline(never)]
    fn recycle_frame_storage(&mut self, fi: usize, used: usize) {
        let state: &mut vm::VmState = self;
        let top = state.frames.len() == fi + 1;
        let frame = &mut state.frames[fi];
        // Cold control state retires first. Keep even an empty argument
        // view with backing storage alive through slot and receiver drop.
        let tail = frame.cold.take().and_then(|mut cold| {
            let tail = cold
                .args
                .has_storage()
                .then(|| (std::mem::take(&mut cold.args), frame.closure.take()));
            state.frame_pool.recycle_cold_frame(cold);
            tail
        });
        if top
            && frame.slots.is_on_stack()
            && frame.closure.is_none()
            && frame.calls.capacity() == 0
            && tail.is_none()
        {
            state.frames.pop().unwrap().retire_plain(used);
            return;
        }
        frame.slots.clamp_frame_len(used);
        let slots = (!frame.slots.is_on_stack()).then(|| std::mem::take(&mut frame.slots));
        state.frames.truncate(fi);
        drop(tail);
        if let Some(slots) = slots {
            state.slot_pool.recycle(slots);
        }
    }

    pub(super) fn can_return_constant(&self, fi: usize, ret: Operand, call: &Call) -> bool {
        #[cfg(feature = "ext-parallel")]
        if self.parallel_interrupt.is_some() {
            return false;
        }
        if call.is_ctor
            || call.closure.is_some()
            || call.func.hook.is_some()
            || call.func.flags & (acc::CTOR | acc::CLOSURE | acc::RETURN_REFERENCE) != 0
            || !call.func.params.is_empty()
            || call.args.capacity() != 0
            || call.named.is_some()
            || self.exc_handler_call
            || self.error_handler_call
            || self.frames.len() == self.frames.capacity()
            || self.delayed_oom.is_some()
            || self.safepoint.get() != 0
            || self.exception.is_some()
            || self.bailout
            || self.exiting
            || self.timer.armed()
            || crate::builtins::pcntl::asynchronous_interrupts_enabled()
        {
            return false;
        }
        // A last owner may destroy the receiver, and registering a new root
        // can queue a collection. Both need the original return boundary.
        if call
            .this
            .as_ref()
            .is_some_and(|object| object.refcount() == 1 || object.gc_idx.get() == 0)
        {
            return false;
        }
        match ret {
            Operand::Unused => true,
            Operand::Cv(slot) | Operand::Tmp(slot) => matches!(
                &self.frames[fi].slots[slot as usize],
                Zval::Undef
                    | Zval::Null
                    | Zval::Bool(_)
                    | Zval::Long(_)
                    | Zval::Double(_)
                    | Zval::Str(_)
            ),
            _ => false,
        }
    }

    pub(crate) fn op_return(&mut self, fi: usize, op: &Op) {
        let by_ref = op.code == Opcode::ReturnByRef;
        let v = if by_ref {
            match self.rd_raw(fi, op.op1) {
                Zval::Ref(r) => Zval::Ref(r),
                v => {
                    if !matches!(op.op1, Operand::Cv(_)) {
                        self.notice("Only variable references should be returned by reference");
                    }
                    match op.op1 {
                        Operand::Cv(i) => {
                            Zval::Ref(vm::make_ref(&mut self.frames[fi].slots[i as usize]))
                        }
                        _ => Zval::Ref(ZRef::new(v)),
                    }
                }
            }
        } else {
            self.rd(fi, op.op1)
        };
        self.leave_frame(fi, v);
    }

    /// Pop frame `fi` (the top) and deliver its return value.
    pub(crate) fn leave_frame(&mut self, fi: usize, v: Zval) {
        debug_assert_eq!(fi + 1, self.frames.len());
        let frame = &self.frames[fi];
        let flags = frame.flags;
        if flags & fflags::MAIN != 0 {
            self.main_finished = true;
            self.nested_ret = v;
            return;
        }
        let ret = frame.ret_op;
        if flags & fflags::GENERATOR != 0 {
            let frame = self.frames.pop().unwrap();
            self.generator_returned(frame, v);
            return;
        }
        let check_dtors = |vm: &mut Self| {
            if vm.safepoint.get() & crate::safepoint::DTORS != 0 {
                vm.run_dtors_safe();
            }
        };
        if ret.is_unused() && flags & fflags::NESTED == 0 {
            // RETURN drops an unused result before the locals, while
            // the callee is visible on the backtrace (vm_def.h:4524).
            // A constructor also finishes leaving the frame if this throws.
            // The caller's live NEW range cleans up the failed construction.
            drop(v);
            check_dtors(self);
            // Free locals in place, after the return value's destructor.
            self.pop_or_recycle_frame();
            check_dtors(self);
            return;
        }
        // Normal returns need only the frame's flags and destination. Drop
        // the frame in its stack slot before writing into the caller.
        self.pop_or_recycle_frame();
        if flags & fflags::NESTED != 0 {
            // A local destructor can reenter the VM and use nested_ret
            // itself. Keep this result on the calling stack until it returns.
            check_dtors(self);
            self.nested_ret = v;
            return;
        }
        if flags & fflags::CTOR == 0
            && let Some(caller) = self.frames.last_mut()
        {
            match ret {
                Operand::Tmp(i) | Operand::Cv(i) => caller.slots[i as usize] = v,
                _ => {}
            }
        }
        check_dtors(self);
    }
}

#[test]
fn cold_stack_frames_clear_the_live_prefix_and_release_path_owners() {
    use crate::object::ZObj;
    use crate::value_buffer::ValueBuffer;

    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    assert!(vm.repl_start());
    vm.repl_eval(
        b"function sparse($x) { $a = 1; $b = 2; $c = 3; return $x; }
          function scalar() { $a = 1; $b = 2; $c = 3; $d = 4; return $d; }",
    );
    let ce = vm.find_class(b"stdClass").unwrap();
    for (name, mask) in [(b"sparse".as_slice(), 1), (b"scalar", 0)] {
        let func = vm.find_function(name).unwrap();
        let oa = func.op_array().unwrap();
        assert_eq!(oa.rc_slot_mask, mask);
        let count = oa.num_slots as usize;
        let slots = ValueBuffer::undef(count);
        assert!(slots.is_on_stack());
        let base = slots.as_ptr();
        let mut frame = Frame::new_borrowed(&func, slots, None);
        let owner = ZObj::from_defaults(&ce);
        frame.cold_mut().path.base = vm::PathBase::Value(Zval::Obj(owner.clone()));
        frame.slots[..4].fill(Zval::Long(7));
        if mask != 0 {
            frame.slots[0] = Zval::Obj(owner.clone());
        }
        let fi = vm.frames.len();
        vm.frames.push(frame);
        vm.pop_or_recycle_frame_used(fi, 4);
        assert_eq!(vm.frames.len(), fi);
        assert_eq!(owner.refcount(), 1);
        let reused = ValueBuffer::undef(count);
        assert_eq!(reused.as_ptr(), base);
        assert!(reused.iter().all(Zval::is_undef));
    }
}
