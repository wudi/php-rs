//! Fast-path and fused direct call dispatch (`try_direct_fused_*`,
//! `eval_fast_fused_builtin`, `prepared_builtin_result`).

#![forbid(unsafe_code)]

// builtins::fast_spec is declared only on JIT targets. Use the same source
// for the interpreter on targets without the JIT.
#[cfg(all(
    not(target_os = "wasi"),
    any(target_arch = "aarch64", target_arch = "x86_64")
))]
use crate::builtins::fast_spec;
#[cfg(not(all(
    not(target_os = "wasi"),
    any(target_arch = "aarch64", target_arch = "x86_64")
)))]
// The ABI planning API is unused without the JIT.
#[allow(dead_code)]
#[path = "../../builtins/fast_spec.rs"]
mod fast_spec;

mod builtin;
mod direct;
mod eval;
#[cfg(not(target_os = "wasi"))]
mod filter;
mod leaf;
mod methods;
mod query;
pub(crate) mod split;
#[cfg(test)]
mod tests;

#[cfg(all(
    test,
    not(target_os = "wasi"),
    any(target_arch = "aarch64", target_arch = "x86_64")
))]
pub(crate) use tests::probe_queries;

pub(crate) use builtin::can_replace_matches;
pub(crate) use eval::fast_substr_compare;
pub(super) use query::resolved_query;
pub(crate) use query::{borrowed_string_query, unary_scalar_bound};

use super::calls::{MAX_FRAMES, accepts_plain_object, accepts_plain_value_cached};
use super::{Call, Frame, Vm, fflags};
use crate::array::{ArrayHandle, Key, ZArray};
use crate::class::ClassId;
use crate::func::{FastBuiltin, FuncBody, FuncRef, ReferencePlan, acc};
use crate::object::ZObj;
use crate::opcode::{Op, OpArray, Opcode, Operand};
use crate::zval::{ZStr, Zval};

impl super::execute::DispatchCursor<'_> {
    /// Only commit the call and its sends once the handler succeeds.
    /// A miss resumes at INIT with all operands and the timer intact.
    #[inline(always)]
    pub(super) fn try_adjacent_call(
        &mut self,
        span: u32,
        run: impl FnOnce(usize, &[Op]) -> bool,
    ) -> bool {
        if !self.can_fuse || span == 0 || self.timeout_countdown <= span {
            return false;
        }
        let end = self.ip + span as usize;
        if !run(self.ip, &self.ops[self.ip..=end]) {
            return false;
        }
        self.timeout_countdown -= span;
        self.ip = end;
        self.op = &self.ops[end];
        true
    }
}

/// NEW can see adjacent sends directly or the arguments already evaluated
/// by a pending call. Only the latter owns the argument values.
pub(super) enum ConstructorArgs<'a> {
    Sends(&'a [Op]),
    Prepared(&'a [Zval]),
}

/// A validated user call whose adjacent SENDs can fill the callee's
/// parameter slots directly. No pending Call owns these operands.
struct FusedCallee<'a> {
    func: &'a FuncRef,
    scope: Option<ClassId>,
    called_scope: Option<ClassId>,
    this: Option<ZObj>,
    closure: Option<ZObj>,
}

/// `adjacent_call_end` has proved the send kinds, positions and absence
/// of argument expressions. Only the resolved signature and live locals
/// can still require ordinary SEND processing.
#[inline(always)]
pub(super) fn plain_arguments(frame: &Frame, func: &FuncRef, sends: &[Op]) -> bool {
    func.accepts_positional_values(sends.len()) && plain_operands(frame, sends)
}

#[inline(always)]
fn plain_operands(frame: &Frame, sends: &[Op]) -> bool {
    for send in sends {
        match send.op1 {
            Operand::Cv(i) if !matches!(frame.slots[i as usize], Zval::Undef | Zval::Ref(_)) => {}
            Operand::Const(_) => {}
            _ => return false,
        }
    }
    true
}

/// Whether the call has one surplus positional scalar that belongs in the
/// frame tail rather than a CV/local slot.
#[inline(always)]
pub(crate) fn has_extra_scalar(frame: &Frame, sends: &[Op]) -> bool {
    match sends.last().map(|s| s.op1) {
        Some(Operand::Const(i)) => matches!(
            &frame.oa().unwrap().literals[i as usize],
            Zval::Null | Zval::Bool(_) | Zval::Long(_) | Zval::Double(_)
        ),
        Some(Operand::Cv(i)) => matches!(
            &frame.slots[i as usize],
            Zval::Null | Zval::Bool(_) | Zval::Long(_) | Zval::Double(_)
        ),
        _ => false,
    }
}

/// The caller has checked that the signature accepts positional values.
/// Returns whether the final send is the one scalar kept in the frame tail.
#[inline(always)]
fn fused_operands(
    frame: &Frame,
    num_params: usize,
    sends: &[Op],
    num_slots: usize,
) -> Option<bool> {
    let nargs = sends.len();
    if nargs <= num_params {
        (nargs <= num_slots && plain_operands(frame, sends)).then_some(false)
    } else if nargs == num_params + 1 {
        if !has_extra_scalar(frame, sends) {
            return None;
        }
        let prefix = &sends[..num_params];
        (num_params <= num_slots && plain_operands(frame, prefix)).then_some(true)
    } else {
        None
    }
}

#[inline(always)]
pub(super) fn positional_slots(
    caller: &Frame,
    sends: &[Op],
    count: usize,
) -> crate::value_buffer::ValueBuffer {
    let mut slots = crate::value_buffer::ValueBuffer::undef(count);
    if sends.is_empty() {
        return slots;
    }
    fill_positional_slots(
        &mut slots,
        &caller.oa().unwrap().literals,
        sends,
        |_, cv| caller.slots[cv].clone(),
    );
    slots
}

impl Frame {
    #[inline]
    fn method_receiver(&self, operand: Operand) -> Option<&ZObj> {
        match operand {
            Operand::Unused => self.this.as_ref(),
            Operand::Cv(i) | Operand::Tmp(i) => match &self.slots[i as usize] {
                Zval::Obj(o) => Some(o),
                _ => None,
            },
            _ => None,
        }
    }

    /// Check the complete SEND sequence before publishing any aliases.
    /// A later diagnostic must still see the original caller on fallback.
    pub(super) fn can_bind_sends(&self, sends: &[Op], mask: u8) -> bool {
        let mut bind = false;
        for (i, send) in sends.iter().enumerate() {
            let by_ref = mask & (1 << i) != 0;
            match send.op1 {
                Operand::Const(_) if !by_ref => {}
                Operand::Cv(cv) => match &self.slots[cv as usize] {
                    Zval::Ref(r) if send.code == Opcode::SendVarEx && send.ext == i as u32 + 1 => {
                        if !by_ref && r.borrow().is_undef() {
                            return false;
                        }
                    }
                    Zval::Ref(_) | Zval::Indirect(_) => return false,
                    _ if by_ref && send.code == Opcode::SendVarEx && send.ext == i as u32 + 1 => {
                        bind = true;
                    }
                    Zval::Undef => return false,
                    _ if !by_ref => {}
                    _ => return false,
                },
                _ => return false,
            }
        }

        !bind || crate::mem::has_reference_headroom()
    }

    /// Bind in source order. A later value read of the same CV must take
    /// a snapshot even if an earlier SEND just made it a reference.
    pub(super) fn bind_sends(&mut self, sends: &[Op], mask: u8, slots: &mut [Zval]) {
        fill_positional_slots(
            slots,
            &self.func.op_array().unwrap().literals,
            sends,
            |arg, cv| {
                let slot = &mut self.slots[cv];
                if mask & (1 << arg) != 0 {
                    Zval::Ref(super::make_ref(slot))
                } else {
                    slot.deref()
                }
            },
        );
    }
}

/// A frame is fresh and each destination is visited exactly once. Discard
/// only the initial Undef, never a previously installed PHP value.
#[inline(always)]
fn fill_positional_slots(
    slots: &mut [Zval],
    literals: &[Zval],
    sends: &[Op],
    mut read_cv: impl FnMut(usize, usize) -> Zval,
) {
    for (arg, (dst, send)) in slots[..sends.len()].iter_mut().zip(sends).enumerate() {
        let value = match send.op1 {
            Operand::Cv(i) => read_cv(arg, i as usize),
            Operand::Const(i) => literals[i as usize].clone(),
            _ => unreachable!(),
        };
        debug_assert!(dst.is_undef());
        std::mem::forget(std::mem::replace(dst, value));
    }
}

impl Vm<'_> {
    #[inline]
    fn finish_direct_result(&mut self, fi: usize, end: usize, call: &Op, value: Zval) {
        if call.ext & crate::compile::stmt::RESULT_UNUSED == 0
            && matches!(
                value,
                Zval::Null | Zval::Bool(_) | Zval::Long(_) | Zval::Double(_) | Zval::Str(_)
            )
            && let Operand::Tmp(temp) = call.result
            && let Some(next) = self.frames[fi].oa().and_then(|oa| oa.ops.get(end + 1))
            && next.code == Opcode::Assign
            && next.op2 == Operand::Tmp(temp)
            && next.result.is_unused()
            && let Operand::Cv(destination) = next.op1
            && !matches!(self.frames[fi].slots[destination as usize], Zval::Ref(_))
        {
            self.frames[fi].slots[temp as usize] = Zval::Undef;
            self.frames[fi].slots[destination as usize] = value;
            self.frames[fi].ip = (end + 2) as u32;
            return;
        }
        self.frames[fi].ip = end as u32 + 1;
        if call.ext & crate::compile::stmt::RESULT_UNUSED == 0 {
            self.set(fi, call.result, value);
        }
    }

    #[inline(always)]
    pub(super) fn direct_call_context(&self) -> bool {
        !self.exc_handler_call && !self.error_handler_call && self.frames.len() < MAX_FRAMES
    }

    #[inline(always)]
    fn direct_call_ready(&self) -> bool {
        self.delayed_oom.is_none() && self.exception.is_none() && self.safepoint.get() == 0
    }

    #[inline(always)]
    pub(super) fn direct_call_events_clear(&self) -> bool {
        self.direct_call_ready() && !crate::builtins::pcntl::interrupt_requested()
    }

    #[inline(always)]
    pub(crate) fn can_enter_direct_call(&self) -> bool {
        self.direct_call_context() && self.direct_call_events_clear()
    }

    /// Omitting a frame already checks for pending interrupts as part of
    /// rejecting asynchronous delivery. Check the native stack only once.
    #[inline]
    pub(super) fn can_omit_direct_call(&self) -> bool {
        self.direct_call_context()
            && self.direct_call_ready()
            && !self.exiting
            && !self.bailout
            && !self.abandoning
            && self.can_omit_prefix_frame()
    }

    /// Observers, timeouts and stack-limit diagnostics need a real entry.
    pub(crate) fn can_omit_prefix_frame(&self) -> bool {
        #[cfg(feature = "ext-parallel")]
        if self.parallel_interrupt.is_some() {
            return false;
        }
        self.sandbox.is_none()
            && !crate::builtins::pcntl::asynchronous_interrupts_enabled()
            && !self.timer.armed()
            && (self.stack_limit == 0 || crate::vm::stack_position() > self.stack_limit)
    }

    /// The caller has checked target flags, ownership and direct-call guards.
    fn can_omit_literal_result(&self, fi: usize, func: &FuncRef, result: Operand) -> bool {
        func.scope.is_none()
            && func.params.is_empty()
            && func.flags & (acc::CTOR | acc::FAKE_CLOSURE | acc::RETURN_REFERENCE) == 0
            && func.hook.is_none()
            && self.frames.len() < self.frames.capacity()
            && self.can_omit_prefix_frame()
            && match result {
                Operand::Unused => true,
                Operand::Cv(i) | Operand::Tmp(i) => {
                    super::execute::slot_is_safe_overwrite(&self.frames[fi].slots[i as usize])
                }
                _ => false,
            }
    }

    /// Preserve the frame and heap limits even on an omitted call.
    #[inline]
    fn check_leaf_frame(&self, fi: usize, func: &FuncRef, result: Operand) -> Option<()> {
        let frame = &self.frames[fi];
        if func.returns_ref()
            || func.hook.is_some()
            || self.frames.len() == self.frames.capacity()
            || !self.can_omit_prefix_frame()
        {
            return None;
        }
        match result {
            Operand::Unused => {}
            Operand::Tmp(i) if super::execute::slot_is_safe_overwrite(&frame.slots[i as usize]) => {
            }
            _ => return None,
        }
        // Even an untaken OR tail can reserve enough locals to require
        // the request heap. Never elide an allocation or its limit check.
        // The leaf only reads plain values and cannot reenter the VM.
        // It never uses the slots, so checking the contiguous tail suffices.
        let count = func.op_array()?.num_slots as usize;
        (count == 0 || crate::kernel::stack::frame_slots_available(count)).then_some(())
    }

    /// Validate the entire call before binding any CV. A later SEND can
    /// still require a diagnostic, and a miss must leave no new aliases.
    fn try_reference_frame(
        &mut self,
        fi: usize,
        ip: usize,
        site: &[Op],
        func: &FuncRef,
        called_scope: Option<ClassId>,
        plan: ReferencePlan,
    ) -> bool {
        let [init, sends @ .., _] = site else {
            unreachable!()
        };
        let FuncBody::User(oa) = &func.body else {
            return false;
        };
        if sends.len() > crate::opcode::MAX_ADJACENT_ARGS as usize
            || sends.len() > func.params.len()
            || sends.len() > oa.num_slots as usize
            || oa.is_generator
            || (self.stack_limit != 0 && crate::vm::stack_position() <= self.stack_limit)
        {
            return false;
        }
        let caller = &mut self.frames[fi];
        if !caller.can_bind_sends(sends, plan.mask) {
            return false;
        }
        // INIT captures the receiver before a SEND can turn its CV into a reference.
        let this = if init.code == Opcode::InitMethodCall && !func.is_static() {
            match init.op1 {
                Operand::Unused => caller.this.clone(),
                Operand::Cv(i) => {
                    let Zval::Obj(obj) = &caller.slots[i as usize] else {
                        unreachable!()
                    };
                    Some(obj.clone())
                }
                Operand::Tmp(i) => {
                    let Zval::Obj(obj) = std::mem::take(&mut caller.slots[i as usize]) else {
                        unreachable!()
                    };
                    Some(obj)
                }
                _ => unreachable!(),
            }
        } else {
            None
        };
        // Bind and snapshot in source order, including repeated uses of a CV.
        let mut slots = crate::value_buffer::ValueBuffer::undef(oa.num_slots as usize);
        caller.bind_sends(sends, plan.mask, &mut slots);
        let scope = func.scope;
        let callee = FusedCallee {
            func,
            called_scope: called_scope.or(scope),
            scope,
            this,
            closure: None,
        };
        self.push_prepared_frame::<false>(fi, ip, site, callee, slots, plan.entry);
        true
    }

    /// All fallback checks precede this point. Fill the final slot buffer
    /// before reserving the frame so no borrow of the caller spans growth.
    #[inline(always)]
    fn push_fused_frame<const EXTRA: bool>(
        &mut self,
        fi: usize,
        ip: usize,
        site: &[Op],
        callee: FusedCallee<'_>,
    ) {
        let sends = &site[1..site.len() - 1];
        let num_slots = callee.func.op_array().unwrap().num_slots as usize;
        let mut slots = positional_slots(
            &self.frames[fi],
            sends,
            num_slots + if EXTRA { 1 } else { 0 },
        );
        if EXTRA {
            // Keep the surplus value out of CV/local slots; EXTRA_SCALAR makes
            // func_get_args read this tail slot without allocating Arguments.
            slots.swap(callee.func.num_params(), num_slots);
        }
        let entry = callee.func.positional_entry(sends.len() as u32);
        self.push_prepared_frame::<EXTRA>(fi, ip, site, callee, slots, entry);
    }

    #[inline(always)]
    fn push_prepared_frame<const EXTRA: bool>(
        &mut self,
        fi: usize,
        ip: usize,
        site: &[Op],
        callee: FusedCallee<'_>,
        slots: crate::value_buffer::ValueBuffer,
        entry: u32,
    ) {
        let [init, sends @ .., call] = site else {
            unreachable!()
        };
        let dynamic = init.code == Opcode::InitDynamicCall;
        let implicit_this = init.code == Opcode::InitMethodCall
            && init.op1.is_unused()
            && !callee.func.op_array().unwrap().is_generator;
        self.frames[fi].ip = (ip + site.len()) as u32;

        self.frames.push_with(|| {
            let mut f = Frame::new_borrowed(callee.func, slots, callee.scope);
            f.ip = entry;
            f.set_called_scope(callee.called_scope);
            f.this = callee.this;
            if implicit_this {
                f.flags |= fflags::BORROWED_THIS;
            }
            f.num_args = sends.len() as u32;
            if EXTRA {
                f.flags |= fflags::EXTRA_SCALAR;
            }
            f.ret_op = call.result;
            f.call_line = call.line;
            if call.ext & crate::compile::stmt::RESULT_UNUSED != 0 {
                f.flags |= fflags::RESULT_UNUSED;
            }
            if dynamic {
                f.flags |= fflags::DYNAMIC;
            }
            f.closure = callee.closure;
            f
        });
    }
}
