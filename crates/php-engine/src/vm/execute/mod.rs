//! The dispatch loop and simple opcode handlers (`vm_def.h`).

#![forbid(unsafe_code)]

mod arrays;
mod control;
mod dim;
mod handlers;
#[cfg(all(
    not(target_os = "wasi"),
    any(target_arch = "aarch64", target_arch = "x86_64")
))]
mod jit;
#[cfg(test)]
mod key_exists_tests;
mod objects;
mod scalar;
mod slots;

use super::{PathBase, Vm, fflags};
use crate::array::ArrayHandle;
use crate::opcode::{Op, OpArrayRef, Opcode, Operand};
#[cfg(feature = "vm-profile")]
use crate::vm_profile::{DispatchStage, dispatch};
use crate::zval::{ZStr, Zval};
use std::rc::Rc;

pub(crate) use control::{case_target, scalar_case};
pub use dim::DimCtx;
pub(crate) use dim::{
    DimensionRead, array_key_exists_fast, query_plain_dimension, query_plain_dimension_get,
    query_plain_dimension_isset, query_plain_dimension_predicate, read_dimension_slots,
};
pub(crate) use scalar::scalar_case_matches;
pub(super) use scalar::{local_or_literal_int, parked_scalar};
pub(crate) use slots::{can_release_slot, slot_is_safe_overwrite};

use arrays::{fused_count_add, fused_foreach_add, start_array_iteration, try_array_element};
use control::can_return_inline;
use dim::{
    borrowed_key_test, fused_bitand_dimension, fused_bitand_dimension_add,
    fused_plain_array_append_scalar_write, fused_plain_array_scalar_write,
    fused_reference_array_append_scalar_write, fused_reference_array_scalar_write, key_in_array,
    overwrite_dimension, store_dimension, try_dimension_update,
};
use objects::{
    cached_static_property, fused_property_add, fused_property_array_scalar_write,
    integer_property_operands, overwrite_property_reference, paired_property_integer_operands,
    try_integer_property_update, write_adjacent_properties,
};
use scalar::{
    concat_operands, fused_integer_accum_loop, fused_integer_loop, plain_truth, predicate_input,
    store_predicate, store_truth, try_numeric, try_rope, type_check,
};
use slots::{store_temporary, write_slot_fast};

#[cfg(all(
    test,
    not(target_os = "wasi"),
    any(target_arch = "aarch64", target_arch = "x86_64")
))]
thread_local! {
    pub(super) static GENERATOR_JIT_RESUMES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

pub(crate) struct DispatchCursor<'a> {
    pub(crate) ops: &'a [Op],
    pub(crate) op: &'a Op,
    pub(crate) ip: usize,
    pub(crate) timeout_countdown: u32,
    pub(crate) can_fuse: bool,
    pub(crate) fast_pure: bool,
    pub(crate) direct_fuse_tried: bool,
}

impl Vm<'_> {
    /// A parked leaf uses the same opcode handlers, but must stop before
    /// any operation that may observe the stack, allocate or invoke PHP.
    pub(super) fn run_ops<const PARKED: bool>(
        &mut self,
        base: usize,
        mut fi: usize,
        mut oa: OpArrayRef,
    ) {
        let mut remaining = 16;
        let mut timeout_countdown = crate::timer::POLL_INTERVAL;
        'frame: loop {
            let ops: &[Op] = &oa.ops;
            let literals: &[Zval] = &oa.literals;
            let depth = fi + 1;
            let mut ip = self.frames[fi].ip as usize;

            // Loop metadata is fixed for this op array. Calls and safepoints
            // can change at each dispatch, so only hoist the structural test.
            #[cfg(all(
                not(target_os = "wasi"),
                any(target_arch = "aarch64", target_arch = "x86_64")
            ))]
            let has_loops = !PARKED && oa.jit().has_loops();

            // RECVs precede GENERATOR_CREATE, so a nonzero IP alone does
            // not identify a resume. Only a lifted frame owns a generator.
            // Its YIELD and GENERATOR_RETURN handlers must pop the real frame.
            #[cfg(all(
                not(target_os = "wasi"),
                any(target_arch = "aarch64", target_arch = "x86_64")
            ))]
            let method_frame = !oa.is_generator || self.frames[fi].flags & fflags::GENERATOR != 0;

            #[cfg(all(
                not(target_os = "wasi"),
                any(target_arch = "aarch64", target_arch = "x86_64")
            ))]
            if !PARKED
                && method_frame
                && !self.jit_has_local_events()
                && !crate::builtins::pcntl::asynchronous_interrupts_enabled()
                && self.frames[fi].flags
                    & (fflags::SHARED_SYMBOLS
                        | fflags::ATTACHED
                        | fflags::MAIN
                        | fflags::EVAL
                        | fflags::INCLUDE)
                    == 0
                && self.frames[fi].calls.is_empty()
            {
                let can_inline_ret = !oa.is_generator
                    && (fi > 0 || self.frames[fi].flags & fflags::NESTED != 0)
                    && !self.frames[fi].func.returns_ref();
                if let Some(outcome) = oa.jit().try_method_jit(
                    self,
                    fi,
                    &oa,
                    ip,
                    can_inline_ret,
                    &mut timeout_countdown,
                ) {
                    #[cfg(test)]
                    if oa.is_generator {
                        GENERATOR_JIT_RESUMES.set(GENERATOR_JIT_RESUMES.get() + 1);
                        assert!(!matches!(
                            outcome,
                            crate::jit::MethodRunOutcome::Returned(_)
                        ));
                    }
                    match outcome {
                        crate::jit::MethodRunOutcome::Returned(output) => {
                            let val = output.value;
                            let flags = self.frames[fi].flags;
                            if flags & fflags::NESTED != 0 {
                                let result = if flags & fflags::CTOR != 0 {
                                    drop(val);
                                    Zval::Null
                                } else {
                                    val
                                };
                                self.leave_frame(fi, result);
                                return;
                            }
                            if flags & fflags::CTOR != 0 {
                                let used = (oa.num_slots - output.untouched) as usize;
                                drop(val);
                                self.pop_or_recycle_frame_used(fi, used);
                                if self.safepoint.get() & crate::safepoint::DTORS != 0 {
                                    self.run_dtors_safe();
                                }
                                if fi > base
                                    && self.exception.is_none()
                                    && !self.exiting
                                    && !self.bailout
                                    && !self.abandoning
                                    && self.frames.len() == fi
                                    && let Some(next_oa) = self.frames[fi - 1].oa().cloned()
                                {
                                    fi -= 1;
                                    oa = next_oa;
                                    continue 'frame;
                                }
                                return;
                            }
                            if let Some((next_fi, next_oa)) =
                                self.deliver_return(base, fi, oa, output.untouched, val)
                            {
                                fi = next_fi;
                                oa = next_oa;
                                continue 'frame;
                            }
                            return;
                        }
                        crate::jit::MethodRunOutcome::FrameDone => {
                            if self.frames.len() > base
                                && self.exception.is_none()
                                && !self.exiting
                                && !self.bailout
                                && !self.abandoning
                            {
                                let top = self.frames.len() - 1;
                                if let Some(next_oa) = self.frames[top].oa().cloned() {
                                    fi = top;
                                    oa = next_oa;
                                    continue 'frame;
                                }
                            }
                            return;
                        }
                        crate::jit::MethodRunOutcome::ResumeAt(next_ip) => {
                            ip = next_ip;
                            if timeout_countdown == 0 {
                                timeout_countdown = crate::timer::POLL_INTERVAL;
                                self.frames[fi].ip = ip as u32;
                                if !self.timer_tick_at(true) {
                                    return;
                                }
                            }
                            if self.jit_has_local_events() {
                                self.frames[fi].ip = ip as u32;
                                return;
                            }
                            if ip >= ops.len() {
                                self.frames[fi].ip = ip as u32;
                                return;
                            }
                        }
                    }
                }
            }

            loop {
                #[cfg(all(
                    not(target_os = "wasi"),
                    any(target_arch = "aarch64", target_arch = "x86_64")
                ))]
                if has_loops
                    && !self.jit_has_local_events()
                    && !crate::builtins::pcntl::asynchronous_interrupts_enabled()
                    && self.frames[fi].flags & (fflags::SHARED_SYMBOLS | fflags::ATTACHED) == 0
                {
                    if let Some(next_ip) =
                        oa.jit().try_osr(self, fi, &oa, ip, &mut timeout_countdown)
                    {
                        ip = next_ip;
                        if timeout_countdown == 0 {
                            timeout_countdown = crate::timer::POLL_INTERVAL;
                            self.frames[fi].ip = ip as u32;
                            if !self.timer_tick_at(true) {
                                return;
                            }
                        }
                        continue;
                    }
                    if method_frame
                        && !self.main_finished
                        && self.frames[fi].calls.is_empty()
                        && self.frames[fi].flags
                            & (fflags::SHARED_SYMBOLS
                                | fflags::ATTACHED
                                | fflags::EVAL
                                | fflags::INCLUDE)
                            == 0
                        && let Some(outcome) =
                            oa.jit()
                                .try_method_jit_osr(self, fi, &oa, ip, &mut timeout_countdown)
                    {
                        match outcome {
                            crate::jit::MethodRunOutcome::Returned(_)
                            | crate::jit::MethodRunOutcome::FrameDone => {
                                return;
                            }
                            crate::jit::MethodRunOutcome::ResumeAt(next_ip) => {
                                ip = next_ip;
                                if timeout_countdown == 0 {
                                    timeout_countdown = crate::timer::POLL_INTERVAL;
                                    self.frames[fi].ip = ip as u32;
                                    if !self.timer_tick_at(true) {
                                        return;
                                    }
                                }
                                if self.main_finished
                                    || self.frames.len() != depth
                                    || self.jit_has_pending_events()
                                    || ip >= ops.len()
                                {
                                    self.frames[fi].ip = ip as u32;
                                    return;
                                }
                                continue;
                            }
                        }
                    }
                }
                let mut verified_source = None;
                #[cfg(all(
                    not(target_os = "wasi"),
                    any(target_arch = "aarch64", target_arch = "x86_64")
                ))]
                let mut osr_jump = false;
                // Keep the frame and its slots borrowed across pure opcodes.
                // Read signature and scope metadata only where it is used.
                {
                    let state = &mut **self;
                    // A reentrant helper always leaves this loop. Check stable
                    // control state once, but poll for heap work, asynchronous
                    // signals and the timer at each batched event boundary.
                    let mut checked_control = false;
                    macro_rules! can_batch_event_check {
                        () => {{
                            if !checked_control {
                                checked_control = state.exception.is_none()
                                    && !state.exiting
                                    && !state.bailout
                                    && !state.abandoning
                                    && state.delayed_oom.is_none();
                            }
                            checked_control
                                && timeout_countdown > 1
                                && state.safepoint.get() == 0
                                && !crate::builtins::pcntl::asynchronous_interrupts_enabled()
                        }};
                    }
                    #[cfg(all(
                        not(target_os = "wasi"),
                        any(target_arch = "aarch64", target_arch = "x86_64")
                    ))]
                    // A looping generator's first resume is already past
                    // the parameter prefix. Warm its framed method at a
                    // backedge once the dedicated loop JIT has declined it.
                    let allow_method_osr = has_loops
                        && state.frames[fi].flags & (fflags::MAIN | fflags::GENERATOR) != 0
                        && state.frames[fi].flags
                            & (fflags::SHARED_SYMBOLS
                                | fflags::ATTACHED
                                | fflags::EVAL
                                | fflags::INCLUDE)
                            == 0
                        && method_frame
                        && !state.main_finished
                        && state.frames[fi].calls.is_empty();
                    // Keep ip at the first unconsumed instruction until
                    // the branch is known to be safe to consume.
                    macro_rules! integer_branch {
                        ($at:expr, $code:expr, $x:expr, $y:expr) => {{
                            let at = $at;
                            let branch = &ops[at + 1];
                            let test = if $code == Opcode::IsSmaller {
                                $x < $y
                            } else {
                                $x <= $y
                            };
                            if test == (branch.code == Opcode::JmpNz) {
                                let target = branch.jmp as usize;
                                if target <= at + 1 {
                                    if !can_batch_event_check!() {
                                        break;
                                    }
                                    timeout_countdown -= 1;
                                    #[cfg(all(
                                        not(target_os = "wasi"),
                                        any(target_arch = "aarch64", target_arch = "x86_64")
                                    ))]
                                    if !PARKED
                                        && oa.jit().should_osr_at_backedge(target, allow_method_osr)
                                    {
                                        ip = target;
                                        osr_jump = true;
                                        break;
                                    }
                                }
                                ip = target;
                            } else {
                                ip = at + 2;
                            }
                        }};
                    }
                    let frame = &mut state.frames[fi];
                    let property_this = frame.this.as_ref();
                    let property_scope = frame.scope();
                    let called_scope = frame.called_scope();
                    let slots: &mut [Zval] = &mut frame.slots;
                    'pure: loop {
                        let op = &ops[ip];
                        if PARKED {
                            if remaining == 0 || !parked_scalar(op, slots, literals) {
                                break;
                            }
                            remaining -= 1;
                        }
                        #[cfg(feature = "vm-profile")]
                        dispatch(op.code, DispatchStage::Inner);
                        match op.code {
                            Opcode::IsSmaller | Opcode::IsSmallerOrEqual
                                if op.ext == crate::opcode::FUSE_NEXT_BRANCH
                                    && let Some(x) =
                                        local_or_literal_int(slots, literals, op.op1)
                                    && let Some(y) =
                                        local_or_literal_int(slots, literals, op.op2)
                                    && let Operand::Tmp(dst) = op.result
                                    && matches!(
                                        slots[dst as usize],
                                        Zval::Undef
                                            | Zval::Bool(_)
                                            | Zval::Long(_)
                                            | Zval::Double(_)
                                            | Zval::Null
                                    ) =>
                            {
                                integer_branch!(ip, op.code, x, y);
                                continue;
                            }
                            Opcode::FusedBitAndFetchDimAdd
                                if let Some((
                                    key_slot,
                                    result,
                                    add_temp,
                                    acc,
                                    sum,
                                    temps_undef,
                                )) = fused_bitand_dimension_add(slots, literals, ops, ip) =>
                            {
                                if !temps_undef {
                                    write_slot_fast(&mut slots[key_slot as usize], Zval::Undef);
                                    write_slot_fast(&mut slots[result as usize], Zval::Undef);
                                    write_slot_fast(&mut slots[add_temp as usize], Zval::Undef);
                                }
                                write_slot_fast(&mut slots[acc as usize], Zval::Long(sum));
                                ip += 4;
                                continue;
                            }
                            Opcode::FusedBitAndFetchDim
                                if let Some((key_slot, result, value)) =
                                    fused_bitand_dimension(slots, literals, ops, ip) =>
                            {
                                write_slot_fast(&mut slots[key_slot as usize], Zval::Undef);
                                if matches!(value, Zval::Ref(_) | Zval::Undef) {
                                    write_slot_fast(&mut slots[result as usize], value);
                                    ip += 2;
                                } else {
                                    ip = store_temporary(slots, ops, ip + 1, result, value);
                                }
                                continue;
                            }
                            Opcode::FusedFeFetchAdd
                                if let Some((dst, add_temp, acc, value, sum)) =
                                    fused_foreach_add(
                                        slots,
                                        frame.cold.as_deref_mut(),
                                        ops,
                                        ip,
                                    ) =>
                            {
                                write_slot_fast(&mut slots[dst as usize], Zval::Long(value));
                                write_slot_fast(&mut slots[add_temp as usize], Zval::Undef);
                                let target = ops[ip + 3].jmp as usize;
                                write_slot_fast(&mut slots[acc as usize], Zval::Long(sum));
                                if !can_batch_event_check!() {
                                    ip = target;
                                    break;
                                }
                                timeout_countdown -= 1;
                                ip = target;
                                #[cfg(all(
                                    not(target_os = "wasi"),
                                    any(target_arch = "aarch64", target_arch = "x86_64")
                                ))]
                                if !PARKED
                                    && oa.jit().should_osr_at_backedge(target, allow_method_osr)
                                {
                                    osr_jump = true;
                                    break;
                                }
                                continue;
                            }
                            Opcode::FetchObjR
                                if op.jmp == crate::opcode::FUSE_PROPERTY_REDUCTION
                                    && let Some((result, add_temp, acc, sum)) =
                                        fused_property_add(
                                            property_this,
                                            property_scope,
                                            slots,
                                            &oa,
                                            ops,
                                            ip,
                                        ) =>
                            {
                                write_slot_fast(&mut slots[result as usize], Zval::Undef);
                                write_slot_fast(&mut slots[add_temp as usize], Zval::Undef);
                                write_slot_fast(&mut slots[acc as usize], Zval::Long(sum));
                                ip += 3;
                                continue;
                            }
                            Opcode::Add
                                if let Some((acc, sum, counter, next, repeat, target)) =
                                    fused_integer_loop(slots, literals, ops, ip) =>
                            {
                                write_slot_fast(&mut slots[acc as usize], Zval::Long(sum));
                                write_slot_fast(&mut slots[counter as usize], Zval::Long(next));
                                if repeat {
                                    if !can_batch_event_check!() {
                                        break;
                                    }
                                    timeout_countdown -= 1;
                                    ip = target;
                                    #[cfg(all(
                                        not(target_os = "wasi"),
                                        any(target_arch = "aarch64", target_arch = "x86_64")
                                    ))]
                                    if !PARKED
                                        && oa.jit().should_osr_at_backedge(target, allow_method_osr)
                                    {
                                        osr_jump = true;
                                        break;
                                    }
                                } else {
                                    ip += 5;
                                }
                                continue;
                            }
                            Opcode::Add
                                if let Some((acc, sum, counter, next, repeat, target)) =
                                    fused_integer_accum_loop(slots, literals, ops, ip) =>
                            {
                                write_slot_fast(&mut slots[acc as usize], Zval::Long(sum));
                                write_slot_fast(&mut slots[counter as usize], Zval::Long(next));
                                if repeat {
                                    if !can_batch_event_check!() {
                                        break;
                                    }
                                    timeout_countdown -= 1;
                                    ip = target;
                                    #[cfg(all(
                                        not(target_os = "wasi"),
                                        any(target_arch = "aarch64", target_arch = "x86_64")
                                    ))]
                                    if !PARKED
                                        && oa.jit().should_osr_at_backedge(target, allow_method_osr)
                                    {
                                        osr_jump = true;
                                        break;
                                    }
                                } else {
                                    ip += 5;
                                }
                                continue;
                            }
                            Opcode::Add
                            | Opcode::BwAnd
                            | Opcode::BwOr
                            | Opcode::BwXor
                            | Opcode::Sub
                            | Opcode::Mul
                            | Opcode::AssignOp
                            | Opcode::IsSmaller
                            | Opcode::IsSmallerOrEqual
                                if (!PARKED || op.code == Opcode::AssignOp)
                                    && let Some(next) = try_numeric(slots, literals, ops, ip) =>
                            {
                                ip = next;
                                continue;
                            }
                            Opcode::PathBegin
                                if state.exception.is_none()
                                    && state.safepoint.get() == 0
                                    && state.delayed_oom.is_none()
                                    && frame.cold.as_ref().is_none_or(|cold| {
                                        matches!(cold.path.base, PathBase::None)
                                            && cold.path.segs.is_empty()
                                    })
                                    && fused_property_array_scalar_write(
                                        property_scope,
                                        slots,
                                        &oa,
                                        ops,
                                        ip,
                                    ) =>
                            {
                                ip += 4;
                                continue;
                            }
                            Opcode::AssignDim
                                if op.result.is_unused()
                                    && op.op2.is_unused()
                                    && let Operand::Cv(arr_slot) = op.op1
                                    && let Some(data_op) = ops
                                        .get(ip + 1)
                                        .filter(|next| next.code == Opcode::OpData)
                                    && let Operand::Cv(value_slot) = data_op.op1
                                    && (fused_plain_array_append_scalar_write(
                                        slots, arr_slot, value_slot,
                                    ) || fused_reference_array_append_scalar_write(
                                        slots, arr_slot, value_slot,
                                    )) =>
                            {
                                ip += 2;
                                continue;
                            }
                            Opcode::AssignDim
                                if op.result.is_unused()
                                    && let Operand::Cv(arr_slot) = op.op1
                                    && let Operand::Const(key) = op.op2
                                    && matches!(
                                        literals.get(key as usize),
                                        Some(Zval::Long(0))
                                    )
                                    && let Some(data_op) = ops
                                        .get(ip + 1)
                                        .filter(|next| next.code == Opcode::OpData)
                                        .map(|next| next.op1)
                                    && let Operand::Cv(value_slot) = data_op
                                    && (fused_plain_array_scalar_write(
                                        slots, arr_slot, value_slot,
                                    ) || fused_reference_array_scalar_write(
                                        slots, arr_slot, value_slot,
                                    )) =>
                            {
                                ip += 2;
                                continue;
                            }
                            Opcode::PreInc | Opcode::PostInc | Opcode::PreDec | Opcode::PostDec
                                if op.result.is_unused()
                                    && let Operand::Cv(i) = op.op1
                                    && let Zval::Long(n) = &mut slots[i as usize] =>
                            {
                                let step = if matches!(op.code, Opcode::PreInc | Opcode::PostInc) {
                                    1
                                } else {
                                    -1
                                };
                                let Some(next) = n.checked_add(step) else {
                                    break;
                                };
                                *n = next;
                                ip += 1;
                                // The update is committed. Read the current bound
                                // every time and resume at the comparison on a miss.
                                if op.ext == crate::opcode::FUSE_NEXT_BRANCH {
                                    let cmp = &ops[ip];
                                    let bound = if step > 0 { cmp.op2 } else { cmp.op1 };
                                    let Some(limit) = local_or_literal_int(slots, literals, bound)
                                    else {
                                        continue;
                                    };
                                    let Operand::Tmp(dst) = cmp.result else {
                                        continue;
                                    };
                                    if !matches!(
                                        slots[dst as usize],
                                        Zval::Undef
                                            | Zval::Bool(_)
                                            | Zval::Long(_)
                                            | Zval::Double(_)
                                            | Zval::Null
                                    ) {
                                        continue;
                                    }
                                    let (x, y) = if step > 0 {
                                        (next, limit)
                                    } else {
                                        (limit, next)
                                    };
                                    if x < y || (x == y && cmp.code == Opcode::IsSmallerOrEqual) {
                                        if !can_batch_event_check!() {
                                            break;
                                        }
                                        timeout_countdown -= 1;
                                        let target = op.jmp as usize;
                                        ip = target;
                                        #[cfg(all(
                                            not(target_os = "wasi"),
                                            any(target_arch = "aarch64", target_arch = "x86_64")
                                        ))]
                                        if !PARKED
                                            && oa
                                                .jit()
                                                .should_osr_at_backedge(target, allow_method_osr)
                                        {
                                            osr_jump = true;
                                            break;
                                        }
                                    } else {
                                        ip += 2;
                                    }
                                }
                                continue;
                            }
                            Opcode::PreInc | Opcode::PostInc | Opcode::PreDec | Opcode::PostDec
                                if op.result.is_unused()
                                    && let Operand::Cv(i) = op.op1
                                    && let Zval::Double(n) = &mut slots[i as usize] =>
                            {
                                if matches!(op.code, Opcode::PreInc | Opcode::PostInc) {
                                    *n += 1.0;
                                } else {
                                    *n -= 1.0;
                                }
                                ip += 1;
                                continue;
                            }
                            Opcode::Case | Opcode::CaseStrict => {
                                // A table is indexed only at the first comparison. If the
                                // pair straddles an idle timer poll, renew its budget here
                                // instead of losing the index for the rest of the chain.
                                if timeout_countdown <= 2 {
                                    #[cfg(feature = "ext-parallel")]
                                    let parallel = state.parallel_interrupt.is_some();
                                    #[cfg(not(feature = "ext-parallel"))]
                                    let parallel = false;
                                    if !parallel
                                        && !state.timer.armed()
                                        && oa.case_dispatch.has_site(ip)
                                        && state.safepoint.get() == 0
                                        && state.exception.is_none()
                                        && state.delayed_oom.is_none()
                                        && !state.exiting
                                        && !state.bailout
                                        && !state.abandoning
                                        && !crate::builtins::pcntl::asynchronous_interrupts_enabled(
                                        )
                                        && !crate::builtins::pcntl::interrupt_requested()
                                    {
                                        timeout_countdown = crate::timer::POLL_INTERVAL;
                                        #[cfg(feature = "vm-profile")]
                                        crate::vm_profile::count(|c| &c.idle_case_polls);
                                    } else if timeout_countdown == 1 {
                                        break;
                                    }
                                }
                                // Compare the first label normally.  This preserves loose
                                // comparison semantics and lets a hit avoid hashing entirely;
                                // only a safe miss proceeds to the immutable dispatch table.
                                if let Some(target) = case_target(ops, ip)
                                    && let Some(matched) = scalar_case(slots, literals, op)
                                {
                                    timeout_countdown -= 1;
                                    if matched {
                                        ip = target;
                                    } else if !oa.case_dispatch.is_empty()
                                        && let Some(subject) = match op.op1 {
                                            Operand::Cv(i) | Operand::Tmp(i) => {
                                                Some(&slots[i as usize])
                                            }
                                            Operand::Const(i) => literals.get(i as usize),
                                            _ => None,
                                        }
                                        && !matches!(subject, Zval::Undef | Zval::Ref(_))
                                        && {
                                            #[cfg(feature = "vm-profile")]
                                            crate::vm_profile::count(|c| {
                                                &c.immutable_case_lookup_attempts
                                            });
                                            true
                                        }
                                    {
                                        let dispatch = oa.case_dispatch.lookup(ip, subject);
                                        #[cfg(feature = "vm-profile")]
                                        crate::vm_profile::count_select(
                                            dispatch.is_some(),
                                            |c| &c.immutable_case_lookup_hits,
                                            |c| &c.immutable_case_lookup_misses,
                                        );
                                        if let Some(dispatch) = dispatch
                                            && can_batch_event_check!()
                                        {
                                            ip = dispatch;
                                            continue;
                                        }
                                        ip += 2;
                                    } else {
                                        ip += 2;
                                    }
                                    continue;
                                }
                            }
                            Opcode::OpData | Opcode::Nop => {
                                ip += 1;
                                continue;
                            }
                            Opcode::FeResetR
                                if let Some(next) = start_array_iteration(
                                    slots,
                                    literals,
                                    op,
                                    ip,
                                    &mut frame.cold,
                                    || state.frame_pool.cold.pop(),
                                ) =>
                            {
                                ip = next;
                                continue;
                            }
                            Opcode::FeFree
                                if let Operand::Tmp(iter) = op.op1
                                    && slot_is_safe_overwrite(&slots[iter as usize])
                                    && let Some(cold) = frame.cold.as_deref_mut()
                                    && let Some((id, super::iter::FeIter::Arr { arr, .. })) =
                                        cold.iters.last()
                                    && *id == iter
                                    && ArrayHandle::strong_count(arr) > 1 =>
                            {
                                cold.iters.drop_last();
                                write_slot_fast(&mut slots[iter as usize], Zval::Undef);
                                ip += 1;
                                continue;
                            }
                            Opcode::FeFetchR
                                if let (Operand::Tmp(iter), Operand::Cv(dst)) =
                                    (op.op1, op.op2)
                                    && can_release_slot(&slots[dst as usize])
                                    && (op.result.is_unused()
                                        || matches!(op.result, Operand::Tmp(key) if slot_is_safe_overwrite(&slots[key as usize])))
                                    && let Some(cold) = frame.cold.as_deref_mut()
                                    && let Some((id, super::iter::FeIter::Arr { arr, pos })) =
                                        cold.iters.last_mut()
                                    && *id == iter =>
                            {
                                // Validate both destinations before advancing the
                                // snapshot. Aliases and destructors use op_fe_fetch.
                                let Some((next, key, value)) =
                                    arr.next_valid_entry(*pos, !op.result.is_unused())
                                else {
                                    ip = op.jmp as usize;
                                    continue;
                                };
                                *pos = next;
                                write_slot_fast(&mut slots[dst as usize], value.unref());
                                ip = match op.result {
                                    Operand::Tmp(i) => store_temporary(slots, ops, ip, i, key),
                                    _ => ip + 1,
                                };
                                continue;
                            }
                            Opcode::Count
                                if op.jmp == crate::opcode::FUSE_COUNT_ADD
                                    && fused_count_add(slots, ops, ip).is_some() =>
                            {
                                ip += 3;
                                continue;
                            }
                            Opcode::Strlen | Opcode::Count
                                if let Operand::Cv(src) | Operand::Tmp(src) = op.op1
                                    && let Operand::Tmp(dst) = op.result
                                    && (src == dst
                                        || slot_is_safe_overwrite(&slots[dst as usize])) =>
                            {
                                let size = match (op.code, &slots[src as usize]) {
                                    (Opcode::Strlen, Zval::Str(s)) => s.len(),
                                    (Opcode::Count, Zval::Arr(a))
                                        if matches!(op.op1, Operand::Cv(_))
                                            || ArrayHandle::strong_count(a) > 1 =>
                                    {
                                        a.len()
                                    }
                                    _ => break,
                                };
                                if matches!(op.op1, Operand::Tmp(_)) && src != dst {
                                    slots[src as usize] = Zval::Undef;
                                }
                                write_slot_fast(&mut slots[dst as usize], Zval::Long(size as i64));
                                ip += 1;
                                continue;
                            }
                            Opcode::SendVal | Opcode::SendVarEx
                                if op.op2.is_unused()
                                    && state.exception.is_none()
                                    && let Some(call) = frame.calls.last_mut()
                                    && call.try_send_positional(
                                        &mut state.slot_pool,
                                        slots,
                                        literals,
                                        op,
                                    ) =>
                            {
                                ip += 1;
                                continue;
                            }
                            Opcode::Recv | Opcode::RecvInit => {
                                // Consecutive receives only inspect their own
                                // parameter. Stop at the exact instruction that
                                // needs coercion, a diagnostic or a deferred default.
                                let mut recv = op;
                                loop {
                                    let Operand::Cv(param) = recv.result else {
                                        break 'pure;
                                    };
                                    let i = param as usize;
                                    let val = &slots[i];
                                    if i < frame.num_args as usize && !val.is_undef() {
                                        if let Some(ty) =
                                            frame.func.params.get(i).and_then(|p| p.ty.as_ref())
                                            && !super::calls::accepts_received_value(
                                                ty,
                                                val,
                                                oa.param_ce_cache.get(i),
                                            )
                                        {
                                            break 'pure;
                                        }
                                    } else if recv.code == Opcode::RecvInit && val.is_undef() {
                                        let default = if let Operand::Const(default) = recv.op2 {
                                            // Literal defaults were checked at compile time.
                                            literals[default as usize].clone()
                                        } else if recv.jmp != 0
                                            && let Some(value) = Self::cached_parameter_default(
                                                &oa,
                                                property_scope,
                                                recv,
                                            )
                                            && frame.func.params[i].ty.as_ref().is_none_or(|ty| {
                                                super::calls::accepts_plain_value_cached(
                                                    ty, &value, None,
                                                )
                                            })
                                        {
                                            value
                                        } else {
                                            break 'pure;
                                        };
                                        write_slot_fast(&mut slots[i], default);
                                    } else {
                                        break 'pure;
                                    }
                                    ip += 1;
                                    recv = &ops[ip];
                                    if !matches!(recv.code, Opcode::Recv | Opcode::RecvInit) {
                                        continue 'pure;
                                    }
                                }
                            }
                            Opcode::AssignDim
                                if op.result.is_unused()
                                    && let Operand::Cv(target) = op.op1
                                    && overwrite_dimension(
                                        slots,
                                        literals,
                                        target,
                                        op.op2,
                                        ops[ip + 1].op1,
                                    ) =>
                            {
                                ip += 2;
                                continue;
                            }
                            Opcode::PreIncObj
                            | Opcode::PostIncObj
                            | Opcode::PreDecObj
                            | Opcode::PostDecObj
                            | Opcode::AssignObjOp
                                if op.jmp != 0
                                    && state.exception.is_none()
                                    && let Some(next) = try_integer_property_update(
                                        &oa,
                                        property_scope,
                                        frame.this.as_ref(),
                                        slots,
                                        ip,
                                    ) =>
                            {
                                ip = next;
                                continue;
                            }
                            Opcode::AssignObj if op.jmp != 0 => {
                                let scope_id = property_scope;
                                let this_ref = frame.this.as_ref();
                                // The receiver can only be $this or a local. Split
                                // off OP_DATA so a temporary can move after all
                                // checks pass, without touching it on a miss.
                                let data = ops[ip + 1].op1;
                                let split = match data {
                                    Operand::Tmp(i) => i as usize,
                                    _ => slots.len(),
                                };
                                let (locals, temps) = slots.split_at_mut(split);
                                let rhs = match data {
                                    Operand::Cv(i) => &locals[i as usize],
                                    Operand::Const(i) => &literals[i as usize],
                                    Operand::Tmp(_) => &temps[0],
                                    _ => break,
                                };
                                if !matches!(rhs, Zval::Undef | Zval::Ref(_) | Zval::Indirect(_))
                                    && let Some((object, slot, accepted)) =
                                        super::objects::cached_write_target(
                                            &oa, scope_id, this_ref, locals, op,
                                        )
                                    && accepted.accepts(rhs)
                                {
                                    let mut props = object.props.borrow_mut();
                                    if can_release_slot(&props[slot]) {
                                        let value = if matches!(data, Operand::Tmp(_)) {
                                            std::mem::take(&mut temps[0])
                                        } else {
                                            rhs.clone()
                                        };
                                        write_slot_fast(&mut props[slot], value);
                                        ip += 2;
                                        if ops[ip - 1].jmp != 0 {
                                            ip = write_adjacent_properties(
                                                &oa, scope_id, object, &mut props, locals, ip,
                                            );
                                        }
                                        continue;
                                    }
                                    if let Zval::Ref(r) = &props[slot]
                                        && overwrite_property_reference(
                                            r, data, locals, literals, temps,
                                        )
                                    {
                                        ip += 2;
                                        continue;
                                    }
                                } else if super::objects::overwrite_dynamic_property(
                                    this_ref, locals, op, literals, data, temps,
                                )
                                .is_some()
                                {
                                    ip += 2;
                                    continue;
                                }
                            }
                            Opcode::FetchObjR | Opcode::FetchObjIs if op.ext != 0 => {
                                let scope_id = property_scope;
                                // Only $this and CV receivers have literal property sites.
                                if let Some(o) = super::objects::property_receiver(
                                    frame.this.as_ref(),
                                    slots,
                                    op.op1,
                                ) && o.flags() & super::objects::PROPERTY_CACHE_BLOCKED_FLAGS
                                    == 0
                                    && let Operand::Tmp(dst) = op.result
                                {
                                    let slot = oa.property_cache.get(op.ext, o.ce().id, scope_id);
                                    // A declared slot can feed the next instruction directly.
                                    if let Some(slot) = slot
                                        && let Some(next) = ops.get(ip + 1)
                                    {
                                        // Two adjacent cached property reads can feed one
                                        // integer comparison without materializing either
                                        // property value through the normal fetch path.
                                        if matches!(
                                            next.code,
                                            Opcode::FetchObjR | Opcode::FetchObjIs
                                        ) && next.ext != 0
                                            && let Operand::Tmp(dst2) = next.result
                                            && slot_is_safe_overwrite(&slots[dst as usize])
                                            && slot_is_safe_overwrite(&slots[dst2 as usize])
                                            && let Some(o2) = super::objects::property_receiver(
                                                frame.this.as_ref(),
                                                slots,
                                                next.op1,
                                            )
                                            && o2.flags()
                                                & super::objects::PROPERTY_CACHE_BLOCKED_FLAGS
                                                == 0
                                            && let Some(compare) = ops.get(ip + 2)
                                            && matches!(
                                                compare.code,
                                                Opcode::IsSmaller | Opcode::IsSmallerOrEqual
                                            )
                                            && let Operand::Tmp(result) = compare.result
                                            && result != dst
                                            && result != dst2
                                            && slot_is_safe_overwrite(&slots[result as usize])
                                            && let Some(slot2) = oa.property_cache.get(
                                                next.ext,
                                                o2.ce().id,
                                                scope_id,
                                            )
                                            && compare.ext == crate::opcode::FUSE_NEXT_BRANCH
                                            && let Operand::Tmp(first_tmp) = op.result
                                            && let Operand::Tmp(second_tmp) = next.result
                                            && let Some((x, y)) = {
                                                let first = {
                                                    let props = o.props.borrow();
                                                    match props.get(slot) {
                                                        Some(Zval::Long(value)) => Some(*value),
                                                        _ => None,
                                                    }
                                                };
                                                let second = {
                                                    let props = o2.props.borrow();
                                                    match props.get(slot2) {
                                                        Some(Zval::Long(value)) => Some(*value),
                                                        _ => None,
                                                    }
                                                };
                                                paired_property_integer_operands(
                                                    first,
                                                    second,
                                                    compare.op1,
                                                    compare.op2,
                                                    first_tmp,
                                                    second_tmp,
                                                )
                                            }
                                        {
                                            integer_branch!(ip + 2, compare.code, x, y);
                                            let (i, j) = (dst, dst2);
                                            write_slot_fast(&mut slots[i as usize], Zval::Undef);
                                            if i != j {
                                                write_slot_fast(
                                                    &mut slots[j as usize],
                                                    Zval::Undef,
                                                );
                                            }
                                            #[cfg(feature = "vm-profile")]
                                            crate::vm_profile::count(|c| &c.property_compare_hits);
                                            continue;
                                        }
                                        // 1) `$this->arr[$key]` / `isset($this->arr[$key])` (+ FUSE_NEXT_BRANCH!)
                                        if matches!(
                                            next.code,
                                            Opcode::FetchDimR
                                                | Opcode::FetchDimIs
                                                | Opcode::IssetIsEmptyDimObj
                                        ) && next.op1 == op.result
                                            && (next.ext == 0
                                                || next.ext == 1
                                                || (next.code == Opcode::IssetIsEmptyDimObj
                                                    && next.ext == crate::opcode::FUSE_NEXT_BRANCH))
                                            && let Operand::Tmp(dst2) = next.result
                                        {
                                            let fuse_br = next.code == Opcode::IssetIsEmptyDimObj
                                                && next.ext == crate::opcode::FUSE_NEXT_BRANCH;
                                            if fuse_br
                                                || slot_is_safe_overwrite(&slots[dst2 as usize])
                                            {
                                                let key = match next.op2 {
                                                    Operand::Const(ki) => {
                                                        Some(&literals[ki as usize])
                                                    }
                                                    Operand::Cv(ki) => Some(&slots[ki as usize]),
                                                    Operand::Tmp(ki) => match &slots[ki as usize] {
                                                        Zval::Str(_) | Zval::Long(_) => {
                                                            Some(&slots[ki as usize])
                                                        }
                                                        _ => None,
                                                    },
                                                    _ => None,
                                                };
                                                if let Some(key) = key {
                                                    let dim_out = DimensionRead::for_op(next)
                                                        .query(&o.props.borrow()[slot], key);
                                                    if let Some(val) = dim_out {
                                                        if fuse_br && let Zval::Bool(b) = val {
                                                            let branch = &ops[ip + 2];
                                                            let taken =
                                                                b == (branch.code == Opcode::JmpNz);
                                                            if !taken {
                                                                if let Operand::Tmp(ki) = next.op2 {
                                                                    write_slot_fast(
                                                                        &mut slots[ki as usize],
                                                                        Zval::Undef,
                                                                    );
                                                                }
                                                                ip += 3;
                                                                continue;
                                                            }
                                                            let target = branch.jmp as usize;
                                                            if target > ip + 2 {
                                                                if let Operand::Tmp(ki) = next.op2 {
                                                                    write_slot_fast(
                                                                        &mut slots[ki as usize],
                                                                        Zval::Undef,
                                                                    );
                                                                }
                                                                ip = target;
                                                                continue;
                                                            }
                                                        }
                                                        if slot_is_safe_overwrite(
                                                            &slots[dst2 as usize],
                                                        ) {
                                                            if let Operand::Tmp(ki) = next.op2
                                                                && ki != dst2
                                                            {
                                                                write_slot_fast(
                                                                    &mut slots[ki as usize],
                                                                    Zval::Undef,
                                                                );
                                                            }
                                                            ip = store_dimension(
                                                                slots,
                                                                ops,
                                                                ip + 1,
                                                                dst2,
                                                                val,
                                                            );
                                                            continue;
                                                        }
                                                    }
                                                }
                                            }
                                        } else if next.code == Opcode::ArrayKeyExists
                                            && next.op2 == op.result
                                            && slots[dst as usize].is_undef()
                                            && let Operand::Tmp(result) = next.result
                                            && slot_is_safe_overwrite(&slots[result as usize])
                                            && can_batch_event_check!()
                                            && let Some(key) = (match next.op1 {
                                                Operand::Const(i) => Some(&literals[i as usize]),
                                                Operand::Cv(i) => Some(&slots[i as usize]),
                                                _ => None,
                                            })
                                            && let Some(found) = {
                                                let props = o.props.borrow();
                                                match &props[slot] {
                                                    Zval::Arr(array) => key_in_array(array, key),
                                                    _ => None,
                                                }
                                            }
                                        {
                                            // The property retains the array. The temporary
                                            // would only acquire and release a second owner.
                                            timeout_countdown -= 1;
                                            ip = store_predicate(slots, ops, ip + 1, result, found);
                                            continue;
                                        } else if matches!(
                                            next.code,
                                            Opcode::Strlen | Opcode::Count
                                        ) && next.op1 == op.result
                                            && let Operand::Tmp(result) = next.result
                                            && matches!(
                                                slots[dst as usize],
                                                Zval::Undef | Zval::Long(_)
                                            )
                                            && slot_is_safe_overwrite(&slots[result as usize])
                                        {
                                            let size = match (next.code, &o.props.borrow()[slot]) {
                                                (Opcode::Strlen, Zval::Str(s)) => Some(s.len()),
                                                (Opcode::Count, Zval::Arr(a)) => Some(a.len()),
                                                _ => None,
                                            };
                                            if let Some(size) = size {
                                                ip = store_temporary(
                                                    slots,
                                                    ops,
                                                    ip + 1,
                                                    result,
                                                    Zval::Long(size as i64),
                                                );
                                                continue;
                                            }
                                        } else if matches!(next.code, Opcode::JmpZ | Opcode::JmpNz)
                                            && next.op1 == op.result
                                        {
                                            let nz = next.code == Opcode::JmpNz;
                                            let taken = {
                                                let props = o.props.borrow();
                                                match &props[slot] {
                                                    Zval::Null => Some(!nz),
                                                    Zval::Bool(b) => Some(*b == nz),
                                                    Zval::Long(l) => Some((*l != 0) == nz),
                                                    Zval::Str(s) => Some(
                                                        (!s.is_empty() && s.as_bytes() != b"0")
                                                            == nz,
                                                    ),
                                                    Zval::Arr(a) => Some((!a.is_empty()) == nz),
                                                    Zval::Obj(ob)
                                                        if !ob.ce().has_internal_handlers =>
                                                    {
                                                        Some(nz)
                                                    }
                                                    _ => None,
                                                }
                                            };
                                            if let Some(t) = taken {
                                                if !t {
                                                    ip += 2;
                                                    continue;
                                                }
                                                let target = next.jmp as usize;
                                                if target > ip + 1 {
                                                    ip = target;
                                                    continue;
                                                }
                                            }
                                        } else if matches!(
                                            next.code,
                                            Opcode::IsSmaller | Opcode::IsSmallerOrEqual
                                        ) && let Some((x, y, result, consumed)) = {
                                            let props = o.props.borrow();
                                            integer_property_operands(
                                                &props[slot],
                                                slots,
                                                literals,
                                                next,
                                                dst,
                                            )
                                        } {
                                            if next.ext == crate::opcode::FUSE_NEXT_BRANCH {
                                                integer_branch!(ip + 1, next.code, x, y);
                                            } else {
                                                let test = if next.code == Opcode::IsSmaller {
                                                    x < y
                                                } else {
                                                    x <= y
                                                };
                                                ip = store_temporary(
                                                    slots,
                                                    ops,
                                                    ip + 1,
                                                    result,
                                                    Zval::Bool(test),
                                                );
                                            }
                                            // A backedge may have left the comparison
                                            // pending. Retire the other input only on success.
                                            if let Some(i) = consumed {
                                                write_slot_fast(
                                                    &mut slots[i as usize],
                                                    Zval::Undef,
                                                );
                                            }
                                            continue;
                                        } else if matches!(
                                            next.code,
                                            Opcode::IsIdentical | Opcode::IsNotIdentical
                                        ) && next.ext == crate::opcode::FUSE_NEXT_BRANCH
                                            && ((next.op1 == op.result
                                                && matches!(
                                                    next.op2,
                                                    Operand::Const(_) | Operand::Cv(_)
                                                ))
                                                || (next.op2 == op.result
                                                    && matches!(
                                                        next.op1,
                                                        Operand::Const(_) | Operand::Cv(_)
                                                    )))
                                        {
                                            let other = if next.op1 == op.result {
                                                next.op2
                                            } else {
                                                next.op1
                                            };
                                            let other_ref = match other {
                                                Operand::Const(ci) => Some(&literals[ci as usize]),
                                                Operand::Cv(ci) => match &slots[ci as usize] {
                                                    Zval::Undef | Zval::Ref(_) => None,
                                                    v => Some(v),
                                                },
                                                _ => None,
                                            };
                                            if let Some(b) = other_ref
                                                && let Some(same) =
                                                    super::objects::strict_property_identity(
                                                        o, slot, b,
                                                    )
                                            {
                                                let res =
                                                    same == (next.code == Opcode::IsIdentical);
                                                let branch = &ops[ip + 2];
                                                let taken = res == (branch.code == Opcode::JmpNz);
                                                if !taken {
                                                    ip += 3;
                                                    continue;
                                                }
                                                let target = branch.jmp as usize;
                                                if target > ip + 2 {
                                                    ip = target;
                                                    continue;
                                                }
                                            }
                                        }
                                    }
                                    if slot_is_safe_overwrite(&slots[dst as usize]) {
                                        let value = match slot {
                                            Some(i) => super::objects::defined_property(o, i),
                                            None => super::objects::read_dynamic_property(
                                                o, op, literals,
                                            ),
                                        };
                                        if let Some(val) = value
                                            && !val.is_ref()
                                        {
                                            ip = store_temporary(slots, ops, ip, dst, val);
                                            continue;
                                        }
                                    }
                                }
                            }
                            Opcode::InitArray if op.op1.is_unused() => {
                                if let Operand::Tmp(dst) = op.result
                                    && slot_is_safe_overwrite(&slots[dst as usize])
                                {
                                    write_slot_fast(
                                        &mut slots[dst as usize],
                                        Zval::arr(crate::array::ZArray::new()),
                                    );
                                    ip += 1;
                                    continue;
                                }
                            }
                            Opcode::InitArray | Opcode::AddArrayElement
                                if op.ext & 1 == 0 && try_array_element(slots, literals, op) =>
                            {
                                if state.safepoint.get() != 0
                                    || crate::builtins::pcntl::interrupt_requested()
                                {
                                    frame.ip = ip as u32 + 1;
                                    self.service_opcode_events(depth, &oa, ip, &mut None);
                                    return;
                                }
                                ip += 1;
                                continue;
                            }
                            Opcode::FetchClassConstant if op.jmp != 0 => {
                                if let Operand::Tmp(dst) = op.result
                                    && slot_is_safe_overwrite(&slots[dst as usize])
                                    && let Some(value) = Self::cached_class_constant(
                                        &oa,
                                        property_scope,
                                        called_scope,
                                        op,
                                    )
                                {
                                    write_slot_fast(&mut slots[dst as usize], value);
                                    ip += 1;
                                    continue;
                                }
                            }
                            Opcode::FetchThis
                                if let Some(object) = frame.this.as_ref()
                                    && let Operand::Tmp(dst) = op.result
                                    && slot_is_safe_overwrite(&slots[dst as usize]) =>
                            {
                                write_slot_fast(
                                    &mut slots[dst as usize],
                                    Zval::Obj(object.clone()),
                                );
                                ip += 1;
                                continue;
                            }
                            // Keep resolved namespace queries inside the pure loop.
                            // A rejected guard leaves INIT, sends and the result
                            // untouched for the normal call path.
                            Opcode::InitNsFcallByName
                                if matches!(op.jmp, 2 | 3)
                                    && timeout_countdown > op.jmp
                                    && state.sandbox.is_none()
                                    && !state.exc_handler_call
                                    && !state.error_handler_call
                                    && depth < super::calls::MAX_FRAMES
                                    && can_batch_event_check!()
                                    && !crate::builtins::pcntl::interrupt_requested()
                                    && (!state.timer.armed() || !state.timer.expired())
                                    && (state.stack_limit == 0
                                        || super::stack_position() > state.stack_limit)
                                    && let Operand::Tmp(dst) = ops[ip + op.jmp as usize].result
                                    && ops[ip + op.jmp as usize].ext
                                        & crate::compile::stmt::RESULT_UNUSED
                                        == 0
                                    && slot_is_safe_overwrite(&slots[dst as usize])
                                    && let Some(func) = oa.cached_function(ip)
                                    && !state
                                        .extensions
                                        .is_custom_function(func.name.as_bytes())
                                    && let Some(value) = super::calls_fast::resolved_query(
                                        &func,
                                        &ops[ip + 1..ip + op.jmp as usize],
                                        slots,
                                        literals,
                                    ) =>
                            {
                                write_slot_fast(&mut slots[dst as usize], value);
                                timeout_countdown -= op.jmp;
                                ip += op.jmp as usize + 1;
                                continue;
                            }
                            Opcode::InitFcallByName
                            | Opcode::InitNsFcallByName
                            | Opcode::InitDynamicCall
                                if op.jmp == 0
                                    && state.exception.is_none()
                                    && state.safepoint.get() == 0
                                    && !crate::builtins::pcntl::interrupt_requested() =>
                            {
                                let dynamic = op.code == Opcode::InitDynamicCall;
                                let func = match (dynamic, op.op2) {
                                    (false, Operand::Const(_)) => oa.cached_function(ip),
                                    (true, Operand::Cv(i)) => match &slots[i as usize] {
                                        Zval::Str(name) => oa.cached_dynamic_function(ip, name),
                                        _ => None,
                                    },
                                    _ => None,
                                };
                                if let Some(func) = func {
                                    if !dynamic && op.ext != 0 && func.fast_builtin().is_some() {
                                        break;
                                    }
                                    let grow = frame.calls.len() == frame.calls.capacity();
                                    if grow {
                                        if timeout_countdown <= 1 || state.delayed_oom.is_some() {
                                            break;
                                        }
                                        frame.ip = ip as u32 + 1;
                                        timeout_countdown -= 1;
                                    }
                                    let mut call = super::Call::new(func);
                                    call.dynamic = dynamic;
                                    frame.calls.push(call);
                                    // The first pending call can allocate a buffer.
                                    // Resume after INIT even if an interrupt fired.
                                    if grow
                                        && (state.safepoint.get() != 0
                                            || crate::builtins::pcntl::interrupt_requested())
                                    {
                                        self.service_opcode_events(depth, &oa, ip, &mut None);
                                        return;
                                    }
                                    ip += 1;
                                    continue;
                                }
                            }
                            Opcode::UnsetCv
                                if frame.flags & fflags::SHARED_SYMBOLS == 0
                                    && let Operand::Cv(i) = op.op1
                                    && can_release_slot(&slots[i as usize])
                                    && can_batch_event_check!() =>
                            {
                                // A shared array or rooted object retains a live owner.
                                write_slot_fast(&mut slots[i as usize], Zval::Undef);
                                timeout_countdown -= 1;
                                ip += 1;
                                continue;
                            }
                            Opcode::UnsetCv
                                if frame.flags & fflags::SHARED_SYMBOLS == 0
                                    && let Operand::Cv(i) = op.op1
                                    && matches!(
                                        &slots[i as usize],
                                        Zval::Obj(o)
                                            if o.ce.magic.dtor.is_none()
                                                && o.flags() & crate::object::oflags::NATIVE_DTOR == 0
                                    )
                                    && can_batch_event_check!() =>
                            {
                                // Plain object unset (may register a GC possible root or free inline).
                                write_slot_fast(&mut slots[i as usize], Zval::Undef);
                                timeout_countdown -= 1;
                                ip += 1;
                                if state.safepoint.get() != 0 {
                                    frame.ip = ip as u32;
                                    self.service_opcode_events(depth, &oa, ip - 1, &mut None);
                                    return;
                                }
                                continue;
                            }
                            Opcode::New
                                if matches!(op.op1, Operand::Const(_))
                                    && let Operand::Tmp(dst) = op.result
                                    && slot_is_safe_overwrite(&slots[dst as usize])
                                    && let Some(ce) = oa.cached_class(ip)
                                    && ce.plain_instantiation
                                    && ce.defaults_ready.get()
                                    && ce.statics_ready.get()
                                    && ce.magic.ctor.is_none()
                                    && ops
                                        .get(ip + 1)
                                        .is_some_and(|n| n.code == Opcode::DoFcall)
                                    && can_batch_event_check!() =>
                            {
                                let _infallible = crate::mem::infallible();
                                let obj = crate::object::ZObj::from_defaults_owned(ce);
                                timeout_countdown -= 1;
                                if state.safepoint.get() & crate::safepoint::OVERFLOW != 0 {
                                    write_slot_fast(&mut slots[dst as usize], Zval::Obj(obj));
                                    frame.ip = op.jmp;
                                    self.service_opcode_events(depth, &oa, ip, &mut None);
                                    return;
                                }
                                let next_ip = op.jmp as usize;
                                // Fuse `New + DoFcall(skip) + Assign($cv = tmp)` directly into `$cv`!
                                if let Some(assign) = ops.get(next_ip)
                                    && assign.code == Opcode::Assign
                                    && assign.op2 == Operand::Tmp(dst)
                                    && assign.result.is_unused()
                                    && let Operand::Cv(cv) = assign.op1
                                    && matches!(
                                        &slots[cv as usize],
                                        Zval::Undef
                                            | Zval::Null
                                            | Zval::Bool(_)
                                            | Zval::Long(_)
                                            | Zval::Double(_)
                                    )
                                {
                                    write_slot_fast(&mut slots[cv as usize], Zval::Obj(obj));
                                    ip = next_ip + 1;
                                } else {
                                    write_slot_fast(&mut slots[dst as usize], Zval::Obj(obj));
                                    ip = next_ip;
                                }
                                continue;
                            }
                            Opcode::Free => {
                                if let Operand::Tmp(t) = op.op1
                                    && can_release_slot(&slots[t as usize])
                                {
                                    if !slot_is_safe_overwrite(&slots[t as usize]) {
                                        if !can_batch_event_check!() {
                                            break;
                                        }
                                        timeout_countdown -= 1;
                                    }
                                    write_slot_fast(&mut slots[t as usize], Zval::Undef);
                                    ip += 1;
                                    continue;
                                }
                            }
                            Opcode::QmAssign => {
                                if let Operand::Tmp(dst) = op.result
                                    && slot_is_safe_overwrite(&slots[dst as usize])
                                {
                                    let val = match op.op1 {
                                        Operand::Const(i) => Some(literals[i as usize].clone()),
                                        Operand::Cv(i) => match &slots[i as usize] {
                                            Zval::Undef | Zval::Ref(_) => None,
                                            v => Some(v.clone()),
                                        },
                                        Operand::Tmp(i) => match &slots[i as usize] {
                                            Zval::Undef | Zval::Ref(_) => None,
                                            _ => Some(std::mem::replace(
                                                &mut slots[i as usize],
                                                Zval::Undef,
                                            )),
                                        },
                                        _ => None,
                                    };
                                    if let Some(v) = val {
                                        write_slot_fast(&mut slots[dst as usize], v);
                                        ip += 1;
                                        continue;
                                    }
                                }
                            }
                            Opcode::Coalesce if op.jmp as usize > ip => {
                                if let Operand::Tmp(dst) = op.result
                                    && slot_is_safe_overwrite(&slots[dst as usize])
                                {
                                    let hit = match op.op1 {
                                        Operand::Cv(i) => match &slots[i as usize] {
                                            Zval::Undef | Zval::Null => Some(None),
                                            Zval::Ref(_) => None,
                                            v => Some(Some(v.clone())),
                                        },
                                        Operand::Tmp(i) => match &slots[i as usize] {
                                            Zval::Undef | Zval::Null => {
                                                write_slot_fast(
                                                    &mut slots[i as usize],
                                                    Zval::Undef,
                                                );
                                                Some(None)
                                            }
                                            Zval::Ref(_) => None,
                                            _ => Some(Some(std::mem::replace(
                                                &mut slots[i as usize],
                                                Zval::Undef,
                                            ))),
                                        },
                                        _ => None,
                                    };
                                    match hit {
                                        Some(Some(v)) => {
                                            write_slot_fast(&mut slots[dst as usize], v);
                                            ip = op.jmp as usize;
                                            continue;
                                        }
                                        Some(None) => {
                                            ip += 1;
                                            continue;
                                        }
                                        None => {}
                                    }
                                }
                            }
                            Opcode::IssetIsEmptyCv
                                if op.ext == 0
                                    || op.ext == 1
                                    || op.ext == crate::opcode::FUSE_NEXT_BRANCH =>
                            {
                                if let (Operand::Cv(src), Operand::Tmp(dst)) = (op.op1, op.result)
                                    && (op.ext == crate::opcode::FUSE_NEXT_BRANCH
                                        || slot_is_safe_overwrite(&slots[dst as usize]))
                                {
                                    let empty = op.ext == 1;
                                    let slot = &slots[src as usize];
                                    let res = if empty {
                                        super::ops::pure_truthy(slot).map(|b| !b)
                                    } else {
                                        match slot {
                                            Zval::Undef | Zval::Null => Some(false),
                                            Zval::Ref(_) => None,
                                            _ => Some(true),
                                        }
                                    };
                                    if let Some(b) = res {
                                        if op.ext == crate::opcode::FUSE_NEXT_BRANCH {
                                            let branch = &ops[ip + 1];
                                            let taken = b == (branch.code == Opcode::JmpNz);
                                            if !taken {
                                                ip += 2;
                                                continue;
                                            }
                                            let target = branch.jmp as usize;
                                            if target > ip + 1 {
                                                ip = target;
                                                continue;
                                            }
                                        } else {
                                            write_slot_fast(
                                                &mut slots[dst as usize],
                                                Zval::Bool(b),
                                            );
                                            ip += 1;
                                            continue;
                                        }
                                    }
                                }
                            }
                            Opcode::Assign => {
                                if let Operand::Cv(dst) = op.op1
                                    && can_release_slot(&slots[dst as usize])
                                {
                                    let res_safe = match op.result {
                                        Operand::Unused => true,
                                        Operand::Tmp(r) => {
                                            slot_is_safe_overwrite(&slots[r as usize])
                                        }
                                        _ => false,
                                    };
                                    if res_safe {
                                        let val = match op.op2 {
                                            Operand::Const(i) => Some(literals[i as usize].clone()),
                                            Operand::Cv(i) => match &slots[i as usize] {
                                                Zval::Undef | Zval::Ref(_) => None,
                                                v => Some(v.clone()),
                                            },
                                            Operand::Tmp(i) => match &slots[i as usize] {
                                                Zval::Undef | Zval::Ref(_) => None,
                                                _ => Some(std::mem::replace(
                                                    &mut slots[i as usize],
                                                    Zval::Undef,
                                                )),
                                            },
                                            _ => None,
                                        };
                                        if let Some(v) = val {
                                            if let Operand::Tmp(r) = op.result {
                                                write_slot_fast(&mut slots[r as usize], v.clone());
                                            }
                                            write_slot_fast(&mut slots[dst as usize], v);
                                            ip += 1;
                                            continue;
                                        }
                                    }
                                }
                            }
                            Opcode::Jmp => {
                                let target = op.jmp as usize;
                                if target <= ip {
                                    if !can_batch_event_check!() {
                                        break;
                                    }
                                    timeout_countdown -= 1;
                                    #[cfg(all(
                                        not(target_os = "wasi"),
                                        any(target_arch = "aarch64", target_arch = "x86_64")
                                    ))]
                                    if !PARKED
                                        && oa.jit().should_osr_at_backedge(target, allow_method_osr)
                                    {
                                        ip = target;
                                        osr_jump = true;
                                        break;
                                    }
                                }
                                ip = target;
                                continue;
                            }
                            Opcode::JmpZ | Opcode::JmpNz
                                if let Some(test) = plain_truth(slots, literals, op.op1) =>
                            {
                                let target = if test == (op.code == Opcode::JmpNz) {
                                    op.jmp as usize
                                } else {
                                    ip + 1
                                };
                                if target <= ip {
                                    if !can_batch_event_check!() {
                                        break;
                                    }
                                    timeout_countdown -= 1;
                                }
                                if let Operand::Tmp(i) = op.op1
                                    && matches!(slots[i as usize], Zval::Str(_))
                                {
                                    slots[i as usize] = Zval::Undef;
                                }
                                if target <= ip {
                                    #[cfg(all(
                                        not(target_os = "wasi"),
                                        any(target_arch = "aarch64", target_arch = "x86_64")
                                    ))]
                                    if !PARKED
                                        && oa.jit().should_osr_at_backedge(target, allow_method_osr)
                                    {
                                        ip = target;
                                        osr_jump = true;
                                        break;
                                    }
                                }
                                ip = target;
                                continue;
                            }
                            Opcode::IsIdentical | Opcode::IsNotIdentical => {
                                if let Operand::Tmp(dst) = op.result
                                    && (op.ext == crate::opcode::FUSE_NEXT_BRANCH
                                        || slot_is_safe_overwrite(&slots[dst as usize]))
                                    && let (Some(a), Some(b)) = (
                                        predicate_input(slots, literals, op.op1),
                                        predicate_input(slots, literals, op.op2),
                                    )
                                {
                                    let same = match (a, b) {
                                        (Zval::Null, Zval::Null) => Some(true),
                                        (Zval::Bool(x), Zval::Bool(y)) => Some(x == y),
                                        (Zval::Long(x), Zval::Long(y)) => Some(x == y),
                                        (Zval::Double(x), Zval::Double(y)) => Some(x == y),
                                        (Zval::Str(x), Zval::Str(y)) => Some(x == y),
                                        (Zval::Obj(x), Zval::Obj(y)) => {
                                            Some(crate::object::ZObj::ptr_eq(x, y))
                                        }
                                        (Zval::Resource(x), Zval::Resource(y)) => {
                                            Some(Rc::ptr_eq(x, y))
                                        }
                                        (Zval::Arr(x), Zval::Arr(y)) => {
                                            ArrayHandle::ptr_eq(x, y).then_some(true)
                                        }
                                        (Zval::Undef | Zval::Ref(_), _)
                                        | (_, Zval::Undef | Zval::Ref(_)) => None,
                                        _ => Some(false),
                                    };
                                    if let Some(same) = same {
                                        let res = same == (op.code == Opcode::IsIdentical);
                                        if let Operand::Tmp(i) = op.op1
                                            && i != dst
                                        {
                                            write_slot_fast(&mut slots[i as usize], Zval::Undef);
                                        }
                                        if let Operand::Tmp(i) = op.op2
                                            && i != dst
                                        {
                                            write_slot_fast(&mut slots[i as usize], Zval::Undef);
                                        }
                                        if op.ext == crate::opcode::FUSE_NEXT_BRANCH {
                                            let branch = &ops[ip + 1];
                                            let taken = res == (branch.code == Opcode::JmpNz);
                                            if !taken {
                                                ip += 2;
                                                continue;
                                            }
                                            let target = branch.jmp as usize;
                                            if target > ip + 1 {
                                                ip = target;
                                                continue;
                                            }
                                            write_slot_fast(
                                                &mut slots[dst as usize],
                                                Zval::Bool(res),
                                            );
                                            ip += 1;
                                            continue;
                                        }
                                        ip = store_predicate(slots, ops, ip, dst, res);
                                        continue;
                                    }
                                }
                            }
                            Opcode::BindStatic
                                if op.ext
                                    & (crate::compile::stmt::STATIC_INIT_OR_JMP
                                        | crate::compile::stmt::STATIC_ASSIGN_INIT
                                        | crate::compile::stmt::STATIC_BIND_REF)
                                    == 0
                                    && let Operand::Cv(cv) = op.op1
                                    && slot_is_safe_overwrite(&slots[cv as usize])
                                    && let Some(c) = frame.closure.as_ref()
                                    && let crate::object::Extra::Closure(d) =
                                        &*c.extra.borrow()
                                    && let Some(v) = d
                                        .statics
                                        .borrow()
                                        .get(
                                            (op.ext & crate::compile::stmt::STATIC_IDX_MASK)
                                                as usize,
                                        )
                                        .filter(|v| !v.is_undef())
                                        .cloned() =>
                            {
                                write_slot_fast(&mut slots[cv as usize], v);
                                ip += 1;
                                continue;
                            }
                            Opcode::ArrayKeyExists
                                if let Operand::Tmp(dst) = op.result
                                    && (slot_is_safe_overwrite(&slots[dst as usize])
                                        || op.op1 == op.result
                                        || op.op2 == op.result)
                                    && can_batch_event_check!()
                                    && !crate::builtins::pcntl::interrupt_requested()
                                    && let Some(found) = borrowed_key_test(slots, literals, op) =>
                            {
                                #[cfg(feature = "vm-profile")]
                                crate::vm_profile::count(|c| &c.borrowed_key_tests);
                                timeout_countdown -= 1;
                                // Free temporary operands in PHP order (op2 before op1).
                                if let Operand::Tmp(i) = op.op2
                                    && i != dst
                                {
                                    write_slot_fast(&mut slots[i as usize], Zval::Undef);
                                }
                                if let Operand::Tmp(i) = op.op1
                                    && i != dst
                                {
                                    write_slot_fast(&mut slots[i as usize], Zval::Undef);
                                }
                                ip = store_predicate(slots, ops, ip, dst, found);
                                continue;
                            }
                            Opcode::TypeCheck => {
                                if let Operand::Tmp(dst) = op.result {
                                    let fuse_branch = ops.get(ip + 1).is_some_and(|b| {
                                        matches!(b.code, Opcode::JmpZ | Opcode::JmpNz)
                                            && b.op1 == op.result
                                    });
                                    if (fuse_branch || slot_is_safe_overwrite(&slots[dst as usize]))
                                        && let Some(v) = predicate_input(slots, literals, op.op1)
                                    {
                                        let ok = type_check(v, op.ext);
                                        if let Operand::Tmp(i) = op.op1
                                            && i != dst
                                        {
                                            write_slot_fast(&mut slots[i as usize], Zval::Undef);
                                        }
                                        if fuse_branch {
                                            let branch = &ops[ip + 1];
                                            let taken = ok == (branch.code == Opcode::JmpNz);
                                            if !taken {
                                                ip += 2;
                                                continue;
                                            }
                                            let target = branch.jmp as usize;
                                            if target > ip + 1 {
                                                ip = target;
                                                continue;
                                            }
                                        }
                                        if slot_is_safe_overwrite(&slots[dst as usize]) {
                                            ip = store_predicate(slots, ops, ip, dst, ok);
                                            continue;
                                        }
                                    }
                                }
                            }
                            Opcode::Bool | Opcode::BoolNot | Opcode::JmpZEx | Opcode::JmpNzEx
                                if let Some(test) = plain_truth(slots, literals, op.op1)
                                    && let Some(next) = store_truth(slots, ops, ip, test) =>
                            {
                                ip = next;
                                continue;
                            }
                            Opcode::VerifyReturnType => {
                                if let Operand::Tmp(dst) = op.result
                                    && slot_is_safe_overwrite(&slots[dst as usize])
                                {
                                    let val_ref = match op.op1 {
                                        Operand::Cv(i) | Operand::Tmp(i) => {
                                            match &slots[i as usize] {
                                                Zval::Undef | Zval::Ref(_) => None,
                                                v => Some(v),
                                            }
                                        }
                                        Operand::Const(i) => Some(&literals[i as usize]),
                                        _ => None,
                                    };
                                    if let Some(vref) = val_ref {
                                        let ok = match frame.func.ret_type.as_ref() {
                                            None => true,
                                            Some(t) => super::calls::accepts_plain_value_cached(
                                                t,
                                                vref,
                                                Some(&oa.ret_ce_cache),
                                            ),
                                        };
                                        if ok {
                                            // A plain return can consume the checked
                                            // source itself. Keep the temporary when
                                            // cleanup or a finally block intervenes.
                                            if let Some(ret) = ops.get(ip + 1)
                                                && ret.code == Opcode::Return
                                                && ret.op1 == op.result
                                                && slots[dst as usize].is_undef()
                                                && can_return_inline(
                                                    fi,
                                                    base,
                                                    frame.flags,
                                                    state.safepoint.get(),
                                                )
                                            {
                                                verified_source = Some(op.op1);
                                                ip += 1;
                                                break 'pure;
                                            }
                                            let v = match op.op1 {
                                                Operand::Cv(i) => slots[i as usize].clone(),
                                                Operand::Tmp(i) => std::mem::replace(
                                                    &mut slots[i as usize],
                                                    Zval::Undef,
                                                ),
                                                Operand::Const(i) => literals[i as usize].clone(),
                                                _ => unreachable!(),
                                            };
                                            write_slot_fast(&mut slots[dst as usize], v);
                                            ip += 1;
                                            continue;
                                        }
                                    }
                                }
                            }
                            Opcode::FetchListR
                                if op.ext == 0
                                    && let Operand::Tmp(dst) = op.result
                                    && let Operand::Const(key) = op.op2
                                    && slot_is_safe_overwrite(&slots[dst as usize]) =>
                            {
                                // Each destructuring read retains the source for later keys.
                                let source = match op.op1 {
                                    Operand::Tmp(i) | Operand::Cv(i) => &slots[i as usize],
                                    Operand::Const(i) => &literals[i as usize],
                                    _ => break,
                                };
                                if let Zval::Arr(array) = source
                                    && let Some(Some(value)) =
                                        query_plain_dimension_get(array, &literals[key as usize])
                                {
                                    ip = store_temporary(slots, ops, ip, dst, value);
                                    continue;
                                }
                            }
                            Opcode::FetchDimIs
                                if op.ext == 0
                                    && let (
                                        Operand::Cv(arr_cv),
                                        Operand::Cv(key_cv),
                                        Operand::Tmp(t0),
                                    ) = (op.op1, op.op2, op.result)
                                    && arr_cv != key_cv
                                    && timeout_countdown > 5
                                    && ip + 5 < ops.len()
                                    && ops[ip + 1].code == Opcode::Coalesce
                                    && ops[ip + 1].op1 == Operand::Tmp(t0)
                                    && ops[ip + 1].jmp as usize == ip + 3
                                    && let Operand::Tmp(t1) = ops[ip + 1].result
                                    && ops[ip + 2].code == Opcode::QmAssign
                                    && ops[ip + 2].result == Operand::Tmp(t1)
                                    && let Operand::Const(def_ci) = ops[ip + 2].op1
                                    && let Zval::Long(default_val) = literals[def_ci as usize]
                                    && ops[ip + 3].code == Opcode::Add
                                    && let Operand::Tmp(t2) = ops[ip + 3].result
                                    && ops[ip + 4].code == Opcode::AssignDim
                                    && ops[ip + 4].op1 == Operand::Cv(arr_cv)
                                    && ops[ip + 4].op2 == Operand::Cv(key_cv)
                                    && ops[ip + 4].result.is_unused()
                                    && ops[ip + 5].code == Opcode::OpData
                                    && ops[ip + 5].op1 == Operand::Tmp(t2)
                                    && can_batch_event_check!()
                                    && let Some(delta_val) =
                                        match (ops[ip + 3].op1, ops[ip + 3].op2) {
                                            (Operand::Tmp(a), Operand::Const(ci)) if a == t1 => {
                                                match literals[ci as usize] {
                                                    Zval::Long(d) => Some(d),
                                                    _ => None,
                                                }
                                            }
                                            (Operand::Const(ci), Operand::Tmp(a)) if a == t1 => {
                                                match literals[ci as usize] {
                                                    Zval::Long(d) => Some(d),
                                                    _ => None,
                                                }
                                            }
                                            _ => None,
                                        }
                                    && matches!(
                                        &slots[key_cv as usize],
                                        Zval::Str(k)
                                            if crate::array::numeric_key(k.as_bytes()).is_none()
                                    )
                                    && matches!(&slots[arr_cv as usize], Zval::Arr(a) if ArrayHandle::strong_count(a) == 1) =>
                            {
                                let (arr_slot, key_slot) = if (arr_cv as usize) < (key_cv as usize)
                                {
                                    let (lo, hi) = slots.split_at_mut(key_cv as usize);
                                    (&mut lo[arr_cv as usize], &hi[0])
                                } else {
                                    let (lo, hi) = slots.split_at_mut(arr_cv as usize);
                                    (&mut hi[0], &lo[key_cv as usize])
                                };
                                let Zval::Str(key_str) = key_slot else {
                                    unreachable!()
                                };
                                let Zval::Arr(owner) = arr_slot else {
                                    unreachable!()
                                };
                                let updated = ArrayHandle::get_mut(owner).is_some_and(|arr| {
                                    arr.update_or_insert_str_int(key_str, default_val, delta_val)
                                });
                                if updated {
                                    timeout_countdown -= 5;
                                    if state.safepoint.get() & crate::safepoint::OVERFLOW != 0 {
                                        frame.ip = (ip + 6) as u32;
                                        self.service_opcode_events(depth, &oa, ip + 4, &mut None);
                                        return;
                                    }
                                    ip += 6;
                                    continue;
                                }
                            }
                            Opcode::FetchDimR | Opcode::FetchDimIs | Opcode::IssetIsEmptyDimObj
                                if op.ext == 0
                                    || op.ext == 1
                                    || (op.code == Opcode::IssetIsEmptyDimObj
                                        && op.ext == crate::opcode::FUSE_NEXT_BRANCH) =>
                            {
                                let fuse_branch = op.code == Opcode::IssetIsEmptyDimObj
                                    && op.ext == crate::opcode::FUSE_NEXT_BRANCH;
                                if let Operand::Tmp(dst) = op.result
                                    && (fuse_branch || slot_is_safe_overwrite(&slots[dst as usize]))
                                    && let Some(val) = read_dimension_slots(slots, literals, op)
                                {
                                    if fuse_branch && let Zval::Bool(b) = val {
                                        let branch = &ops[ip + 1];
                                        if b != (branch.code == Opcode::JmpNz) {
                                            ip += 2;
                                            continue;
                                        }
                                        let target = branch.jmp as usize;
                                        if target > ip + 1 {
                                            ip = target;
                                            continue;
                                        }
                                    }
                                    if !fuse_branch {
                                        ip = store_dimension(slots, ops, ip, dst, val);
                                    } else {
                                        write_slot_fast(&mut slots[dst as usize], val);
                                        ip += 1;
                                    }
                                    continue;
                                }
                            }
                            Opcode::Cast => {
                                use crate::compile::expr::{
                                    CAST_ARRAY, CAST_BOOL, CAST_LONG, CAST_STRING,
                                };
                                let src_plain = match op.op1 {
                                    Operand::Const(i) => Some(&literals[i as usize]),
                                    Operand::Cv(i) => match &slots[i as usize] {
                                        Zval::Undef | Zval::Ref(_) => None,
                                        v => Some(v),
                                    },
                                    Operand::Tmp(i) => match &slots[i as usize] {
                                        Zval::Undef | Zval::Ref(_) => None,
                                        v => Some(v),
                                    },
                                    _ => None,
                                };
                                if let Some(v) = src_plain
                                    // PHP 8.5 reports conversions of NAN, including casts to array.
                                    && !matches!(v, Zval::Double(d) if d.is_nan())
                                    && let Operand::Tmp(dst) | Operand::Cv(dst) = op.result
                                    && slot_is_safe_overwrite(&slots[dst as usize])
                                {
                                    let res = match op.ext {
                                        CAST_STRING => match v {
                                            Zval::Str(s) => Some(Zval::Str(s.clone())),
                                            Zval::Null => Some(Zval::Str(ZStr::empty())),
                                            Zval::Bool(true) => Some(Zval::Str(ZStr::from("1"))),
                                            Zval::Bool(false) => Some(Zval::Str(ZStr::empty())),
                                            Zval::Long(n) => {
                                                Some(Zval::Str(ZStr::from_integer(*n)))
                                            }
                                            _ => None,
                                        },
                                        CAST_LONG => match v {
                                            Zval::Long(n) => Some(Zval::Long(*n)),
                                            Zval::Bool(b) => Some(Zval::Long(*b as i64)),
                                            Zval::Null => Some(Zval::Long(0)),
                                            _ => None,
                                        },
                                        CAST_BOOL => match v {
                                            Zval::Bool(b) => Some(Zval::Bool(*b)),
                                            Zval::Null => Some(Zval::Bool(false)),
                                            Zval::Long(n) => Some(Zval::Bool(*n != 0)),
                                            Zval::Double(d) => Some(Zval::Bool(*d != 0.0)),
                                            Zval::Str(s) => {
                                                let b = s.as_bytes();
                                                Some(Zval::Bool(!b.is_empty() && b != b"0"))
                                            }
                                            Zval::Arr(a) => Some(Zval::Bool(!a.is_empty())),
                                            Zval::Obj(o) if !o.ce().has_internal_handlers => {
                                                Some(Zval::Bool(true))
                                            }
                                            _ => None,
                                        },
                                        CAST_ARRAY => match v {
                                            Zval::Arr(a) => Some(Zval::Arr(a.clone())),
                                            Zval::Null => Some(Zval::new_arr()),
                                            Zval::Bool(_)
                                            | Zval::Long(_)
                                            | Zval::Double(_)
                                            | Zval::Str(_) => {
                                                let mut a = crate::array::ZArray::new();
                                                a.push(v.clone());
                                                Some(Zval::arr(a))
                                            }
                                            _ => None,
                                        },
                                        _ => None,
                                    };
                                    if let Some(r) = res {
                                        if let Operand::Tmp(ti) = op.op1
                                            && slot_is_safe_overwrite(&slots[ti as usize])
                                        {
                                            write_slot_fast(&mut slots[ti as usize], Zval::Undef);
                                        } else if let Operand::Tmp(ti) = op.op1 {
                                            // Non-scalar temp: only consume if it cannot trigger dtors.
                                            if matches!(
                                                slots[ti as usize],
                                                Zval::Obj(_) | Zval::Arr(_)
                                            ) {
                                                break;
                                            }
                                            slots[ti as usize] = Zval::Undef;
                                        }
                                        write_slot_fast(&mut slots[dst as usize], r);
                                        ip += 1;
                                        continue;
                                    }
                                }
                            }
                            Opcode::RopeInit | Opcode::RopeAdd if try_rope(slots, literals, op) => {
                                if state.safepoint.get() & crate::safepoint::OVERFLOW != 0 {
                                    frame.ip = ip as u32 + 1;
                                    self.service_opcode_events(depth, &oa, ip, &mut None);
                                    return;
                                }
                                ip += 1;
                                continue;
                            }
                            Opcode::Concat => {
                                // Fast zero-allocation in-place overwrite when `Const(Str) . Long`
                                // immediately assigns into a uniquely owned `ZStr` local (e.g.
                                // `$s = "x" . $i` or `$k = "key_" . ($i & 4095)`).
                                if let (Operand::Const(ci), Operand::Tmp(tmp_dst)) =
                                    (op.op1, op.result)
                                    && let Zval::Str(prefix) = &literals[ci as usize]
                                    && let Some(next_op) = ops.get(ip + 1)
                                    && next_op.code == Opcode::Assign
                                    && next_op.op2 == Operand::Tmp(tmp_dst)
                                    && next_op.result.is_unused()
                                    && let Operand::Cv(dst_cv) = next_op.op1
                                    && op.op2 != Operand::Cv(dst_cv)
                                    && slot_is_safe_overwrite(&slots[tmp_dst as usize])
                                    && let Some(rhs_int) = match op.op2 {
                                        Operand::Cv(i) | Operand::Tmp(i) => {
                                            match slots[i as usize] {
                                                Zval::Long(n) => Some(n),
                                                _ => None,
                                            }
                                        }
                                        Operand::Const(i) => match literals[i as usize] {
                                            Zval::Long(n) => Some(n),
                                            _ => None,
                                        },
                                        _ => None,
                                    }
                                    && let Zval::Str(dst_str) = &mut slots[dst_cv as usize]
                                {
                                    let mut ibuf = itoa::Buffer::new();
                                    let digits = ibuf.format(rhs_int).as_bytes();
                                    if dst_str.try_overwrite_concat_bytes(
                                        prefix.as_bytes(),
                                        digits,
                                        prefix.is_valid_utf8(),
                                    ) {
                                        if let Operand::Tmp(i) = op.op2 {
                                            write_slot_fast(&mut slots[i as usize], Zval::Undef);
                                        }
                                        ip += 2;
                                        continue;
                                    }
                                }
                                if let Operand::Tmp(dst) = op.result
                                    && slot_is_safe_overwrite(&slots[dst as usize])
                                {
                                    let _infallible = crate::mem::infallible();
                                    if let Some(result) = concat_operands(slots, literals, op) {
                                        if let Operand::Tmp(i) = op.op2 {
                                            write_slot_fast(&mut slots[i as usize], Zval::Undef);
                                        }
                                        // Preserve the allocating opcode's location. The
                                        // ordinary loop reports the queued OOM at the next
                                        // call or taken jump, including forward jumps.
                                        if state.safepoint.get() & crate::safepoint::OVERFLOW != 0 {
                                            write_slot_fast(
                                                &mut slots[dst as usize],
                                                Zval::Str(result),
                                            );
                                            frame.ip = ip as u32 + 1;
                                            self.service_opcode_events(depth, &oa, ip, &mut None);
                                            return;
                                        }
                                        ip =
                                            store_temporary(slots, ops, ip, dst, Zval::Str(result));
                                        continue;
                                    }
                                }
                            }
                            Opcode::InstanceOf
                                if matches!(op.op2, Operand::Const(_))
                                    && let Operand::Tmp(dst) = op.result
                                    && slot_is_safe_overwrite(&slots[dst as usize]) =>
                            {
                                let obj_check: Option<Option<bool>> = match op.op1 {
                                    Operand::Cv(i) => match &slots[i as usize] {
                                        Zval::Undef | Zval::Ref(_) => None,
                                        Zval::Obj(o) => oa
                                            .cached_class(ip)
                                            .map(|ce| Some(o.ce().instance_of(&ce))),
                                        _ => Some(Some(false)),
                                    },
                                    Operand::Tmp(i) => match &slots[i as usize] {
                                        Zval::Undef | Zval::Ref(_) => None,
                                        Zval::Obj(o)
                                            if o.ce().magic.dtor.is_none()
                                                && o.flags()
                                                    & crate::object::oflags::NATIVE_DTOR
                                                    == 0 =>
                                        {
                                            oa.cached_class(ip)
                                                .map(|ce| Some(o.ce().instance_of(&ce)))
                                        }
                                        Zval::Null
                                        | Zval::Bool(_)
                                        | Zval::Long(_)
                                        | Zval::Double(_)
                                        | Zval::Str(_) => Some(Some(false)),
                                        _ => None,
                                    },
                                    _ => None,
                                };
                                if let Some(Some(b)) = obj_check {
                                    if let Operand::Tmp(ti) = op.op1 {
                                        slots[ti as usize] = Zval::Undef;
                                    }
                                    if op.ext & crate::opcode::FUSE_NEXT_BRANCH != 0
                                        && timeout_countdown > 1
                                    {
                                        let branch = &ops[ip + 1];
                                        timeout_countdown -= 1;
                                        let take = if branch.code == Opcode::JmpZ { !b } else { b };
                                        ip = if take { branch.jmp as usize } else { ip + 2 };
                                        continue;
                                    }
                                    write_slot_fast(&mut slots[dst as usize], Zval::Bool(b));
                                    ip += 1;
                                    continue;
                                }
                            }
                            _ => break,
                        }
                        break;
                    }
                }
                #[cfg(all(
                    not(target_os = "wasi"),
                    any(target_arch = "aarch64", target_arch = "x86_64")
                ))]
                if osr_jump {
                    continue;
                }
                if PARKED {
                    // The ordinary resume will lift the parents and continue
                    // here. Never replay a successful update on a guard miss.
                    self.frames[fi].ip = ip as u32;
                    return;
                }
                let op = &ops[ip];
                #[cfg(feature = "vm-profile")]
                dispatch(op.code, DispatchStage::Outer);
                let mut cursor = DispatchCursor {
                    ops,
                    op,
                    ip,
                    timeout_countdown,
                    can_fuse: true,
                    fast_pure: false,
                    direct_fuse_tried: true,
                };
                let mut direct_call = false;
                match op.code {
                    Opcode::InstanceOf
                        if let Operand::Const(ci) = op.op2
                            && let Operand::Tmp(dst) = op.result
                            && slot_is_safe_overwrite(&self.frames[fi].slots[dst as usize])
                            && let Operand::Cv(si) = op.op1
                            && let Zval::Obj(o) = &self.frames[fi].slots[si as usize] =>
                    {
                        let o_ce = o.ce().clone();
                        let ce = match oa.cached_class(ip) {
                            Some(c) => Some(c),
                            None => {
                                let found = match &literals[ci as usize] {
                                    Zval::Str(s) => self.find_class_noload(s),
                                    _ => None,
                                };
                                if let Some(ref c) = found {
                                    oa.set_cached_class(ip, c);
                                }
                                found
                            }
                        };
                        let b = ce.as_ref().is_some_and(|c| o_ce.instance_of(c));
                        if op.ext & crate::opcode::FUSE_NEXT_BRANCH != 0 && timeout_countdown > 1 {
                            let branch = &ops[ip + 1];
                            timeout_countdown -= 1;
                            let take = if branch.code == Opcode::JmpZ { !b } else { b };
                            ip = if take { branch.jmp as usize } else { ip + 2 };
                            continue;
                        }
                        write_slot_fast(&mut self.frames[fi].slots[dst as usize], Zval::Bool(b));
                        ip += 1;
                        continue;
                    }
                    Opcode::FetchStaticPropR | Opcode::FetchStaticPropIs
                        if op.jmp != 0
                            && let Operand::Tmp(dst) = op.result =>
                    {
                        let frame = &mut self.frames[fi];
                        if slot_is_safe_overwrite(&frame.slots[dst as usize])
                            && let Some((cell, _)) = cached_static_property(frame, op)
                        {
                            let value = cell.borrow().deref();
                            if !value.is_undef() {
                                write_slot_fast(&mut frame.slots[dst as usize], value);
                                ip += 1;
                                continue;
                            }
                        }
                    }
                    Opcode::AssignStaticProp if op.jmp != 0 => {
                        let frame = &self.frames[fi];
                        let rhs = match ops[ip + 1].op1 {
                            Operand::Cv(i) => Some(&frame.slots[i as usize]),
                            Operand::Const(i) => Some(&literals[i as usize]),
                            _ => None,
                        };
                        if let Some(value) = rhs
                            && !value.is_undef()
                            && slot_is_safe_overwrite(value)
                            && let Some((cell, accepted)) = cached_static_property(frame, op)
                            && super::objects::accepts_cached_write(accepted, value)
                        {
                            let mut slot = cell.borrow_mut();
                            if slot_is_safe_overwrite(&slot) {
                                write_slot_fast(&mut slot, value.clone());
                                ip += 2;
                                continue;
                            }
                        }
                    }
                    Opcode::AssignDim
                        if op.result.is_unused()
                            && let Operand::Cv(arr_slot) = op.op1
                            && matches!(self.frames[fi].slots[arr_slot as usize], Zval::Arr(_)) =>
                    {
                        let data_op = ops[ip + 1].op1;
                        let key_ok = match op.op2 {
                            Operand::Unused => Some(None),
                            Operand::Const(i) => match &literals[i as usize] {
                                Zval::Long(n) => Some(Some(crate::array::Key::Int(*n))),
                                Zval::Str(s) => Some(Some(crate::array::Key::from_zstr(s))),
                                _ => None,
                            },
                            Operand::Cv(i) => match &self.frames[fi].slots[i as usize] {
                                Zval::Long(n) => Some(Some(crate::array::Key::Int(*n))),
                                Zval::Str(s) => Some(Some(crate::array::Key::from_zstr(s))),
                                _ => None,
                            },
                            Operand::Tmp(i) => match &self.frames[fi].slots[i as usize] {
                                Zval::Long(n) => Some(Some(crate::array::Key::Int(*n))),
                                Zval::Str(s) => Some(Some(crate::array::Key::from_zstr(s))),
                                _ => None,
                            },
                            _ => None,
                        };
                        let has_ref_at_key =
                            match (&key_ok, &self.frames[fi].slots[arr_slot as usize]) {
                                (Some(Some(k)), Zval::Arr(a)) => {
                                    a.query(k, |v| matches!(v, Zval::Ref(_))) == Some(true)
                                }
                                _ => false,
                            };
                        let val_ok = if key_ok.is_some() && !has_ref_at_key {
                            match data_op {
                                Operand::Const(i) => Some(literals[i as usize].clone()),
                                Operand::Cv(i) => match &self.frames[fi].slots[i as usize] {
                                    Zval::Undef | Zval::Ref(_) => None,
                                    v => Some(v.clone()),
                                },
                                Operand::Tmp(i) => match &self.frames[fi].slots[i as usize] {
                                    Zval::Undef | Zval::Ref(_) => None,
                                    _ => Some(std::mem::replace(
                                        &mut self.frames[fi].slots[i as usize],
                                        Zval::Undef,
                                    )),
                                },
                                _ => None,
                            }
                        } else {
                            None
                        };
                        if let (Some(key_opt), Some(val)) = (key_ok, val_ok) {
                            if let Operand::Tmp(ti) = op.op2 {
                                self.frames[fi].slots[ti as usize] = Zval::Undef;
                            }
                            let mut overflow = false;
                            if let Zval::Arr(a) = &mut self.frames[fi].slots[arr_slot as usize] {
                                let arr = crate::array::ArrayHandle::make_mut(a);
                                match key_opt {
                                    None => {
                                        if arr.push(val).is_none() {
                                            overflow = true;
                                        }
                                    }
                                    Some(k) => {
                                        arr.set(k, val);
                                    }
                                }
                            }
                            if overflow {
                                self.frames[fi].ip = ip as u32 + 1;
                                self.plain_error(
                                    "Cannot add element to the array as the next element is already occupied",
                                );
                                return;
                            }
                            if self.safepoint.get() == 0 {
                                ip += 2;
                                continue;
                            }
                            self.frames[fi].ip = ip as u32 + 2;
                            if self.safepoint.get() & crate::safepoint::DTORS != 0 {
                                self.run_dtors_safe();
                            }
                            if self.exception.is_none()
                                && !self.exiting
                                && !self.bailout
                                && self.frames.len() == depth
                            {
                                ip += 2;
                                continue;
                            }
                            return;
                        }
                    }
                    Opcode::IncDecDim | Opcode::PathBegin
                        if timeout_countdown > 3
                            && self.exception.is_none()
                            && self.delayed_oom.is_none()
                            && self.safepoint.get() == 0
                            && !crate::builtins::pcntl::interrupt_requested()
                            && let Some(consumed) =
                                try_dimension_update(&mut self.frames[fi], literals, ops, ip) =>
                    {
                        timeout_countdown -= consumed - 1;
                        ip += consumed as usize;
                        continue;
                    }
                    Opcode::PathBegin if timeout_countdown > 2 => {
                        if timeout_countdown > 3
                            && ops.get(ip + 1).is_some_and(|op| op.code == Opcode::PathObj)
                            && let Some(consumed) = self.try_property_path(fi, ops, ip)
                        {
                            timeout_countdown -= consumed - 1;
                            ip += consumed as usize;
                            continue;
                        }
                        if let Some(end) = Self::dimension_send_end(ops, ip)
                            && timeout_countdown > (end - ip) as u32
                            && self.try_send_dimension(fi, ops, ip, end)
                        {
                            timeout_countdown -= (end - ip) as u32;
                            ip = end + 1;
                            continue;
                        }
                    }
                    Opcode::InitStaticMethodCall
                        if op.jmp != 0 && op.ext & crate::opcode::PARENT_HOOK == 0 =>
                    {
                        if let Some((id, flags, func)) = self.frames[fi].cached_static_method(op) {
                            if func.is_static()
                                && matches!(func.body, crate::func::FuncBody::User(_))
                            {
                                self.frames[fi].ip = ip as u32 + 1;
                                direct_call = self.try_direct_fused_static_method_call(
                                    fi,
                                    &mut cursor,
                                    id,
                                    flags,
                                    func.as_func_ref(),
                                );
                            }
                            if !direct_call {
                                let mut c = super::Call::new(func.to_func_ref());
                                c.called_scope = Some(id);
                                self.frames[fi].calls.push(c);
                                ip += 1;
                                continue;
                            }
                        }
                    }
                    Opcode::InitMethodCall if op.ext != 0 && op.jmp == 0 => {
                        let frame = &mut self.frames[fi];
                        let recv = match op.op1 {
                            Operand::Unused => frame.this.as_ref(),
                            Operand::Cv(i) | Operand::Tmp(i) => match &frame.slots[i as usize] {
                                Zval::Obj(o) => Some(o),
                                _ => None,
                            },
                            _ => None,
                        };
                        if let Some(o) = recv {
                            let ce = o.ce();
                            let cache_slot = op.ext & !crate::opcode::METHOD_NAME_LOWERCASE;
                            let caller_scope = frame.scope();
                            if !ce.has_internal_handlers
                                && let Some(index) =
                                    oa.method_cache.get_scoped(cache_slot, ce.id, caller_scope)
                                && let Some((_, func)) = ce.methods.get_index(index)
                                && matches!(func.body, crate::func::FuncBody::User(_))
                                && !func.is_static()
                            {
                                let mut c = super::Call::new(func.clone());
                                c.called_scope = Some(ce.id);
                                #[cfg(feature = "vm-profile")]
                                crate::vm_profile::count(|c| &c.method_pending);
                                c.implicit_this = op.op1.is_unused();
                                // Leave the receiver untouched until lookup succeeds.
                                c.this = Some(if let Operand::Tmp(i) = op.op1 {
                                    let slot = &mut frame.slots[i as usize];
                                    let Zval::Obj(object) = std::mem::take(slot) else {
                                        unreachable!()
                                    };
                                    object
                                } else {
                                    o.clone()
                                });
                                frame.calls.push(c);
                                ip += 1;
                                continue;
                            }
                        }
                    }
                    Opcode::InitMethodCall if op.jmp != 0 && op.ext != 0 => {
                        self.frames[fi].ip = ip as u32 + 1;
                        #[cfg(feature = "vm-profile")]
                        crate::vm_profile::count(|c| &c.method_adjacent);
                        direct_call = self.try_direct_fused_method_call(fi, &mut cursor);
                        #[cfg(feature = "vm-profile")]
                        if direct_call {
                            if let Some(callee) = self.frames.get(depth) {
                                crate::vm_profile::method_frame(op.op1, callee);
                            } else {
                                crate::vm_profile::count(|c| &c.method_frameless);
                            }
                        }
                    }
                    Opcode::InitDynamicCall if op.jmp != 0 || op.ext != 0 => {
                        self.frames[fi].ip = ip as u32 + 1;
                        direct_call = self.try_direct_fused_dynamic_call(fi, &mut cursor);
                    }
                    Opcode::InitFcallByName | Opcode::InitNsFcallByName if op.jmp != 0 => {
                        self.frames[fi].ip = ip as u32 + 1;
                        direct_call = self.try_direct_fused_fcall(fi, &mut cursor);
                    }
                    Opcode::InitFcallByName | Opcode::InitNsFcallByName
                        if op.ext == crate::opcode::FUSE_PURE_NUMERIC_CALL => {}
                    Opcode::InitFcallByName | Opcode::InitNsFcallByName
                        if op.ext != 0 && op.ext != crate::opcode::FUSE_PURE_NUMERIC_CALL =>
                    {
                        self.frames[fi].ip = ip as u32 + 1;
                        direct_call = self.try_path_builtin(fi, &mut cursor);
                    }
                    Opcode::DoFcall => {
                        self.frames[fi].ip = ip as u32 + 1;
                        let pure_numeric_leaf_call = ip >= 3
                            && ops[ip - 3].ext == crate::opcode::FUSE_PURE_NUMERIC_CALL
                            && self.frames[fi].calls.last().is_some_and(|call| {
                                matches!(
                                    &call.func.body,
                                    crate::func::FuncBody::User(callee)
                                        if matches!(
                                            callee.leaf_plan(),
                                            crate::opcode::LeafPlan::UnaryNumeric { .. }
                                                | crate::opcode::LeafPlan::ConditionalNumeric { .. }
                                                | crate::opcode::LeafPlan::ComposedUnaryNumeric { .. }
                                        )
                                )
                            });
                        direct_call = if pure_numeric_leaf_call {
                            self.try_pending_pure_numeric_leaf(fi, op)
                                || self.try_fast_do_fcall_user(fi, op)
                        } else {
                            self.try_fast_do_fcall_user(fi, op)
                        };
                    }
                    Opcode::Return
                        if fi == base
                            && self.frames[fi].flags & fflags::NESTED != 0
                            && self.safepoint.get() == 0 =>
                    {
                        // Return to the native caller at this execute boundary.
                        // op_return owns reference handling and destructor order.
                        self.frames[fi].ip = ip as u32 + 1;
                        self.op_return(fi, op);
                        return;
                    }
                    Opcode::Return
                        if verified_source.is_some()
                            || can_return_inline(
                                fi,
                                base,
                                self.frames[fi].flags,
                                self.safepoint.get(),
                            ) =>
                    {
                        let val = match verified_source.unwrap_or(op.op1) {
                            Operand::Unused => Some(Zval::Null),
                            Operand::Const(i) => Some(literals[i as usize].clone()),
                            Operand::Cv(i) => {
                                let frame = &mut self.frames[fi];
                                let slot = &mut frame.slots[i as usize];
                                match slot {
                                    Zval::Undef | Zval::Ref(_) => None,
                                    // A used result outlives frame retirement. An unused
                                    // result drops before the locals, so its source must
                                    // remain live until the ordinary cleanup reaches it.
                                    Zval::Arr(_) | Zval::Str(_)
                                        if !frame.ret_op.is_unused() && frame.cold.is_none() =>
                                    {
                                        #[cfg(feature = "vm-profile")]
                                        crate::vm_profile::count(|c| &c.local_return_moves);
                                        Some(std::mem::take(slot))
                                    }
                                    v => Some(v.clone()),
                                }
                            }
                            Operand::Tmp(i) => match &self.frames[fi].slots[i as usize] {
                                Zval::Undef | Zval::Ref(_) => None,
                                _ => Some(std::mem::replace(
                                    &mut self.frames[fi].slots[i as usize],
                                    Zval::Undef,
                                )),
                            },
                            _ => None,
                        };
                        if let Some(v) = val {
                            let untouched = op.jmp;
                            let Some((caller, code)) =
                                self.deliver_return(base, fi, oa, untouched, v)
                            else {
                                return;
                            };
                            fi = caller;
                            oa = code;
                            continue 'frame;
                        }
                    }
                    _ => {}
                }

                if direct_call {
                    timeout_countdown = cursor.timeout_countdown;
                    if self.frames.len() > depth {
                        let next_fi = self.frames.len() - 1;
                        if let Some(next_oa) = self.frames[next_fi].oa().cloned() {
                            fi = next_fi;
                            oa = next_oa;
                            continue 'frame;
                        }
                        return;
                    }
                    // A materialized callee can unwind without setting a safepoint.
                    // Preserve the DO_FCALL location for the caller's catch block.
                    if self.safepoint.get() == 0
                        && self.exception.is_none()
                        && !self.exiting
                        && !self.bailout
                        && !self.abandoning
                        && self.delayed_oom.is_none()
                    {
                        ip = self.frames[fi].ip as usize;
                        continue;
                    }
                    // A frameless call may have queued a destructor while
                    // consuming its operands. Service it at the completed
                    // DO_FCALL, without replaying INIT or any of the sends.
                } else {
                    self.frames[fi].ip = ip as u32 + 1;
                    #[cfg(feature = "vm-profile")]
                    dispatch(op.code, DispatchStage::General);
                    if op.code == Opcode::DoFcall {
                        self.op_do_fcall(fi, op);
                    } else {
                        self.dispatch(fi, &mut cursor);
                    }
                    if cursor.fast_pure {
                        timeout_countdown = cursor.timeout_countdown;
                        ip = self.frames[fi].ip as usize;
                        continue;
                    }
                }
                timeout_countdown = cursor.timeout_countdown;
                if self.frames.len() != depth {
                    if self.exception.is_none()
                        && !self.exiting
                        && !self.bailout
                        && !self.abandoning
                        && self.frames.len() > base
                    {
                        let next_fi = self.frames.len() - 1;
                        if let Some(next_oa) = self.frames[next_fi].oa().cloned() {
                            fi = next_fi;
                            oa = next_oa;
                            continue 'frame;
                        }
                    }
                    return;
                }
                // A top-level return leaves its frame installed for shutdown.
                if self.main_finished && self.frames[fi].flags & fflags::MAIN != 0 {
                    return;
                }
                let Some(next) =
                    self.finish_opcode(fi, &oa, &cursor, false, &mut timeout_countdown)
                else {
                    return;
                };
                ip = next;
            }
        }
    }
}
