//! Slot ownership, raw value bridges and frameless materialization.

use super::{JitFeIter, METHOD_EXIT_FRAME_DONE, METHOD_EXIT_RETURN, RawZval, ZvalAbi};
use crate::array::{ArrayHandle, ZArray};
use crate::class::ClassId;
use crate::object::{ZObj, ZObject};
use crate::opcode::Operand;
use crate::vm::Vm;
use crate::zval::Zval;

/// Drop an owned 16-byte `Zval` passed by raw words `(w0, w1)`.
#[allow(dead_code)]
pub(crate) unsafe extern "C" fn jit_zval_drop_raw(w0: u64, w1: u64) {
    let val: Zval = unsafe { std::mem::transmute::<[u64; 2], Zval>([w0, w1]) };
    drop(val);
}

/// Drop an owned 16-byte `Zval` on the Framed JIT path; runs deferred dtors if queued.
/// Returns `1` if a destructor caused an exception/exit/bailout, `0` otherwise.
pub(crate) unsafe extern "C" fn jit_zval_drop_raw_framed(
    w0: u64,
    w1: u64,
    vm: *mut Vm<'_>,
) -> usize {
    let val: Zval = unsafe { std::mem::transmute::<[u64; 2], Zval>([w0, w1]) };
    drop(val);
    let vm = unsafe { &mut *vm };
    if vm.safepoint.get() & crate::safepoint::DTORS != 0 {
        vm.run_dtors_safe();
        return usize::from(return_interrupted(vm));
    }
    0
}

/// Drop an owned 16-byte `Zval` on the Frameless JIT path.
/// Returns `1` if a destructor was queued (`safepoint & DTORS != 0`, requiring
/// post-store materialization so `__destruct` observes the frame), `0` otherwise.
pub(crate) unsafe extern "C" fn jit_zval_drop_raw_frameless(
    w0: u64,
    w1: u64,
    vm: *const Vm<'_>,
) -> usize {
    let val: Zval = unsafe { std::mem::transmute::<[u64; 2], Zval>([w0, w1]) };
    drop(val);
    let vm = unsafe { &*vm };
    usize::from(vm.safepoint.get() & crate::safepoint::DTORS != 0)
}

/// A captured counter may be an untyped reference. Leave conversions,
/// overflow and typed property constraints to the normal increment handler.
pub(crate) unsafe extern "C" fn jit_step_ref_long(slot: *const Zval, delta: i64) -> usize {
    let Zval::Ref(r) = (unsafe { &*slot }) else {
        return 0;
    };
    if !r.0.sources.try_borrow().is_ok_and(|s| s.is_empty()) {
        return 0;
    }
    let Ok(mut cell) = r.0.val.try_borrow_mut() else {
        return 0;
    };
    let Zval::Long(n) = &mut *cell else {
        return 0;
    };
    let Some(next) = n.checked_add(delta) else {
        return 0;
    };
    *n = next;
    1
}

/// Fast `Assign` when the destination slot holds an untyped `Zval::Ref`.
/// Returns: `0` = miss (run slow path), `1` = assigned cleanly, `2` = assigned + dtor/exc exit needed.
pub(crate) unsafe extern "C" fn jit_assign_ref_slot(
    vm: *mut Vm<'_>,
    dst: *mut Zval,
    src: *mut Zval,
    is_src_tmp: usize,
    is_frameless: usize,
) -> usize {
    let dst_ref = unsafe { &*dst };
    let Zval::Ref(r) = dst_ref else {
        return 0;
    };
    if !r.0.sources.try_borrow().is_ok_and(|s| s.is_empty()) {
        return 0;
    }
    let Ok(mut cell) = r.0.val.try_borrow_mut() else {
        return 0;
    };
    let src_slot = unsafe { &mut *src };
    if matches!(src_slot, Zval::Undef | Zval::Ref(_) | Zval::Indirect(_)) {
        return 0;
    }
    let val = if is_src_tmp != 0 {
        std::mem::replace(src_slot, Zval::Undef)
    } else {
        src_slot.clone()
    };
    let old = std::mem::replace(&mut *cell, val);
    drop(cell);
    drop(old);
    let vm = unsafe { &mut *vm };
    if vm.safepoint.get() & crate::safepoint::DTORS != 0 {
        if is_frameless != 0 {
            return 2;
        }
        vm.run_dtors_safe();
        if vm.exception.is_some()
            || vm.exiting
            || vm.bailout
            || vm.abandoning
            || vm.delayed_oom.is_some()
        {
            return 2;
        }
    }
    1
}

/// Clone a borrowed 16-byte `Zval` passed by raw words `(w0, w1)`, returning the
/// new owned raw words in `(RET0, RET1)`.
pub(crate) unsafe extern "C" fn jit_zval_clone_raw(w0: u64, w1: u64) -> RawZval {
    let val: Zval = unsafe { std::mem::transmute::<[u64; 2], Zval>([w0, w1]) };
    let cloned = val.clone();
    std::mem::forget(val);
    let [c0, c1] = unsafe { std::mem::transmute::<Zval, [u64; 2]>(cloned) };
    RawZval { w0: c0, w1: c1 }
}

pub(crate) extern "C" fn jit_reference_matches(slot: &Zval, mask: u32) -> usize {
    usize::from(crate::vm::calls::reference_matches_mask(slot, mask))
}

/// A by-value return of an aliased local copies its current value. Leave
/// conversions, undefined values and class resolution to VERIFY_RETURN_TYPE.
pub(in crate::jit) extern "C" fn jit_return_reference(
    slot: &Zval,
    mask: u32,
    out: &mut Zval,
) -> usize {
    let Zval::Ref(reference) = slot else { return 0 };
    let Ok(value) = reference.0.val.try_borrow() else {
        return 0;
    };
    if value.is_undef() || crate::vm::typecheck::plain_type_mask_pub(&value) & mask == 0 {
        return 0;
    }
    *out = value.clone();
    1
}

/// Record a pending memory overflow at `op_ip` so `delayed_oom` captures the
/// exact PHP source line before returning to `Vm::execute`.
pub(crate) unsafe extern "C" fn jit_note_overflow_at(vm: *mut Vm<'_>, fi: usize, op_ip: usize) {
    let vm = unsafe { &mut *vm };
    if fi < vm.frames.len() {
        vm.frames[fi].ip = (op_ip + 1) as u32;
    }
    if vm.safepoint.get() & crate::safepoint::OVERFLOW != 0 {
        vm.memory_overflow();
        vm.report_oom_now();
    }
}

/// The destination guard admits only scalars and strings. Only a string
/// can own storage, even when a projection writes the same local twice.
#[inline(always)]
pub(in crate::jit) fn overwrite_scalar_slot(dst: &mut Zval, value: Zval) {
    debug_assert!(crate::vm::execute::slot_is_safe_overwrite(dst));
    match std::mem::replace(dst, value) {
        Zval::Str(text) => drop(text),
        scalar => std::mem::forget(scalar),
    }
}

/// The caller checked can_release_slot and has not run PHP since then.
/// A buffered object cannot add a root and still has another owner.
#[inline(always)]
pub(in crate::jit) fn release_guarded_slot(old: Zval) {
    debug_assert!(crate::vm::execute::can_release_slot(&old));
    match old {
        Zval::Obj(obj) => obj.drop_borrow(),
        Zval::Arr(array) => drop(array),
        Zval::Str(text) => drop(text),
        scalar @ (Zval::Undef | Zval::Null | Zval::Bool(_) | Zval::Long(_) | Zval::Double(_)) => {
            std::mem::forget(scalar)
        }
        other => drop(other),
    }
}

#[derive(Clone, Copy)]
pub(in crate::jit) enum PendingReceiver {
    None,
    This,
    Local(u32),
    Constructor(u32),
}

/// An outer call suspended while its argument runs. Only literal sends
/// precede the inner call, so the prefix can be rebuilt without reading
/// mutable locals or re-evaluating PHP expressions.
pub(in crate::jit) struct PendingOuter {
    pub(in crate::jit) resume: std::ops::RangeInclusive<usize>,
    pub(in crate::jit) func: crate::func::FuncRef,
    pub(in crate::jit) receiver: PendingReceiver,
    pub(in crate::jit) literals: Box<[u32]>,
}

/// The generated return path already pays down the exit score. Comparing
/// snapshots here detects intervening native returns without another store
/// on the successful path.
#[derive(Clone, Copy, Default)]
pub(in crate::jit) struct ExitRun {
    ip: usize,
    score: u32,
    count: u32,
}

impl ExitRun {
    pub(in crate::jit) fn record(&mut self, ip: usize, before: u32, after: u32) -> bool {
        self.count = if self.ip == ip && self.score == before {
            self.count + 1
        } else {
            1
        };
        self.ip = ip;
        self.score = after;
        self.count >= 4
    }
}

/// Metadata owned by a compiled `FramelessMethod` so lazy frame materialization
/// (`jit_frameless_materialize`) can seamlessly reconstruct a real PHP `Frame`
/// at any opcode boundary on slow path, warning, or exception.
pub(crate) struct FramelessMeta {
    pub(crate) func: crate::func::FuncRef,
    pub(crate) oa: crate::opcode::OpArrayRef,
    pub(crate) scope: Option<std::rc::Rc<crate::class::ClassEntry>>,
    pub(crate) num_slots: u32,
    pub(crate) fe_iter_tmps: Box<[u32]>,
    pub(in crate::jit) pending_outer: Vec<PendingOuter>,
    pub(crate) exit_score: std::cell::Cell<u32>,
    pub(in crate::jit) exit_run: std::cell::Cell<ExitRun>,
    /// Observation window used after the last unsuccessful frameless probe.
    pub(crate) retry_delay: std::cell::Cell<u16>,
}

/// The low word is the caller IP after the call (zero for synchronous VM
/// clients). The high word holds the argument count (16 bits), one plus
/// the caller's temporary receiver slot (13 bits, zero if absent), and three
/// flags. An inherited static call has no receiver and uses the slot field
/// for its called class ID instead. Compiled callers have at most 512 slots
/// and frameless callees have at most 128 locals plus one extra argument.
pub(crate) const EXTRA_SCALAR_SLOT: usize = 1 << 63;
pub(crate) const BORROWED_THIS: usize = 1 << 62;
pub(in crate::jit) const INHERITED_STATIC: usize = 1 << 61;
pub(in crate::jit) const CALL_CONTEXT_MASK: usize = (1 << 13) - 1;
/// Outside the range of temporary slots. NEW retains the result in the
/// caller and needs constructor failure cleanup if the callee materializes.
pub(in crate::jit) const NEW_RECEIVER: usize = CALL_CONTEXT_MASK;

/// A VM-owned reservation already has its caller IP and receiver owner.
/// Distinguish construction on materialization so exceptional unwinding
/// releases the object through the original NEW live range.
pub(in crate::jit) fn reserved_call_info(
    nargs: usize,
    implicit_this: bool,
    is_ctor: bool,
) -> usize {
    let info = pack_frameless_call(0, nargs, implicit_this, None);
    if is_ctor {
        info | (NEW_RECEIVER << 48)
    } else {
        info
    }
}

pub(crate) fn pack_frameless_call(
    caller_resume_ip: usize,
    nargs: usize,
    borrowed_this: bool,
    receiver_tmp: Option<u32>,
) -> usize {
    debug_assert!(u32::try_from(caller_resume_ip).is_ok() && u16::try_from(nargs).is_ok());
    let slot = receiver_tmp.map_or(0, |i| i as usize + 1);
    debug_assert!(slot < NEW_RECEIVER && !(slot != 0 && borrowed_this));
    (slot << 48) | (nargs << 32) | caller_resume_ip | if borrowed_this { BORROWED_THIS } else { 0 }
}

/// Receive a by-value positional tail without losing the original arguments
/// needed for stack inspection. A type miss leaves all slots for the VM.
///
/// # Safety
/// The native caller allocated the locals followed by one slot per extra
/// argument. The variadic CV is a distinct, uninitialized local.
pub(in crate::jit) unsafe extern "C" fn jit_receive_variadic(
    meta: &FramelessMeta,
    slots: *mut Zval,
    info: usize,
) -> usize {
    let fixed = meta.func.num_params();
    let count = ((info >> 32) as u16 as usize).saturating_sub(fixed);
    debug_assert_eq!(info & EXTRA_SCALAR_SLOT, 0);
    debug_assert!(fixed < meta.num_slots as usize);
    let tail = unsafe { std::slice::from_raw_parts(slots.add(meta.num_slots as usize), count) };
    if let Some(ty) = &meta.func.params[fixed].ty
        && !tail
            .iter()
            .all(|v| crate::vm::calls::accepts_plain_value_cached(ty, v, None))
    {
        return 0;
    }
    let _infallible = crate::mem::infallible();
    let array = ZArray::from_exact_values(tail.iter().cloned());
    let dst = unsafe { &mut *slots.add(fixed) };
    debug_assert!(dst.is_undef());
    *dst = Zval::arr(array);
    1 + usize::from(crate::safepoint::test(crate::safepoint::OVERFLOW))
}

/// Packet passed to `jit_frameless_materialize`.
#[repr(C)]
pub(crate) struct MaterializePacket {
    pub(crate) slots: *mut Zval,
    pub(crate) this_obj: *const ZObject,
    pub(crate) fe_iters: *mut JitFeIter,
    pub(crate) out_ret: *mut Zval,
    pub(crate) call_info: usize,
}

/// Return the thread-local `VmStackHeader` base pointer (`sp` at +0, `cap` at +8,
/// `has_holes` at +16, `slots_base` at +64) for 7-instruction native bump allocation.
pub(crate) unsafe extern "C" fn jit_ensure_vm_stack_hdr() -> *mut u8 {
    crate::kernel::stack::ensure_vm_stack_hdr()
}

/// Slow-path release of `VmStack` slots when `hdr.has_holes != 0`.
pub(crate) unsafe extern "C" fn jit_free_vm_stack_slots_slow(slots: *mut Zval, count: usize) {
    if count == 0 {
        return;
    }
    if let Some(nn) = std::ptr::NonNull::new(slots) {
        unsafe { crate::kernel::stack::free_frame_slots(nn, count) };
    }
}

/// The safepoint word only mirrors destructor requests and heap overflow.
/// Combine the independent return flags even when the word is clear: a
/// queued delayed OOM has already consumed its overflow bit.
#[inline(always)]
pub(super) fn return_interrupted(vm: &Vm<'_>) -> bool {
    vm.exception.is_some() | vm.exiting | vm.bailout | vm.abandoning | vm.delayed_oom.is_some()
}

/// A fused step crosses an opcode boundary without polling the VM.
/// The asynchronous delivery check includes the pending signal bit.
#[inline(always)]
pub(super) fn can_fuse_opcodes(vm: &Vm<'_>) -> bool {
    !(return_interrupted(vm) | (vm.safepoint.get() != 0) | vm.timer.armed())
        && !crate::builtins::pcntl::asynchronous_interrupts_enabled()
}

/// Cleanup remaining non-scalar `Zval`s in `slots[0..count]` back to `Zval::Undef`
/// on frameless return and drain any queued PHP destructors.
/// Returns `0` on clean exit, `1` if a destructor raised an exception/bailout.
pub(crate) unsafe extern "C" fn jit_reset_frameless_slots(
    vm: *mut Vm<'_>,
    slots: *mut Zval,
    count: usize,
) -> usize {
    if count > 0 {
        let slice = unsafe { std::slice::from_raw_parts_mut(slots, count) };
        crate::kernel::vec::reset_frameless_values(slice);
    }
    let vm = unsafe { &mut *vm };
    if vm.safepoint.get() & crate::safepoint::DTORS != 0 {
        vm.run_dtors_safe();
    }
    usize::from(return_interrupted(vm))
}

#[test]
fn frameless_cleanup_drains_throwing_destructors_after_the_whole_suffix() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    vm.capture_output();
    assert!(vm.repl_start());
    vm.repl_eval(
        b"class First { function __destruct() { echo 'A'; throw new Exception; } }
          class Second { function __destruct() { echo 'B'; } }",
    );
    assert!(vm.exception.is_none());
    let first = ZObj::from_defaults(&vm.find_class(b"First").unwrap());
    let second = ZObj::from_defaults(&vm.find_class(b"Second").unwrap());
    let text = crate::zval::ZStr::from_slice(b"shared");
    let mut slots = [
        Zval::Obj(first.clone()),
        Zval::Str(text.clone()),
        Zval::Obj(first),
        Zval::Arr(ArrayHandle::new(ZArray::from_list(vec![Zval::Obj(second)]))),
        Zval::Long(7),
        Zval::Undef,
    ];
    // SAFETY: the local array remains live and exclusively owned through cleanup.
    let status = unsafe { jit_reset_frameless_slots(&mut vm, slots.as_mut_ptr(), slots.len()) };
    assert_eq!(status, 1);
    assert!(vm.exception.is_some());
    assert_eq!(vm.take_output(), b"AB");
    assert_eq!(vm.safepoint.get() & crate::safepoint::DTORS, 0);
    assert!(slots.iter().all(Zval::is_undef));
    assert_eq!(text.rc_count(), 1);
}

#[test]
fn frameless_reset_observes_each_stop_flag_without_a_safepoint() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    let reset = |vm: &mut Vm<'_>| {
        let mut slots = [
            Zval::Long(1),
            Zval::Str(crate::zval::ZStr::from_slice(b"live")),
        ];
        assert_eq!(vm.safepoint.get(), 0);
        // SAFETY: the local array owns every slot for the duration of reset.
        let result = unsafe { jit_reset_frameless_slots(vm, slots.as_mut_ptr(), slots.len()) };
        assert!(slots.iter().all(Zval::is_undef));
        result
    };
    assert_eq!(reset(&mut vm), 0);
    vm.exiting = true;
    assert_eq!(reset(&mut vm), 1);
    vm.exiting = false;
    vm.bailout = true;
    assert_eq!(reset(&mut vm), 1);
    vm.bailout = false;
    vm.abandoning = true;
    assert_eq!(reset(&mut vm), 1);
    vm.abandoning = false;
    vm.delayed_oom = Some(crate::mem::DelayedOom {
        tried: 1,
        limit: 1,
        file: crate::zval::ZStr::empty(),
        line: 1,
    });
    assert_eq!(reset(&mut vm), 1);
    vm.delayed_oom = None;
    vm.exception = Some(ZObj::from_defaults(&vm.find_class(b"Exception").unwrap()));
    assert_eq!(reset(&mut vm), 1);
    vm.exception = None;
}

/// Stack-allocated shadow link for nested Frameless-to-Frameless direct calls.
/// Linked into `VmStackHeader::frameless_top` before invoking a child frameless
/// callee; drained outermost-to-innermost on lazy materialization.
#[repr(C)]
pub(crate) struct FramelessLink {
    pub(crate) prev: usize,
    pub(crate) meta: *const FramelessMeta,
    pub(crate) pkt: *const MaterializePacket,
    pub(crate) call_ip: usize,
    pub(crate) closure_obj: usize,
    pub(crate) materialized: usize,
}

/// Build and push one real `Frame` from an active frameless execution packet.
unsafe fn push_materialized_frameless_frame(
    vm: &mut Vm<'_>,
    meta: &FramelessMeta,
    ip: usize,
    pkt: &MaterializePacket,
    closure_obj: usize,
) -> usize {
    let nargs = (pkt.call_info >> 32) as u16 as u32;
    let context = (pkt.call_info >> 48) & CALL_CONTEXT_MASK;
    let inherited = pkt.call_info & INHERITED_STATIC != 0;
    let is_ctor = !inherited && context == NEW_RECEIVER;
    let receiver_slot = if inherited || is_ctor {
        None
    } else {
        context.checked_sub(1)
    };
    let extra_scalar = pkt.call_info & EXTRA_SCALAR_SLOT != 0;
    let num_params = meta.func.num_params();
    let extra_general = if !extra_scalar && (nargs as usize) > num_params {
        (nargs as usize) - num_params
    } else {
        0
    };
    let n = meta.num_slots as usize + usize::from(extra_scalar);
    let mut frame_slots = crate::value_buffer::ValueBuffer::undef(n);
    let src = unsafe { std::slice::from_raw_parts_mut(pkt.slots, n + extra_general) };
    for (dst, s) in frame_slots.iter_mut().zip(src[..n].iter_mut()) {
        if !matches!(s, Zval::Undef) {
            // The new frame supplies the Undef left in the native slot.
            std::mem::swap(dst, s);
        }
    }
    let closure_from_tmp = if meta.func.is_closure()
        && let Some(slot) = receiver_slot
    {
        let caller = vm.frames.last_mut().unwrap();
        let Zval::Obj(owner) = std::mem::take(&mut caller.slots[slot]) else {
            unreachable!("guarded temporary closure receiver");
        };
        debug_assert_eq!(owner.as_ptr() as usize, closure_obj);
        Some(owner)
    } else {
        None
    };
    let this = if pkt.this_obj.is_null() {
        None
    } else if !meta.func.is_closure()
        && let Some(slot) = receiver_slot
    {
        // Outer frames are already present, including materialized parents.
        // INIT_METHOD_CALL consumes the object even if the result reuses
        // its slot. Move it before any PHP code can inspect either frame.
        let caller = vm.frames.last_mut().unwrap();
        let Zval::Obj(owner) = std::mem::take(&mut caller.slots[slot]) else {
            unreachable!("guarded temporary receiver");
        };
        debug_assert_eq!(owner.as_ptr(), pkt.this_obj);
        Some(owner)
    } else if let Some((_, owner)) = vm
        .jit_pending_receiver
        .take_if(|(slots, _)| *slots == pkt.slots as usize)
    {
        // Transfer the VM entry's handle exactly once. Nested native calls
        // have distinct slot ranges even when they share this receiver.
        debug_assert_eq!(owner.as_ptr(), pkt.this_obj);
        Some(owner)
    } else {
        let abi = ZvalAbi::get();
        let rc_ptr = (pkt.this_obj as usize) - (abi.zobj_rc_delta as usize);
        let borrowed =
            std::mem::ManuallyDrop::new(unsafe { std::mem::transmute::<usize, ZObj>(rc_ptr) });
        Some((*borrowed).clone())
    };
    let called_scope = if inherited {
        debug_assert!(this.is_none() && meta.func.is_static());
        Some(crate::class::class_by_id(context as ClassId))
    } else {
        this.as_ref()
            .map(|o| o.ce().clone())
            .or_else(|| meta.scope.clone())
    };
    let mut frame = crate::vm::Frame::with_slots_and_scope(
        meta.func.clone(),
        Some(meta.oa.clone()),
        frame_slots,
        meta.scope.clone(),
    );
    frame.ip = ip as u32;
    frame.num_args = nargs;
    if extra_scalar {
        frame.flags |= crate::vm::fflags::EXTRA_SCALAR;
    } else if extra_general > 0 {
        for s in &mut src[n..n + extra_general] {
            frame.args.push(std::mem::take(s));
        }
    }
    frame.this = this;
    if is_ctor {
        frame.flags |= crate::vm::fflags::CTOR;
    }
    if pkt.call_info & BORROWED_THIS != 0 {
        frame.flags |= crate::vm::fflags::BORROWED_THIS;
    }
    frame.called_scope = called_scope;
    frame.flags |= crate::vm::fflags::NESTED;
    if let Some(owner) = closure_from_tmp {
        frame.closure = Some(owner);
    } else if meta.func.is_closure() && closure_obj != 0 {
        let abi = ZvalAbi::get();
        let rc_ptr = closure_obj - (abi.zobj_rc_delta as usize);
        let borrowed =
            std::mem::ManuallyDrop::new(unsafe { std::mem::transmute::<usize, ZObj>(rc_ptr) });
        frame.closure = Some((*borrowed).clone());
    }
    if !pkt.fe_iters.is_null() && !meta.fe_iter_tmps.is_empty() {
        let fe_slice =
            unsafe { std::slice::from_raw_parts_mut(pkt.fe_iters, meta.fe_iter_tmps.len()) };
        for (fe, &iter_tmp) in fe_slice.iter_mut().zip(meta.fe_iter_tmps.iter()) {
            let pos = fe.pos;
            let arr = if fe.arr_ptr != 0 {
                unsafe { std::mem::transmute::<usize, ArrayHandle>(fe.arr_ptr) }
            } else if pos == 1 {
                // Restore the normal VM iterator for exception cleanup and
                // nested resumes. The first (and only) element was consumed.
                let slot = &mut frame.slots[iter_tmp as usize];
                let piece = std::mem::replace(slot, Zval::Long(0));
                ArrayHandle::new(ZArray::from_exact_values(std::iter::once(piece)))
            } else {
                continue;
            };
            fe.arr_ptr = 0;
            fe.pos = 0;
            fe.packed_ptr = 0;
            fe.packed_len = 0;
            frame
                .cold_mut()
                .iters
                .push((iter_tmp, crate::vm::iter::FeIter::Arr { arr, pos }));
        }
    }
    if let Some(caller) = vm.frames.last_mut() {
        let caller_resume_ip = pkt.call_info as u32;
        if caller_resume_ip != 0 {
            caller.ip = caller_resume_ip;
        }
        frame.call_line = caller.line();
    }
    let base = vm.frames.len();
    vm.frames.push(frame);
    // An argument can resume at the nested call, a subsequent expression
    // or its SEND. Restore the pending call before any callback
    // can inspect, suspend or unwind the reconstructed stack.
    if let Some(outer) = meta.pending_outer.iter().find(|p| p.resume.contains(&ip)) {
        let mut call = crate::vm::Call::new(outer.func.clone());
        match outer.receiver {
            PendingReceiver::This => {
                let receiver = vm.frames[base].this.as_ref().expect("guarded receiver");
                call.called_scope = Some(receiver.ce().clone());
                call.this = Some(receiver.clone());
                call.implicit_this = true;
            }
            PendingReceiver::Local(slot) => {
                // Only an unaliased native local is eligible. Restore the
                // receiver before the child can run any PHP on a side exit.
                let Zval::Obj(receiver) = &vm.frames[base].slots[slot as usize] else {
                    unreachable!("guarded local receiver")
                };
                call.called_scope = Some(receiver.ce().clone());
                call.this = Some(receiver.clone());
            }
            PendingReceiver::Constructor(slot) => {
                // NEW has already published its result. As in op_new, the
                // pending constructor owns a second handle to that object.
                let Zval::Obj(receiver) = &vm.frames[base].slots[slot as usize] else {
                    unreachable!("live constructor result")
                };
                call.called_scope = Some(receiver.ce().clone());
                call.this = Some(receiver.clone());
                call.is_ctor = true;
            }
            PendingReceiver::None => {
                call.called_scope = outer.func.scope.map(crate::class::class_by_id);
            }
        }
        for &index in &outer.literals {
            call.push_positional(&mut vm.slot_pool, meta.oa.literals[index as usize].clone());
        }
        vm.push_call(base, call);
    }
    base
}

/// Drain any active outer frameless links and push their real `Frame`s
/// outermost-to-innermost so backtraces, exceptions, and fibers see the
/// exact PHP call stack.
unsafe fn materialize_frameless_chain(vm: &mut Vm<'_>) {
    let mut cur = crate::kernel::stack::take_frameless_top();
    // The stack header no longer owns these links. Generated callers
    // skip unlinking once marked materialized, so their prev fields can
    // hold the reverse chain without allocating a separate pointer stack.
    let mut outer = 0;
    while cur != 0 {
        let link = unsafe { &mut *(cur as *mut FramelessLink) };
        let prev = link.prev;
        if link.materialized == 0 {
            link.materialized = 1;
            link.prev = outer;
            outer = cur;
        }
        cur = prev;
    }
    while outer != 0 {
        let link = unsafe { &*(outer as *const FramelessLink) };
        outer = link.prev;
        let meta = unsafe { &*link.meta };
        let pkt = unsafe { &*link.pkt };
        unsafe {
            push_materialized_frameless_frame(vm, meta, link.call_ip + 1, pkt, link.closure_obj);
        }
    }
}

/// Resume a parent frameless function that was lazily materialized while its
/// nested frameless child was running.
pub(crate) unsafe extern "C" fn jit_resume_materialized_parent(
    vm: *mut Vm<'_>,
    child_status: usize,
    child_ret_ptr: *mut Zval,
    link: &FramelessLink,
    child_slots: *mut Zval,
    child_count: usize,
) -> usize {
    // Materialization can put the parent's new slots above the child.
    // Release the reservation through the hole-aware allocator first.
    unsafe { jit_free_vm_stack_slots_slow(child_slots, child_count) };
    let meta = unsafe { &*link.meta };
    let parent_out_ret = unsafe { (*link.pkt).out_ret };
    let vm = unsafe { &mut *vm };
    let child_ret = unsafe { std::mem::take(&mut *child_ret_ptr) };
    if vm.frames.is_empty() {
        drop(child_ret);
        return METHOD_EXIT_FRAME_DONE;
    }
    let parent_fi = vm.frames.len() - 1;
    if child_status == METHOD_EXIT_RETURN
        && vm.exception.is_none()
        && !vm.exiting
        && !vm.bailout
        && !vm.abandoning
        && vm.delayed_oom.is_none()
    {
        // The link records the exact call instruction, even for a nested
        // argument. Only a used temporary receives the child's result.
        let call = &meta.oa.ops[link.call_ip];
        if let Operand::Tmp(dst) = call.result
            && call.ext & crate::compile::stmt::RESULT_UNUSED == 0
        {
            vm.frames[parent_fi].slots[dst as usize] = child_ret;
        } else {
            drop(child_ret);
        }
    } else {
        drop(child_ret);
    }
    let saved_nested = std::mem::replace(&mut vm.nested_ret, Zval::Undef);
    let saved_closure = std::mem::replace(&mut vm.active_closure_obj, 0);
    crate::kernel::stack::set_active_closure(0);
    vm.jit_materialization_depth += 1;
    vm.execute(parent_fi);
    vm.jit_materialization_depth -= 1;
    vm.active_closure_obj = saved_closure;
    crate::kernel::stack::set_active_closure(saved_closure);
    let ret_val = std::mem::replace(&mut vm.nested_ret, saved_nested);
    if vm.exception.is_some()
        || vm.exiting
        || vm.bailout
        || vm.abandoning
        || vm.delayed_oom.is_some()
    {
        drop(ret_val);
        return METHOD_EXIT_FRAME_DONE;
    }
    // The child forced this activation to rebuild its frame too. Only
    // count completed returns, just as for the innermost side exit.
    meta.oa
        .jit()
        .note_frameless_materialize(vm, meta, link.call_ip);
    unsafe { *parent_out_ret = ret_val };
    METHOD_EXIT_RETURN
}

/// Lazily materialize a real PHP `Frame` on `vm.frames` from a running frameless
/// JIT activation at bytecode `ip`, move `slots[0..num_slots]` and any active
/// on-stack `fe_iters` into it (leaving `slots` all `Zval::Undef` and `fe_iters`
/// empty), execute the remainder of the call via `vm.execute`, and write the
/// return value to `*out_ret`.
///
/// Returns `METHOD_EXIT_RETURN` on normal completion, `METHOD_EXIT_FRAME_DONE`
/// if an exception/exit/bailout occurred.
pub(crate) unsafe extern "C" fn jit_frameless_materialize(
    vm: *mut Vm<'_>,
    meta: *const FramelessMeta,
    ip: usize,
    pkt: *const MaterializePacket,
) -> usize {
    let vm = unsafe { &mut *vm };
    let meta = unsafe { &*meta };
    let pkt = unsafe { &*pkt };
    unsafe { materialize_frameless_chain(vm) };
    let base =
        unsafe { push_materialized_frameless_frame(vm, meta, ip, pkt, vm.active_closure_obj) };
    let saved_nested = std::mem::replace(&mut vm.nested_ret, Zval::Undef);
    let saved_closure = std::mem::replace(&mut vm.active_closure_obj, 0);
    crate::kernel::stack::set_active_closure(0);
    vm.jit_materialization_depth += 1;
    // A committed release resumes after the operation. Run pending
    // destructors with the complete caller chain before its next instruction.
    if vm.safepoint.get() & crate::safepoint::DTORS != 0 {
        vm.run_dtors_safe();
    }
    vm.execute(base);
    vm.jit_materialization_depth -= 1;
    vm.active_closure_obj = saved_closure;
    crate::kernel::stack::set_active_closure(saved_closure);
    let ret_val = std::mem::replace(&mut vm.nested_ret, saved_nested);
    if vm.exception.is_some()
        || vm.exiting
        || vm.bailout
        || vm.abandoning
        || vm.delayed_oom.is_some()
    {
        drop(ret_val);
        return METHOD_EXIT_FRAME_DONE;
    }
    meta.oa.jit().note_frameless_materialize(vm, meta, ip);
    unsafe { *pkt.out_ret = ret_val };
    METHOD_EXIT_RETURN
}
