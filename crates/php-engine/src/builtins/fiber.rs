//! Fibers (`fibers.c`).
//!
//! Each fiber runs on its own native stack (a `corosensei` coroutine), so
//! suspension works at any depth, including inside callbacks of builtins.
//! The VM frame stack is shared: while a fiber runs, `vm.frames` holds the
//! main frame followed by the fiber's frames, and the resumer's frames above
//! the main frame are parked in the fiber (`caller_frames`). Backtraces
//! splice the parked frames back in, which mirrors PHP linking the fiber's
//! bottom frame to the resumer (`stack_bottom->prev_execute_data`).

#![forbid(unsafe_code)]

use crate::args::{ArgumentValues, Arguments as CallArgs};
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::rc::Rc;

use corosensei::stack::DefaultStack;
use corosensei::{Coroutine, CoroutineResult, Yielder};

use super::{BuiltinClass, arg, native_callback_context::without_callbacks};
use crate::class::ClassEntry;
use crate::object::{Extra, ZObj, oflags};
use crate::vm::call_buffer::FrameControlBuffer;
use crate::vm::{Call, Frame, RequestRecovery, Vm, VmState, fflags};
use crate::zval::{ZStr, Zval};

const FIBER_STACK_SIZE: usize = 8 << 20;
/// A stack that only just passes PHP's minimum cannot hold our deeper Rust
/// frames; the VM's own overflow check reports the overflow, not the guard
/// page.
const FIBER_STACK_MIN: usize = 256 << 10;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Status {
    Init,
    Running,
    Suspended,
    Dead,
}

/// Value passed across a context switch (`fiber_transfer`).
pub struct Transfer {
    value: Zval,
    /// `value` is an exception object to throw on the other side
    error: bool,
}

/// Only the running native stack owns the request. A suspended stack keeps
/// its wrapper and local borrows, and reacquires the state in the next packet.
pub(crate) struct ContextTransfer {
    state: Box<VmState>,
    transfer: Transfer,
}

pub(crate) type FiberYielder = Yielder<ContextTransfer, ContextTransfer>;
type Co = Coroutine<ContextTransfer, ContextTransfer, ContextTransfer, DefaultStack>;

struct NativeFiber {
    stack: Co,
    recovery: Rc<RequestRecovery>,
}

fn suspend_with_state(vm: &mut Vm, yielder: &FiberYielder, transfer: Transfer) -> Transfer {
    without_callbacks(|| {
        let packet = yielder.suspend(ContextTransfer {
            state: vm.take_state(),
            transfer,
        });
        vm.restore_state(packet.state);
        packet.transfer
    })
}

pub struct FiberData {
    owner: u64,
    status: Status,
    call: Option<Call>,
    /// `fci.function_name`: what `ReflectionFiber::getCallable` returns
    callable: Zval,
    constructed: bool,
    co: Option<NativeFiber>,
    /// this fiber's frames (above main) while it is suspended
    saved_frames: FrameControlBuffer<Frame>,
    /// the resumer's frames (above main) while this fiber runs
    pub caller_frames: FrameControlBuffer<Frame>,
    result: Zval,
    /// `EG(stack_limit)` while this fiber runs; 0 until it is first entered
    stack_limit: usize,
    error_reporting: Option<i64>,
    threw: bool,
    bailout: bool,
    destroyed: bool,
}

impl Drop for FiberData {
    fn drop(&mut self) {
        // A coroutine still suspended here (process teardown) would be
        // force-unwound through VM code; leak its stack instead.
        if let Some(co) = self.co.take()
            && co.stack.started()
            && !co.stack.done()
        {
            std::mem::forget(co);
        }
    }
}

fn create(vm: &mut Vm, _ce: &Rc<ClassEntry>) -> Extra {
    Extra::Native(Box::new(FiberData {
        owner: vm.request_identity,
        status: Status::Init,
        call: None,
        callable: Zval::Null,
        constructed: false,
        co: None,
        saved_frames: FrameControlBuffer::new(),
        caller_frames: FrameControlBuffer::new(),
        result: Zval::Null,
        stack_limit: 0,
        error_reporting: None,
        threw: false,
        bailout: false,
        destroyed: false,
    }))
}

pub fn with_fiber<R>(o: &ZObj, f: impl FnOnce(&mut FiberData) -> R) -> Option<R> {
    match &mut *o.extra.borrow_mut() {
        Extra::Native(b) => b.downcast_mut::<FiberData>().map(f),
        _ => None,
    }
}

pub fn is_fiber(o: &ZObj) -> bool {
    match &*o.extra.borrow() {
        Extra::Native(b) => b.is::<FiberData>(),
        _ => false,
    }
}

fn this_fiber(vm: &Vm) -> Option<ZObj> {
    vm.this().filter(is_fiber)
}

fn status(o: &ZObj) -> Status {
    with_fiber(o, |f| f.status).unwrap_or(Status::Dead)
}

fn fiber_error(vm: &mut Vm, msg: &str) -> Zval {
    vm.throw_error("FiberError", msg);
    Zval::Null
}

/// `fiber_switch_blocked()`: inside a tick or signal handler.
fn switch_blocked(vm: &mut Vm) -> bool {
    if vm.ext.fiber_switch_blocking > 0 {
        fiber_error(vm, "Cannot switch fibers in current execution context");
        return true;
    }
    false
}

fn construct(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_fiber(vm) else {
        return Zval::Null;
    };
    if status(&o) != Status::Init || with_fiber(&o, |f| f.constructed).unwrap_or(true) {
        let r = fiber_error(vm, "Cannot call constructor twice");
        o.drop_borrow();
        return r;
    }
    // the callable is resolved in the constructing scope (Z_PARAM_FUNC).
    // Take the argument out of the frame: copying it and then freeing the
    // frame's slot would buffer the closure as a GC root.
    let fi = vm.caller_frame_idx();
    let cb = if args.is_empty() {
        Zval::Null
    } else {
        args.take(0).unwrap()
    };
    let Some(mut call) = vm.callable_to_call(fi, &cb, false) else {
        o.drop_borrow();
        return Zval::Null;
    };
    // `fci.function_name` is the closure's only ref until the fiber runs.
    // `call.closure` would be a second one, and `get_gc` reports only the
    // callable, so an unstarted fiber in a cycle would stay black
    // (`gc-cycle-callback`). The clone is taken again in `start`.
    if let Zval::Obj(cb_obj) = &cb
        && call
            .closure
            .as_ref()
            .is_some_and(|c| ZObj::ptr_eq(c, cb_obj))
    {
        // A read-clone: the callable zval still owns the closure, so
        // releasing this one must not buffer a GC root.
        if let Some(c) = call.closure.take() {
            c.drop_borrow();
        }
    }
    with_fiber(&o, |f| {
        f.call = Some(call);
        // move the callable in. Cloning it and dropping the argument would
        // buffer the closure as a GC root, which PHP does not (the TMP is
        // consumed by SEND).
        f.callable = if matches!(cb, Zval::Ref(_)) {
            cb.deref()
        } else {
            cb
        };
        f.constructed = true;
    });
    // reading `$this` is not a read of the object (PHP does not incref it)
    o.drop_borrow();
    Zval::Null
}

/// `fiber_resume_internal` + `fiber_delegate_transfer_result`.
fn switch_into(vm: &mut Vm, o: &ZObj, input: Transfer) -> Zval {
    switch_into_ex(vm, o, input, true)
}

fn switch_into_ex(vm: &mut Vm, o: &ZObj, input: Transfer, linked: bool) -> Zval {
    let Some(mut co) = with_fiber(o, |f| f.co.take()).flatten() else {
        return Zval::Null;
    };
    // park the resumer's frames, bring in the fiber's
    for frame in &mut vm.frames[1..] {
        frame.ensure_owned_func();
    }
    let caller = vm.frames.split_off(1);
    let was_suspended = with_fiber(o, |f| f.status == Status::Suspended).unwrap_or(false);
    let saved = with_fiber(o, |f| {
        f.caller_frames.replace_payload(caller);
        f.status = Status::Running;
        f.saved_frames.take_payload()
    })
    .unwrap_or_default();
    if was_suspended {
        crate::metrics::record_fiber_resume();
    }
    vm.frames.extend_owned(saved);
    if let Some(f) = vm.frames.get_mut(1)
        && f.flags & fflags::FIBER_ENTRY != 0
    {
        if linked {
            f.flags &= !fflags::FIBER_UNLINKED;
        } else {
            f.flags |= fflags::FIBER_UNLINKED;
        }
    }
    vm.ext.fiber_chain.push(o.clone());
    // error_reporting is part of each fiber's VM state
    let resumer_er = vm.error_reporting;
    let fiber_er = with_fiber(o, |f| f.error_reporting).flatten();
    vm.error_reporting =
        fiber_er.unwrap_or_else(|| vm.ext.ini_error_reporting.unwrap_or(crate::vm::E::ALL));

    // the fiber runs on its own stack: its limit replaces EG(stack_limit)
    // (fibers.c:603). The closure sets it on first entry; later entries
    // restore the one saved when the fiber suspended, like
    // fiber_restore_vm_state (fibers.c:152).
    let saved_limit = vm.stack_limit;
    if let Some(lim) = with_fiber(o, |f| f.stack_limit)
        && lim != 0
    {
        vm.stack_limit = lim;
    }
    debug_assert!(!co.stack.done());
    let r = catch_unwind(AssertUnwindSafe(|| {
        without_callbacks(|| {
            vm.resume_with_state(&co.recovery, |state| {
                let packet = ContextTransfer {
                    state,
                    transfer: input,
                };
                let (yielded, packet) = match co.stack.resume(packet) {
                    CoroutineResult::Yield(packet) => (true, packet),
                    CoroutineResult::Return(packet) => (false, packet),
                };
                (packet.state, (yielded, packet.transfer))
            })
        })
    }));
    let fiber_limit = vm.stack_limit;
    vm.stack_limit = saved_limit;
    with_fiber(o, |f| f.stack_limit = fiber_limit);

    let er = vm.error_reporting;
    with_fiber(o, |f| f.error_reporting = Some(er));
    vm.error_reporting = resumer_er;
    vm.ext.fiber_chain.pop();
    let mine = vm.frames.split_off(1);
    let caller = with_fiber(o, |f| f.caller_frames.take_payload()).unwrap_or_default();
    vm.frames.extend_owned(caller);
    let t = match r {
        Ok((true, t)) => {
            let mut mine = mine;
            for frame in &mut mine[..] {
                frame.ensure_owned_func();
            }
            with_fiber(o, |f| {
                f.saved_frames.replace_payload(mine);
                f.status = Status::Suspended;
                f.co = Some(co);
            });
            crate::metrics::record_fiber_suspend();
            t
        }
        finished => {
            drop(mine);
            with_fiber(o, |f| f.status = Status::Dead);
            crate::metrics::record_fiber_finish();
            drop(co);
            match finished {
                Ok((_, transfer)) => transfer,
                Err(panic) => resume_unwind(panic),
            }
        }
    };
    if t.error {
        if let Zval::Obj(ex) = t.value {
            vm.exception = Some(ex);
        }
        return Zval::Null;
    }
    t.value
}

fn start(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    if switch_blocked(vm) {
        return Zval::Null;
    }
    let Some(o) = this_fiber(vm) else {
        return Zval::Null;
    };
    if switch_blocked(vm) {
        return Zval::Null;
    }
    if status(&o) != Status::Init {
        return fiber_error(vm, "Cannot start a fiber that has already been started");
    }
    let Some(mut call) = with_fiber(&o, |f| f.call.take()).flatten() else {
        return fiber_error(vm, "Cannot start a fiber that has already been started");
    };
    // Put the closure back on the call for the duration of the run. The
    // frame takes that clone; `callable` keeps the one `get_gc` reports.
    if call.closure.is_none() {
        let extra = with_fiber(&o, |f| match &f.callable {
            Zval::Obj(c) if matches!(&*c.extra.borrow(), Extra::Closure(_)) => Some(c.clone()),
            _ => None,
        })
        .flatten();
        if let Some(c) = extra {
            call.closure = Some(c);
        }
    }
    start_with(vm, &o, call, args.to_values(), false)
}

/// `fiber_init_context` + `fiber_resume_internal`, shared by
/// `Fiber::start()` and the collector's destructor fiber (`gc_dtor_fiber`).
fn start_with(vm: &mut Vm, o: &ZObj, call: Call, args: ArgumentValues, gc_dtor: bool) -> Zval {
    // fiber_stack_allocate (fibers.c:210): one guard page plus one
    // page of stack. The stack runs Rust frames, so a stack that passes PHP's
    // check still keeps our own floor (`FIBER_STACK_MIN`).
    let min = crate::mem::real_page() * 2;
    let wanted = vm.ext.fiber_stack_size.unwrap_or(FIBER_STACK_SIZE);
    if wanted < min {
        vm.throw_error(
            "Exception",
            format!("Fiber stack size is too small, it needs to be at least {min} bytes"),
        );
        return Zval::Null;
    }
    let size = wanted.max(FIBER_STACK_MIN);
    let stack = match DefaultStack::new(size) {
        Ok(s) => s,
        Err(e) => {
            vm.throw_error(
                "Exception",
                format!("Fiber stack allocate failed: mmap failed: {e}"),
            );
            return Zval::Null;
        }
    };
    let weak = o.downgrade();
    // `Fiber::start()`'s call site: the fiber's bottom frame links to it
    let start_line = vm.frames.last().map(|f| f.line()).unwrap_or(0);
    let recovery = {
        let _metadata = crate::mem::pause();
        Rc::new(RequestRecovery::default())
    };
    let child_recovery = recovery.clone();
    let stack = Co::with_stack(
        stack,
        move |yielder: &FiberYielder, input: ContextTransfer| {
            let mut activation = Vm::for_fiber(input.state, child_recovery, yielder);
            let vm = &mut activation;
            #[cfg(feature = "ext-libxml")]
            let _xml = super::xmlrw::VmGuard::enter(vm);
            // only a weak handle here: a suspended fiber must stay collectable
            let fiber = || weak.upgrade().map(ZObj::from_rc);
            // EG(stack_limit) counts from this stack now (fibers.c:604);
            // this closure runs at the top of it
            vm.stack_limit = crate::vm::fiber_stack_limit(size);
            let mut entry = Frame::new(vm.dummy_func(), None);
            entry.flags |= fflags::INTERNAL | fflags::FIBER_ENTRY;
            entry.call_line = start_line;
            vm.frames.push(entry);
            if gc_dtor {
                // `gc_destructor_fiber`'s own frame sits above the fiber
                // entry, so destructor backtraces show it
                let mut dtor = Frame::new(crate::func::FuncRef::new(gc_dtor_func()), None);
                dtor.flags |= fflags::INTERNAL;
                vm.frames.push(dtor);
                gc_dtor_run(vm, yielder);
                vm.frames.pop();
            } else {
                let result = vm.invoke_call_values(call, args);
                // `fiber_release_callable`: the callback is released
                // before the fiber switches back. Dropping it can fill the
                // root buffer, and that collection (and a destructor's
                // exception) still belongs to this `Fiber::start`.
                if let Some(f) = fiber() {
                    let cb = with_fiber(&f, |d| {
                        if let Some(value) = result {
                            d.result = value;
                        }
                        std::mem::take(&mut d.callable)
                    })
                    .unwrap_or(Zval::Null);
                    drop(cb);
                }
                if crate::object::dtors_pending() {
                    vm.run_dtors();
                }
            }
            if vm
                .frames
                .last()
                .is_some_and(|f| f.flags & fflags::FIBER_ENTRY != 0)
            {
                vm.frames.pop();
            }
            let mut out = Transfer {
                value: Zval::Null,
                error: false,
            };
            let Some(me) = fiber() else {
                return ContextTransfer {
                    state: vm.take_state(),
                    transfer: out,
                };
            };
            if vm.bailout || vm.exiting {
                with_fiber(&me, |f| f.bailout = vm.bailout);
                return ContextTransfer {
                    state: vm.take_state(),
                    transfer: out,
                };
            }
            if let Some(ex) = vm.exception.take() {
                let destroyed = with_fiber(&me, |f| f.destroyed).unwrap_or(false);
                if !(destroyed && ex.flags() & oflags::GRACEFUL_EXIT != 0) {
                    with_fiber(&me, |f| f.threw = true);
                    out = Transfer {
                        value: Zval::Obj(ex),
                        error: true,
                    };
                }
            }
            drop(me);
            ContextTransfer {
                state: vm.take_state(),
                transfer: out,
            }
        },
    );
    with_fiber(o, |f| f.co = Some(NativeFiber { stack, recovery }));
    o.set_flag(oflags::NATIVE_DTOR);
    // The fiber's frames live on its own stack, outside every GC-visible
    // zval, so the fiber itself must be a possible root: it is the only
    // holder its suspended frames can reach (fiber_object_gc). From here
    // on it can reference itself (`$f = Fiber::getCurrent()`).
    crate::vm::gc::possible_root(o.rc());
    crate::metrics::record_fiber_start();
    switch_into(
        vm,
        o,
        Transfer {
            value: Zval::Null,
            error: false,
        },
    )
}

thread_local! {
    /// `GC_G(dtor_fiber)`: the collector's suspended destructor fiber. The
    /// collector holds one strong reference to it, like a root.
    static GC_DTOR_FIBER: std::cell::RefCell<Option<ZObj>> =
        const { std::cell::RefCell::new(None) };
    /// `GC_G(dtor_fiber_running)`: it is inside the destructor loop
    static GC_DTOR_RUNNING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// `GC_G(dtor_idx)`/`dtor_end`: the garbage whose destructors still have to
    /// run, shared by every destructor fiber of one collection
    static GC_DTOR_QUEUE: std::cell::RefCell<
        Option<Rc<std::cell::RefCell<std::collections::VecDeque<ZObj>>>>,
    > = const { std::cell::RefCell::new(None) };
}

fn gc_dtor_pop() -> Option<ZObj> {
    GC_DTOR_QUEUE.with(|q| q.borrow().as_ref().and_then(|q| q.borrow_mut().pop_front()))
}

/// `gc_destructor_fiber`: call the collector's destructors, then suspend until
/// the next collection resumes the fiber (gc.c:2333).
fn gc_dtor_run(vm: &mut Vm, yielder: &FiberYielder) {
    loop {
        GC_DTOR_RUNNING.with(|r| r.set(true));
        while let Some(o) = gc_dtor_pop() {
            if o.flags() & oflags::DESTRUCTOR_CALLED != 0 {
                continue;
            }
            o.set_flag(oflags::DESTRUCTOR_CALLED);
            if o.flags() & oflags::NATIVE_DTOR != 0 {
                vm.native_dtor(&o);
            } else if let Some(d) = o.ce().magic.dtor.clone() {
                vm.call_destructor(&o, &d);
            }
            // the exception unwinds out of the fiber
            if vm.exception.is_some() || vm.exiting || vm.bailout {
                GC_DTOR_RUNNING.with(|r| r.set(false));
                return;
            }
        }
        GC_DTOR_QUEUE.with(|q| *q.borrow_mut() = None);
        GC_DTOR_RUNNING.with(|r| r.set(false));
        // `fiber_suspend(fiber, NULL, NULL)`: the collector resumes us at
        // the next collection. If a destructor suspended us instead, the flag
        // is still set and the caller starts a fresh fiber for the rest.
        suspend_with_state(
            vm,
            yielder,
            Transfer {
                value: Zval::Null,
                error: false,
            },
        );
        // `fiber->flags & FIBER_FLAG_DESTROYED`: shutdown is unwinding
        // the collector's fiber; forget it and return
        if let Some(me) = GC_DTOR_FIBER.with(|f| f.borrow().clone())
            && with_fiber(&me, |f| f.destroyed).unwrap_or(false)
        {
            GC_DTOR_FIBER.with(|f| *f.borrow_mut() = None);
            return;
        }
    }
}

fn suspend(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = vm.ext.fiber_chain.last().cloned() else {
        return fiber_error(vm, "Cannot suspend outside of a fiber");
    };
    if with_fiber(&o, |f| f.destroyed).unwrap_or(false) {
        return fiber_error(vm, "Cannot suspend in a force-closed fiber");
    }
    if switch_blocked(vm) {
        return Zval::Null;
    }
    let Some(yielder) = vm.fiber_yielder() else {
        return Zval::Null;
    };
    let value = arg(args, 0);
    drop(o);
    let t = suspend_with_state(
        vm,
        yielder,
        Transfer {
            value,
            error: false,
        },
    );
    if t.error {
        if let Zval::Obj(ex) = t.value {
            vm.exception = Some(ex);
        }
        return Zval::Null;
    }
    t.value
}

fn resume(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    if switch_blocked(vm) {
        return Zval::Null;
    }
    let Some(o) = this_fiber(vm) else {
        return Zval::Null;
    };
    if status(&o) != Status::Suspended {
        return fiber_error(vm, "Cannot resume a fiber that is not suspended");
    }
    if switch_blocked(vm) {
        return Zval::Null;
    }
    switch_into(
        vm,
        &o,
        Transfer {
            value: arg(args, 0),
            error: false,
        },
    )
}

fn throw(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    if switch_blocked(vm) {
        return Zval::Null;
    }
    let Some(o) = this_fiber(vm) else {
        return Zval::Null;
    };
    if status(&o) != Status::Suspended {
        return fiber_error(vm, "Cannot resume a fiber that is not suspended");
    }
    if switch_blocked(vm) {
        return Zval::Null;
    }
    switch_into(
        vm,
        &o,
        Transfer {
            value: arg(args, 0),
            error: true,
        },
    )
}

fn is_started(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    let Some(o) = this_fiber(vm) else {
        return Zval::Null;
    };
    Zval::Bool(status(&o) != Status::Init)
}
fn is_suspended(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    let Some(o) = this_fiber(vm) else {
        return Zval::Null;
    };
    Zval::Bool(status(&o) == Status::Suspended)
}
fn is_running(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    let Some(o) = this_fiber(vm) else {
        return Zval::Null;
    };
    Zval::Bool(status(&o) == Status::Running)
}
fn is_terminated(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    let Some(o) = this_fiber(vm) else {
        return Zval::Null;
    };
    Zval::Bool(status(&o) == Status::Dead)
}

/// The callback writes into the fiber's result before freeing locals
/// (fibers.c:640). An exception hides the result but does not free it.
pub(crate) fn retain_interrupted_result(vm: &Vm, result: Zval) {
    if let Some(fiber) = vm.ext.fiber_chain.last() {
        with_fiber(fiber, |data| data.result = result);
    }
}

fn get_return(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    let Some(o) = this_fiber(vm) else {
        return Zval::Null;
    };
    let (st, threw, bailout, result) =
        with_fiber(&o, |f| (f.status, f.threw, f.bailout, f.result.clone())).unwrap();
    let msg = match st {
        Status::Dead if threw => "The fiber threw an exception",
        Status::Dead if bailout => "The fiber exited with a fatal error",
        Status::Dead => return result.deref(),
        Status::Init => "The fiber has not been started",
        _ => "The fiber has not returned",
    };
    fiber_error(vm, &format!("Cannot get fiber return value: {msg}"))
}

fn get_current(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    match vm.ext.fiber_chain.last() {
        Some(o) => Zval::Obj(o.clone()),
        None => Zval::Null,
    }
}

/// `gc_call_destructors_in_fiber` (gc.c:1955): run the garbage's
/// destructors on the collector's own fiber, so a destructor may suspend
/// without corrupting the collector. `garbage` are the objects whose
/// destructors still have to run, in collection order.
///
/// A destructor that suspends abandons its fiber; a fresh one picks up the
/// remaining destructors, exactly like the C loop.
pub fn gc_call_destructors_in_fiber(vm: &mut Vm, garbage: Vec<ZObj>) {
    if garbage.is_empty() {
        return;
    }
    GC_DTOR_QUEUE.with(|q| {
        *q.borrow_mut() = Some(Rc::new(std::cell::RefCell::new(
            garbage.into_iter().collect(),
        )))
    });
    // `remember_prev_exception`: a destructor's exception is chained onto the
    // one before it and set aside while the next destructor runs
    let mut exception: Option<ZObj> = vm.exception.take();

    let mut fiber = match GC_DTOR_FIBER.with(|f| f.borrow_mut().take()) {
        Some(f) => {
            resume_gc_dtor(vm, &f);
            remember_prev_exception(vm, &mut exception);
            f
        }
        None => {
            let f = new_gc_dtor(vm);
            remember_prev_exception(vm, &mut exception);
            f
        }
    };
    loop {
        // the fiber has executed until its suspension
        if GC_DTOR_RUNNING.with(|r| r.get()) {
            // A destructor suspended the fiber. The collector releases its
            // reference (`object_release(&fiber->std)`); when that was the
            // last one, destroying the fiber runs the suspended destructor's
            // finally blocks right here, before the next destructor starts.
            // A fiber the application still holds stays suspended instead.
            if fiber.refcount() == 1 {
                vm.exception = exception.take();
                destroy(vm, &fiber);
                remember_prev_exception(vm, &mut exception);
            }
            drop(fiber);
            fiber = new_gc_dtor(vm);
            remember_prev_exception(vm, &mut exception);
            continue;
        }
        break;
    }
    if status(&fiber) == Status::Suspended {
        GC_DTOR_FIBER.with(|f| *f.borrow_mut() = Some(fiber));
    }
    GC_DTOR_QUEUE.with(|q| *q.borrow_mut() = None);
    if exception.is_some() {
        vm.exception = exception;
    }
}

fn remember_prev_exception(vm: &mut Vm, exception: &mut Option<ZObj>) {
    if let Some(ex) = vm.exception.take() {
        if let Some(prev) = exception.take() {
            crate::vm::errors::set_previous(&ex, &prev);
        }
        *exception = Some(ex);
    }
}

fn new_gc_dtor(vm: &mut Vm) -> ZObj {
    let Some(ce) = vm.find_class_noload(b"Fiber") else {
        // Fiber is a core class, so this cannot happen once the engine is up
        panic!("missing builtin class Fiber");
    };
    let o = vm.instantiate_raw(&ce);
    let call = Call::new(crate::func::FuncRef::new(gc_dtor_func()));
    let _ = start_with(vm, &o, call, ArgumentValues::new(), true);
    o
}

fn resume_gc_dtor(vm: &mut Vm, f: &ZObj) {
    let _ = switch_into(
        vm,
        f,
        Transfer {
            value: Zval::Null,
            error: false,
        },
    );
}

/// The internal `gc_destructor_fiber` function (gc.c:2368).
fn gc_dtor_func() -> crate::func::Func {
    crate::func::Func {
        name: ZStr::from("gc_destructor_fiber"),
        scope: None,
        flags: crate::func::acc::PUBLIC,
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
    }
}

/// `fiber_object_destroy`: unwind a suspended fiber with a graceful
/// exit (finally blocks run, catch blocks don't).
pub fn destroy(vm: &mut Vm, o: &ZObj) {
    if status(o) != Status::Suspended {
        return;
    }
    let prev = vm.exception.take();
    let ge = vm.new_exception(b"Exception", b"", 0);
    ge.set_flag(oflags::GRACEFUL_EXIT);
    with_fiber(o, |f| {
        // The generator is still on this fiber's stack (`GENERATOR_IN_FIBER`).
        // Destroying the fiber runs its finally, and that finally may not yield.
        crate::vm::generator::mark_frames_forced_close(&f.saved_frames);
        f.destroyed = true;
    });
    switch_into_ex(
        vm,
        o,
        Transfer {
            value: Zval::Obj(ge),
            error: true,
        },
        false,
    );
    if let Some(prev) = prev {
        match vm.exception.clone() {
            Some(cur) => crate::vm::errors::set_previous(&cur, &prev),
            None => vm.exception = Some(prev),
        }
    }
}

/// Return through suspended native stacks without executing PHP finally/catch
/// blocks. C callbacks receive bailout from the host operation and must return
/// normally; no Rust forced unwind may cross their C frames.
pub(crate) fn abandon_suspended(vm: &mut Vm) {
    let fibers: Vec<_> = crate::object::live_objects()
        .into_iter()
        .filter(|object| {
            if !object
                .ce()
                .builtin
                .is_some_and(|builtin| std::ptr::eq(builtin, &FIBER))
            {
                return false;
            }
            object
                .native::<FiberData, _>(|data| {
                    data.owner == vm.request_identity && data.status == Status::Suspended
                })
                .unwrap_or(false)
        })
        .collect();
    if fibers.is_empty() {
        return;
    }
    if vm.frames.is_empty() {
        let main = Frame::new(vm.dummy_func(), None);
        vm.frames.push(main);
    }
    for fiber in fibers {
        with_fiber(&fiber, |data| data.destroyed = true);
        let _ = switch_into_ex(
            vm,
            &fiber,
            Transfer {
                value: Zval::Null,
                error: false,
            },
            false,
        );
    }
}

fn fiber_error_construct(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    let name = vm
        .this()
        .map(|o| o.ce().name.to_string_lossy())
        .unwrap_or_default();
    vm.plain_error(format!(
        "The \"{name}\" class is reserved for internal use and cannot be manually instantiated"
    ));
    Zval::Null
}

pub static FIBER: BuiltinClass = BuiltinClass {
    name: "fiber",
    methods: &[
        ("__construct", construct),
        ("start", start),
        ("resume", resume),
        ("throw", throw),
        ("isstarted", is_started),
        ("issuspended", is_suspended),
        ("isrunning", is_running),
        ("isterminated", is_terminated),
        ("getreturn", get_return),
        ("getcurrent", get_current),
        ("suspend", suspend),
    ],
    create: Some(create),
    no_new: false,
    no_clone: true,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: None,
};

pub static FIBER_ERROR: BuiltinClass =
    BuiltinClass::new("fibererror", &[("__construct", fiber_error_construct)]);

/// `ReflectionFiber` accessors: status, the callable and the suspended
/// frames (`fiber->stack_bottom`, i.e. everything above the resumer).
pub fn fiber_status(o: &ZObj) -> Status {
    status(o)
}

/// The zvals a suspended fiber holds reachable only through its own stack
/// (`fiber_object_gc`): its frames, the pending callable and the result.
pub fn gc_values(d: &FiberData, f: &mut dyn FnMut(&Zval, Option<&ZObj>)) {
    f(&d.callable, None);
    f(&d.result, None);
    // `fci.object`: for [A::class, 'm'] or "A::m" created in a method of A,
    // the callable resolves to the caller's $this, which the fiber holds until
    // the call is released. Report it so a fiber stored on that object is a
    // collectable cycle (fiber_get_gc_callable).
    if let Some(c) = &d.call
        && let Some(t) = &c.this
    {
        f(&Zval::Null, Some(t));
    }
    let frames = d.saved_frames.iter().chain(d.caller_frames.iter());
    for fr in frames {
        for v in &fr.slots {
            f(v, None);
        }
        for v in fr.args().into_iter().flatten() {
            f(&v, None);
        }
        if let Some(t) = &fr.this {
            f(&Zval::Null, Some(t));
        }
        if let Some(c) = &fr.closure {
            f(&Zval::Null, Some(c));
        }
        for c in &fr.calls {
            if let Some(t) = &c.this {
                f(&Zval::Null, Some(t));
            }
            if let Some(cl) = &c.closure {
                f(&Zval::Null, Some(cl));
            }
            for v in &c.args {
                f(v, None);
            }
        }
        if let Some(s) = fr.sym() {
            for (_, v) in s.iter() {
                f(&v, None);
            }
        }
    }
}

pub fn fiber_callable(o: &ZObj) -> Zval {
    with_fiber(o, |f| f.callable.clone()).unwrap_or(Zval::Null)
}

/// The fiber's frames (`fiber->stack_bottom` upward), outermost first. A
/// running fiber keeps them on the shared VM stack: they start after its own
/// entry frame, and an ancestor fiber also owns the frames of the fibers
/// running inside it.
pub fn fiber_frames(vm: &Vm, o: &ZObj) -> Vec<Frame> {
    if let Some(i) = vm.ext.fiber_chain.iter().position(|a| ZObj::ptr_eq(a, o)) {
        let last = i + 1 == vm.ext.fiber_chain.len();
        // a fiber running inside this one parked this fiber's frames as its
        // resumer frames, entry frame first
        let mut frames = if last {
            vm.frames.iter().skip(1).cloned().collect::<Vec<_>>()
        } else {
            let inner = vm.ext.fiber_chain[i + 1].clone();
            with_fiber(&inner, |f| f.caller_frames.to_vec()).unwrap_or_default()
        };
        if !last {
            // the entry frame is `Fiber::start`'s caller; a backtrace reports
            // its line from the calling op (`fiber->fci` has no opline)
            if frames
                .first()
                .is_some_and(|f| f.flags & fflags::FIBER_ENTRY != 0)
            {
                let entry = frames.remove(0);
                if let Some(f) = frames.first_mut() {
                    f.call_line = entry.call_line;
                }
            }
        }
        return frames;
    }
    with_fiber(o, |f| f.saved_frames.to_vec()).unwrap_or_default()
}

/// Temporarily rebuild the logical call stack (resumer frames below each
/// running fiber's frames) for backtraces. Returns what `unsplice` needs.
pub fn splice_frames(vm: &mut Vm) -> Vec<usize> {
    if vm.ext.fiber_chain.is_empty() {
        return Vec::new();
    }
    let cur = vm.frames.split_off(1);
    let chain = vm.ext.fiber_chain.clone();
    let mut lens = Vec::new();
    for f in &chain {
        let parked = with_fiber(f, |d| d.caller_frames.take_payload()).unwrap_or_default();
        lens.push(parked.len());
        vm.frames.extend_owned(parked);
    }
    vm.frames.extend_owned(cur);
    lens
}

pub fn unsplice_frames(vm: &mut Vm, lens: Vec<usize>) {
    if lens.is_empty() {
        return;
    }
    let mut rest = vm.frames.split_off(1).into_iter();
    let chain = vm.ext.fiber_chain.clone();
    for (f, n) in chain.iter().zip(lens) {
        let parked = rest.take_prefix(n);
        with_fiber(f, |d| d.caller_frames.replace_payload(parked));
    }
    vm.frames.extend_remaining(rest);
}

impl crate::object::NativeData for FiberData {
    fn destructor(&self) -> Option<crate::object::NativeDestructor> {
        Some(|vm, o| {
            destroy(vm, o);
            if vm.exception.is_some() && vm.frames.len() <= 1 && vm.in_shutdown {
                vm.uncaught_exception();
            }
        })
    }

    fn trace(&self, visit: &mut dyn FnMut(&crate::zval::Zval)) {
        gc_values(self, &mut |v, o| {
            if let Some(o) = o {
                visit(&Zval::Obj(o.clone()));
            }
            visit(v);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_panicking_fiber_restores_the_active_request() {
        let _request = crate::RequestGuard::begin();
        let mut resumer = Vm::new();
        let identity = resumer.request_identity;
        let recovery = Rc::new(RequestRecovery::default());
        let child_recovery = recovery.clone();
        let mut child = Co::new(move |yielder, input| {
            let mut child = Vm::for_fiber(input.state, child_recovery, yielder);
            child.precision = 17;
            panic!("test panic on the fiber stack");
        });

        let result = catch_unwind(AssertUnwindSafe(|| {
            resumer.resume_with_state(&recovery, |state| {
                let packet = ContextTransfer {
                    state,
                    transfer: Transfer {
                        value: Zval::Null,
                        error: false,
                    },
                };
                let returned = match child.resume(packet) {
                    CoroutineResult::Yield(returned) | CoroutineResult::Return(returned) => {
                        returned
                    }
                };
                (returned.state, ())
            })
        }));
        assert_eq!(
            result.unwrap_err().downcast_ref::<&str>(),
            Some(&"test panic on the fiber stack")
        );
        assert!(child.done());
        assert!(recovery.take().is_none());
        assert_eq!(resumer.request_identity, identity);
        assert_eq!(resumer.precision, 17);
        resumer.capture_output();
        assert_eq!(resumer.run_direct("echo 'request survived';"), 0);
        assert_eq!(resumer.take_output(), b"request survived");
    }
}
