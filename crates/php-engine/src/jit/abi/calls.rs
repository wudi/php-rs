//! Direct and pending calls, method links and closure ownership.

use std::borrow::Cow;

use super::{
    METHOD_EXIT_FRAME_DONE, METHOD_EXIT_RETURN, SlowOpResult, ZvalAbi, can_fuse_opcodes,
    finish_committed_op, jit_note_obj_possible_root, resume_slow_op,
};
use crate::class::ClassId;
use crate::object::{ZObj, ZObject};
use crate::opcode::{Op, OpArray, Operand};
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

/// Check that a resolved function cache slot still points to `expected_func`.
pub(crate) unsafe extern "C" fn jit_verify_fn_cache(
    oa: *const OpArray,
    call_ip: usize,
    expected_func: *const crate::func::Func,
) -> usize {
    let oa = unsafe { &*oa };
    let Ok(cache) = oa.fn_cache.try_borrow() else {
        return 0;
    };
    let Some(Some(weak)) = cache.get(call_ip) else {
        return 0;
    };
    let Some(func) = weak.upgrade() else {
        return 0;
    };
    usize::from(std::ptr::eq(&*func as *const _, expected_func))
}

/// Verify that `slots[cl_cv]` holds a closure whose `Func` pointer matches
/// `expected_func` and (when `check_statics != 0`) whose `statics` still match
/// the compiled capture snapshot. Runs once in the loop pre-header (immune to
/// LIFO slab address reuse!).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub(crate) struct ExpectedCapture {
    pub(crate) idx: usize,
    /// `0` = Long, `1` = Double (bits), `2` = Closure (`*const Func` + `statics` len 0).
    pub(crate) kind: u8,
    pub(crate) value: u64,
}

pub(crate) unsafe extern "C" fn jit_verify_closure(
    vm: *const Vm<'_>,
    fi: usize,
    cl_cv: u32,
    expected_func: *const crate::func::Func,
    caps_ptr: *const ExpectedCapture,
    caps_len: usize,
) -> usize {
    let vm = unsafe { &*vm };
    let Some(Zval::Obj(obj)) = vm.frames[fi].slots.get(cl_cv as usize) else {
        return 0;
    };
    let Ok(extra) = obj.extra.try_borrow() else {
        return 0;
    };
    let crate::object::Extra::Closure(cl) = &*extra else {
        return 0;
    };
    if cl.fake
        || cl.magic_name.is_some()
        || cl.this.is_some()
        || !std::ptr::eq(&*cl.func as *const _, expected_func)
    {
        return 0;
    }
    if caps_len != 0 {
        let Ok(statics) = cl.statics.try_borrow() else {
            return 0;
        };
        let caps = unsafe { std::slice::from_raw_parts(caps_ptr, caps_len) };
        for cap in caps {
            let Some(v) = statics.get(cap.idx) else {
                return 0;
            };
            match cap.kind {
                0 => {
                    let Zval::Long(n) = v else { return 0 };
                    if *n as u64 != cap.value {
                        return 0;
                    }
                }
                1 => {
                    let Zval::Double(f) = v else { return 0 };
                    if f.to_bits() != cap.value {
                        return 0;
                    }
                }
                2 => {
                    let Zval::Obj(inner) = v else { return 0 };
                    let Ok(iex) = inner.extra.try_borrow() else {
                        return 0;
                    };
                    let crate::object::Extra::Closure(icl) = &*iex else {
                        return 0;
                    };
                    if icl.fake
                        || icl.magic_name.is_some()
                        || icl.this.is_some()
                        || !std::ptr::eq(
                            &*icl.func as *const _,
                            cap.value as *const crate::func::Func,
                        )
                        || !icl.statics.borrow().is_empty()
                    {
                        return 0;
                    }
                }
                _ => return 0,
            }
        }
    }
    1
}

/// Move a temporary into reserved argument storage in the current frame.
pub(crate) unsafe extern "C" fn jit_reserved_send(vm: *mut Vm<'_>, fi: usize, ip: usize) -> usize {
    let vm = unsafe { &mut *vm };
    usize::from(vm.try_jit_reserved_send(fi, ip))
}

/// Non-adjacent calls can start with an argument expression instead of
/// a SEND. Resolve the target before moving a temporary receiver.
#[inline(always)]
fn cached_pending_call(
    frame: &mut crate::vm::Frame,
    ip: usize,
) -> Option<impl FnOnce() -> crate::vm::Call + use<>> {
    use crate::opcode::{METHOD_NAME_LOWERCASE, Opcode};
    use crate::vm::Call;

    let oa = frame.oa.as_ref()?;
    let op = &oa.ops[ip];
    let (func, called_scope, this, implicit_this) = match op.code {
        Opcode::InitFcallByName | Opcode::InitNsFcallByName => {
            (oa.cached_function(ip)?, None, None, false)
        }
        Opcode::InitStaticMethodCall => {
            let (id, index) = oa.static_method_cache.get_named(op.jmp)?;
            let ce = frame
                .scope
                .as_ref()
                .filter(|scope| scope.id == id)
                .cloned()
                .unwrap_or_else(|| crate::class::class_by_id(id));
            let func = ce.methods.get_index(index)?.1.clone();
            (func, Some(ce), None, false)
        }
        Opcode::InitMethodCall => {
            let receiver = match op.op1 {
                Operand::Unused => frame.this.as_ref()?,
                Operand::Cv(i) | Operand::Tmp(i) => match &frame.slots[i as usize] {
                    Zval::Obj(o) => o,
                    _ => return None,
                },
                _ => return None,
            };
            let ce = receiver.ce();
            if ce.has_internal_handlers {
                return None;
            }
            let index = oa.method_cache.get_scoped(
                op.ext & !METHOD_NAME_LOWERCASE,
                ce.id,
                frame.scope.as_ref().map(|s| s.id),
            )?;
            let func = ce.methods.get_index(index)?.1.clone();
            let called_scope = ce.clone();
            // Transfer a temporary only after the last possible miss.
            let this = if let Operand::Tmp(i) = op.op1 {
                let Zval::Obj(o) = std::mem::take(&mut frame.slots[i as usize]) else {
                    unreachable!()
                };
                o
            } else {
                receiver.clone()
            };
            (func, Some(called_scope), Some(this), op.op1.is_unused())
        }
        _ => unreachable!(),
    };
    // Carry only the resolved target across buffer growth. Construct the
    // argument storage and remaining call fields in their final location.
    Some(
        #[inline(always)]
        move || Call {
            called_scope,
            this,
            implicit_this,
            ..Call::new(func)
        },
    )
}

pub(in crate::jit) extern "C" fn jit_begin_pending(
    vm: &mut Vm<'_>,
    fi: usize,
    ip: usize,
) -> SlowOpResult {
    if !vm.try_push_resolved_call(fi, ip, |frame| cached_pending_call(frame, ip)) {
        return resume_slow_op(vm, fi, ip);
    }
    if vm.jit_has_pending_events() {
        return finish_committed_op(vm, fi, ip);
    }
    SlowOpResult {
        next_ip: ip + 1,
        status: 0,
    }
}

pub(in crate::jit) extern "C" fn jit_adjacent_static(
    vm: &mut Vm<'_>,
    fi: usize,
    ip: usize,
) -> SlowOpResult {
    let (next_ip, status) = vm.exec_single_op_for_jit(fi, ip, |vm, fi, cursor| {
        if !vm.try_jit_dispatch(fi, cursor) {
            vm.op_init_static_method_call(fi, cursor.op);
        }
        true
    });
    SlowOpResult { next_ip, status }
}

pub(in crate::jit) extern "C" fn jit_begin_new(
    vm: &mut Vm<'_>,
    fi: usize,
    ip: usize,
) -> SlowOpResult {
    let (next_ip, status) = vm.exec_single_op_for_jit(fi, ip, |vm, fi, cursor| {
        vm.op_new(fi, cursor);
        true
    });
    SlowOpResult { next_ip, status }
}

pub(in crate::jit) extern "C" fn jit_adjacent_call<const METHOD: bool>(
    vm: &mut Vm<'_>,
    fi: usize,
    ip: usize,
) -> SlowOpResult {
    let (next_ip, status) = vm.exec_single_op_for_jit(fi, ip, |vm, fi, cursor| {
        debug_assert_ne!(cursor.op.jmp, 0);
        // A failed probe must not scan the same arguments again in dispatch.
        cursor.direct_fuse_tried = true;
        if METHOD {
            vm.try_direct_fused_method_call(fi, cursor)
        } else {
            vm.try_direct_fused_fcall(fi, cursor)
        }
    });
    SlowOpResult { next_ip, status }
}

enum PendingDispatch {
    General,
    User,
    Restored,
    Entered,
}

/// A miss before detaching the call can reuse both borrowed owners.
/// Inline the VM checks so the stack limit is tested in the dispatcher.
#[inline(always)]
fn pending_user_fallback(
    vm: &Vm<'_>,
    fi: usize,
    op: &Op,
    call: &crate::vm::Call,
    oa: &crate::opcode::OpArrayRef,
) -> PendingDispatch {
    if vm.can_enter_pending_user(fi, op, call, oa) {
        PendingDispatch::User
    } else {
        PendingDispatch::General
    }
}

/// A positional SEND can reserve the callee's complete local area. If its
/// framed entry is already published, transfer those owners straight into
/// the child frame. Never retain a borrow of the call buffer across entry.
#[inline]
fn enter_prepared_method(vm: &mut Vm<'_>, fi: usize, op: &Op) -> PendingDispatch {
    use crate::func::acc;
    let Some(call) = vm.frames[fi].calls.last() else {
        return PendingDispatch::General;
    };
    let Some(oa) = call.positional_user_body() else {
        return PendingDispatch::General;
    };
    let jit = oa.jit();
    let native = jit.frameless_entry.get() != 0;
    if (!native && jit.method_entry.get() == 0)
        || (!call.is_ctor && !matches!(jit.func_state.get(), crate::jit::FuncState::Unsupported))
        || call.closure.is_some()
        || call.dynamic
        || call.func.flags & acc::RETURN_REFERENCE != 0
        || oa.is_generator
        || !call.args.is_on_stack()
        || call.args.capacity() != oa.num_slots as usize
        || call.args.len() > call.func.num_params()
        || vm.frames.len() == vm.frames.capacity()
        || vm.depth >= 24
        // dispatch_framed_call already verified that fi is the top frame.
        || !vm.jit_frame_context_available()
        || !pending_context_allowed(vm)
    {
        return pending_user_fallback(vm, fi, op, call, oa);
    }
    let unused = op.result.is_unused() || op.ext & crate::compile::stmt::RESULT_UNUSED != 0;
    let can_omit = native
        && if call.is_ctor {
            op.result.is_unused()
                && call
                    .this
                    .as_ref()
                    .is_some_and(|o| o.ce().magic.dtor.is_none())
        } else {
            unused
                || matches!(op.result, Operand::Tmp(i) if vm.frames[fi].slots[i as usize].is_undef())
        };
    // Resolve before detaching the call. A scope miss or refresh must leave
    // the reservation in place. Frameless entry can change the publication.
    let entry = if can_omit {
        None
    } else {
        let Some(entry) = jit.fast_method_entry(call.func.scope) else {
            return pending_user_fallback(vm, fi, op, call, oa);
        };
        Some(entry)
    };
    enter_reserved_method(vm, fi, op, entry, unused)
}

/// Only a reserved user frame needs space for the detached Call and
/// frameless return packet. Builtins finish on the dispatcher's stack.
#[inline(never)]
fn enter_reserved_method(
    vm: &mut Vm<'_>,
    fi: usize,
    op: &Op,
    entry: Option<crate::jit::method_jit::MethodEntryFn>,
    unused: bool,
) -> PendingDispatch {
    use crate::vm::fflags;
    let mut call = vm.frames[fi].calls.pop().unwrap();
    let oa = call.func.op_array().unwrap();
    // The detached call owns the called class through native execution.
    // Retain a second handle only if we actually install a lexical scope.
    let scope = call.func.scope.map(|sid| match &call.called_scope {
        Some(ce) if ce.id == sid => Cow::Borrowed(ce),
        called => Cow::Owned(vm.resolve_scope_ce(fi, sid, called.as_ref())),
    });
    let entry = if let Some(entry) = entry {
        entry
    } else {
        // Borrow the code through the detached function owner. As in
        // try_call_pending, materialization must recover the called scope
        // from the receiver or declaration and see only defined values.
        let scope_matches = match (&call.this, &call.called_scope) {
            (Some(obj), Some(ce)) => obj.ce().id == ce.id,
            (None, None) => scope.is_none(),
            (None, Some(ce)) => {
                call.func.is_static() && scope.as_ref().is_some_and(|s| s.id == ce.id)
            }
            _ => false,
        };
        if scope_matches
            && !call
                .args
                .iter()
                .any(|v| matches!(v, Zval::Undef | Zval::Ref(_) | Zval::Indirect(_)))
        {
            let nargs = call.args.len();
            let outcome = oa.jit().try_call_reserved(
                vm,
                &call.func,
                oa,
                scope.as_deref(),
                &mut call.this,
                call.implicit_this,
                call.is_ctor,
                &mut call.args,
                nargs,
            );
            #[cfg(test)]
            if !matches!(outcome, crate::jit::FramelessCallOutcome::Skipped(())) {
                crate::jit::TEST_PENDING_ENTRIES.set(crate::jit::TEST_PENDING_ENTRIES.get() + 1);
            }
            match outcome {
                crate::jit::FramelessCallOutcome::Skipped(()) => {}
                crate::jit::FramelessCallOutcome::Unwound => return PendingDispatch::Entered,
                crate::jit::FramelessCallOutcome::Returned(value) => {
                    #[cfg(test)]
                    if call.is_ctor {
                        crate::jit::TEST_RESERVED_CTORS
                            .set(crate::jit::TEST_RESERVED_CTORS.get() + 1);
                    }
                    drop(call);
                    if unused {
                        drop(value);
                        if vm.safepoint.get() & crate::safepoint::DTORS != 0 {
                            vm.run_dtors_safe();
                        }
                    } else {
                        vm.set(fi, op.result, value);
                    }
                    return PendingDispatch::Entered;
                }
            }
        }
        // A frameless call can reenter PHP. Recheck the published framed
        // entry only if it declines the call.
        let Some(entry) = oa.jit().fast_method_entry(call.func.scope) else {
            vm.frames[fi].calls.push(call);
            return PendingDispatch::Restored;
        };
        entry
    };
    let scope = scope.map(Cow::into_owned);
    let count = call.args.len() as u32;
    let start = call.func.prepared_entry(count, &call.args);
    call.args.resize_undef(oa.num_slots as usize);
    // Build directly in the reserved frame slot. Keep the code owner
    // used by run_pending_entry independent of the child's lifetime.
    let oa = oa.clone();
    let child_oa = oa.clone();
    vm.frames.push_with(
        #[inline(always)]
        move || {
            let mut child =
                crate::vm::Frame::with_slots_and_scope(call.func, Some(child_oa), call.args, scope);
            child.ip = start;
            child.num_args = count;
            child.this = call.this;
            child.called_scope = call.called_scope.or_else(|| child.scope.clone());
            child.ret_op = op.result;
            child.call_line = op.line;
            if call.implicit_this {
                child.flags |= fflags::BORROWED_THIS;
            }
            if call.is_ctor {
                child.flags |= fflags::CTOR;
            }
            if op.ext & crate::compile::stmt::RESULT_UNUSED != 0 {
                child.flags |= fflags::RESULT_UNUSED;
            }
            child
        },
    );
    #[cfg(test)]
    crate::jit::TEST_PREPARED_METHODS.set(crate::jit::TEST_PREPARED_METHODS.get() + 1);
    run_pending_entry(vm, fi + 1, &oa, entry, start);
    PendingDispatch::Entered
}

/// Check local events and asynchronous delivery together, whether the
/// reservation is still pending or the VM just installed the child.
#[inline]
fn pending_context_allowed(vm: &Vm<'_>) -> bool {
    #[cfg(any(feature = "ext-pcov", feature = "ext-xdebug"))]
    if !vm.can_skip_dispatch_for_coverage() {
        return false;
    }
    vm.jit_materialization_depth < crate::jit::MAX_MATERIALIZATION_DEPTH
        && can_fuse_opcodes(vm)
        && vm.const_expr_loc.is_none()
}

/// Enter a child installed by the VM after general argument preparation.
#[inline]
fn run_pending_frame(vm: &mut Vm<'_>, fi: usize) {
    if !pending_context_allowed(vm) {
        return;
    }
    let frame = &vm.frames[fi];
    let Some(oa) = &frame.oa else { return };
    if oa.is_generator || frame.func.returns_ref() || frame.flags & crate::vm::fflags::CTOR != 0 {
        return;
    }
    let Some(entry) = oa
        .jit()
        .fast_method_entry(frame.scope.as_ref().map(|ce| ce.id))
    else {
        return;
    };
    // Keep the code alive across reentry and match the execution depth
    // seen by nested calls, including destructors run during frame teardown.
    let oa = oa.clone();
    let start = frame.ip;
    run_pending_entry(vm, fi, &oa, entry, start);
}

fn run_pending_entry(
    vm: &mut Vm<'_>,
    fi: usize,
    oa: &crate::opcode::OpArrayRef,
    entry: crate::jit::method_jit::MethodEntryFn,
    start: u32,
) {
    let mut countdown = crate::timer::POLL_INTERVAL;
    vm.depth += 1;
    match oa
        .jit()
        .run_compiled_method(vm, fi, entry, start as usize, &mut countdown)
    {
        Some(crate::jit::MethodRunOutcome::Returned(output)) => {
            #[cfg(test)]
            crate::jit::TEST_PENDING_FRAMES.set(crate::jit::TEST_PENDING_FRAMES.get() + 1);
            finish_pending_return(vm, fi, oa, output);
        }
        Some(crate::jit::MethodRunOutcome::ResumeAt(ip)) if vm.frames.len() > fi => {
            vm.frames[fi].ip = ip as u32;
        }
        _ => {}
    }
    vm.depth -= 1;
}

#[inline]
fn finish_pending_return(
    vm: &mut Vm<'_>,
    fi: usize,
    oa: &OpArray,
    output: crate::jit::method_jit::FramedReturn,
) {
    let frame = &vm.frames[fi];
    let used = (oa.num_slots - output.untouched) as usize;
    if frame.flags & crate::vm::fflags::CTOR != 0 {
        // NEW already holds the result and owns failed-construction cleanup.
        drop(output.value);
        vm.retire_compiled_frame(fi, used);
    } else if let Operand::Tmp(dst) = frame.ret_op {
        // A pending DO_FCALL returns to the preceding frame. Retire
        // only the live prefix, then publish the result before dtors.
        debug_assert_eq!(frame.flags & crate::vm::fflags::NESTED, 0);
        vm.retire_compiled_frame(fi, used);
        vm.frames[fi - 1].slots[dst as usize] = output.value;
    } else {
        // An unused return may run a destructor with the callee visible.
        vm.leave_frame(fi, output.value);
        return;
    }
    if vm.safepoint.get() & crate::safepoint::DTORS != 0 {
        vm.run_dtors_safe();
    }
}

/// Direct `Opcode::DoFcall` for Framed Method JIT, bypassing `jit_exec_op_slow`
/// (`oa.clone()` + `DispatchCursor` + `match op.code`).
/// Returns `0` (continue JIT at `ip + 1`), `1` (exit to interpreter at `frame.ip`),
/// or `2` (frame unwound / depth limit / child left on stack).
#[inline]
pub(in crate::jit) extern "C" fn jit_do_fcall_framed(
    vm: &mut Vm<'_>,
    fi: usize,
    ip: usize,
    op: &Op,
) -> usize {
    dispatch_framed_call(vm, fi, ip, op, false)
}

/// A fused SEND can identify a builtin while validating the pending
/// argument list. No callback intervenes before DO_FCALL on a hit.
#[inline]
fn dispatch_framed_call(
    vm: &mut Vm<'_>,
    fi: usize,
    ip: usize,
    op: &Op,
    known_builtin: bool,
) -> usize {
    let depth = fi + 1;
    if vm.frames.len() != depth {
        return 2;
    }
    debug_assert_eq!(op.code, crate::opcode::Opcode::DoFcall);
    vm.frames[fi].ip = ip as u32 + 1;
    // Classify the pending target once. Only a user body that declined
    // prepared entry needs the VM's positional-call fast path.
    let dispatch = if known_builtin {
        PendingDispatch::General
    } else {
        enter_prepared_method(vm, fi, op)
    };
    let entered_user = match dispatch {
        PendingDispatch::Entered => false,
        PendingDispatch::User => {
            vm.enter_pending_user(fi, op);
            true
        }
        PendingDispatch::Restored if vm.try_fast_do_fcall_user(fi, op) => true,
        _ => {
            vm.op_do_fcall(fi, op);
            false
        }
    };
    if vm.frames.len() == depth {
        return usize::from(vm.jit_has_pending_events());
    }
    finish_pending_child(vm, depth, entered_user)
}

/// Keep child entry and interpreter resumption off the stack of calls
/// that finish synchronously, including callback-backed builtins.
#[inline(never)]
fn finish_pending_child(vm: &mut Vm<'_>, depth: usize, entered_user: bool) -> usize {
    if vm.frames.len() < depth || vm.depth >= 24 {
        return 2;
    }
    if entered_user && vm.frames.len() == depth + 1 {
        run_pending_frame(vm, depth);
    }
    if vm.frames.len() > depth {
        vm.execute(depth);
    }
    if vm.frames.len() != depth {
        return 2;
    }
    if vm.safepoint.get() & crate::safepoint::DTORS != 0 {
        vm.run_dtors_safe();
        if vm.frames.len() != depth {
            return 2;
        }
    }
    usize::from(vm.jit_has_pending_events())
}

/// Direct positional argument send for Framed Method JIT (`SendVal` / `SendVar` / `SendVarEx`),
/// bypassing `jit_exec_op_slow` (`oa.clone()` + `DispatchCursor` + `match op.code`).
/// `argno_and_flags`: bits 0..24 = `argno` (1-based), bit 24 = `is_tmp`, bit 25 = `is_send_var_ex_cv`.
/// Returns `1` on hit, `0` on bailout to slow path.
#[inline]
pub(crate) unsafe extern "C" fn jit_send_positional_framed(
    vm: &mut Vm<'_>,
    fi: usize,
    src: *mut Zval,
    argno_and_flags: usize,
) -> usize {
    let argno = argno_and_flags & 0x00FF_FFFF;
    if argno == 0 || fi >= vm.frames.len() {
        return 0;
    }
    let state: &mut crate::vm::VmState = vm;
    let Some(call) = state.frames[fi].calls.last_mut() else {
        return 0;
    };
    if call.magic_name.is_some() {
        return 0;
    }
    let is_tmp = (argno_and_flags & (1 << 24)) != 0;
    let is_send_var_ex_cv = (argno_and_flags & (1 << 25)) != 0;
    let by_ref = call.func.arg_by_ref(argno - 1);
    let value = if by_ref {
        if !is_send_var_ex_cv {
            return 0;
        }
        let slot = unsafe { &mut *src };
        match slot {
            Zval::Ref(r) => Zval::Ref(r.clone()),
            Zval::Indirect(_) => return 0,
            _ => {
                if !crate::mem::has_reference_headroom() {
                    return 0;
                }
                Zval::Ref(crate::vm::make_ref(slot))
            }
        }
    } else if is_tmp {
        let slot = unsafe { &mut *src };
        if matches!(slot, Zval::Undef | Zval::Ref(_) | Zval::Indirect(_)) {
            return 0;
        }
        // Move the complete slot straight to its reservation without
        // merging the temporary with the cloned and by-reference cases.
        call.push_positional(&mut state.slot_pool, std::mem::take(slot));
        return 1;
    } else {
        // A literal send borrows immutable op-array storage.
        match unsafe { &*src } {
            Zval::Ref(r) if is_send_var_ex_cv => {
                let inner = r.borrow();
                if inner.is_undef() {
                    return 0;
                }
                inner.clone()
            }
            Zval::Undef | Zval::Ref(_) | Zval::Indirect(_) => return 0,
            v => v.clone(),
        }
    };
    call.push_positional(&mut state.slot_pool, value);
    1
}

/// The final positional argument following a closure, optionally passed
/// through an already resolved unary builtin.
pub(in crate::jit) struct ClosureTail {
    pub(in crate::jit) cv: u32,
    pub(in crate::jit) transform: Option<(crate::func::FastBuiltin, u32)>,
}

impl ClosureTail {
    #[inline(always)]
    fn source<'a>(
        &self,
        slots: &'a [Zval],
        target: &crate::func::Func,
        index: usize,
    ) -> Option<&'a Zval> {
        let value = &slots[self.cv as usize];
        if target.arg_by_ref(index)
            || matches!(value, Zval::Undef | Zval::Ref(_) | Zval::Indirect(_))
        {
            return None;
        }
        Some(value)
    }

    /// A nested builtin needs access to the VM after the closure SEND.
    #[inline(never)]
    fn transformed(&self, vm: &Vm<'_>, fi: usize, index: usize) -> Option<Zval> {
        let frame = &vm.frames[fi];
        let value = self.source(&frame.slots, &frame.calls.last()?.func, index)?;
        let (builtin, tmp) = self.transform?;
        if !frame.slots[tmp as usize].is_undef()
            || vm.sandbox.is_some()
            || !crate::mem::has_reference_headroom()
        {
            return None;
        }
        vm.eval_fast_fused_builtin(builtin, &[value])
    }
}

/// A fresh closure sent positionally. A fused INIT still resolves the
/// actual target before any capture is read. No closure is shared by calls.
pub(in crate::jit) struct ClosureSend {
    pub(in crate::jit) init: bool,
    pub(in crate::jit) target: Option<crate::func::FuncRef>,
    pub(in crate::jit) declaration: usize,
    pub(in crate::jit) func: crate::func::FuncRef,
    pub(in crate::jit) tmp: usize,
    pub(in crate::jit) captures: Box<[(usize, usize)]>,
    pub(in crate::jit) argument: usize,
    pub(in crate::jit) invoke: Option<(usize, Op)>,
    pub(in crate::jit) tail: Option<ClosureTail>,
}

pub(in crate::jit) extern "C" fn jit_send_closure(
    vm: &mut Vm<'_>,
    fi: usize,
    site: &ClosureSend,
) -> SlowOpResult {
    let ip = site.declaration;
    let builtin = if let Some(target) = &site.target {
        if let Some((call_ip, call)) = &site.invoke
            && site.argument == 0
            && !target.arg_by_ref(0)
            && vm.frames.len() == fi + 1
            && site.tail.as_ref().is_none_or(|tail| {
                tail.transform.is_none() && tail.source(&vm.frames[fi].slots, target, 1).is_some()
            })
            && can_fuse_opcodes(vm)
            && let Some(args) =
                crate::args::ArgumentValues::try_stack_capacity(target.num_params().clamp(4, 8))
        {
            return invoke_closure_builtin(vm, fi, site, target, *call_ip, call, args);
        }
        // Build the pending call with its final SEND reservation. Stack
        // slots are preinitialized, uncharged and invisible at length zero.
        debug_assert!(site.init);
        vm.push_resolved_call(
            fi,
            ip - 1,
            #[inline(always)]
            || {
                let args = crate::args::ArgumentValues::try_stack_capacity(
                    target.num_params().clamp(4, 8),
                )
                .map(crate::value_buffer::ValueBuffer::from_values)
                .unwrap_or_default();
                crate::vm::Call::with_args(target.clone(), args)
            },
        );
        if vm.jit_has_pending_events() {
            release_closure_reservation(vm, fi);
            return finish_committed_op(vm, fi, ip - 1);
        }
        if site.argument != 0 || target.arg_by_ref(0) {
            return resume_closure_declaration(vm, fi, site);
        }
        true
    } else {
        if site.init {
            let result = jit_begin_pending(vm, fi, ip - 1);
            if result.status != 0 || result.next_ip != ip {
                return result;
            }
        }
        let Some(call) = vm.frames[fi].calls.last() else {
            return resume_closure_declaration(vm, fi, site);
        };
        if vm.jit_has_pending_events()
            || call.magic_name.is_some()
            || call.has_named
            || call.args.len() != site.argument
            || call.func.arg_by_ref(site.argument)
        {
            return resume_closure_declaration(vm, fi, site);
        }
        matches!(call.func.body, crate::func::FuncBody::Builtin(_))
    };
    if vm.timer.armed() || crate::builtins::pcntl::asynchronous_interrupts_enabled() {
        return resume_closure_declaration(vm, fi, site);
    }
    let Some(closure) = vm.create_closure_for_send(fi, &site.func, &site.captures, site.tmp) else {
        return resume_closure_declaration(vm, fi, site);
    };
    if vm.jit_has_pending_events() {
        return finish_closure_declaration(vm, fi, site, closure);
    }
    let send = ip + 1 + site.captures.len();
    let frame = &mut vm.frames[fi];
    let pending = frame.calls.last_mut().unwrap();
    // The reserved case can send both owners through the same borrow.
    // Growth needs an event boundary and a fresh lookup of the call.
    let (pending, slots) = if pending.args.len() < pending.args.capacity() {
        pending.args.push(Zval::Obj(closure));
        (pending, &frame.slots)
    } else {
        if grow_closure_send(vm, fi, closure) {
            return finish_committed_op(vm, fi, send);
        }
        let frame = &mut vm.frames[fi];
        (frame.calls.last_mut().unwrap(), &frame.slots)
    };
    #[cfg(test)]
    crate::jit::TEST_CLOSURE_SENDS.set(crate::jit::TEST_CLOSURE_SENDS.get() + 1);
    if let Some((call_ip, call)) = &site.invoke {
        if let Some(tail) = &site.tail {
            // A rejected tail resumes after the committed closure SEND.
            let resume = SlowOpResult {
                next_ip: send + 1,
                status: 0,
            };
            let check_events = if tail.transform.is_none() {
                let Some(value) = tail.source(slots, &pending.func, site.argument + 1) else {
                    return resume;
                };
                let grew = pending.args.len() == pending.args.capacity();
                pending.args.push(value.clone());
                grew
            } else {
                let Some(value) = tail.transformed(vm, fi, site.argument + 1) else {
                    return resume;
                };
                vm.frames[fi].calls.last_mut().unwrap().args.push(value);
                true
            };
            #[cfg(test)]
            crate::jit::TEST_CLOSURE_TAILS.set(crate::jit::TEST_CLOSURE_TAILS.get() + 1);
            if check_events && vm.jit_has_pending_events() {
                return finish_committed_op(vm, fi, call_ip - 1);
            }
        }
        return SlowOpResult {
            next_ip: call_ip + 1,
            status: dispatch_framed_call(vm, fi, *call_ip, call, builtin),
        };
    }
    SlowOpResult {
        next_ip: send + 1,
        status: 0,
    }
}

#[cold]
fn grow_closure_send(vm: &mut Vm<'_>, fi: usize, closure: ZObj) -> bool {
    let state: &mut crate::vm::VmState = vm;
    let pending = state.frames[fi].calls.last_mut().unwrap();
    pending.push_positional(&mut state.slot_pool, Zval::Obj(closure));
    vm.jit_has_pending_events()
}

/// INIT through the final SEND cannot run PHP on this path. Dispatch the
/// resolved positional builtin directly without pushing a pending Call.
fn invoke_closure_builtin(
    vm: &mut Vm<'_>,
    fi: usize,
    site: &ClosureSend,
    target: &crate::func::FuncRef,
    call_ip: usize,
    op: &Op,
    mut args: crate::args::ArgumentValues,
) -> SlowOpResult {
    let init = site.declaration - 1;
    vm.frames[fi].ip = site.declaration as u32;
    let closure = match vm.create_closure_for_send(fi, &site.func, &site.captures, site.tmp) {
        Some(obj) if !vm.jit_has_pending_events() => obj,
        closure => {
            drop(args);
            vm.push_resolved_call(fi, init, || crate::vm::Call::new(target.clone()));
            return match closure {
                Some(obj) => finish_closure_declaration(vm, fi, site, obj),
                None if vm.jit_has_pending_events() => finish_committed_op(vm, fi, init),
                None => resume_slow_op(vm, fi, site.declaration),
            };
        }
    };
    args.push(Zval::Obj(closure));
    #[cfg(test)]
    crate::jit::TEST_CLOSURE_SENDS.set(crate::jit::TEST_CLOSURE_SENDS.get() + 1);
    if let Some(tail) = &site.tail {
        // The declaration only copied captures. Acquire the checked CV
        // after the closure, in SEND order, without retaining a frame borrow.
        args.push(crate::kernel::vec::clone_slot(
            &vm.frames[fi].slots[tail.cv as usize],
        ));
        #[cfg(test)]
        crate::jit::TEST_CLOSURE_TAILS.set(crate::jit::TEST_CLOSURE_TAILS.get() + 1);
    }
    vm.frames[fi].ip = call_ip as u32 + 1;
    let args = crate::value_buffer::ValueBuffer::from_values(args);
    vm.dispatch_direct_positional_builtin(fi, op, target.clone(), args);
    let status = if vm.frames.len() == fi + 1 {
        usize::from(vm.jit_has_pending_events())
    } else {
        finish_pending_child(vm, fi + 1, false)
    };
    SlowOpResult {
        next_ip: call_ip + 1,
        status,
    }
}

/// Before SEND the interpreter expects an empty, unreserved Call. Give
/// back the speculative stack range before any diagnostic or reentry.
#[cold]
fn release_closure_reservation(vm: &mut Vm<'_>, fi: usize) {
    let args = &mut vm.frames[fi].calls.last_mut().unwrap().args;
    debug_assert!(args.is_empty());
    *args = Default::default();
}

#[cold]
fn resume_closure_declaration(vm: &mut Vm<'_>, fi: usize, site: &ClosureSend) -> SlowOpResult {
    if site.target.is_some() {
        release_closure_reservation(vm, fi);
    }
    resume_slow_op(vm, fi, site.declaration)
}

/// An allocation event belongs to DECLARE, before any BIND_LEXICAL.
/// The original CVs still own every speculative copy. Release those copies
/// without queuing GC roots before a handler can change the source slots.
#[cold]
fn finish_closure_declaration(
    vm: &mut Vm<'_>,
    fi: usize,
    site: &ClosureSend,
    closure: ZObj,
) -> SlowOpResult {
    if site.target.is_some() {
        release_closure_reservation(vm, fi);
    }
    if !site.captures.is_empty() {
        Vm::closure_data(&closure, |data| {
            crate::vm::gc::suppress_roots(|| data.statics.borrow_mut().fill(Zval::Undef));
        });
    }
    vm.frames[fi].slots[site.tmp] = Zval::Obj(closure);
    finish_committed_op(vm, fi, site.declaration)
}

/// Transfer a positional prefix or tail without entering the dispatcher
/// between sends. An incomplete run resumes at its first unconsumed operand.
pub(in crate::jit) extern "C" fn jit_positional_run<const INIT: bool>(
    vm: &mut Vm<'_>,
    fi: usize,
    ip: usize,
    next: usize,
    invoke: Option<&Op>,
) -> SlowOpResult {
    let start = ip + usize::from(INIT);
    if INIT {
        let result = jit_begin_pending(vm, fi, ip);
        if result.status != 0 || result.next_ip != start {
            return result;
        }
    }
    let mut pos = start;
    if can_fuse_opcodes(vm) {
        let state: &mut crate::vm::VmState = vm;
        let frame = &mut state.frames[fi];
        let oa = frame.oa.as_ref().unwrap();
        let end = next - usize::from(invoke.is_some());
        if let Some(call) = frame.calls.last_mut()
            && !call.has_named
            && call.named.is_none()
            && call.magic_name.is_none()
            && call.args.len() + 1 == (oa.ops[start].ext & crate::compile::expr::SEND_ARGS) as usize
            && call
                .func
                .accepts_positional_values(call.args.len() + end - start)
        {
            for send in &oa.ops[start..end] {
                let value = match send.op1 {
                    Operand::Const(i) => &oa.literals[i as usize],
                    Operand::Cv(i) | Operand::Tmp(i) => &frame.slots[i as usize],
                    _ => unreachable!(),
                };
                if matches!(value, Zval::Undef | Zval::Indirect(_) | Zval::Ref(_)) {
                    break;
                }
                let grow = call.args.len() == call.args.capacity();
                let value = if let Operand::Tmp(i) = send.op1 {
                    std::mem::take(&mut frame.slots[i as usize])
                } else {
                    crate::kernel::vec::clone_slot(value)
                };
                call.push_positional(&mut state.slot_pool, value);
                pos += 1;
                // Only buffer growth can allocate. Preserve the SEND
                // location for an OOM or pending collection.
                if grow
                    && (state.safepoint.get() != 0
                        || state.delayed_oom.is_some()
                        || crate::builtins::pcntl::interrupt_requested())
                {
                    return finish_committed_op(vm, fi, pos - 1);
                }
            }
            if pos == end {
                #[cfg(test)]
                crate::jit::TEST_SEND_RUNS.set(crate::jit::TEST_SEND_RUNS.get() + 1);
                if let Some(call) = invoke {
                    let status = jit_do_fcall_framed(vm, fi, end, call);
                    return SlowOpResult {
                        next_ip: next,
                        status,
                    };
                }
                frame.ip = next as u32;
                return SlowOpResult {
                    next_ip: next,
                    status: 0,
                };
            }
        }
    }
    let (next_ip, status) = vm.exec_single_op_for_jit(fi, pos, Vm::try_jit_dispatch);
    SlowOpResult { next_ip, status }
}

/// Complete the final positional SEND and its DO_FCALL in one bridge.
/// A miss still owns the source. After a committed SEND, buffer growth
/// can require an event check at the SEND before the call may run.
pub(in crate::jit) unsafe extern "C" fn jit_send_and_call_framed(
    vm: &mut Vm<'_>,
    fi: usize,
    src: *mut Zval,
    flags: usize,
    ip: usize,
    call: &Op,
) -> SlowOpResult {
    // SAFETY: the emitter supplies the same live operand and flags as a
    // standalone send. Only temporary and by-reference CV sends can write.
    if unsafe { jit_send_positional_framed(vm, fi, src, flags) } == 0 {
        return resume_slow_op(vm, fi, ip);
    }
    if vm.jit_has_pending_events() {
        return finish_committed_op(vm, fi, ip);
    }
    SlowOpResult {
        next_ip: ip + 2,
        status: jit_do_fcall_framed(vm, fi, ip + 1, call),
    }
}

/// Flag in `FramedCallTarget::argc_and_resume` (bit 60): receiver is `$this`
/// (implicit_this), so `Frame` borrows it without triggering `gc_possible_root`.
pub(crate) const FRAMED_CALL_IMPLICIT_THIS: usize = 1usize << 60;
/// Flag in `FramedCallTarget::argc_and_resume` (bit 61): caller already ran a
/// side-effecting nested call, so this call must complete (never return `0`).
pub(crate) const FRAMED_CALL_MUST_COMPLETE: usize = 1usize << 61;
/// Flag in `FramedCallTarget::argc_and_resume` (bit 62): `this_obj` points to
/// a `Tmp` `Zval` slot holding the receiver `ZObj`; move it out after guards.
pub(crate) const FRAMED_CALL_MOVE_THIS: usize = 1usize << 62;
/// Flag in `FramedCallTarget::argc_and_resume` (bit 63): constructor call (`fflags::CTOR`).
pub(crate) const FRAMED_CALL_IS_CTOR: usize = 1usize << 63;

/// Direct call packet for a framed caller. The callee can publish a
/// frameless entry between emission and dispatch.
#[repr(C)]
pub(crate) struct FramedCallTarget {
    pub(crate) func: *const crate::func::FuncRef,
    pub(crate) oa: *const crate::opcode::OpArrayRef,
    pub(crate) this_obj: *const ZObject,
    pub(crate) call_line: u32,
    pub(crate) out_ret: *mut Zval,
    /// Bits 63..60 hold flags, 47..40 the temporary send mask, 39..32
    /// the argument count and 31..0 the caller resume IP.
    pub(crate) argc_and_resume: usize,
    // Only the positional prefix is initialized by the caller.
    pub(crate) argv: [std::mem::MaybeUninit<*const Zval>; 8],
}

impl FramedCallTarget {
    #[inline]
    fn argc(&self) -> usize {
        (self.argc_and_resume >> 32) & 0xff
    }

    #[inline]
    unsafe fn arguments(&self) -> &[*const Zval] {
        // SAFETY: the emitter writes exactly argc pointers into this packet.
        debug_assert!(self.argc() <= self.argv.len());
        unsafe { std::slice::from_raw_parts(self.argv.as_ptr().cast(), self.argc()) }
    }

    /// Called once per positional send after the last replay guard.
    /// SAFETY: The emitter supplies a distinct writable caller slot for
    /// each marked temporary. Other operands may alias and are read only.
    #[inline]
    unsafe fn take_argument(&self, index: usize, ptr: *const Zval) -> Zval {
        if self.argc_and_resume & (1 << (40 + index)) != 0 {
            std::mem::take(unsafe { &mut *ptr.cast_mut() })
        } else {
            crate::kernel::vec::clone_slot(unsafe { &*ptr })
        }
    }
}

#[cold]
#[inline(never)]
unsafe fn jit_call_user_framed_must_complete(
    vm: &mut Vm<'_>,
    fi: usize,
    target: &FramedCallTarget,
    func: &crate::func::FuncRef,
) -> usize {
    let move_this = target.argc_and_resume & FRAMED_CALL_MOVE_THIS != 0;
    let is_ctor = target.argc_and_resume & FRAMED_CALL_IS_CTOR != 0;
    let caller_resume_ip = target.argc_and_resume as u32;
    if vm.safepoint.get() & crate::safepoint::DTORS != 0 {
        vm.run_dtors_safe();
    }
    if vm.exception.is_some()
        || vm.exiting
        || vm.bailout
        || vm.abandoning
        || vm.delayed_oom.is_some()
    {
        return METHOD_EXIT_FRAME_DONE;
    }
    let this = if target.this_obj.is_null() {
        None
    } else if move_this {
        let slot = unsafe { &mut *(target.this_obj as *mut Zval) };
        match std::mem::take(slot) {
            Zval::Obj(o) => Some(o),
            _ => return METHOD_EXIT_FRAME_DONE,
        }
    } else {
        let abi = ZvalAbi::get();
        let rc_ptr = (target.this_obj as usize) - (abi.zobj_rc_delta as usize);
        let borrowed =
            std::mem::ManuallyDrop::new(unsafe { std::mem::transmute::<usize, ZObj>(rc_ptr) });
        Some((*borrowed).clone())
    };
    let mut call = crate::vm::Call::new(func.clone());
    call.called_scope = this
        .as_ref()
        .map(|o| o.ce().clone())
        .or_else(|| func.scope.map(crate::class::class_by_id));
    call.this = this;
    call.is_ctor = is_ctor;
    let argv = unsafe { target.arguments() };
    let args: Vec<Zval> = argv
        .iter()
        .enumerate()
        .map(|(i, &p)| {
            let v = unsafe { target.take_argument(i, p) };
            if v.is_undef() { Zval::Null } else { v }
        })
        .collect();
    if fi < vm.frames.len() {
        vm.frames[fi].ip = caller_resume_ip;
    }
    match vm.invoke_call(call, args) {
        Some(value) => unsafe { finish_direct_call(vm, fi, target.out_ret, value) },
        None => METHOD_EXIT_FRAME_DONE,
    }
}

#[inline(always)]
fn can_push_direct_frame(vm: &Vm<'_>) -> bool {
    !vm.jit_has_pending_events() && vm.jit_frame_context_available()
}

#[derive(Clone, Copy)]
pub(in crate::jit) enum ShortReceiver {
    None,
    This,
    Local(u32),
    Constructor(u32),
    Temporary(u32),
}

/// The guarded target fixes lexical scope. The live receiver still supplies
/// the called class, including for inherited methods.
pub(in crate::jit) struct ShortCall {
    pub(in crate::jit) func: crate::func::FuncRef,
    pub(in crate::jit) oa: crate::opcode::OpArrayRef,
    pub(in crate::jit) scope: Option<std::rc::Rc<crate::class::ClassEntry>>,
    pub(in crate::jit) entry: u32,
    pub(in crate::jit) resume: u32,
    pub(in crate::jit) line: u32,
    pub(in crate::jit) receiver: ShortReceiver,
    pub(in crate::jit) moves: u8,
}

/// Receive up to two positional sends in registers. The caller has checked
/// the receiver and all values, and can still replay INIT on a guard miss.
///
/// # Safety
/// The first N argument pointers are live. Each move denotes a distinct
/// writable TMP. The result is a separate, write-only scratch slot.
pub(in crate::jit) unsafe extern "C" fn jit_call_short<const N: usize>(
    vm: &mut Vm<'_>,
    fi: usize,
    site: &ShortCall,
    out: *mut Zval,
    first: *const Zval,
    second: *const Zval,
) -> usize {
    unsafe { call_fixed(vm, fi, site, out, &[first, second][..N]) }
}

/// Wider signatures pass just the operand addresses. The guarded arm
/// supplies all frame metadata, including scope and the prepared entry.
///
/// # Safety
/// The caller supplies 3..=8 live pointers with the same ownership and
/// destination guarantees as `jit_call_short`.
pub(in crate::jit) unsafe extern "C" fn jit_call_wide(
    vm: &mut Vm<'_>,
    fi: usize,
    site: &ShortCall,
    out: *mut Zval,
    argv: *const *const Zval,
    argc: usize,
) -> usize {
    debug_assert!((3..=8).contains(&argc));
    let args = unsafe { std::slice::from_raw_parts(argv, argc) };
    unsafe { call_fixed(vm, fi, site, out, args) }
}

/// A stack reservation is already entirely Undef. Expose its full length
/// before joining the heap path so the stack case needs no tail checks.
#[inline(always)]
fn direct_slots(vm: &mut Vm<'_>, count: usize) -> crate::value_buffer::ValueBuffer {
    if let Some(mut values) = crate::args::ArgumentValues::try_stack_capacity(count) {
        values.resize_undef(count);
        crate::value_buffer::ValueBuffer::from_values(values)
    } else if count == 0 {
        crate::value_buffer::ValueBuffer::new()
    } else {
        direct_heap_slots(vm, count)
    }
}

#[cold]
#[inline(never)]
fn direct_heap_slots(vm: &mut Vm<'_>, count: usize) -> crate::value_buffer::ValueBuffer {
    let mut slots = vm.slot_pool.acquire(count);
    slots.resize_undef(count);
    slots
}

/// Copy or transfer each send directly into fresh slots. The emitter
/// supplies a distinct writable TMP for each set bit in the move mask.
#[inline(always)]
unsafe fn install_sends(slots: &mut [Zval], args: &[*const Zval], mut moves: u8) {
    for (dst, &arg) in slots[..args.len()].iter_mut().zip(args) {
        if moves & 1 != 0 {
            let moved = std::mem::take(unsafe { &mut *arg.cast_mut() });
            crate::jit::OpArrayJit::install_argument(dst, moved);
        } else {
            let copy = crate::kernel::vec::clone_slot(unsafe { &*arg });
            crate::jit::OpArrayJit::install_argument(dst, copy);
        }
        moves >>= 1;
    }
}

#[inline(always)]
unsafe fn call_fixed(
    vm: &mut Vm<'_>,
    fi: usize,
    site: &ShortCall,
    out: *mut Zval,
    args: &[*const Zval],
) -> usize {
    if vm.frames.len() != fi + 1 || !can_push_direct_frame(vm) {
        return 0;
    }
    // Carry the receiver's frame flags with the owner across compilation
    // and slot allocation. The frame installer need not decode the site again.
    use crate::vm::fflags;
    let caller = &mut vm.frames[fi];
    let (this, flags) = match site.receiver {
        ShortReceiver::None => (None, 0),
        ShortReceiver::This => {
            let Some(receiver) = caller.this.as_ref() else {
                return 0;
            };
            (Some(receiver.clone()), fflags::BORROWED_THIS)
        }
        ShortReceiver::Local(i) | ShortReceiver::Constructor(i) => {
            let Zval::Obj(receiver) = &caller.slots[i as usize] else {
                return 0;
            };
            let flags = if matches!(site.receiver, ShortReceiver::Constructor(_)) {
                // NEW can allocate after the value guards. Recheck before taking any owner.
                if args.iter().any(|&arg| {
                    matches!(
                        unsafe { &*arg },
                        Zval::Undef | Zval::Ref(_) | Zval::Indirect(_)
                    )
                }) {
                    return 0;
                }
                fflags::CTOR
            } else {
                0
            };
            (Some(receiver.clone()), flags)
        }
        ShortReceiver::Temporary(i) => {
            // All guards have passed. Transfer this owner exactly once, even
            // when the return value will reuse the receiver's slot.
            let slot = &mut caller.slots[i as usize];
            if !matches!(slot, Zval::Obj(_)) {
                return 0;
            }
            let Zval::Obj(receiver) = std::mem::take(slot) else {
                unreachable!()
            };
            (Some(receiver), 0)
        }
    };
    // No guard can replay INIT once the receiver has transferred. Publish
    // the resume point while the caller is still borrowed.
    caller.ip = site.resume;
    let oa = &site.oa;
    // Published and paused entries both skip the compilation state borrow.
    oa.jit()
        .maybe_compile_frameless(vm, &site.func, oa, site.scope.as_ref(), this.as_ref());
    #[cfg(test)]
    crate::jit::TEST_SHORT_CALLS.set(crate::jit::TEST_SHORT_CALLS.get() + 1);
    let argc = args.len();
    let mut slots = direct_slots(vm, oa.num_slots as usize);
    unsafe { install_sends(&mut slots, args, site.moves) };
    let call = DirectCall {
        this,
        flags,
        slots,
        argc,
        #[cfg(test)]
        must_complete: false,
    };
    let target = DirectFrame {
        func: &site.func,
        oa,
        scope: site.scope.as_ref().map(Cow::Borrowed),
        entry: site.entry,
        line: site.line,
        extra: false,
    };
    unsafe { call.run(vm, fi, target, out) }
}

/// Execute a user function/method directly from a Framed Method JIT caller
/// without creating a `Call` or going through `op_init_*` / `op_send` / `op_do_fcall`.
///
/// Returns:
/// - `0` = bailout before side effects (caller replays from `INIT`)
/// - `METHOD_EXIT_RETURN` = normal return (`*target.out_ret` written)
/// - `METHOD_EXIT_FRAME_DONE` = frame unwound / exception / exit / bailout
pub(crate) unsafe extern "C" fn jit_call_user_framed_direct(
    vm: *mut Vm<'_>,
    fi: usize,
    target_ptr: *const FramedCallTarget,
) -> usize {
    let vm = unsafe { &mut *vm };
    let target = unsafe { &*target_ptr };
    let func = unsafe { &*target.func };
    let oa = unsafe { &*target.oa };
    let implicit_this = target.argc_and_resume & FRAMED_CALL_IMPLICIT_THIS != 0;
    let must_complete = target.argc_and_resume & FRAMED_CALL_MUST_COMPLETE != 0;
    let move_this = target.argc_and_resume & FRAMED_CALL_MOVE_THIS != 0;
    let is_ctor = target.argc_and_resume & FRAMED_CALL_IS_CTOR != 0;
    let argc = target.argc();
    let caller_resume_ip = target.argc_and_resume as u32;
    if vm.frames.len() != fi + 1 || !can_push_direct_frame(vm) {
        if must_complete {
            return unsafe { jit_call_user_framed_must_complete(vm, fi, target, func) };
        }
        return 0;
    }
    let num_params = func.num_params();
    if argc > num_params && (func.is_variadic() || argc > num_params + 1) {
        if must_complete {
            return unsafe { jit_call_user_framed_must_complete(vm, fi, target, func) };
        }
        return 0;
    }
    let argv = unsafe { target.arguments() };
    // Ordinary sends have just passed emit_guard_user_arg. Only a
    // nested call can commit the outer call without those guards. Keep
    // the scan after NEW as well, since it allocates between guard and call.
    let invalid = || {
        argv.iter().any(|&p| {
            matches!(
                unsafe { &*p },
                Zval::Undef | Zval::Ref(_) | Zval::Indirect(_)
            )
        })
    };
    if must_complete || is_ctor {
        if invalid() {
            if must_complete {
                return unsafe { jit_call_user_framed_must_complete(vm, fi, target, func) };
            }
            return 0;
        }
    } else {
        debug_assert!(!invalid());
    }
    let this = if target.this_obj.is_null() {
        None
    } else if move_this {
        let slot = unsafe { &mut *(target.this_obj as *mut Zval) };
        let Zval::Obj(o) = std::mem::take(slot) else {
            return 0;
        };
        Some(o)
    } else {
        let abi = ZvalAbi::get();
        let rc_ptr = (target.this_obj as usize) - (abi.zobj_rc_delta as usize);
        let borrowed =
            std::mem::ManuallyDrop::new(unsafe { std::mem::transmute::<usize, ZObj>(rc_ptr) });
        Some((*borrowed).clone())
    };
    // Inherited methods can usually resolve their declaring class from
    // the receiver's parent chain without consulting the class arena.
    let scope = func
        .scope
        .map(|sid| vm.resolve_scope_ce(fi, sid, this.as_ref().map(ZObj::ce)));
    // Allow hot callees invoked through `jit_call_user_framed_direct` to
    // graduate to the frameless ABI so subsequent calls bypass this helper.
    oa.jit()
        .maybe_compile_frameless(vm, func, oa, scope.as_ref(), this.as_ref());
    let extra = argc > num_params;
    let count = oa.num_slots as usize;
    let capacity = count + usize::from(extra);
    let mut slots = direct_slots(vm, capacity);
    let moves = (target.argc_and_resume >> 40) as u8;
    unsafe { install_sends(&mut slots, argv, moves) };
    if extra {
        slots.swap(num_params, count);
    }
    vm.frames[fi].ip = caller_resume_ip;
    let call = DirectCall {
        this,
        flags: (u32::from(implicit_this) * crate::vm::fflags::BORROWED_THIS)
            | (u32::from(is_ctor) * crate::vm::fflags::CTOR),
        slots,
        argc,
        #[cfg(test)]
        must_complete,
    };
    let frame = DirectFrame {
        func,
        oa,
        scope: scope.map(Cow::Owned),
        entry: func.positional_entry(argc as u32),
        line: target.call_line,
        extra,
    };
    unsafe { call.run(vm, fi, frame, target.out_ret) }
}

/// Keep the allocation for an owning extra argument off the ordinary
/// positional path. A scalar can stay in the reservation's last slot.
#[inline(never)]
fn install_extra_argument(frame: &mut crate::vm::Frame, count: usize) {
    if crate::vm::Call::extra_scalar(&frame.slots, count) {
        frame.flags |= crate::vm::fflags::EXTRA_SCALAR;
    } else {
        frame.args.push(frame.slots.pop().unwrap());
    }
}

/// A fixed site pins its lexical class through native entry. Only a real
/// frame needs a clone. Packet calls transfer their resolved handle.
struct DirectFrame<'a> {
    func: &'a crate::func::FuncRef,
    oa: &'a crate::opcode::OpArrayRef,
    scope: Option<Cow<'a, std::rc::Rc<crate::class::ClassEntry>>>,
    entry: u32,
    line: u32,
    // Only packet calls can supply a surplus argument. Keep this fact
    // independent of the owners returned by a declined frameless entry.
    extra: bool,
}

/// The caller has published its resume IP and transferred all sends. A
/// declined native entry must leave these owners ready for the frame.
struct DirectCall {
    this: Option<ZObj>,
    flags: u32,
    slots: crate::value_buffer::ValueBuffer,
    argc: usize,
    #[cfg(test)]
    must_complete: bool,
}

#[cfg(test)]
thread_local! {
    static DIRECT_ENTRIES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl DirectCall {
    /// The output is the caller's write-only return scratch through reentry.
    #[inline(always)]
    unsafe fn run(
        self,
        vm: &mut Vm<'_>,
        fi: usize,
        target: DirectFrame<'_>,
        out: *mut Zval,
    ) -> usize {
        use crate::vm::fflags;

        let DirectFrame {
            func,
            oa,
            scope,
            entry,
            line,
            extra,
        } = target;
        let num_args = self.argc as u32;
        // Materialization reconstructs the called scope from the receiver
        // or declaration. Failed construction with a destructor needs NEW's
        // live range and the ordinary frame cleanup.
        // Pass `self` by value into the cold helper so the hot framed path
        // never takes `&mut self` and keeps `slots`/`this` out of stack spills.
        let call = if oa.jit().frameless_entry.get() != 0 && !extra {
            match unsafe {
                self.try_run_frameless_reserved(vm, fi, func, oa, scope.as_deref(), out)
            } {
                Ok(status) => return status,
                Err(call) => call,
            }
        } else {
            self
        };

        vm.frames.push_with(
            #[inline(always)]
            move || {
                let mut frame = crate::vm::Frame::with_slots_and_scope(
                    func.clone(),
                    Some(oa.clone()),
                    call.slots,
                    scope.map(Cow::into_owned),
                );
                frame.called_scope = match &call.this {
                    Some(receiver) => Some(receiver.ce().clone()),
                    None => frame.scope.clone(),
                };
                frame.ip = entry;
                frame.num_args = num_args;
                frame.this = call.this;
                frame.flags = fflags::NESTED | call.flags;
                frame.call_line = line;
                frame
            },
        );
        if extra {
            install_extra_argument(&mut vm.frames[fi + 1], oa.num_slots as usize);
        }
        unsafe { run_direct_frame(vm, fi, oa, entry, func.scope, out) }
    }

    #[cold]
    #[inline(never)]
    unsafe fn try_run_frameless_reserved(
        mut self,
        vm: &mut Vm<'_>,
        fi: usize,
        func: &crate::func::FuncRef,
        oa: &crate::opcode::OpArrayRef,
        scope: Option<&std::rc::Rc<crate::class::ClassEntry>>,
        out: *mut Zval,
    ) -> Result<usize, Self> {
        use crate::jit::FramelessCallOutcome;
        use crate::vm::fflags;
        let is_ctor = self.flags & fflags::CTOR != 0;
        if vm.frames.len() >= vm.frames.capacity()
            || func.is_closure()
            || (self.this.is_none() && scope.is_some() && !func.is_static())
            || (is_ctor
                && !self
                    .this
                    .as_ref()
                    .is_some_and(|o| o.ce().magic.dtor.is_none()))
        {
            return Err(self);
        }
        match oa.jit().try_call_reserved(
            vm,
            func,
            oa,
            scope,
            &mut self.this,
            self.flags & fflags::BORROWED_THIS != 0,
            is_ctor,
            &mut self.slots,
            self.argc,
        ) {
            FramelessCallOutcome::Skipped(()) => Err(self),
            FramelessCallOutcome::Unwound => Ok(METHOD_EXIT_FRAME_DONE),
            FramelessCallOutcome::Returned(value) => {
                #[cfg(test)]
                {
                    DIRECT_ENTRIES.set(DIRECT_ENTRIES.get() + 1);
                    if self.must_complete {
                        crate::jit::TEST_COMMITTED_ENTRIES
                            .set(crate::jit::TEST_COMMITTED_ENTRIES.get() + 1);
                    }
                }
                drop(self.slots);
                if vm.safepoint.get() & crate::safepoint::DTORS != 0 {
                    vm.run_dtors_safe();
                }
                Ok(unsafe { finish_direct_call(vm, fi, out, value) })
            }
        }
    }
}

/// Inline entry into the frame installer so the slot pointer and receiver
/// are still available. Share the uncommon VM and compilation paths.
#[inline(always)]
unsafe fn run_direct_frame(
    vm: &mut Vm<'_>,
    fi: usize,
    oa: &crate::opcode::OpArrayRef,
    entry: u32,
    scope_id: Option<ClassId>,
    out: *mut Zval,
) -> usize {
    let child_fi = fi + 1;
    let jit = oa.jit();
    // Native returns use their own packet. Leave an empty interpreter
    // result in place, even across nested compiled calls.
    let value = if vm.nested_ret.is_null()
        && vm.jit_materialization_depth < crate::jit::MAX_MATERIALIZATION_DEPTH
        && let Some(fast_fn) = jit.fast_method_entry(scope_id)
    {
        // Both empty sentinels can be replaced without a drop. Keep a
        // single native entry sequence and carry only the original tag.
        let restore_null = matches!(vm.nested_ret, Zval::Null);
        if restore_null {
            std::mem::forget(std::mem::take(&mut vm.nested_ret));
        }
        let mut timeout_countdown = crate::timer::POLL_INTERVAL;
        let outcome = jit.run_compiled_method(
            vm,
            child_fi,
            fast_fn,
            entry as usize,
            &mut timeout_countdown,
        );
        let saved_nested = if restore_null {
            Zval::Null
        } else {
            Zval::Undef
        };
        direct_frame_result(vm, child_fi, oa, saved_nested, outcome)
    } else {
        run_direct_fallback(vm, child_fi, oa, entry)
    };
    unsafe { finish_direct_call(vm, fi, out, value) }
}

/// Keep the compilation and refresh path's return packet off the native
/// return path. Only the final PHP value crosses this boundary.
#[inline(never)]
fn run_direct_fallback(
    vm: &mut Vm<'_>,
    child_fi: usize,
    oa: &crate::opcode::OpArrayRef,
    entry: u32,
) -> Zval {
    let saved_nested = std::mem::take(&mut vm.nested_ret);
    let mut countdown = crate::timer::POLL_INTERVAL;
    let outcome = oa
        .jit()
        .try_method_jit(vm, child_fi, oa, entry as usize, true, &mut countdown);
    direct_frame_result(vm, child_fi, oa, saved_nested, outcome)
}

#[inline(always)]
fn direct_frame_result(
    vm: &mut Vm<'_>,
    child_fi: usize,
    oa: &crate::opcode::OpArrayRef,
    saved_nested: Zval,
    outcome: Option<crate::jit::MethodRunOutcome>,
) -> Zval {
    match outcome {
        Some(crate::jit::MethodRunOutcome::Returned(crate::jit::method_jit::FramedReturn {
            value,
            untouched,
            ..
        })) => {
            let used = (oa.num_slots - untouched) as usize;
            vm.retire_compiled_frame(child_fi, used);
            if vm.safepoint.get() & crate::safepoint::DTORS != 0 {
                vm.run_dtors_safe();
            }
            // Only reentrant execution can leave an interpreter result
            // here. Restore the caller first, then retire any live owner.
            if vm.nested_ret.is_undef() {
                std::mem::forget(std::mem::replace(&mut vm.nested_ret, saved_nested));
            } else {
                restore_nested_result(vm, saved_nested);
            }
            return value;
        }
        Some(crate::jit::MethodRunOutcome::FrameDone) => {}
        // Match the exits separately so the native path never has to
        // repack a FramedReturn into another optional outcome for resumption.
        Some(crate::jit::MethodRunOutcome::ResumeAt(ip)) => {
            resume_direct_frame(vm, child_fi, Some(ip))
        }
        None => resume_direct_frame(vm, child_fi, None),
    }
    // A return through the VM delivers its value in nested_ret instead.
    std::mem::replace(&mut vm.nested_ret, saved_nested)
}

#[cold]
fn restore_nested_result(vm: &mut Vm<'_>, saved: Zval) {
    drop(std::mem::replace(&mut vm.nested_ret, saved));
}

#[inline(never)]
fn resume_direct_frame(vm: &mut Vm<'_>, child_fi: usize, ip: Option<usize>) {
    if let Some(ip) = ip
        && let Some(child) = vm.frames.get_mut(child_fi)
    {
        child.ip = ip as u32;
    }
    vm.execute(child_fi);
}

/// Both entry paths must finish at the original caller. The caller owns
/// output storage for the entire synchronous call. It need not be
/// initialized on paths that only read it after METHOD_EXIT_RETURN.
#[inline(always)]
unsafe fn finish_direct_call(vm: &Vm<'_>, fi: usize, out: *mut Zval, value: Zval) -> usize {
    // These are all local fields. Combine the stop flags before branching
    // so every successful return has a single publication point.
    let stopped = super::slots::return_interrupted(vm) | (vm.frames.len() != fi + 1);
    if stopped {
        return discard_direct_result(value);
    }
    unsafe { out.write(value) };
    METHOD_EXIT_RETURN
}

/// An unwound caller has no destination. Release the unpublished value
/// with its normal destructor, outside each fixed-arity return path.
#[cold]
fn discard_direct_result(value: Zval) -> usize {
    drop(value);
    METHOD_EXIT_FRAME_DONE
}

/// A class owns the method table and its op arrays throughout the request.
/// Cache the address of the publication cell so a pause, scope conflict or
/// recompile takes effect on the very next dispatch. Class IDs fit in u32,
/// leaving usize::MAX available for an empty line, including for class zero.
#[repr(C)]
#[derive(Clone, Copy)]
pub(in crate::jit) struct MethodLink {
    pub(in crate::jit) class: usize,
    index: usize,
    pub(in crate::jit) entry_slot: usize,
    pub(in crate::jit) layout: usize,
}

impl Default for MethodLink {
    fn default() -> Self {
        Self {
            class: usize::MAX,
            index: 0,
            entry_slot: 0,
            layout: 0,
        }
    }
}

pub(in crate::jit) const METHOD_LINKS: usize = 8;
pub(in crate::jit) type FramedLinks = [std::cell::Cell<[usize; 2]>; METHOD_LINKS];

/// A compiled site fixes the literal name, caller scope and positional
/// sends. Linked class tables keep stable indices for the request. Never
/// cache a receiver, a native entry or a private ancestor substitution.
pub(in crate::jit) struct MethodSite {
    pub(in crate::jit) cold_cache: Option<(*const crate::opcode::ClassMemberCache, u32)>,
    pub(in crate::jit) name: ZStr,
    pub(in crate::jit) scope: Option<ClassId>,
    pub(in crate::jit) nargs: usize,
    pub(in crate::jit) entries: [std::cell::Cell<MethodLink>; METHOD_LINKS],
    // Only framed callers need these two stable table addresses. Keep the
    // native lookup stride unchanged and invalidate both rows together.
    pub(in crate::jit) framed: Option<Box<FramedLinks>>,
}

/// Resolve a receiver outside the emitted arms. Return 1 for a native
/// entry and slot counts, 2 for framed FuncRef and OpArrayRef addresses,
/// or 0 to replay INIT in the VM. The output occupies two scratch words.
pub(in crate::jit) unsafe extern "C" fn jit_prepare_method_call(
    vm: *mut Vm<'_>,
    obj_ptr: *const ZObject,
    site: &MethodSite,
    out: *mut [usize; 2],
) -> usize {
    #[cfg(test)]
    crate::jit::TEST_METHOD_RESOLUTIONS.set(crate::jit::TEST_METHOD_RESOLUTIONS.get() + 1);
    let vm = unsafe { &mut *vm };
    if vm.sandbox.is_some() || (vm.timer.armed() && vm.timer.expired()) {
        return 0;
    }
    let obj = unsafe { &*obj_ptr };
    let ce = &obj.ce;
    if ce.has_internal_handlers {
        return 0;
    }
    use crate::func::acc;
    let row = ce.id as usize % site.entries.len();
    let slot = &site.entries[row];
    let link = slot.get();
    let cached = link.class == ce.id as usize;
    let (index, table_method) = if cached {
        let Some((_, method)) = ce.methods.get_index(link.index) else {
            return 0;
        };
        (link.index, method)
    } else {
        let Some((index, _, method)) = ce.methods.get_full(&site.name) else {
            return 0;
        };
        (index, method)
    };
    let is_public_direct = table_method.flags & (acc::PPP_MASK | acc::CHANGED) == acc::PUBLIC;
    let resolved;
    let m = if cached || is_public_direct {
        table_method
    } else {
        let scope = site.scope.map(crate::class::class_by_id);
        let crate::vm::objects::MethodLookup::Found(method) =
            vm.resolve_known_method(ce, &site.name, table_method, scope.as_ref())
        else {
            return 0;
        };
        resolved = method;
        &resolved
    };
    if m.flags & (acc::STATIC | acc::ABSTRACT | acc::DEPRECATED | acc::NODISCARD) != 0 {
        return 0;
    }
    let crate::func::FuncBody::User(callee_oa) = &m.body else {
        return 0;
    };
    let num_params = m.num_params();
    if num_params > callee_oa.num_slots as usize
        || !m.accepts_positional_values(site.nargs.min(num_params))
    {
        return 0;
    }
    // Mirror find_instance_method_in_frame: a scoped lookup can select
    // a different private method from the one in the receiver's table.
    let cacheable = cached
        || is_public_direct
        || (site.scope.is_some() && crate::func::FuncRef::ptr_eq(m, table_method));
    if !cached && cacheable {
        if let Some(framed) = &site.framed {
            framed[row].set([0; 2]);
        }
        slot.set(MethodLink {
            class: ce.id as usize,
            index,
            ..Default::default()
        });
        if is_public_direct && let Some((cache, id)) = site.cold_cache {
            // The caller's op array owns this native site and outlives
            // its code. Let the next compilation see receivers first
            // resolved by the native lookup, just as on a VM cache miss.
            let cache = unsafe { &*cache };
            if cache.get_named(id).is_none() {
                cache.insert(id, ce.id, index);
            }
        }
    }
    let mut entry = callee_oa.jit().frameless_entry.get();
    if entry != 0 && !callee_oa.jit().check_or_bind_scope(m.scope) {
        entry = 0;
    }
    // A paused or unsupported target cannot publish a new entry. Avoid
    // rescanning its bytecode for eligibility on every receiver miss.
    if entry == 0
        && matches!(
            *callee_oa.jit().frameless_state.borrow(),
            crate::jit::FramelessState::Cold
        )
    {
        let callee_scope = match m.scope {
            Some(sid) if sid == ce.id => Some(ce.clone()),
            Some(sid) => Some(crate::class::class_by_id(sid)),
            None => None,
        };
        callee_oa
            .jit()
            .compile_frameless_now(vm, m, callee_oa, callee_scope, None);
        entry = callee_oa.jit().frameless_entry.get();
    }
    if entry == 0 {
        if let Some(framed) = &site.framed
            && is_public_direct
            && crate::jit::method_jit::is_framed_direct_eligible(m, callee_oa)
        {
            // Only direct table entries live as long as the class. A
            // private ancestor substitution could point at a local clone.
            let target = [
                std::ptr::from_ref(table_method) as usize,
                std::ptr::from_ref(callee_oa) as usize,
            ];
            // A later publication must belong to the same trait scope.
            if callee_oa.jit().check_or_bind_scope(m.scope) {
                framed[row].set(target);
                slot.set(MethodLink {
                    class: ce.id as usize,
                    index,
                    entry_slot: callee_oa.jit().frameless_entry_ptr() as usize,
                    layout: (num_params << 32) | callee_oa.num_slots as usize,
                });
            }
            unsafe { out.write(target) };
            return 2;
        }
        return 0;
    }
    let layout = (num_params << 32) | callee_oa.num_slots as usize;
    if cacheable {
        slot.set(MethodLink {
            class: ce.id as usize,
            index,
            entry_slot: callee_oa.jit().frameless_entry_ptr() as usize,
            layout,
        });
    }
    unsafe { out.write([entry, layout]) };
    1
}

/// The called class is stable for this activation, including after an
/// interpreter round trip. Reserve zero for frames without a called class.
pub(crate) extern "C" fn jit_called_scope(vm: &Vm<'_>, fi: usize) -> usize {
    vm.frames[fi]
        .called_scope
        .as_ref()
        .map_or(0, |ce| ce.id as usize + 1)
}

/// The active frame carries the late-bound class, including forwarded static
/// calls and rebound closures. Never cache this answer on the shared op array.
pub(crate) extern "C" fn jit_static_return_matches(vm: &Vm<'_>, fi: usize, slot: usize) -> usize {
    let frame = &vm.frames[fi];
    usize::from(matches!(
        (&frame.slots[slot], &frame.called_scope),
        (Zval::Obj(object), Some(called)) if object.ce().instance_of(called)
    ))
}

/// A nested argument may have entered PHP and invalidated the outer
/// target. Check the live artifact before the caller moves any arguments.
/// The original activation keeps an implicit receiver alive.
pub(in crate::jit) extern "C" fn jit_nested_entry(
    vm: &Vm<'_>,
    func: &crate::func::FuncRef,
) -> usize {
    let Some(oa) = func.op_array() else { return 0 };
    let jit = oa.jit();
    let entry = jit.frameless_entry.get();
    if entry == 0
        || func.hook.is_some()
        || func.is_closure()
        || !vm.can_enter_direct_call()
        || !vm.can_omit_prefix_frame()
        || !crate::jit::OpArrayJit::can_enter_frameless(vm)
        || vm.frames.len() >= vm.frames.capacity()
        || !matches!(&*jit.frameless_state.borrow(), crate::jit::FramelessState::Compiled(f)
            if crate::func::FuncRef::ptr_eq(func, &f.meta.func))
    {
        return 0;
    }
    #[cfg(test)]
    crate::jit::TEST_COMMITTED_ENTRIES.set(crate::jit::TEST_COMMITTED_ENTRIES.get() + 1);
    entry
}

/// Bind consecutive lexical captures under a single closure borrow. Validate
/// the entire run before cloning so a missing capture can replay the first
/// BIND_STATIC without undoing any refcounts or publishing a GC root.
///
/// # Safety
/// The emitter supplies a distinct range of scalar local slots, and the
/// active closure is pinned by its caller for the duration of the call.
pub(in crate::jit) unsafe extern "C" fn jit_bind_captures<const FRAMELESS: bool>(
    vm: &Vm<'_>,
    fi: usize,
    dst: *mut Zval,
    start: usize,
    count: usize,
    references: u64,
) -> usize {
    if !can_fuse_opcodes(vm) {
        return 0;
    }
    let obj = if FRAMELESS {
        let Some(obj) = (unsafe { (vm.active_closure_obj as *const ZObject).as_ref() }) else {
            return 0;
        };
        obj
    } else {
        let Some(obj) = vm.frames[fi].closure.as_ref() else {
            return 0;
        };
        obj
    };
    let Ok(extra) = obj.extra.try_borrow() else {
        return 0;
    };
    let crate::object::Extra::Closure(data) = &*extra else {
        return 0;
    };
    let Ok(statics) = data.statics.try_borrow() else {
        return 0;
    };
    let Some(values) = statics.get(start..start + count) else {
        return 0;
    };
    if values
        .iter()
        .enumerate()
        .any(|(i, value)| value.is_undef() || (references & (1 << i) != 0 && !value.is_ref()))
    {
        return 0;
    }
    // SAFETY: the emitter guarded all count destinations as non-owning
    // scalars. No callback can change them between validation and commit.
    let slots = unsafe { std::slice::from_raw_parts_mut(dst, count) };
    for (slot, value) in slots.iter_mut().zip(values) {
        install_capture(slot, value);
    }
    1
}

/// Fast `BindStatic` for closure lexical captures (both by-value and by-reference).
/// Returns `1` on hit (`*dst` written), `0` on miss.
pub(crate) unsafe extern "C" fn jit_bind_static_closure(
    vm: *const Vm<'_>,
    fi: usize,
    idx: usize,
    dst: *mut Zval,
    bind_ref: usize,
) -> usize {
    let vm = unsafe { &*vm };
    let Some(c) = vm.frames[fi].closure.as_ref() else {
        return 0;
    };
    bind_static(c, idx, unsafe { &mut *dst }, bind_ref != 0)
}

/// Fast `DeclareLambdaFunction` for Framed Method JIT: creates the closure
/// directly into `*dst` without going through `jit_exec_op_slow`.
/// Returns `1` on hit, `0` on miss (no mutation).
pub(crate) unsafe extern "C" fn jit_declare_lambda_framed(
    vm: *mut Vm<'_>,
    fi: usize,
    func_idx: usize,
    dst: *mut Zval,
) -> usize {
    let vm = unsafe { &mut *vm };
    let Some(oa) = vm.frames.get(fi).and_then(|f| f.oa.as_ref()) else {
        return 0;
    };
    let Some(f) = oa.funcs.get(func_idx).cloned() else {
        return 0;
    };
    let c = vm.create_closure_from_decl(fi, f);
    if crate::safepoint::test(crate::safepoint::OVERFLOW) {
        drop(c);
        return 0;
    }
    unsafe { *dst = Zval::Obj(c) };
    1
}

/// Fast `BindLexical` for both Framed and Frameless Method JIT: binds a local
/// CV into a freshly declared closure's `statics[idx]` without cloning/dropping
/// the closure `ZObj`.
/// Returns `1` on hit, `0` on miss (e.g., undefined explicit capture needing warning).
pub(crate) unsafe extern "C" fn jit_bind_lexical(
    closure_slot: *const Zval,
    val_slot: *mut Zval,
    ext: u32,
) -> usize {
    let Zval::Obj(c) = (unsafe { &*closure_slot }) else {
        return 0;
    };
    let idx = (ext >> 2) as usize;
    let slot = unsafe { &mut *val_slot };
    let v = if ext & crate::compile::expr::BIND_REF != 0 {
        Zval::Ref(crate::vm::make_ref(slot))
    } else if ext & crate::compile::expr::BIND_IMPLICIT != 0 {
        let v = slot.deref();
        if v.is_undef() {
            return 1;
        }
        v
    } else {
        if slot.is_undef() {
            return 0;
        }
        slot.deref()
    };
    let Ok(extra) = c.extra.try_borrow() else {
        return 0;
    };
    let crate::object::Extra::Closure(d) = &*extra else {
        return 0;
    };
    let Ok(mut s) = d.statics.try_borrow_mut() else {
        return 0;
    };
    if s.len() <= idx {
        s.resize_undef(idx + 1);
    }
    s[idx] = v;
    1
}

/// Fast `BindStatic` inside a frameless closure via `vm.active_closure_obj`.
/// Returns `1` = hit (`*dst` written), `0` = miss.
pub(crate) unsafe extern "C" fn jit_bind_static_frameless(
    vm: *const Vm<'_>,
    idx: usize,
    dst: *mut Zval,
    bind_ref: usize,
) -> usize {
    let vm = unsafe { &*vm };
    let ptr = vm.active_closure_obj as *const ZObject;
    let Some(obj) = (unsafe { ptr.as_ref() }) else {
        return 0;
    };
    bind_static(obj, idx, unsafe { &mut *dst }, bind_ref != 0)
}

#[inline(always)]
fn bind_static(obj: &ZObject, idx: usize, dst: &mut Zval, bind_ref: bool) -> usize {
    // SAFETY: the caller pins the closure on this thread. These two reads
    // end at the slot copy, which only retains a handle and writes a scalar
    // destination. No callback, mutation of either cell or displaced-value
    // destruction can intervene. Existing writers still force a miss.
    let Ok(extra) = (unsafe { obj.extra.try_borrow_unguarded() }) else {
        return 0;
    };
    let crate::object::Extra::Closure(data) = extra else {
        return 0;
    };
    // SAFETY: same read-only interval as the closure payload above.
    let Ok(statics) = (unsafe { data.statics.try_borrow_unguarded() }) else {
        return 0;
    };
    let Some(value) = statics.get(idx) else {
        return 0;
    };
    if value.is_undef() | (bind_ref & !value.is_ref()) {
        return 0;
    }
    install_capture(dst, value);
    1
}

#[inline(always)]
fn install_capture(dst: &mut Zval, value: &Zval) {
    debug_assert!(matches!(
        dst,
        Zval::Undef | Zval::Null | Zval::Bool(_) | Zval::Long(_) | Zval::Double(_)
    ));
    // SAFETY: dst is exclusively borrowed and both emitters exclude owners.
    // The cloned slot holds its own count before the destination is written.
    unsafe { std::ptr::write(dst, crate::kernel::vec::clone_slot(value)) };
}

/// Resolved frameless closure/method call descriptor.
#[repr(C)]
pub(crate) struct ClosureCallTarget {
    pub(crate) entry: usize,
    /// Low 32 bits: `callee_num_slots`; high 32 bits: `callee_num_params`.
    pub(crate) slots_and_params: usize,
    pub(crate) this_obj: *const ZObject,
    pub(crate) prev_closure_obj: usize,
}

/// Check whether a `ZObject` is callable (`Closure` or class with `__invoke`).
pub(crate) unsafe extern "C" fn jit_is_callable_obj(obj_ptr: *const ZObject) -> usize {
    let obj = unsafe { &*obj_ptr };
    if let Ok(extra) = obj.extra.try_borrow()
        && matches!(&*extra, crate::object::Extra::Closure(_))
    {
        return 1;
    }
    usize::from(obj.ce.magic.invoke.is_some())
}

/// 4-entry inline polymorphic cache for `InitDynamicCall` closure targets.
/// Validated against `object::closure_drop_epoch()` so freed closure addresses
/// can never alias newly allocated closures.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct ClosurePicEntry {
    pub(crate) obj_ptr: usize,
    pub(crate) entry_slot_ptr: usize,
    pub(crate) slots_and_params: usize,
    pub(crate) this_obj: usize,
}

#[repr(C)]
#[derive(Default)]
pub(crate) struct ClosurePic {
    pub(crate) epoch: u64,
    pub(crate) next_slot: u64,
    pub(crate) entries: [ClosurePicEntry; 4],
}

/// Inspect a `ZObject` closure for direct frameless `InitDynamicCall` dispatch
/// and populate the site's 4-entry inline `ClosurePic` on success.
pub(crate) unsafe extern "C" fn jit_prepare_closure_call_pic(
    vm: *mut Vm<'_>,
    obj_ptr: *const ZObject,
    nargs: usize,
    out: *mut ClosureCallTarget,
    pic_ptr: *mut ClosurePic,
) -> usize {
    let obj = unsafe { &*obj_ptr };
    let Ok(extra) = obj.extra.try_borrow() else {
        return 0;
    };
    let crate::object::Extra::Closure(c) = &*extra else {
        return 0;
    };
    if c.magic_name.is_some() || c.fake || c.extra_named {
        return 0;
    }
    let crate::func::FuncBody::User(oa) = &c.func.body else {
        return 0;
    };
    let num_params = c.func.num_params();
    if num_params > oa.num_slots as usize
        || !c.func.accepts_positional_values(nargs.min(num_params))
    {
        return 0;
    }
    let vm = unsafe { &mut *vm };
    if let Some(called) = &c.called_scope
        && c.this
            .as_ref()
            .map(|o| o.ce())
            .or(c.scope.as_ref())
            .map(|ce| ce.id)
            != Some(called.id)
    {
        return 0;
    }
    let mut entry = oa.jit().frameless_entry.get();
    if entry != 0
        && !oa
            .jit()
            .check_or_bind_scope(c.scope.as_ref().map(|ce| ce.id))
    {
        return 0;
    }
    if entry == 0 {
        entry = oa
            .jit()
            .compile_frameless_now(vm, &c.func, oa, c.scope.clone(), c.this.as_ref());
        if entry == 0 {
            return 0;
        }
    }
    let entry_slot_ptr = oa.jit().frameless_entry.as_ptr() as usize;
    let this_obj = c.this.as_ref().map_or(std::ptr::null(), ZObj::as_ptr);
    let num_slots = oa.num_slots as usize;
    let slots_and_params = (num_params << 32) | num_slots;
    drop(extra);
    if !pic_ptr.is_null() {
        let pic = unsafe { &mut *pic_ptr };
        let epoch = crate::object::closure_drop_epoch();
        if pic.epoch != epoch {
            pic.entries = [ClosurePicEntry::default(); 4];
            pic.next_slot = 0;
            pic.epoch = epoch;
        }
        let target_obj = obj_ptr as usize;
        let new_entry = ClosurePicEntry {
            obj_ptr: target_obj,
            entry_slot_ptr,
            slots_and_params,
            this_obj: this_obj as usize,
        };
        if let Some(existing) = pic.entries.iter_mut().find(|e| e.obj_ptr == target_obj) {
            *existing = new_entry;
        } else {
            let slot = (pic.next_slot as usize) & 3;
            pic.entries[slot] = new_entry;
            pic.next_slot = pic.next_slot.wrapping_add(1);
        }
    }
    let prev = vm.active_closure_obj;
    vm.active_closure_obj = obj_ptr as usize;
    crate::kernel::stack::set_active_closure(obj_ptr as usize);
    if obj.gc_idx.get() == 0 {
        unsafe { jit_note_obj_possible_root(obj_ptr) };
    }
    unsafe {
        (*out) = ClosureCallTarget {
            entry,
            slots_and_params,
            this_obj,
            prev_closure_obj: prev,
        };
    }
    1
}

#[test]
fn static_captures_respect_writers_and_retain_the_original_owners() {
    use crate::zval::ZRef;

    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    let closure = vm.create_closure_static(vm.dummy_func(), None);
    let statics = Vm::closure_data(&closure, |data| data.statics.clone()).unwrap();
    let text = ZStr::from_slice(b"capture");
    let alias = ZRef::new(Zval::Long(7));
    {
        let mut values = statics.borrow_mut();
        values.push(Zval::Str(text.clone()));
        values.push(Zval::Ref(alias.clone()));
        values.push(Zval::Undef);
    }
    let mut dst = Zval::Long(42);
    {
        let _writer = closure.extra.borrow_mut();
        assert_eq!(bind_static(&closure, 0, &mut dst, false), 0);
    }
    {
        let _writer = statics.borrow_mut();
        assert_eq!(bind_static(&closure, 0, &mut dst, false), 0);
    }
    assert_eq!(bind_static(&closure, 0, &mut dst, true), 0);
    assert_eq!(bind_static(&closure, 2, &mut dst, false), 0);
    assert_eq!(bind_static(&closure, 3, &mut dst, false), 0);
    assert!(matches!(dst, Zval::Long(42)));

    vm.active_closure_obj = closure.as_ptr() as usize;
    // SAFETY: closure stays pinned and dst is a distinct scalar local.
    assert_eq!(unsafe { jit_bind_static_frameless(&vm, 0, &mut dst, 0) }, 1);
    vm.active_closure_obj = 0;
    assert!(matches!(&dst, Zval::Str(s) if ZStr::ptr_eq(s, &text)));
    assert_eq!(text.rc_count(), 3);
    drop(dst);
    assert_eq!(text.rc_count(), 2);

    let mut frame = crate::vm::Frame::new(vm.dummy_func(), None);
    frame.closure = Some(closure);
    let fi = vm.frames.len();
    vm.frames.push(frame);
    let mut dst = Zval::Undef;
    // SAFETY: fi owns the closure and dst is a separate, empty local.
    assert_eq!(
        unsafe { jit_bind_static_closure(&vm, fi, 1, &mut dst, 1) },
        1
    );
    assert!(matches!(&dst, Zval::Ref(r) if ZRef::ptr_eq(r, &alias)));
    assert!(statics.try_borrow_mut().is_ok());
}

#[test]
fn published_entries_reuse_short_wide_and_packet_reservations() {
    use std::mem::MaybeUninit;
    use std::ptr;

    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    assert_eq!(
        vm.run_direct(
            "function zero() { $x = 6; return $x; }
             function one($x) { return $x; }
             function two($x, $y) { return $x + $y; }
             function three($x, $y, $z) { return $x + $y + $z; }"
        ),
        0
    );
    let caller = vm.find_function(b"strlen").unwrap();
    let fi = vm.frames.len();
    vm.frames.reserve(2);
    vm.frames.push(crate::vm::Frame::new(caller, None));
    for (argc, name) in ["zero", "one", "two", "three"].into_iter().enumerate() {
        let func = vm.find_function(name.as_bytes()).unwrap();
        let oa = func.op_array().unwrap().clone();
        let entry = oa.jit().compile_frameless_now(&vm, &func, &oa, None, None);
        assert_ne!(entry, 0, "{name}");
        let site = ShortCall {
            entry: func.positional_entry(argc as u32),
            func,
            oa,
            scope: None,
            resume: 11,
            line: 1,
            receiver: ShortReceiver::None,
            moves: 0,
        };
        let args = [Zval::Long(1), Zval::Long(2), Zval::Long(3)];
        let argv = args.each_ref().map(ptr::from_ref);
        let expected = [6, 1, 3, 6][argc];
        let mut out = MaybeUninit::uninit();
        let before = DIRECT_ENTRIES.get();
        let status = unsafe {
            match argc {
                0 => jit_call_short::<0>(
                    &mut vm,
                    fi,
                    &site,
                    out.as_mut_ptr(),
                    ptr::null(),
                    ptr::null(),
                ),
                1 => {
                    jit_call_short::<1>(&mut vm, fi, &site, out.as_mut_ptr(), argv[0], ptr::null())
                }
                2 => jit_call_short::<2>(&mut vm, fi, &site, out.as_mut_ptr(), argv[0], argv[1]),
                _ => jit_call_wide(&mut vm, fi, &site, out.as_mut_ptr(), argv.as_ptr(), argc),
            }
        };
        assert_eq!(status, METHOD_EXIT_RETURN);
        assert!(matches!(unsafe { out.assume_init() }, Zval::Long(n) if n == expected));
        assert_eq!(DIRECT_ENTRIES.get(), before + 1, "{name}");
        assert_eq!(vm.frames[fi].ip, 11);

        for flags in [0, FRAMED_CALL_MUST_COMPLETE] {
            let mut out = MaybeUninit::uninit();
            let mut target = FramedCallTarget {
                func: &site.func,
                oa: &site.oa,
                this_obj: ptr::null(),
                call_line: 1,
                out_ret: out.as_mut_ptr(),
                argc_and_resume: flags | (argc << 32) | 17,
                argv: [MaybeUninit::uninit(); 8],
            };
            for (dst, &arg) in target.argv.iter_mut().zip(&argv[..argc]) {
                dst.write(arg);
            }
            assert_eq!(
                unsafe { jit_call_user_framed_direct(&mut vm, fi, &target) },
                METHOD_EXIT_RETURN
            );
            assert!(matches!(unsafe { out.assume_init() }, Zval::Long(n) if n == expected));
            assert_eq!(vm.frames.len(), fi + 1);
            assert_eq!(vm.frames[fi].ip, 17);
        }
        assert_eq!(DIRECT_ENTRIES.get(), before + 3, "{name}");
        assert_eq!(site.oa.jit().frameless_entry.get(), entry);
    }
}

#[test]
fn pending_user_fallback_checks_shape_and_live_events_before_consuming_arguments() {
    use crate::opcode::Opcode;
    use crate::vm::{Call, Frame};

    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    assert!(vm.repl_start());
    vm.repl_eval(b"function identity($x) { return $x; }");
    let mut caller = Frame::new(vm.find_function(b"strlen").unwrap(), None);
    caller.slots.push(Zval::Undef);
    let mut call = Call::new(vm.find_function(b"identity").unwrap());
    call.args.push(Zval::Long(42));
    call.has_named = true;
    caller.calls.push(call);
    let fi = vm.frames.len();
    vm.frames.push(caller);
    let op = Op::new(
        Opcode::DoFcall,
        Operand::Unused,
        Operand::Unused,
        Operand::Tmp(0),
        1,
    );
    assert!(matches!(
        enter_prepared_method(&mut vm, fi, &op),
        PendingDispatch::General
    ));
    vm.frames[fi].calls.last_mut().unwrap().has_named = false;
    vm.exception = Some(ZObj::from_defaults(&vm.find_class(b"Exception").unwrap()));
    assert!(matches!(
        enter_prepared_method(&mut vm, fi, &op),
        PendingDispatch::General
    ));
    vm.exception = None;
    assert!(matches!(
        enter_prepared_method(&mut vm, fi, &op),
        PendingDispatch::User
    ));
    assert_eq!(dispatch_framed_call(&mut vm, fi, 4, &op, false), 0);
    assert_eq!(vm.frames[fi].ip, 5);
    assert!(vm.frames[fi].calls.is_empty());
    assert!(matches!(vm.frames[fi].slots[0], Zval::Long(42)));
}

#[test]
fn packet_call_keeps_scalar_and_counted_extras_visible() {
    use std::mem::MaybeUninit;

    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    assert!(vm.repl_start());
    vm.repl_eval(b"function extra($a) { return func_get_args()[1]; }");
    let func = vm.find_function(b"extra").unwrap();
    let fi = vm.frames.len();
    let caller = vm.find_function(b"strlen").unwrap();
    vm.frames.push(crate::vm::Frame::new(caller, None));
    let text = ZStr::from_slice(b"extra");
    for extra in [Zval::Long(17), Zval::Str(text.clone())] {
        let mut out = MaybeUninit::uninit();
        let first = Zval::Long(1);
        let mut target = FramedCallTarget {
            func: &func,
            oa: func.op_array().unwrap(),
            this_obj: std::ptr::null(),
            call_line: 1,
            out_ret: out.as_mut_ptr(),
            argc_and_resume: (2 << 32) | 5,
            argv: [MaybeUninit::uninit(); 8],
        };
        target.argv[0].write(&first);
        target.argv[1].write(&extra);
        // SAFETY: both sends are live, and success initializes the output.
        assert_eq!(
            unsafe { jit_call_user_framed_direct(&mut vm, fi, &target) },
            METHOD_EXIT_RETURN
        );
        let result = unsafe { out.assume_init() };
        match extra {
            Zval::Long(n) => assert!(matches!(result, Zval::Long(m) if n == m)),
            Zval::Str(s) => assert!(matches!(result, Zval::Str(t) if s == t)),
            _ => unreachable!(),
        }
        assert_eq!(vm.frames.len(), fi + 1);
    }
    assert_eq!(text.rc_count(), 1);
}

#[test]
fn short_call_preserves_lexical_and_called_scopes() {
    use std::mem::MaybeUninit;
    use std::ptr;

    let mut vm = Vm::new();
    assert_eq!(
        vm.run_direct(
            "class DeclaringScope {
            private $field = 'base';
            public function read() { return $this->field . static::class; }
        }
        class CalledScope extends DeclaringScope { private $field = 'child'; }"
        ),
        0
    );
    let base = vm.find_class(b"DeclaringScope").unwrap();
    let child = vm.find_class(b"CalledScope").unwrap();
    vm.init_class_defaults(&child);
    let func = base.find_method(b"read").unwrap().clone();
    let site = ShortCall {
        oa: func.op_array().unwrap().clone(),
        entry: func.positional_entry(0),
        func,
        scope: Some(base.clone()),
        resume: 9,
        line: 1,
        receiver: ShortReceiver::Local(0),
        moves: 0,
    };
    let mut frame = crate::vm::Frame::new(vm.find_function(b"strlen").unwrap(), None);
    frame.slots.push(Zval::Obj(ZObj::from_defaults(&child)));
    let fi = vm.frames.len();
    vm.frames.push(frame);
    let mut out = MaybeUninit::uninit();
    let status = unsafe {
        jit_call_short::<0>(
            &mut vm,
            fi,
            &site,
            out.as_mut_ptr(),
            ptr::null(),
            ptr::null(),
        )
    };
    assert_eq!(status, METHOD_EXIT_RETURN);
    assert!(
        matches!(unsafe { out.assume_init() }, Zval::Str(s) if s.as_bytes() == b"baseCalledScope")
    );
    assert_eq!(vm.frames[fi].ip, 9);
    assert!(matches!(&vm.frames[fi].slots[0], Zval::Obj(o) if o.ce().id == child.id));
}
