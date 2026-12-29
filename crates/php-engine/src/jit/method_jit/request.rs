//! Live request guards. Only the VM with RequestTimer and SignalScope
//! publishes invalidation state for a native probe. Otherwise consult the
//! VM on every call, including after an interrupt or a timer change.

use super::{
    ARG0, Assembler, CALL_TMP, Cond, Label, MJ_SCR0, MJ_SCR1, MJ_SCR2, MJ_SCR3, MJ_VM, RET0, SP,
    VirtualArg, Vm, ZObj, emit_builtin_inputs, emit_code,
};
use crate::jit::arch::{self, RequestProbe};

/// Leaves the boxed state in SCR0. A request can transfer this box
/// between fiber activations, but it cannot change its address.
pub(super) fn emit_request_guards(a: &mut Assembler, vm: &Vm<'_>, timer: usize, check: Label) {
    use crate::vm::VmState;
    use std::mem::offset_of;
    // The string flags have 16 valid values. Verify at compile time that
    // None uses an unused tag in the file field. Reading any padding
    // here would fail constant evaluation.
    const OOM_TAG: usize = offset_of!(crate::mem::DelayedOom, file);
    const OOM_NONE: u8 = {
        use crate::mem::DelayedOom;
        assert!(size_of::<Option<DelayedOom>>() == size_of::<DelayedOom>());
        let none = &None::<DelayedOom>;
        // SAFETY: const evaluation checks initialization and bounds.
        let tag = unsafe { std::ptr::from_ref(none).cast::<u8>().add(OOM_TAG).read() };
        assert!(tag >= 16);
        tag
    };
    const {
        // The other optional fields are Box pointers with a guaranteed
        // null representation. Verify the object handle and Arc as well.
        const fn null_word<T>() -> bool {
            assert!(size_of::<Option<T>>() == size_of::<usize>());
            // SAFETY: const evaluation rejects uninitialized bytes.
            unsafe {
                std::ptr::from_ref(&std::mem::ManuallyDrop::new(None::<T>))
                    .cast::<usize>()
                    .read()
                    == 0
            }
        }
        assert!(null_word::<ZObj>());
        assert!(null_word::<std::sync::Arc<crate::sandbox::SandboxPolicy>>());
        #[cfg(feature = "ext-parallel")]
        assert!(null_word::<std::sync::Arc<std::sync::atomic::AtomicBool>>());
        assert!(size_of::<VmState>() <= 32768);
    }
    let base = std::ptr::from_ref::<VmState>(vm).addr();
    a.mov_imm64(MJ_SCR0, base as u64);
    let byte = |a: &mut Assembler, off: usize| {
        if off < 4096 {
            a.ldrb(MJ_SCR1, MJ_SCR0, off as u32);
        } else {
            a.mov_imm64(MJ_SCR1, (base + off) as u64);
            a.ldrb(MJ_SCR1, MJ_SCR1, 0);
        }
    };
    for off in [
        offset_of!(VmState, exception),
        offset_of!(VmState, sandbox),
        offset_of!(VmState, ext.pcntl),
        #[cfg(feature = "ext-parallel")]
        offset_of!(VmState, parallel_interrupt),
        #[cfg(feature = "ext-pcov")]
        offset_of!(VmState, ext.pcov),
        #[cfg(feature = "ext-xdebug")]
        offset_of!(VmState, ext.xdebug),
    ] {
        a.ldr(MJ_SCR1, MJ_SCR0, off as u32);
        a.cbnz(MJ_SCR1, check);
    }
    for off in [
        offset_of!(VmState, exc_handler_call),
        offset_of!(VmState, error_handler_call),
        timer,
        offset_of!(VmState, exiting),
        offset_of!(VmState, bailout),
        offset_of!(VmState, abandoning),
    ] {
        byte(a, off);
        a.cbnz_w(MJ_SCR1, check);
    }
    byte(a, offset_of!(VmState, delayed_oom) + OOM_TAG);
    a.cmp_w_imm(MJ_SCR1, OOM_NONE.into());
    a.b_cond(Cond::Ne, check);
}

/// Guard the same live state as leaf_context_available. The VM owns the
/// boxed state, including its frame vector header, across fiber transfers.
fn emit_leaf_context(
    a: &mut Assembler,
    vm: &Vm<'_>,
    probe: &RequestProbe<'_>,
    signals: &std::sync::atomic::AtomicUsize,
    ready: Label,
    check: Label,
) {
    use crate::vm::VmState;
    use std::mem::offset_of;
    let (len, cap) = probe.frame_offsets;
    emit_request_guards(a, vm, probe.timer_offset, check);
    let frames = offset_of!(VmState, frames) as u32;
    a.ldr(MJ_SCR1, MJ_SCR0, frames + len);
    a.ldr(MJ_SCR2, MJ_SCR0, frames + cap);
    a.cmp(MJ_SCR1, MJ_SCR2);
    a.b_cond(Cond::Hs, check);
    a.mov_imm64(MJ_SCR2, probe.max_frames as u64);
    a.cmp(MJ_SCR1, MJ_SCR2);
    a.b_cond(Cond::Hs, check);
    a.ldr(MJ_SCR1, MJ_SCR0, offset_of!(VmState, stack_limit) as u32);
    // Near the limit keep the VM's own stack-position measurement.
    a.sub_imm(MJ_SCR2, SP, 2048);
    a.cmp(MJ_SCR2, MJ_SCR1);
    a.b_cond(Cond::Ls, check);
    a.mov_imm64(MJ_SCR0, vm.safepoint.as_ptr() as u64);
    a.ldrb(MJ_SCR1, MJ_SCR0, 0);
    a.cbnz_w(MJ_SCR1, check);
    a.mov_imm64(MJ_SCR0, signals.as_ptr() as u64);
    a.ldar(MJ_SCR1, MJ_SCR0);
    a.cmp_imm(MJ_SCR1, 1);
    a.b_cond(Cond::Eq, ready);
}

/// Only cache code with a verified frame layout. A full vector on the
/// first probe must not disable native checks for the rest of the request.
pub(super) fn leaf_context_stub(vm: &Vm<'_>) -> Option<usize> {
    let probe = arch::request_probe(vm)?;
    let cache = probe.cache;
    if let Some(&entry) = cache.get() {
        return Some(entry);
    }
    let mut a = Assembler::new();
    #[cfg(feature = "jit-profile")]
    a.region("guard", None);
    let ready = a.label();
    let check = a.label();
    emit_leaf_context(&mut a, vm, &probe, probe.signals, ready, check);
    a.bind(check);
    // Tail-call the authoritative check with the caller's link and SP.
    a.mov(ARG0, MJ_VM);
    a.mov_imm64(super::ARG1, 0);
    a.tail_call_abs(crate::jit::abi::jit_can_inline_leaf as *const () as usize);
    a.bind(ready);
    a.mov_imm64(RET0, 1);
    a.ret();
    #[cfg(feature = "jit-profile")]
    let map = std::mem::take(&mut a.profile);
    let (entry, _size) = emit_code(a.finish()?)?;
    #[cfg(feature = "jit-profile")]
    map.publish_stubs(entry, _size, "leaf-context");
    Some(*cache.get_or_init(|| entry.addr()))
}

// Only RequestTimer publishes an invalidation flag. The borrowed bridge
// needs its inputs on every miss, including a change of timer or sandbox.
pub(super) fn emit_scalar_inputs(
    a: &mut Assembler,
    vm: &Vm<'_>,
    args: &[VirtualArg],
    fallback: Label,
) {
    let Some(timer) = arch::timer_guard(vm) else {
        extern "C" fn available(vm: &Vm<'_>) -> usize {
            usize::from(vm.sandbox.is_none() && !vm.timer.armed())
        }
        a.mov(ARG0, MJ_VM);
        a.call_abs(CALL_TMP, available as *const () as usize);
        // The argument addresses use ARG3..5 and SCR3, preserving RET0.
        emit_builtin_inputs(a, args);
        a.cbz(RET0, fallback);
        return;
    };
    emit_builtin_inputs(a, args);
    a.mov_imm64(MJ_SCR0, std::ptr::from_ref(&vm.sandbox) as u64);
    a.ldr(MJ_SCR3, MJ_SCR0, 0);
    a.cbnz(MJ_SCR3, fallback);
    a.mov_imm64(MJ_SCR0, timer as u64);
    a.ldrb(MJ_SCR3, MJ_SCR0, 0);
    a.cbnz_w(MJ_SCR3, fallback);
}

#[test]
fn native_leaf_guard_reads_live_request_state() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    let func = vm.find_function(b"strlen").unwrap();
    let frame = || crate::vm::Frame::new(func.clone(), None);
    vm.frames.reserve_exact(2);
    vm.frames.push(frame());
    // Other tests can run requests concurrently. Isolate the process
    // guard while exercising the exact emitted loads and branches.
    let signals = AtomicUsize::new(1);
    let mut a = Assembler::new();
    let ready = a.label();
    let check = a.label();
    let Some(probe) = arch::request_probe(&vm) else {
        assert!(arch::timer_guard(&vm).is_none());
        assert_eq!(leaf_context_stub(&vm), None);
        return;
    };
    emit_leaf_context(&mut a, &vm, &probe, &signals, ready, check);
    a.bind(check);
    a.mov_imm64(RET0, 0);
    a.ret();
    a.bind(ready);
    a.mov_imm64(RET0, 1);
    a.ret();
    let (entry, _) = emit_code(a.finish().unwrap()).unwrap();
    // SAFETY: the stub only uses caller-saved registers and returns
    // one word. The VM, code lease and atomic outlive every invocation.
    let run: extern "C" fn() -> usize = unsafe { std::mem::transmute(entry) };
    assert_eq!(run(), 1);
    signals.store(2, Ordering::Release);
    assert_eq!(run(), 0);
    signals.store(1, Ordering::Release);
    vm.ext.pcntl_mut();
    assert_eq!(run(), 0);
    vm.ext.pcntl = None;
    vm.sandbox = Some(Default::default());
    assert_eq!(run(), 0);
    vm.sandbox = None;
    vm.stack_limit = usize::MAX;
    assert_eq!(run(), 0);
    vm.stack_limit = 0;
    vm.exc_handler_call = true;
    assert_eq!(run(), 0);
    vm.exc_handler_call = false;
    vm.error_handler_call = true;
    assert_eq!(run(), 0);
    vm.error_handler_call = false;
    vm.exception = Some(ZObj::new_unregistered_for_probe(
        vm.find_class_noload(b"stdclass").unwrap(),
        vec![],
    ));
    assert_eq!(run(), 0);
    vm.exception = None;
    vm.delayed_oom = Some(crate::mem::DelayedOom {
        tried: 1,
        limit: 1,
        file: crate::zval::ZStr::empty(),
        line: 1,
    });
    assert_eq!(run(), 0);
    vm.delayed_oom = None;
    for bit in [crate::safepoint::DTORS, crate::safepoint::OVERFLOW] {
        vm.safepoint.set(bit);
        assert_eq!(run(), 0);
        vm.safepoint.set(0);
    }
    assert_eq!(run(), 1);
    vm.timer.set_timeout(60);
    assert_eq!(run(), 0);
    assert_eq!(crate::jit::abi::jit_leaf_context(&vm), 0);
    vm.timer.set_timeout(0);
    assert_eq!(run(), 0);
    assert_eq!(crate::jit::abi::jit_leaf_context(&vm), 1);
    assert_eq!(run(), 1);
    while vm.frames.len() < vm.frames.capacity() {
        vm.frames.push(frame());
    }
    assert_eq!(run(), 0);
    vm.frames.reserve_exact(4);
    assert_eq!(run(), 1);
}

#[test]
fn scalar_timer_guard_clears_stale_disarmed_flag_without_leaf_probe() {
    let _request = crate::RequestGuard::begin();
    let mut vm = Vm::new();
    if arch::timer_guard(&vm).is_none() {
        return;
    }
    // CLI startup touches `vm.timer` via `DerefMut` while leaving it disarmed.
    vm.timer.set_timeout(0);
    let mut a = Assembler::new();
    let fallback = a.label();
    emit_scalar_inputs(&mut a, &vm, &[], fallback);
    a.mov_imm64(RET0, 1);
    a.ret();
    a.bind(fallback);
    a.mov_imm64(RET0, 0);
    a.ret();
    let (entry, _) = emit_code(a.finish().unwrap()).unwrap();
    // SAFETY: the stub only reads live request state and returns one word.
    let run: extern "C" fn() -> usize = unsafe { std::mem::transmute(entry) };
    assert_eq!(run(), 1);
    vm.timer.set_timeout(60);
    assert_eq!(run(), 0);
    vm.timer.set_timeout(0);
    assert_eq!(run(), 0);
    assert!(arch::timer_guard(&vm).is_some());
    assert_eq!(run(), 1);
}
