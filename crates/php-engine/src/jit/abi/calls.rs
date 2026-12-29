//! Direct and pending calls, method links and closure ownership.

#[cfg(test)]
use super::METHOD_EXIT_RETURN;
use super::{
    SlowOpResult, can_fuse_opcodes, finish_committed_op, jit_note_obj_possible_root, resume_slow_op,
};
use crate::class::ClassId;
#[cfg(test)]
use crate::jit::method_jit::framed::DIRECT_ENTRIES;
use crate::jit::method_jit::{
    fcall::{jit_begin_pending, jit_do_fcall_framed},
    framed::{enter_frame_general, leave_frame_general},
};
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

/// Direct positional argument send for Framed Method JIT (`SendVal` / `SendVar` / `SendVarEx`),
/// bypassing the dispatcher.
/// `argno_and_flags`: bits 0..24 = `argno` (1-based), bit 24 = `is_tmp`, bit 25 = `is_send_var_ex_cv`.
/// Returns `1` on hit, `0` on bailout to slow path.
#[inline]
pub(crate) unsafe fn jit_send_positional_framed(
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

/// Transfer a positional prefix or tail without entering the dispatcher
/// between sends. An incomplete run resumes at its first unconsumed operand.
pub(in crate::jit) extern "C" fn jit_positional_run<
    const INIT: bool,
    const ARRAY: bool,
    const KEYED: bool,
>(
    vm: &mut Vm<'_>,
    fi: usize,
    ip: usize,
    next: usize,
    invoke: Option<&Op>,
    array_start: usize,
) -> SlowOpResult {
    if ARRAY && let Some(exit) = super::dim::prepare_array_send::<KEYED>(vm, fi, array_start, ip) {
        return exit;
    }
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
        let oa = frame.func.op_array().unwrap();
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
pub(in crate::jit) unsafe extern "C" fn jit_send_or_call<const SEND: bool, const CALL: bool>(
    vm: &mut Vm<'_>,
    fi: usize,
    src: *mut Zval,
    flags: usize,
    ip: usize,
    call: Option<&Op>,
) -> SlowOpResult {
    if !SEND {
        return SlowOpResult {
            next_ip: ip + 1,
            status: jit_do_fcall_framed(vm, fi, ip, call.unwrap()),
        };
    }
    // SAFETY: the emitter supplies the same live operand and flags as a
    // standalone send. Only temporary and by-reference CV sends can write.
    if unsafe { jit_send_positional_framed(vm, fi, src, flags) } == 0 {
        return resume_slow_op(vm, fi, ip);
    }
    if vm.jit_has_pending_events() {
        return finish_committed_op(vm, fi, ip);
    }
    SlowOpResult {
        next_ip: ip + 1 + usize::from(CALL),
        status: if CALL {
            jit_do_fcall_framed(vm, fi, ip + 1, call.unwrap())
        } else {
            0
        },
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

/// Outgoing framed call packet shared by both native caller modes.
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

/// The request owns the real frame and all argument values. These fields
/// live in caller scratch only until the synchronous native return.
#[repr(C)]
pub(in crate::jit) struct NativeFrame {
    pub(in crate::jit) index_ip: usize,
    pub(in crate::jit) slots: *mut Zval,
    pub(in crate::jit) receiver: *const ZObject,
    pub(in crate::jit) result: crate::jit::method_jit::FramedReturn,
    pub(in crate::jit) restore_null: bool,
    pub(in crate::jit) owned_receiver: bool,
}

#[cfg(test)]
thread_local! {
    pub(in crate::jit) static NATIVE_ZERO_CABI_FRAMES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(in crate::jit) static FRAME_BRIDGES: std::cell::Cell<[usize; 2]> = const { std::cell::Cell::new([0; 2]) };
    pub(in crate::jit) static NATIVE_FRAMES: std::cell::Cell<[usize; 2]> = const { std::cell::Cell::new([0; 2]) };
}

/// Return an entry address, zero for replay, or a completed exit sentinel.
/// A non-null parent is the outermost frameless activation. Its iterator
/// area is free and its VM slots remain reserved throughout the call.
pub(in crate::jit) unsafe extern "C" fn jit_enter_frame<const FRAMELESS: bool>(
    vm: &mut Vm<'_>,
    fi: usize,
    target: &FramedCallTarget,
    native: *mut NativeFrame,
    parent: Option<&super::FramelessLink>,
) -> usize {
    #[cfg(test)]
    if !FRAMELESS {
        let [a, b] = FRAME_BRIDGES.get();
        FRAME_BRIDGES.set([a + 1, b]);
    }
    // Revalidate a stale timer flag after a disarming write.
    let _ = crate::jit::arch::timer_guard(vm);
    let fi = if FRAMELESS {
        let Some(link) = parent else {
            return 0;
        };
        let meta = unsafe { &*link.meta };
        let info = unsafe { (*link.pkt).call_info };
        if meta.func.is_closure()
            || !meta.pending_outer.is_empty()
            || (info & !super::BORROWED_THIS) >> 48 != 0
            || (info >> 32) as u16 as usize > meta.func.num_params()
            || vm.active_closure_obj != 0
            || !vm.can_omit_prefix_frame()
        {
            return 0;
        }
        vm.frames.len()
    } else {
        fi
    };
    unsafe {
        enter_frame_general(
            vm,
            fi,
            target,
            native,
            if FRAMELESS { parent } else { None },
        )
    }
}

/// Only a staged call reaches this boundary. A side exit resumes the
/// already-installed child, never the caller's INIT or SEND instructions.
pub(in crate::jit) unsafe extern "C" fn jit_leave_frame<const FRAMELESS: bool>(
    vm: &mut Vm<'_>,
    status: usize,
    target: &FramedCallTarget,
    native: &mut NativeFrame,
    parent: Option<&mut super::FramelessLink>,
) -> usize {
    #[cfg(test)]
    {
        if !FRAMELESS {
            let [a, b] = FRAME_BRIDGES.get();
            FRAME_BRIDGES.set([a, b + 1]);
        }
        let mut counts = NATIVE_FRAMES.get();
        counts[usize::from(FRAMELESS)] += 1;
        NATIVE_FRAMES.set(counts);
    }
    unsafe {
        leave_frame_general(
            vm,
            status,
            target,
            native,
            if FRAMELESS { parent } else { None },
        )
    }
}

/// Rust packet clients complete synchronously without native scratch.
#[allow(dead_code)]
pub(crate) unsafe fn jit_call_user_framed_direct(
    vm: *mut Vm<'_>,
    fi: usize,
    target: *const FramedCallTarget,
) -> usize {
    unsafe { jit_enter_frame::<false>(&mut *vm, fi, &*target, std::ptr::null_mut(), None) }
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
    // Sites with an outgoing frame packet cache both table addresses. Keep the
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

pub(in crate::jit) const NUM_ARGS: u8 = 0;
pub(in crate::jit) const CALLED_SCOPE: u8 = 1;
pub(in crate::jit) const STATIC_RETURN: u8 = 2;

pub(in crate::jit) const NESTED_ENTRY: u8 = 3;
/// Read frame metadata without rebuilding a dispatch cursor. Before
/// installation NESTED_ENTRY receives the pinned declaration in place of fi.
pub(in crate::jit) unsafe extern "C" fn jit_frame_info<const FIELD: u8>(
    vm: &Vm<'_>,
    fi: usize,
    slot: usize,
) -> usize {
    if FIELD == NESTED_ENTRY {
        return jit_nested_entry(vm, unsafe { &*(fi as *const crate::func::FuncRef) });
    }
    let frame = &vm.frames[fi];
    match FIELD {
        NUM_ARGS => frame.num_args as usize,
        CALLED_SCOPE => frame.called_scope().map_or(0, |id| id as usize + 1),
        STATIC_RETURN => usize::from(matches!(
            (&frame.slots[slot], frame.called_scope()),
            (Zval::Obj(object), Some(called)) if crate::vm::typecheck::matches_class_id(object.ce(), called)
        )),
        _ => unreachable!(),
    }
}

/// A nested argument may have entered PHP and invalidated the outer
/// target. Check the live artifact before the caller moves any arguments.
/// The original activation keeps an implicit receiver alive.
fn jit_nested_entry(vm: &Vm<'_>, func: &crate::func::FuncRef) -> usize {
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
pub(in crate::jit) unsafe extern "C" fn jit_bind_captures<
    const FRAMELESS: bool,
    const SINGLE: bool,
>(
    vm: &Vm<'_>,
    fi: usize,
    dst: *mut Zval,
    start: usize,
    count: usize,
    references: u64,
) -> usize {
    if !SINGLE && count > 1 && !can_fuse_opcodes(vm) {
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
    if SINGLE {
        return bind_static(obj, start, unsafe { &mut *dst }, references != 0);
    }
    // SAFETY: the caller pins the closure on this thread and all destinations
    // are guarded scalar slots; no callback or mutation can intervene.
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

/// Fast `DeclareLambdaFunction` for Framed Method JIT: creates the closure
/// directly into `*dst` without going through the dispatcher.
/// Returns `1` on hit, `0` on miss (no mutation).
/// BindLexical supplies the closure and capture slots in place of VM and fi.
pub(crate) unsafe extern "C" fn jit_closure_op<const DECLARE: bool>(
    context: *mut (),
    fi: usize,
    func_idx: usize,
    dst: *mut Zval,
) -> usize {
    if !DECLARE {
        return unsafe { jit_bind_lexical(context.cast(), fi as *mut Zval, func_idx as u32) };
    }
    let vm = unsafe { &mut *context.cast::<Vm<'_>>() };
    let Some(oa) = vm.frames.get(fi).and_then(|f| f.oa()) else {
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
unsafe fn jit_bind_lexical(closure_slot: *const Zval, val_slot: *mut Zval, ext: u32) -> usize {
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
    assert_eq!(
        unsafe { jit_bind_captures::<true, true>(&vm, 0, &mut dst, 0, 1, 0) },
        1
    );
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
        unsafe { jit_bind_captures::<false, true>(&vm, fi, &mut dst, 1, 1, 1) },
        1
    );
    assert!(matches!(&dst, Zval::Ref(r) if ZRef::ptr_eq(r, &alias)));
    assert!(statics.try_borrow_mut().is_ok());
}

#[test]
fn published_entries_reuse_positional_packet_reservations() {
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
        let args = [Zval::Long(1), Zval::Long(2), Zval::Long(3)];
        let argv = args.each_ref().map(ptr::from_ref);
        let expected = [6, 1, 3, 6][argc];
        let before = DIRECT_ENTRIES.get();
        for flags in [0, FRAMED_CALL_MUST_COMPLETE] {
            let mut out = MaybeUninit::uninit();
            let mut target = FramedCallTarget {
                func: &func,
                oa: &oa,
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
        assert_eq!(DIRECT_ENTRIES.get(), before + 2, "{name}");
        assert_eq!(oa.jit().frameless_entry.get(), entry);
    }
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
fn direct_call_preserves_lexical_and_called_scopes() {
    use std::mem::MaybeUninit;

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
    let mut frame = crate::vm::Frame::new(vm.find_function(b"strlen").unwrap(), None);
    frame.slots.push(Zval::Obj(ZObj::from_defaults(&child)));
    let fi = vm.frames.len();
    vm.frames.push(frame);
    let mut out = MaybeUninit::uninit();
    let Zval::Obj(receiver) = &vm.frames[fi].slots[0] else {
        unreachable!()
    };
    let target = FramedCallTarget {
        func: &func,
        oa: func.op_array().unwrap(),
        this_obj: receiver.as_ptr(),
        call_line: 1,
        out_ret: out.as_mut_ptr(),
        argc_and_resume: 9,
        argv: [MaybeUninit::uninit(); 8],
    };
    let status = unsafe { jit_call_user_framed_direct(&mut vm, fi, &target) };
    assert_eq!(status, METHOD_EXIT_RETURN);
    assert!(
        matches!(unsafe { out.assume_init() }, Zval::Str(s) if s.as_bytes() == b"baseCalledScope")
    );
    assert_eq!(vm.frames[fi].ip, 9);
    assert!(matches!(&vm.frames[fi].slots[0], Zval::Obj(o) if o.ce().id == child.id));
}
